/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Network event capture, body capping, and HTTP `Cookie` / `Set-Cookie` header parsers.

use std::sync::Arc;

use devtools_traits::NetworkEvent;

use super::{
    MAX_CAPTURED_BODY_BYTES, NetworkEntry, NetworkResponsePayload, NetworkTabEvent, NetworkTimings,
};
use crate::devtools::core::{CookieEntry, parse_cookie_pairs};

/// Convert a [`devtools_traits::NetworkEvent`] into a [`NetworkTabEvent`].
pub(crate) fn handle_network_event(
    request_id: &str,
    event: &NetworkEvent,
) -> Option<NetworkTabEvent> {
    match event {
        NetworkEvent::HttpRequest(req) | NetworkEvent::HttpRequestUpdate(req) => {
            let headers: Vec<(String, String)> = req
                .headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            let started_ms = req
                .started_date_time
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let request_cookies = parse_cookie_headers(&req.headers);
            let request_body = req.body.as_ref().map(|b| {
                let slice = &b[..b.len().min(MAX_CAPTURED_BODY_BYTES)];
                String::from_utf8_lossy(slice).into_owned()
            });
            let destination = format!("{:?}", req.destination);
            Some(NetworkTabEvent::Request {
                pipeline_id: req.pipeline_id,
                entry: Arc::new(NetworkEntry {
                    request_id: request_id.to_string(),
                    url: req.url.as_str().to_string(),
                    method: req.method.as_str().to_string(),
                    status: None,
                    status_text: None,
                    request_headers: headers,
                    response_headers: Vec::new(),
                    body_size: 0,
                    started_ms,
                    duration_ms: 0.0,
                    is_xhr: req.is_xhr,
                    from_cache: false,
                    timings: NetworkTimings {
                        connect_ms: req.connect_time.as_secs_f64() * 1000.0,
                        send_ms: req.send_time.as_secs_f64() * 1000.0,
                        receive_ms: 0.0,
                    },
                    request_body,
                    response_body: None,
                    response_is_base64: false,
                    mime_type: None,
                    destination,
                    request_cookies,
                    response_cookies: Vec::new(),
                }),
            })
        },
        NetworkEvent::HttpResponse(resp) => {
            let headers: Vec<(String, String)> = resp
                .headers
                .as_ref()
                .map(|h| {
                    h.iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let body_size = resp.body.as_ref().map(|b| b.len() as u64).unwrap_or(0);
            let status_code = resp.status.code().as_u16();
            let mime_type = resp.headers.as_ref().and_then(|h| {
                h.get(http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string())
            });

            // Decode response body: text vs base64 (capped to avoid storing huge payloads).
            let (response_body, response_is_base64) = match &resp.body {
                Some(body) if !body.is_empty() => {
                    let slice = &body[..body.len().min(MAX_CAPTURED_BODY_BYTES)];
                    let is_text = mime_type.as_deref().is_none_or(is_text_mime);
                    if is_text {
                        (Some(String::from_utf8_lossy(slice).into_owned()), false)
                    } else {
                        use base64::Engine;
                        (
                            Some(base64::engine::general_purpose::STANDARD.encode(slice)),
                            true,
                        )
                    }
                },
                _ => (None, false),
            };

            let response_cookies = parse_set_cookie_headers(resp.headers.as_ref());

            Some(NetworkTabEvent::Response(Arc::new(
                NetworkResponsePayload {
                    pipeline_id: resp.pipeline_id,
                    request_id: request_id.to_string(),
                    status: status_code,
                    status_text: resp
                        .status
                        .code()
                        .canonical_reason()
                        .unwrap_or("")
                        .to_string(),
                    headers,
                    body_size,
                    now_ms: devtools_traits::get_time_stamp(),
                    from_cache: resp.from_cache,
                    mime_type,
                    response_body,
                    response_is_base64,
                    response_cookies,
                },
            )))
        },
        NetworkEvent::SecurityInfo(_) => None,
    }
}

fn is_text_mime(mime: &str) -> bool {
    use crate::devtools::ui::utils::contains_ignore_ascii_case;
    (mime.len() >= 5 && mime.as_bytes()[..5].eq_ignore_ascii_case(b"text/")) ||
        contains_ignore_ascii_case(mime, "json") ||
        contains_ignore_ascii_case(mime, "javascript") ||
        contains_ignore_ascii_case(mime, "xml") ||
        contains_ignore_ascii_case(mime, "html") ||
        contains_ignore_ascii_case(mime, "css") ||
        contains_ignore_ascii_case(mime, "svg") ||
        contains_ignore_ascii_case(mime, "x-www-form-urlencoded")
}

/// Parse all `Cookie` request headers (supporting HTTP/2 split `cookie` headers).
fn parse_cookie_headers(headers: &http::HeaderMap) -> Vec<CookieEntry> {
    let mut cookies = Vec::new();
    for val in headers.get_all(http::header::COOKIE) {
        if let Ok(s) = val.to_str() {
            cookies.extend(parse_cookie_pairs(s));
        }
    }
    cookies
}

/// Parse `Set-Cookie` response headers into structured entries without per-attribute allocations.
fn parse_set_cookie_headers(headers: Option<&http::HeaderMap>) -> Vec<CookieEntry> {
    let Some(headers) = headers else {
        return Vec::new();
    };
    headers
        .get_all(http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| {
            let mut parts = s.split(';');
            let (name, value) = parts.next()?.trim().split_once('=')?;
            let mut entry = CookieEntry {
                name: name.trim().to_string(),
                value: value.trim().to_string(),
                domain: String::new(),
                path: "/".into(),
                http_only: false,
                secure: false,
                same_site: String::new(),
                expires: None,
            };
            for attr in parts {
                let attr = attr.trim();
                if let Some((k, v)) = attr.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if k.eq_ignore_ascii_case("domain") {
                        entry.domain = v.to_string();
                    } else if k.eq_ignore_ascii_case("path") {
                        entry.path = v.to_string();
                    } else if k.eq_ignore_ascii_case("expires") {
                        entry.expires = Some(v.to_string());
                    } else if k.eq_ignore_ascii_case("samesite") {
                        entry.same_site = v.to_string();
                    }
                } else if attr.eq_ignore_ascii_case("httponly") {
                    entry.http_only = true;
                } else if attr.eq_ignore_ascii_case("secure") {
                    entry.secure = true;
                }
            }
            Some(entry)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cookie_headers_supports_multiple_http2_headers() {
        let mut headers = http::HeaderMap::new();
        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static("session=abc123; theme=dark"),
        );
        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static("lang=fr"),
        );
        let cookies = parse_cookie_headers(&headers);
        assert_eq!(cookies.len(), 3);
        assert_eq!(cookies[0].name, "session");
        assert_eq!(cookies[0].value, "abc123");
        assert_eq!(cookies[1].name, "theme");
        assert_eq!(cookies[2].name, "lang");
        assert_eq!(cookies[2].value, "fr");
    }

    #[test]
    fn parse_set_cookie_headers_with_attrs() {
        let mut headers = http::HeaderMap::new();
        headers.append(
            http::header::SET_COOKIE,
            http::HeaderValue::from_static(
                "token=xyz; Domain=example.com; Path=/; HttpOnly; Secure; SameSite=Strict",
            ),
        );
        let cookies = parse_set_cookie_headers(Some(&headers));
        assert_eq!(cookies.len(), 1);
        let c = &cookies[0];
        assert_eq!(c.name, "token");
        assert_eq!(c.value, "xyz");
        assert_eq!(c.domain, "example.com");
        assert_eq!(c.path, "/");
        assert!(c.http_only);
        assert!(c.secure);
        assert_eq!(c.same_site, "Strict");
    }

    #[test]
    fn parse_set_cookie_headers_multiple() {
        let mut headers = http::HeaderMap::new();
        headers.append(
            http::header::SET_COOKIE,
            http::HeaderValue::from_static("a=1"),
        );
        headers.append(
            http::header::SET_COOKIE,
            http::HeaderValue::from_static("b=2; HttpOnly"),
        );
        let cookies = parse_set_cookie_headers(Some(&headers));
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].name, "a");
        assert_eq!(cookies[1].name, "b");
        assert!(cookies[1].http_only);
    }

    #[test]
    fn network_timings_fields() {
        let t = NetworkTimings {
            connect_ms: 30.0,
            send_ms: 5.0,
            receive_ms: 100.0,
        };
        assert_eq!(t.connect_ms, 30.0);
        assert_eq!(t.send_ms, 5.0);
        assert_eq!(t.receive_ms, 100.0);
    }
}
