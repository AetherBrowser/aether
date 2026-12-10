/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Inspector feature — DOM tree state, script queries, highlighting, and tab entry point.

pub(crate) mod css;
mod dom_tree_ui;
mod styles_ui;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

pub use css::{CssPropEntry, CssRuleEntry, NodeStyleData};
use devtools_traits::{
    AttrInfo, AttrModification, ComputedNodeLayout, DevtoolScriptControlMsg, NodeInfo,
};
use dom_tree_ui::{NodeSelectionAction, render_dom_node};
use egui::{self, Color32, RichText};
use servo_base::generic_channel;
use servo_base::id::PipelineId;
use styles_ui::{PendingCssEdit, StyleEditorCtx, render_node_details};

use crate::devtools::core::pipeline::{pipeline_belongs_to_webview, with_script_channel_for};
use crate::devtools::core::worker::{WorkerTask, send_worker_task};
use crate::devtools::panel::DevToolsPanel;

/// DOM node rendered by the Inspector tab.
#[derive(Debug)]
pub struct DomNode {
    pub unique_id: String,
    pub node_type: u16,
    pub node_name: String,
    /// Pre-lowercased tag name to avoid per-frame allocations while rendering the DOM tree.
    pub node_name_lower: String,
    pub node_value: Option<String>,
    pub num_children: usize,
    pub attrs: Vec<AttrInfo>,
    pub is_shadow_host: bool,
    pub shadow_root_mode: Option<String>,
    pub display: Option<String>,
    pub is_displayed: bool,
    pub has_event_listeners: bool,
    pub doctype: Option<String>,
    pub children: Vec<DomNode>,
    pub children_loaded: bool,
    pub box_model: Option<Arc<ComputedNodeLayout>>,
    pub auto_margins: Option<(bool, bool, bool, bool)>,
}

impl From<&NodeInfo> for DomNode {
    fn from(info: &NodeInfo) -> Self {
        Self {
            unique_id: info.unique_id.clone(),
            node_type: info.node_type,
            node_name_lower: info.node_name.to_ascii_lowercase(),
            node_name: info.node_name.clone(),
            node_value: info.node_value.clone(),
            num_children: info.num_children,
            attrs: info
                .attrs
                .iter()
                .map(|a| AttrInfo {
                    namespace: a.namespace.clone(),
                    name: a.name.clone(),
                    value: a.value.clone(),
                })
                .collect(),
            is_shadow_host: info.is_shadow_host,
            shadow_root_mode: info.shadow_root_mode.as_ref().map(|m| m.to_string()),
            display: info.display.clone(),
            is_displayed: info.is_displayed,
            has_event_listeners: info.has_event_listeners,
            doctype: info.doctype_name.clone(),
            children: Vec::new(),
            children_loaded: false,
            box_model: None,
            auto_margins: None,
        }
    }
}

/// Events owned by the Inspector feature.
#[derive(Clone)]
pub enum InspectorEvent {
    DomRoot {
        pipeline_id: PipelineId,
        node: Arc<NodeInfo>,
    },
    DomChildren {
        pipeline_id: PipelineId,
        parent_id: String,
        children: Arc<Vec<NodeInfo>>,
    },
    DomChildrenFailed {
        pipeline_id: PipelineId,
        parent_id: String,
    },
    DomLayout {
        pipeline_id: PipelineId,
        node_id: String,
        layout: Arc<ComputedNodeLayout>,
        auto_margins: Option<(bool, bool, bool, bool)>,
    },
    NodeStylesLoaded {
        pipeline_id: PipelineId,
        node_id: String,
        data: Arc<NodeStyleData>,
    },
    DomAttributeModified {
        pipeline_id: PipelineId,
        node_id: String,
        attribute_name: String,
        new_value: Option<String>,
    },
}

