/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! CSS style types, pipelined script queries, cascade resolution, and inline serialization.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use devtools_traits::{
    DevtoolScriptControlMsg, EventListenerInfo, MatchedRule, NodeStyle, StyleSheetInfo,
};
use servo::GenericSender;
use servo_base::generic_channel::{self, GenericReceiver};
use servo_base::id::PipelineId;

use crate::devtools::core::pipeline::with_script_channel_for;
use crate::devtools::core::worker::{WORKER_RECV_TIMEOUT, WorkerTask, send_worker_task};

/// A single CSS declaration (`property: value`).
#[derive(Clone, Debug)]
pub struct CssPropEntry {
    pub name: String,
    pub value: String,
    /// CSSOM priority string (`""` or `"important"`).
    pub priority: String,
    /// Whether this declaration wins the cascade (not overridden by a higher-priority rule).
    pub is_used: bool,
}

impl CssPropEntry {
    /// Whether this declaration has `!important` priority.
    /// Accepts both CSSOM `"important"` and authored `"!important"`.
    pub fn is_important(&self) -> bool {
        let p = self.priority.trim();
        p.eq_ignore_ascii_case("important") || p.eq_ignore_ascii_case("!important")
    }

    /// Priority formatted for CSS text / UI display (`"!important"` or `""`).
    pub fn display_priority(&self) -> &'static str {
        if self.is_important() {
            "!important"
        } else {
            ""
        }
    }
}

impl From<NodeStyle> for CssPropEntry {
    fn from(s: NodeStyle) -> Self {
        Self {
            name: s.name,
            value: s.value,
            priority: s.priority,
            is_used: true,
        }
    }
}

/// A matched CSS rule for a DOM node.
#[derive(Clone, Debug)]
pub struct CssRuleEntry {
    /// The selector text (e.g. `"div.foo .bar"`).
    pub selector: String,
    /// Source stylesheet URL / `"<style>"` / `"user-agent"`.
    pub href: Option<String>,
    /// Declarations in this rule.
    pub declarations: Vec<CssPropEntry>,
    pub stylesheet_index: usize,
    pub block_id: usize,
}

/// Complete style data for a selected DOM node.
#[derive(Clone, Debug, Default)]
pub struct NodeStyleData {
    /// Inline `style=""` attribute declarations.
    pub inline_styles: Vec<CssPropEntry>,
    /// Matched CSS rules (ordered highest cascade priority first, matching Stylo's rule tree).
    pub matched_rules: Vec<CssRuleEntry>,
    /// Computed style properties.
    pub computed_styles: Vec<CssPropEntry>,
    /// Event listeners attached to this node.
    pub event_listeners: Vec<EventListenerInfo>,
}

/// Queue a batched CSS style query for a DOM node on the DevTools worker thread.
pub(crate) fn query_node_styles(
    webview_id: Option<servo::WebViewId>,
    node_id: String,
    gen_counter: Arc<AtomicU64>,
) {
    let Some((script_sender, pipeline_id)) =
        with_script_channel_for(webview_id, |s, pid| (s.clone(), pid))
    else {
        return;
    };
    let request_gen = gen_counter.fetch_add(1, Ordering::Relaxed) + 1;
    send_worker_task(WorkerTask::NodeStyles {
        node_id,
        script_sender,
        pipeline_id,
        gen_counter,
        request_gen,
    });
}

struct DedupedMatchedRule {
    rule: MatchedRule,
    /// Earliest position in Stylo's `self_and_ancestors()` (authoritative for `!important`).
    important_rank: usize,
    /// Latest position in Stylo's `self_and_ancestors()` (authoritative for normal declarations).
    normal_rank: usize,
}

fn deduplicate_matched_rules(raw_rules: Vec<MatchedRule>) -> Vec<DedupedMatchedRule> {
    let mut index_by_key: HashMap<(usize, usize), usize> = HashMap::with_capacity(raw_rules.len());
    let mut deduped: Vec<DedupedMatchedRule> = Vec::with_capacity(raw_rules.len());

    for (pos, rule) in raw_rules.into_iter().enumerate() {
        let key = (rule.stylesheet_index, rule.block_id);
        if let Some(&existing_idx) = index_by_key.get(&key) {
            deduped[existing_idx].normal_rank = pos;
        } else {
            index_by_key.insert(key, deduped.len());
            deduped.push(DedupedMatchedRule {
                rule,
                important_rank: pos,
                normal_rank: pos,
            });
        }
    }

    deduped.sort_by_key(|r| r.normal_rank);
    deduped
}

