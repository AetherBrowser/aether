/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use js::context::{JSContext, NoGC};
use script_bindings::reflector::{Reflector, reflect_dom_object};

use crate::dom::bindings::codegen::Bindings::MimeTypeArrayBinding::MimeTypeArrayMethods;
use crate::dom::bindings::codegen::Bindings::NavigatorBinding::NavigatorMethods;
use crate::dom::bindings::codegen::Bindings::PluginBinding::PluginMethods;
use crate::dom::bindings::codegen::Bindings::WindowBinding::WindowMethods;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::DomRoot;
use crate::dom::bindings::str::DOMString;
use crate::dom::globalscope::GlobalScope;
use crate::dom::mimetype::MimeType;
use crate::dom::mimetypearray::{MimeTypeArray, PDF_MIME_TYPES};

/// <https://html.spec.whatwg.org/multipage/#plugin>
#[dom_struct]
pub(crate) struct Plugin {
    reflector_: Reflector,
    name: &'static str,
}

impl Plugin {
    fn new_inherited(name: &'static str) -> Plugin {
        Plugin {
            reflector_: Reflector::new(),
            name,
        }
    }

    pub(crate) fn new(
        cx: &mut JSContext,
        global: &GlobalScope,
        name: &'static str,
    ) -> DomRoot<Plugin> {
        reflect_dom_object(cx, Box::new(Plugin::new_inherited(name)), global)
    }

    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    fn mime_types(&self, cx: &mut JSContext) -> DomRoot<MimeTypeArray> {
        self.global().as_window().Navigator(cx).MimeTypes(cx)
    }
}

impl PluginMethods<crate::DomTypeHolder> for Plugin {
    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-name>
    fn Name(&self) -> DOMString {
        DOMString::from_static(self.name)
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-description>
    fn Description(&self) -> DOMString {
        DOMString::from_static("Portable Document Format")
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-filename>
    fn Filename(&self) -> DOMString {
        DOMString::from_static("internal-pdf-viewer")
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-length>
    fn Length(&self) -> u32 {
        PDF_MIME_TYPES.len() as u32
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-item>
    fn Item(&self, cx: &mut JSContext, index: u32) -> Option<DomRoot<MimeType>> {
        self.mime_types(cx).Item(index)
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-nameditem>
    fn NamedItem(&self, cx: &mut JSContext, name: DOMString) -> Option<DomRoot<MimeType>> {
        self.mime_types(cx).NamedItem(name)
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-plugin-item>
    fn IndexedGetter(&self, cx: &mut JSContext, index: u32) -> Option<DomRoot<MimeType>> {
        self.Item(cx, index)
    }

    // check-tidy: no specs after this line
    fn NamedGetter(&self, cx: &mut JSContext, name: DOMString) -> Option<DomRoot<MimeType>> {
        self.NamedItem(cx, name)
    }

    /// <https://heycam.github.io/webidl/#dfn-supported-property-names>
    fn SupportedPropertyNames(&self, _: &NoGC) -> Vec<DOMString> {
        PDF_MIME_TYPES.iter().map(|&name| name.into()).collect()
    }
}