/// State owned by the Inspector tab.
pub struct InspectorState {
    pub dom_tree: Vec<DomNode>,
    pub selected_node_path: Vec<usize>,
    pub auto_refresh_dom: bool,
    pub highlighted_node: Option<String>,
    pub selected_node_styles: Option<NodeStyleData>,
    pub pending_children: HashSet<String>,
    pub rules_filter: String,
    pub computed_styles_filter: String,
    pub new_inline_prop_name: String,
    pub new_inline_prop_value: String,
    /// Tracks whether the currently focused CSS value `TextEdit` has unsaved edits.
    pub style_edit_dirty: bool,
    /// Per-panel monotonic counter cancelling stale CSS queries without interfering across windows.
    style_request_gen: Arc<AtomicU64>,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            dom_tree: Vec::new(),
            selected_node_path: Vec::new(),
            auto_refresh_dom: false,
            highlighted_node: None,
            selected_node_styles: None,
            pending_children: HashSet::new(),
            rules_filter: String::new(),
            computed_styles_filter: String::new(),
            new_inline_prop_name: String::new(),
            new_inline_prop_value: String::new(),
            style_edit_dirty: false,
            style_request_gen: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl InspectorState {
    pub fn clear(&mut self) {
        self.dom_tree.clear();
        self.selected_node_path.clear();
        self.selected_node_styles = None;
        self.pending_children.clear();
        self.new_inline_prop_name.clear();
        self.new_inline_prop_value.clear();
        self.style_edit_dirty = false;
    }

    pub fn node_count(&self) -> usize {
        count_dom_nodes(&self.dom_tree)
    }

    pub(crate) fn apply_event(
        &mut self,
        event: InspectorEvent,
        active_webview: Option<servo::WebViewId>,
    ) {
        match event {
            InspectorEvent::DomRoot { pipeline_id, node } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                let root_id = node.unique_id.clone();
                let dom_node = DomNode::from(node.as_ref());
                self.dom_tree = vec![dom_node];
                self.selected_node_path.clear();
                self.selected_node_styles = None;
                self.pending_children.clear();
                self.new_inline_prop_name.clear();
                self.new_inline_prop_value.clear();
                self.style_edit_dirty = false;
                self.request_dom_children_if_needed(active_webview, &root_id);
            },
            InspectorEvent::DomChildren {
                pipeline_id,
                parent_id,
                children,
            } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                self.pending_children.remove(&parent_id);
                let new_children: Vec<DomNode> = children.iter().map(DomNode::from).collect();
                let auto_ids: Vec<String> = new_children
                    .iter()
                    .filter(|c| {
                        c.node_type == 1 &&
                            (c.node_name_lower == "html" || c.node_name_lower == "body")
                    })
                    .map(|c| c.unique_id.clone())
                    .collect();
                if let Some(parent) = find_node_by_id_mut(&mut self.dom_tree, &parent_id) {
                    parent.children = new_children;
                    parent.children_loaded = true;
                }
                for id in auto_ids {
                    self.request_dom_children_if_needed(active_webview, &id);
                }
            },
            InspectorEvent::DomChildrenFailed {
                pipeline_id,
                parent_id,
            } => {
                if pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    self.pending_children.remove(&parent_id);
                }
            },
            InspectorEvent::DomLayout {
                pipeline_id,
                node_id,
                layout,
                auto_margins,
            } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                if let Some(node) = find_node_by_id_mut(&mut self.dom_tree, &node_id) {
                    node.box_model = Some(layout);
                    node.auto_margins = auto_margins;
                }
            },
            InspectorEvent::NodeStylesLoaded {
                pipeline_id,
                node_id,
                data,
            } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                if find_node_by_path(&self.dom_tree, &self.selected_node_path)
                    .is_some_and(|n| n.unique_id == node_id)
                {
                    self.selected_node_styles = Some(Arc::unwrap_or_clone(data));
                    self.style_edit_dirty = false;
                }
            },
            InspectorEvent::DomAttributeModified {
                pipeline_id,
                node_id,
                attribute_name,
                new_value,
            } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                update_dom_attr(
                    &mut self.dom_tree,
                    &node_id,
                    &attribute_name,
                    new_value.as_deref(),
                );
                let affects_style = attribute_name.eq_ignore_ascii_case("style") ||
                    attribute_name.eq_ignore_ascii_case("class") ||
                    attribute_name.eq_ignore_ascii_case("id");
                if affects_style &&
                    find_node_by_path(&self.dom_tree, &self.selected_node_path)
                        .is_some_and(|n| n.node_type == 1 && n.unique_id == node_id)
                {
                    css::query_node_styles(
                        active_webview,
                        node_id.clone(),
                        Arc::clone(&self.style_request_gen),
                    );
                    self.request_dom_layout(active_webview, &node_id);
                }
            },
        }
    }

    pub fn request_dom_tree(&self, webview_id: Option<servo::WebViewId>) {
        with_script_channel_for(webview_id, |script_sender, pipeline_id| {
            let Some((reply_tx, reply_rx)) = generic_channel::channel::<Option<NodeInfo>>() else {
                return;
            };
            let _ = script_sender.send(DevtoolScriptControlMsg::GetRootNode(pipeline_id, reply_tx));
            send_worker_task(WorkerTask::RootNode {
                pipeline_id,
                rx: reply_rx,
            });
        });
    }

    pub fn request_dom_children_if_needed(
        &mut self,
        webview_id: Option<servo::WebViewId>,
        node_unique_id: &str,
    ) {
        if self.pending_children.insert(node_unique_id.to_string()) &&
            !self.request_dom_children(webview_id, node_unique_id)
        {
            self.pending_children.remove(node_unique_id);
        }
    }

    pub fn request_dom_children(
        &self,
        webview_id: Option<servo::WebViewId>,
        node_unique_id: &str,
    ) -> bool {
        let node_id = node_unique_id.to_string();
        with_script_channel_for(webview_id, move |script_sender, pipeline_id| {
            let Some((reply_tx, reply_rx)) = generic_channel::channel::<Option<Vec<NodeInfo>>>()
            else {
                return false;
            };
            if script_sender
                .send(DevtoolScriptControlMsg::GetChildren(
                    pipeline_id,
                    node_id.clone(),
                    reply_tx,
                ))
                .is_err()
            {
                return false;
            }
            send_worker_task(WorkerTask::Children {
                pipeline_id,
                parent_id: node_id,
                rx: reply_rx,
            })
        })
        .unwrap_or(false)
    }

    pub fn request_dom_layout(&self, webview_id: Option<servo::WebViewId>, node_unique_id: &str) {
        let node_id = node_unique_id.to_string();
        with_script_channel_for(webview_id, move |script_sender, pipeline_id| {
            let Some((reply_tx, reply_rx)) = generic_channel::channel::<
                Option<(ComputedNodeLayout, devtools_traits::AutoMargins)>,
            >() else {
                return;
            };
            let _ = script_sender.send(DevtoolScriptControlMsg::GetLayout(
                pipeline_id,
                node_id.clone(),
                reply_tx,
            ));
            send_worker_task(WorkerTask::Layout {
                pipeline_id,
                node_id,
                rx: reply_rx,
            });
        });
    }

    pub fn request_node_styles(&self, webview_id: Option<servo::WebViewId>, node_unique_id: &str) {
        css::query_node_styles(
            webview_id,
            node_unique_id.to_string(),
            Arc::clone(&self.style_request_gen),
        );
    }

    pub fn modify_attribute(
        &self,
        webview_id: Option<servo::WebViewId>,
        node_unique_id: &str,
        modifications: Vec<AttrModification>,
    ) {
        let node_id = node_unique_id.to_string();
        with_script_channel_for(webview_id, move |script_sender, pipeline_id| {
            let _ = script_sender.send(DevtoolScriptControlMsg::ModifyAttribute(
                pipeline_id,
                node_id,
                modifications,
            ));
        });
    }

    pub fn highlight_dom_node(
        &mut self,
        webview_id: Option<servo::WebViewId>,
        node_unique_id: &str,
    ) {
        if self.highlighted_node.as_deref() == Some(node_unique_id) {
            return;
        }
        self.highlighted_node = Some(node_unique_id.to_string());
        let node_id = node_unique_id.to_string();
        with_script_channel_for(webview_id, move |script_sender, pipeline_id| {
            let _ = script_sender.send(DevtoolScriptControlMsg::HighlightDomNode(
                pipeline_id,
                Some(node_id),
            ));
        });
    }

    pub fn clear_highlight(&mut self, webview_id: Option<servo::WebViewId>) {
        if self.highlighted_node.take().is_none() {
            return;
        }
        with_script_channel_for(webview_id, |script_sender, pipeline_id| {
            let _ =
                script_sender.send(DevtoolScriptControlMsg::HighlightDomNode(pipeline_id, None));
        });
    }
}