fn send_generic<T>(
    script_sender: &GenericSender<DevtoolScriptControlMsg>,
    make_msg: impl FnOnce(GenericSender<T>) -> DevtoolScriptControlMsg,
) -> Option<GenericReceiver<T>>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
{
    let (tx, rx) = generic_channel::channel::<T>()?;
    script_sender.send(make_msg(tx)).ok()?;
    Some(rx)
}

/// Receive a single reply before a shared `deadline` (returning `None` on timeout/disconnect).
fn recv_before<T>(rx: GenericReceiver<T>, deadline: Instant) -> Option<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
{
    let remaining = deadline.checked_duration_since(Instant::now())?;
    rx.try_recv_timeout(remaining).ok()
}

fn stylesheet_source_label(sheet: &StyleSheetInfo) -> String {
    if let Some(href) = sheet.href.as_deref().filter(|s| !s.is_empty()) {
        href.to_string()
    } else if sheet.system {
        "user-agent".to_string()
    } else {
        "<style>".to_string()
    }
}

pub(crate) fn fetch_node_styles(
    script_sender: &GenericSender<DevtoolScriptControlMsg>,
    pipeline_id: PipelineId,
    node_id: &str,
    gen_counter: &AtomicU64,
    request_gen: u64,
) -> Option<NodeStyleData> {
    let mut data = NodeStyleData::default();
    let deadline = Instant::now() + WORKER_RECV_TIMEOUT;
    let is_stale = || request_gen != gen_counter.load(Ordering::Relaxed);

    // Phase 1: Pipeline all independent queries concurrently (1 round-trip instead of 4).
    let attr_rx = send_generic::<Option<Vec<NodeStyle>>>(script_sender, |tx| {
        DevtoolScriptControlMsg::GetAttributeStyle(pipeline_id, node_id.to_string(), tx)
    });
    let selectors_rx = send_generic::<Option<Vec<MatchedRule>>>(script_sender, |tx| {
        DevtoolScriptControlMsg::GetSelectors(pipeline_id, node_id.to_string(), tx)
    });
    let computed_rx = send_generic::<Option<Vec<NodeStyle>>>(script_sender, |tx| {
        DevtoolScriptControlMsg::GetComputedStyle(pipeline_id, node_id.to_string(), tx)
    });
    let listeners_rx = send_generic::<Vec<EventListenerInfo>>(script_sender, |tx| {
        DevtoolScriptControlMsg::GetEventListenerInfo(pipeline_id, node_id.to_string(), tx)
    });

    let raw_matched = match selectors_rx {
        Some(rx) => recv_before(rx, deadline)?.unwrap_or_default(),
        None => Vec::new(),
    };

    if is_stale() {
        return None;
    }

    let deduped = deduplicate_matched_rules(raw_matched);

    // Phase 2: Pipeline stylesheet metadata + all rule declaration queries concurrently.
    let sheets_rx = if deduped.is_empty() {
        None
    } else {
        send_generic::<Vec<StyleSheetInfo>>(script_sender, |tx| {
            DevtoolScriptControlMsg::GetStyleSheets(pipeline_id, tx)
        })
    };
    let mut rule_receivers = Vec::with_capacity(deduped.len());
    for entry in &deduped {
        let rx = send_generic::<Option<Vec<NodeStyle>>>(script_sender, |tx| {
            DevtoolScriptControlMsg::GetStylesheetStyle(
                pipeline_id,
                node_id.to_string(),
                entry.rule.clone(),
                tx,
            )
        });
        rule_receivers.push(rx);
    }

    if let Some(styles) = attr_rx.and_then(|rx| recv_before(rx, deadline)).flatten() {
        data.inline_styles = styles.into_iter().map(CssPropEntry::from).collect();
    }
    if let Some(computed) = computed_rx
        .and_then(|rx| recv_before(rx, deadline))
        .flatten()
    {
        data.computed_styles = computed.into_iter().map(CssPropEntry::from).collect();
    }
    if let Some(listeners) = listeners_rx.and_then(|rx| recv_before(rx, deadline)) {
        data.event_listeners = listeners;
    }

    if is_stale() {
        return None;
    }

    let sheet_labels: HashMap<usize, String> = sheets_rx
        .and_then(|rx| recv_before(rx, deadline))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| {
            let idx = usize::try_from(s.style_sheet_index).ok()?;
            Some((idx, stylesheet_source_label(&s)))
        })
        .collect();

    let mut important_ranks = Vec::with_capacity(deduped.len());
    for (entry, rx) in deduped.into_iter().zip(rule_receivers) {
        if is_stale() {
            return None;
        }
        let Some(decls_opt) = rx.and_then(|r| recv_before(r, deadline)) else {
            // Budget exhausted or channel disconnected — return partial results rather than stalling.
            break;
        };
        let declarations: Vec<CssPropEntry> = decls_opt
            .unwrap_or_default()
            .into_iter()
            .map(CssPropEntry::from)
            .collect();
        let href = sheet_labels.get(&entry.rule.stylesheet_index).cloned();
        let selector = format_selector_with_layers(&entry.rule);
        important_ranks.push(entry.important_rank);
        data.matched_rules.push(CssRuleEntry {
            selector,
            href,
            declarations,
            stylesheet_index: entry.rule.stylesheet_index,
            block_id: entry.rule.block_id,
        });
    }

    compute_cascade_override_with_ranks(&mut data, &important_ranks);

    if is_stale() {
        return None;
    }

    Some(data)
}

