/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! This protocol handler loads files from the <resources_dir_path()>/protocol/resource directory,
//! sanitizing the path to prevent path escape attacks.
//! Only internal pages and the PDF viewer can load these files.

use std::future::Future;
use std::io::BufReader;
use std::pin::Pin;

use headers::{ContentType, HeaderMapExt};
use servo::ServoUrl;
use servo::protocol_handler::{
    DoneChannel, FILE_CHUNK_SIZE, FetchContext, NetworkError, Origin, ProtocolHandler, RelativePos,
    Request, ResourceFetchTiming, Response, ResponseBody,
};
use tokio::sync::mpsc::unbounded_channel;

#[derive(Default)]
pub struct ResourceProtocolHandler {}

impl ResourceProtocolHandler {
    pub fn response_for_path(
        request: &mut Request,
        done_chan: &mut DoneChannel,
        context: &FetchContext,
        path: &str,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        if path.contains("..") || !path.starts_with("/") {
            return Box::pin(std::future::ready(Response::network_error(
                NetworkError::ResourceLoadError("Invalid path".to_owned()),
            )));
        }

        let path = if let Some(path) = path.strip_prefix("/") {
            path
        } else {
            return Box::pin(std::future::ready(Response::network_error(
                NetworkError::ResourceLoadError("Invalid path".to_owned()),
            )));
        };

        let response = if let Some(file) = crate::resources::open_resource_protocol_file(path) {
            let mut response = Response::new(
                request.current_url(),
                ResourceFetchTiming::new(request.timing_type()),
            );
            let reader = BufReader::with_capacity(FILE_CHUNK_SIZE, file);

            // Set Content-Type header.
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            response.headers.typed_insert(ContentType::from(mime));

            // Setup channel to receive cross-thread messages about the file fetch
            // operation.
            let (mut done_sender, done_receiver) = unbounded_channel();
            *done_chan = Some((done_sender.clone(), done_receiver));

            *response.body.lock() = ResponseBody::Receiving(vec![]);

            context.filemanager.fetch_file_in_chunks(
                &mut done_sender,
                reader,
                response.body.clone(),
                context.cancellation_listener.clone(),
                RelativePos::full_range(),
            );

            response
        } else {
            Response::network_error(NetworkError::ResourceLoadError(
                "Opening file failed".to_owned(),
            ))
        };

        Box::pin(std::future::ready(response))
    }
}

/// Whether a request comes from the PDF viewer, or from a page or style sheet of Aether.
fn is_internal_request(origin: &Origin, source_document_url: Option<&ServoUrl>) -> bool {
    if let Origin::Origin(origin) = origin &&
        origin.is_pdf_viewer()
    {
        return true;
    }
    source_document_url.is_some_and(|url| match url.scheme() {
        "about" => !matches!(url.path(), "blank" | "srcdoc"),
        "resource" => true,
        _ => false,
    })
}

impl ProtocolHandler for ResourceProtocolHandler {
    fn load(
        &self,
        request: &mut Request,
        done_chan: &mut DoneChannel,
        context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        if !is_internal_request(&request.origin, request.source_document_url.as_ref()) {
            return super::servo::forbidden_response();
        }

        let url = request.current_url();
        Self::response_for_path(request, done_chan, context, url.path())
    }

    /// Internal pages, such as the PDF viewer, read these files with `fetch()` and module scripts.
    fn is_fetchable(&self) -> bool {
        true
    }

    /// These are local files, which the PDF viewer loads from documents served over HTTPS.
    fn is_secure(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use servo::ServoUrl;
    use servo::protocol_handler::Origin;

    use super::is_internal_request;

    fn opaque_origin() -> Origin {
        Origin::Origin(ServoUrl::parse("data:text/html,").unwrap().origin())
    }

    fn is_internal(source_document_url: &str) -> bool {
        let url = ServoUrl::parse(source_document_url).unwrap();
        is_internal_request(&opaque_origin(), Some(&url))
    }

    #[test]
    fn internal_pages_load_resources() {
        assert!(is_internal("about:settings"));
        assert!(is_internal("resource:///style/page.css"));
    }

    #[test]
    fn web_content_does_not_load_resources() {
        assert!(!is_internal("https://example.com/"));
        assert!(!is_internal("file:///tmp/page.html"));
        assert!(!is_internal("about:srcdoc"));
        assert!(!is_internal("about:blank"));
        // Sandboxed and `data:` frames send no source URL.
        assert!(!is_internal_request(&opaque_origin(), None));
    }
}