pub(crate) fn show(ui: &mut egui::Ui, panel: &mut DevToolsPanel) {
    egui::ScrollArea::horizontal()
        .id_salt("inspector_toolbar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Refresh DOM").clicked() {
                    panel.request_dom_tree();
                }
                ui.checkbox(
                    &mut panel.state.inspector.auto_refresh_dom,
                    "Auto-refresh on load",
                );
            });
        });

    ui.separator();

    if panel.state.inspector.dom_tree.is_empty() {
        ui.label(
            RichText::new("No DOM data. Click \"Refresh DOM\" or wait for page load.")
                .color(Color32::GRAY),
        );
        return;
    }

    let mut selected = panel.state.inspector.selected_node_path.clone();
    let mut request_children: Vec<String> = Vec::new();
    let mut selection_action: Option<NodeSelectionAction> = None;
    let mut pending_writeback: Option<(String, bool, PendingCssEdit)> = None;

    let render_tree_pane =
        |ui: &mut egui::Ui,
         dom_tree: &[DomNode],
         max_height: Option<f32>,
         selected: &mut Vec<usize>,
         request_children: &mut Vec<String>,
         selection_action: &mut Option<NodeSelectionAction>| {
            let mut scroll = egui::ScrollArea::both()
                .id_salt("dom_tree_scroll")
                .auto_shrink([false, false]);
            if let Some(h) = max_height {
                scroll = scroll.max_height(h);
            }
            scroll.show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                let dark_mode = ui.visuals().dark_mode;
                let mut path_buf = Vec::with_capacity(16);
                for (i, node) in dom_tree.iter().enumerate() {
                    path_buf.push(i);
                    render_dom_node(
                        ui,
                        node,
                        &mut path_buf,
                        selected,
                        request_children,
                        selection_action,
                        dark_mode,
                    );
                    path_buf.pop();
                }
            });
        };

    let render_details_pane =
        |ui: &mut egui::Ui,
         inspector: &mut InspectorState,
         selected: &[usize],
         pending_writeback: &mut Option<(String, bool, PendingCssEdit)>| {
            let InspectorState {
                dom_tree,
                selected_node_styles,
                rules_filter,
                computed_styles_filter,
                new_inline_prop_name,
                new_inline_prop_value,
                style_edit_dirty,
                ..
            } = inspector;
            if let Some(node) = find_node_by_path(dom_tree, selected) {
                let mut pending = PendingCssEdit {
                    attr_mods: Vec::new(),
                    refresh_styles: false,
                };
                let node_id = node.unique_id.clone();
                let is_element = node.node_type == 1;
                egui::ScrollArea::both()
                    .id_salt("dom_details_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        let mut editor = StyleEditorCtx {
                            styles: selected_node_styles,
                            rules_filter,
                            computed_styles_filter,
                            new_prop_name: new_inline_prop_name,
                            new_prop_value: new_inline_prop_value,
                            dirty: style_edit_dirty,
                        };
                        pending = render_node_details(ui, node, &mut editor);
                    });
                if !pending.attr_mods.is_empty() || pending.refresh_styles {
                    *pending_writeback = Some((node_id, is_element, pending));
                }
            }
        };

    if ui.available_width() >= 560.0 {
        ui.columns(2, |cols| {
            render_tree_pane(
                &mut cols[0],
                &panel.state.inspector.dom_tree,
                None,
                &mut selected,
                &mut request_children,
                &mut selection_action,
            );
            render_details_pane(
                &mut cols[1],
                &mut panel.state.inspector,
                &selected,
                &mut pending_writeback,
            );
        });
    } else {
        let tree_h = (ui.available_height() * 0.42).max(80.0);
        render_tree_pane(
            ui,
            &panel.state.inspector.dom_tree,
            Some(tree_h),
            &mut selected,
            &mut request_children,
            &mut selection_action,
        );
        ui.separator();
        render_details_pane(
            ui,
            &mut panel.state.inspector,
            &selected,
            &mut pending_writeback,
        );
    }

    if let Some((node_id, is_element, pending)) = pending_writeback {
        if !pending.attr_mods.is_empty() {
            panel.modify_attribute(&node_id, pending.attr_mods);
        }
        if pending.refresh_styles && is_element {
            panel.request_node_styles(&node_id);
            panel.request_dom_layout(&node_id);
        }
    }

    let wv = panel.active_webview();
    panel.state.inspector.selected_node_path = selected;
    for id in request_children {
        panel
            .state
            .inspector
            .request_dom_children_if_needed(wv, &id);
    }
    match selection_action {
        Some(NodeSelectionAction::Element(ref id)) => {
            panel.state.inspector.selected_node_styles = None;
            panel.state.inspector.new_inline_prop_name.clear();
            panel.state.inspector.new_inline_prop_value.clear();
            panel.state.inspector.style_edit_dirty = false;
            panel.request_dom_layout(id);
            panel.request_node_styles(id);
            panel.highlight_dom_node(id);
        },
        Some(NodeSelectionAction::NonElement) => {
            panel.state.inspector.selected_node_styles = None;
            panel.state.inspector.new_inline_prop_name.clear();
            panel.state.inspector.new_inline_prop_value.clear();
            panel.state.inspector.style_edit_dirty = false;
            panel.clear_highlight();
        },
        None => {
            if panel.state.inspector.selected_node_path.is_empty() {
                panel.clear_highlight();
            }
        },
    }
}

