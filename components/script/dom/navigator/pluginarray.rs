/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use js::context::{JSContext, NoGC};
use script_bindings::reflector::{Reflector, reflect_dom_object};
use servo_config::pref;

use crate::dom::bindings::codegen::Bindings::PluginArrayBinding::PluginArrayMethods;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::bindings::str::DOMString;
use crate::dom::globalscope::GlobalScope;
use crate::dom::plugin::Plugin;

/// <https://html.spec.whatwg.org/multipage/#pdf-viewer-plugin-objects>
pub(crate) const PDF_PLUGINS: [&str; 5] = [
    "PDF Viewer",
    "Chrome PDF Viewer",
    "Chromium PDF Viewer",
    "Microsoft Edge PDF Viewer",
    "WebKit built-in PDF",
];

#[dom_struct]
pub(crate) struct PluginArray {
    reflector_: Reflector,
    /// Empty when there is no PDF viewer.
    plugins: Vec<Dom<Plugin>>,
}

impl PluginArray {
    fn new_inherited(plugins: &[DomRoot<Plugin>]) -> PluginArray {
        PluginArray {
            reflector_: Reflector::new(),
            plugins: plugins.iter().map(|item| Dom::from_ref(&**item)).collect(),
        }
    }

    pub(crate) fn new(cx: &mut JSContext, global: &GlobalScope) -> DomRoot<PluginArray> {
        let plugins: Vec<_> = if pref!(dom_pdf_viewer_module).is_empty() {
            vec![]
        } else {
            PDF_PLUGINS
                .iter()
                .map(|name| Plugin::new(cx, global, name))
                .collect()
        };
        reflect_dom_object(cx, Box::new(PluginArray::new_inherited(&plugins)), global)
    }
}

impl PluginArrayMethods<crate::DomTypeHolder> for PluginArray {
    /// <https://html.spec.whatwg.org/multipage/#dom-pluginarray-refresh>
    fn Refresh(&self, _reload: bool) {}

    /// <https://html.spec.whatwg.org/multipage/#dom-pluginarray-length>
    fn Length(&self) -> u32 {
        self.plugins.len() as u32
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-pluginarray-item>
    fn Item(&self, index: u32) -> Option<DomRoot<Plugin>> {
        self.plugins
            .get(index as usize)
            .map(|item| DomRoot::from_ref(&**item))
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-pluginarray-nameditem>
    fn NamedItem(&self, name: DOMString) -> Option<DomRoot<Plugin>> {
        self.plugins
            .iter()
            .find(|item| name == item.name())
            .map(|item| DomRoot::from_ref(&**item))
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-pluginarray-item>
    fn IndexedGetter(&self, index: u32) -> Option<DomRoot<Plugin>> {
        self.Item(index)
    }

    // check-tidy: no specs after this line
    fn NamedGetter(&self, name: DOMString) -> Option<DomRoot<Plugin>> {
        self.NamedItem(name)
    }

    /// <https://heycam.github.io/webidl/#dfn-supported-property-names>
    fn SupportedPropertyNames(&self, _: &NoGC) -> Vec<DOMString> {
        self.plugins.iter().map(|item| item.name().into()).collect()
    }
}