fn format_selector_with_layers(rule: &MatchedRule) -> String {
    if rule.ancestor_data.is_empty() {
        return rule.selector.clone();
    }
    let layers: Vec<String> = rule
        .ancestor_data
        .iter()
        .map(|anc| match anc {
            devtools_traits::AncestorData::Layer {
                value: Some(name), ..
            } => format!("@layer {name}"),
            devtools_traits::AncestorData::Layer { value: None, .. } => "@layer".to_string(),
        })
        .collect();
    format!("{} › {}", layers.join(" › "), rule.selector)
}

fn canonical_prop_key(name: &str) -> String {
    if name.starts_with("--") {
        name.to_string()
    } else {
        name.to_ascii_lowercase()
    }
}

#[cfg(test)]
fn compute_cascade_override(data: &mut NodeStyleData) {
    let ranks: Vec<usize> = (0..data.matched_rules.len()).collect();
    compute_cascade_override_with_ranks(data, &ranks);
}

fn compute_cascade_override_with_ranks(data: &mut NodeStyleData, important_ranks: &[usize]) {
    let mut winners: HashSet<String> = HashSet::new();

    // Pass 1: `!important` declarations beat all normal declarations.
    for prop in &mut data.inline_styles {
        if prop.is_important() {
            let key = canonical_prop_key(&prop.name);
            prop.is_used = winners.insert(key);
        }
    }

    let mut imp_order: Vec<usize> = (0..data.matched_rules.len()).collect();
    imp_order.sort_by_key(|&i| important_ranks.get(i).copied().unwrap_or(i));
    for rule_idx in imp_order {
        for prop in &mut data.matched_rules[rule_idx].declarations {
            if prop.is_important() {
                let key = canonical_prop_key(&prop.name);
                prop.is_used = winners.insert(key);
            }
        }
    }

    // Pass 2: Normal declarations (inline beats matched rules unless beaten by `!important`).
    for prop in &mut data.inline_styles {
        if !prop.is_important() {
            let key = canonical_prop_key(&prop.name);
            prop.is_used = winners.insert(key);
        }
    }

    for rule in &mut data.matched_rules {
        for prop in &mut rule.declarations {
            if !prop.is_important() {
                let key = canonical_prop_key(&prop.name);
                prop.is_used = winners.insert(key);
            }
        }
    }
}

/// Parse a user-entered CSS value string into `(clean_value, cssom_priority)`.
pub(crate) fn parse_css_value_and_priority(raw: &str, existing_priority: &str) -> (String, String) {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    const IMPORTANT_SUFFIX: &[u8] = b"!important";
    if trimmed.len() >= IMPORTANT_SUFFIX.len() {
        let split = trimmed.len() - IMPORTANT_SUFFIX.len();
        if trimmed.is_char_boundary(split) &&
            trimmed.as_bytes()[split..].eq_ignore_ascii_case(IMPORTANT_SUFFIX)
        {
            let value = trimmed[..split].trim_end().to_string();
            return (value, "important".to_string());
        }
    }
    let existing = existing_priority.trim();
    let prio = if existing.eq_ignore_ascii_case("important") ||
        existing.eq_ignore_ascii_case("!important")
    {
        "important".to_string()
    } else {
        String::new()
    };
    (trimmed.to_string(), prio)
}