pub(crate) fn update_dom_attr(
    nodes: &mut [DomNode],
    target_id: &str,
    attr_name: &str,
    new_value: Option<&str>,
) -> bool {
    for node in nodes.iter_mut() {
        if node.unique_id == target_id {
            match (
                new_value,
                node.attrs.iter_mut().find(|a| a.name == attr_name),
            ) {
                (Some(val), Some(attr)) => attr.value = val.to_string(),
                (Some(val), None) => {
                    node.attrs.push(AttrInfo {
                        namespace: String::new(),
                        name: attr_name.to_string(),
                        value: val.to_string(),
                    });
                },
                (None, _) => {
                    node.attrs.retain(|a| a.name != attr_name);
                },
            }
            return true;
        }
        if update_dom_attr(&mut node.children, target_id, attr_name, new_value) {
            return true;
        }
    }
    false
}

fn find_node_by_id_mut<'a>(nodes: &'a mut [DomNode], target_id: &str) -> Option<&'a mut DomNode> {
    for node in nodes.iter_mut() {
        if node.unique_id == target_id {
            return Some(node);
        }
        if let Some(found) = find_node_by_id_mut(&mut node.children, target_id) {
            return Some(found);
        }
    }
    None
}

pub(crate) fn find_node_by_path<'a>(nodes: &'a [DomNode], path: &[usize]) -> Option<&'a DomNode> {
    let (&first, rest) = path.split_first()?;
    let node = nodes.get(first)?;
    if rest.is_empty() {
        Some(node)
    } else {
        find_node_by_path(&node.children, rest)
    }
}

