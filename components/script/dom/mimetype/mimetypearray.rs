/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use js::context::{JSContext, NoGC};
use script_bindings::reflector::{Reflector, reflect_dom_object};
use servo_config::pref;

use crate::dom::bindings::codegen::Bindings::MimeTypeArrayBinding::MimeTypeArrayMethods;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::bindings::str::DOMString;
use crate::dom::globalscope::GlobalScope;
use crate::dom::mimetype::MimeType;

/// <https://html.spec.whatwg.org/multipage/#pdf-viewer-mime-type-objects>
pub(crate) const PDF_MIME_TYPES: [&str; 2] = ["application/pdf", "text/pdf"];

#[dom_struct]
pub(crate) struct MimeTypeArray {
    reflector_: Reflector,
    /// Empty when there is no PDF viewer.
    mime_types: Vec<Dom<MimeType>>,
}

impl MimeTypeArray {
    fn new_inherited(mime_types: &[DomRoot<MimeType>]) -> MimeTypeArray {
        MimeTypeArray {
            reflector_: Reflector::new(),
            mime_types: mime_types
                .iter()
                .map(|item| Dom::from_ref(&**item))
                .collect(),
        }
    }

    pub(crate) fn new(cx: &mut JSContext, global: &GlobalScope) -> DomRoot<MimeTypeArray> {
        let mime_types: Vec<_> = if pref!(dom_pdf_viewer_module).is_empty() {
            vec![]
        } else {
            PDF_MIME_TYPES
                .iter()
                .map(|name| MimeType::new(cx, global, name))
                .collect()
        };
        reflect_dom_object(
            cx,
            Box::new(MimeTypeArray::new_inherited(&mime_types)),
            global,
        )
    }
}

impl MimeTypeArrayMethods<crate::DomTypeHolder> for MimeTypeArray {
    /// <https://html.spec.whatwg.org/multipage/#dom-mimetypearray-length>
    fn Length(&self) -> u32 {
        self.mime_types.len() as u32
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetypearray-item>
    fn Item(&self, index: u32) -> Option<DomRoot<MimeType>> {
        self.mime_types
            .get(index as usize)
            .map(|item| DomRoot::from_ref(&**item))
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetypearray-nameditem>
    fn NamedItem(&self, name: DOMString) -> Option<DomRoot<MimeType>> {
        self.mime_types
            .iter()
            .find(|item| name == item.type_())
            .map(|item| DomRoot::from_ref(&**item))
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetypearray-item>
    fn IndexedGetter(&self, index: u32) -> Option<DomRoot<MimeType>> {
        self.Item(index)
    }

    // check-tidy: no specs after this line
    fn NamedGetter(&self, name: DOMString) -> Option<DomRoot<MimeType>> {
        self.NamedItem(name)
    }

    /// <https://heycam.github.io/webidl/#dfn-supported-property-names>
    fn SupportedPropertyNames(&self, _: &NoGC) -> Vec<DOMString> {
        self.mime_types
            .iter()
            .map(|item| item.type_().into())
            .collect()
    }
}