/// Serialize inline CSS declarations into a valid HTML `style=""` attribute value.
pub(crate) fn serialize_inline_style(props: &[CssPropEntry]) -> Option<String> {
    let parts: Vec<String> = props
        .iter()
        .filter_map(|p| {
            let name = p.name.trim();
            if name.is_empty() {
                return None;
            }
            let (value, priority) = parse_css_value_and_priority(&p.value, &p.priority);
            if value.is_empty() {
                return None;
            }
            if priority == "important" {
                Some(format!("{name}: {value} !important"))
            } else {
                Some(format!("{name}: {value}"))
            }
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

/// Insert, update, or remove a declaration in an inline style list.
pub(crate) fn upsert_inline_prop(
    props: &mut Vec<CssPropEntry>,
    name: &str,
    raw_value: &str,
    fallback_priority: &str,
) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let (value, priority) = parse_css_value_and_priority(raw_value, fallback_priority);
    let matches_name = |existing: &str| {
        if name.starts_with("--") || existing.starts_with("--") {
            existing == name
        } else {
            existing.eq_ignore_ascii_case(name)
        }
    };
    if value.is_empty() {
        props.retain(|p| !matches_name(&p.name));
        return;
    }
    if let Some(existing) = props.iter_mut().find(|p| matches_name(&p.name)) {
        existing.value = value;
        existing.priority = priority;
        existing.is_used = true;
    } else {
        props.push(CssPropEntry {
            name: name.to_string(),
            value,
            priority,
            is_used: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_style_data_default_is_empty() {
        let data = NodeStyleData::default();
        assert!(data.inline_styles.is_empty());
        assert!(data.matched_rules.is_empty());
        assert!(data.computed_styles.is_empty());
        assert!(data.event_listeners.is_empty());
    }

    #[test]
    fn css_prop_entry_from_node_style() {
        let ns = NodeStyle {
            name: "color".into(),
            value: "red".into(),
            priority: "important".into(),
        };
        let prop = CssPropEntry::from(ns);
        assert_eq!(prop.name, "color");
        assert_eq!(prop.value, "red");
        assert!(prop.is_important());
        assert_eq!(prop.display_priority(), "!important");
        assert!(prop.is_used);
    }

    #[test]
    fn cascade_highest_priority_first_wins() {
        let mut data = NodeStyleData {
            matched_rules: vec![
                CssRuleEntry {
                    selector: "#hero.title".into(),
                    href: Some("app.css".into()),
                    declarations: vec![CssPropEntry {
                        name: "color".into(),
                        value: "blue".into(),
                        priority: String::new(),
                        is_used: true,
                    }],
                    stylesheet_index: 0,
                    block_id: 2,
                },
                CssRuleEntry {
                    selector: "div".into(),
                    href: Some("app.css".into()),
                    declarations: vec![
                        CssPropEntry {
                            name: "color".into(),
                            value: "red".into(),
                            priority: String::new(),
                            is_used: true,
                        },
                        CssPropEntry {
                            name: "margin".into(),
                            value: "8px".into(),
                            priority: String::new(),
                            is_used: true,
                        },
                    ],
                    stylesheet_index: 0,
                    block_id: 1,
                },
            ],
            ..Default::default()
        };

        compute_cascade_override(&mut data);

        assert!(data.matched_rules[0].declarations[0].is_used);
        assert!(!data.matched_rules[1].declarations[0].is_used);
        assert!(data.matched_rules[1].declarations[1].is_used);
    }

    #[test]
    fn cascade_important_overrides_normal_inline() {
        let mut data = NodeStyleData {
            inline_styles: vec![
                CssPropEntry {
                    name: "color".into(),
                    value: "green".into(),
                    priority: String::new(),
                    is_used: true,
                },
                CssPropEntry {
                    name: "display".into(),
                    value: "flex".into(),
                    priority: "important".into(),
                    is_used: true,
                },
            ],
            matched_rules: vec![CssRuleEntry {
                selector: "div".into(),
                href: None,
                declarations: vec![
                    CssPropEntry {
                        name: "color".into(),
                        value: "red".into(),
                        priority: "important".into(),
                        is_used: true,
                    },
                    CssPropEntry {
                        name: "display".into(),
                        value: "block".into(),
                        priority: "important".into(),
                        is_used: true,
                    },
                ],
                stylesheet_index: 0,
                block_id: 1,
            }],
            ..Default::default()
        };

        compute_cascade_override(&mut data);

        assert!(!data.inline_styles[0].is_used);
        assert!(data.matched_rules[0].declarations[0].is_used);
        assert!(data.inline_styles[1].is_used);
        assert!(!data.matched_rules[0].declarations[1].is_used);
    }

    #[test]
    fn dedup_rules_preserves_important_and_normal_ranks() {
        let rule_a = MatchedRule {
            selector: "div".into(),
            stylesheet_index: 0,
            block_id: 1,
            ancestor_data: vec![],
        };
        let rule_b = MatchedRule {
            selector: ".card".into(),
            stylesheet_index: 0,
            block_id: 2,
            ancestor_data: vec![],
        };

        let deduped = deduplicate_matched_rules(vec![rule_a.clone(), rule_b, rule_a]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].rule.selector, ".card");
        assert_eq!(deduped[1].rule.selector, "div");

        let important_ranks: Vec<usize> = deduped.iter().map(|d| d.important_rank).collect();
        let mut data = NodeStyleData {
            matched_rules: vec![
                CssRuleEntry {
                    selector: ".card".into(),
                    href: None,
                    declarations: vec![
                        CssPropEntry {
                            name: "color".into(),
                            value: "blue".into(),
                            priority: String::new(),
                            is_used: true,
                        },
                        CssPropEntry {
                            name: "margin".into(),
                            value: "16px".into(),
                            priority: String::new(),
                            is_used: true,
                        },
                    ],
                    stylesheet_index: 0,
                    block_id: 2,
                },
                CssRuleEntry {
                    selector: "div".into(),
                    href: None,
                    declarations: vec![
                        CssPropEntry {
                            name: "color".into(),
                            value: "red".into(),
                            priority: "important".into(),
                            is_used: true,
                        },
                        CssPropEntry {
                            name: "margin".into(),
                            value: "4px".into(),
                            priority: String::new(),
                            is_used: true,
                        },
                    ],
                    stylesheet_index: 0,
                    block_id: 1,
                },
            ],
            ..Default::default()
        };

        compute_cascade_override_with_ranks(&mut data, &important_ranks);

        assert!(!data.matched_rules[0].declarations[0].is_used);
        assert!(data.matched_rules[1].declarations[0].is_used);
        assert!(data.matched_rules[0].declarations[1].is_used);
        assert!(!data.matched_rules[1].declarations[1].is_used);
    }

    #[test]
    fn custom_properties_are_case_sensitive_in_cascade() {
        let mut data = NodeStyleData {
            inline_styles: vec![CssPropEntry {
                name: "--Accent".into(),
                value: "red".into(),
                priority: String::new(),
                is_used: true,
            }],
            matched_rules: vec![CssRuleEntry {
                selector: "div".into(),
                href: None,
                declarations: vec![CssPropEntry {
                    name: "--accent".into(),
                    value: "blue".into(),
                    priority: String::new(),
                    is_used: true,
                }],
                stylesheet_index: 0,
                block_id: 1,
            }],
            ..Default::default()
        };

        compute_cascade_override(&mut data);

        assert!(data.inline_styles[0].is_used);
        assert!(data.matched_rules[0].declarations[0].is_used);
    }

    #[test]
    fn multi_property_inline_style_reconstruction() {
        let props = vec![
            CssPropEntry {
                name: "color".into(),
                value: "red".into(),
                priority: String::new(),
                is_used: true,
            },
            CssPropEntry {
                name: "margin".into(),
                value: "0".into(),
                priority: "important".into(),
                is_used: true,
            },
            CssPropEntry {
                name: "display".into(),
                value: "flex".into(),
                priority: String::new(),
                is_used: true,
            },
            CssPropEntry {
                name: "padding".into(),
                value: "   ".into(),
                priority: String::new(),
                is_used: true,
            },
        ];
        assert_eq!(
            serialize_inline_style(&props).as_deref(),
            Some("color: red; margin: 0 !important; display: flex")
        );
    }

    #[test]
    fn parse_and_upsert_inline_css_property() {
        let mut props = vec![CssPropEntry {
            name: "color".into(),
            value: "red".into(),
            priority: String::new(),
            is_used: true,
        }];

        upsert_inline_prop(&mut props, "color", "blue !important", "");
        assert_eq!(props.len(), 1);
        assert_eq!(props[0].value, "blue");
        assert_eq!(props[0].priority, "important");

        upsert_inline_prop(&mut props, "padding", "8px 12px", "");
        assert_eq!(
            serialize_inline_style(&props).as_deref(),
            Some("color: blue !important; padding: 8px 12px")
        );

        upsert_inline_prop(&mut props, "color", "", "important");
        upsert_inline_prop(&mut props, "padding", " ", "");
        assert!(props.is_empty());
        assert_eq!(serialize_inline_style(&props), None);
    }
}
