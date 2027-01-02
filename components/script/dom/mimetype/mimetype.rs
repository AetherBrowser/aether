/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use js::context::JSContext;
use script_bindings::reflector::{Reflector, reflect_dom_object};

use crate::dom::bindings::codegen::Bindings::MimeTypeBinding::MimeTypeMethods;
use crate::dom::bindings::codegen::Bindings::NavigatorBinding::NavigatorMethods;
use crate::dom::bindings::codegen::Bindings::PluginArrayBinding::PluginArrayMethods;
use crate::dom::bindings::codegen::Bindings::WindowBinding::WindowMethods;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::DomRoot;
use crate::dom::bindings::str::DOMString;
use crate::dom::globalscope::GlobalScope;
use crate::dom::plugin::Plugin;
use crate::dom::pluginarray::PDF_PLUGINS;

/// <https://html.spec.whatwg.org/multipage/#mimetype>
#[dom_struct]
pub(crate) struct MimeType {
    reflector_: Reflector,
    type_: &'static str,
}

impl MimeType {
    fn new_inherited(type_: &'static str) -> MimeType {
        MimeType {
            reflector_: Reflector::new(),
            type_,
        }
    }

    pub(crate) fn new(
        cx: &mut JSContext,
        global: &GlobalScope,
        type_: &'static str,
    ) -> DomRoot<MimeType> {
        reflect_dom_object(cx, Box::new(MimeType::new_inherited(type_)), global)
    }

    pub(crate) fn type_(&self) -> &'static str {
        self.type_
    }
}

impl MimeTypeMethods<crate::DomTypeHolder> for MimeType {
    /// <https://html.spec.whatwg.org/multipage/#dom-mimetype-type>
    fn Type(&self) -> DOMString {
        DOMString::from_static(self.type_)
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetype-description>
    fn Description(&self) -> DOMString {
        DOMString::from_static("Portable Document Format")
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetype-suffixes>
    fn Suffixes(&self) -> DOMString {
        DOMString::from_static("pdf")
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-mimetype-enabledplugin>
    fn EnabledPlugin(&self, cx: &mut JSContext) -> DomRoot<Plugin> {
        let global = self.global();
        let plugins = global.as_window().Navigator(cx).Plugins(cx);
        // The plugins are missing if the preference of the PDF viewer has changed since.
        plugins
            .Item(0)
            .unwrap_or_else(|| Plugin::new(cx, &global, PDF_PLUGINS[0]))
    }
}