fn count_dom_nodes(nodes: &[DomNode]) -> usize {
    nodes.iter().map(|n| 1 + count_dom_nodes(&n.children)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dom_node(id: &str, tag: &str, attrs: Vec<AttrInfo>, children: Vec<DomNode>) -> DomNode {
        DomNode {
            unique_id: id.into(),
            node_type: 1,
            node_name_lower: tag.to_ascii_lowercase(),
            node_name: tag.into(),
            node_value: None,
            num_children: children.len(),
            attrs,
            is_shadow_host: false,
            shadow_root_mode: None,
            display: None,
            is_displayed: true,
            has_event_listeners: false,
            doctype: None,
            children,
            children_loaded: true,
            box_model: None,
            auto_margins: None,
        }
    }

    #[test]
    fn dom_node_captures_event_listener_flag() {
        let info = NodeInfo {
            unique_id: "n1".into(),
            host: None,
            base_uri: "http://example.com/".into(),
            parent: String::new(),
            node_type: 1,
            node_name: "BUTTON".into(),
            node_value: None,
            num_children: 0,
            attrs: vec![],
            is_top_level_document: false,
            shadow_root_mode: None,
            is_shadow_host: false,
            display: Some("block".into()),
            is_displayed: true,
            doctype_name: None,
            doctype_public_identifier: None,
            doctype_system_identifier: None,
            has_event_listeners: true,
        };
        let node = DomNode::from(&info);
        assert!(node.has_event_listeners);
        assert_eq!(node.node_name_lower, "button");
        assert!(node.doctype.is_none());
    }

    #[test]
    fn update_dom_attr_adds_and_removes() {
        let mut nodes = vec![test_dom_node(
            "n1",
            "div",
            vec![AttrInfo {
                namespace: String::new(),
                name: "class".into(),
                value: "old".into(),
            }],
            Vec::new(),
        )];

        assert!(update_dom_attr(&mut nodes, "n1", "class", Some("new")));
        assert_eq!(nodes[0].attrs[0].value, "new");

        assert!(update_dom_attr(&mut nodes, "n1", "id", Some("foo")));
        assert_eq!(nodes[0].attrs.len(), 2);
        assert_eq!(nodes[0].attrs[1].name, "id");

        assert!(update_dom_attr(&mut nodes, "n1", "class", None));
        assert_eq!(nodes[0].attrs.len(), 1);
        assert_eq!(nodes[0].attrs[0].name, "id");
    }

    #[test]
    fn node_styles_loaded_for_nested_child() {
        let mut state = InspectorState::default();
        let target = test_dom_node("target", "div", vec![], vec![]);
        let body = test_dom_node("body", "body", vec![], vec![target]);
        let html = test_dom_node("html", "html", vec![], vec![body]);
        state.dom_tree = vec![html];
        state.selected_node_path = vec![0, 0, 0];

        let pid = PipelineId {
            namespace_id: servo_base::id::PipelineNamespaceId(0),
            index: servo_base::id::Index::new(1).unwrap(),
        };
        state.apply_event(
            InspectorEvent::NodeStylesLoaded {
                pipeline_id: pid,
                node_id: "target".into(),
                data: Arc::new(NodeStyleData::default()),
            },
            None,
        );
        assert!(state.selected_node_styles.is_some());
    }

    #[test]
    fn dom_children_failed_clears_pending_entry() {
        let mut state = InspectorState::default();
        state.pending_children.insert("n1".into());
        let pid = PipelineId {
            namespace_id: servo_base::id::PipelineNamespaceId(0),
            index: servo_base::id::Index::new(1).unwrap(),
        };
        state.apply_event(
            InspectorEvent::DomChildrenFailed {
                pipeline_id: pid,
                parent_id: "n1".into(),
            },
            None,
        );
        assert!(!state.pending_children.contains("n1"));
    }
}
