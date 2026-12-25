/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Find-in-page. The embedder asks for a query and a 1-based match index. This walks the
//! visible text of the document, selects that match, and optionally paints every match.

use std::collections::HashMap;

use app_units::Au;
use euclid::{Point2D, Rect, Size2D, Vector2D};
use html5ever::local_name;
use js::context::{JSContext, NoGC};
use layout_api::{ScrollContainerQueryFlags, TrustedNodeAddress};
use style::properties::PropertyId;
use style_traits::CSSPixel;

use crate::dom::bindings::codegen::Bindings::CharacterDataBinding::CharacterDataMethods;
use crate::dom::bindings::codegen::Bindings::DocumentBinding::DocumentMethods;
use crate::dom::bindings::codegen::Bindings::ElementBinding::ScrollLogicalPosition;
use crate::dom::bindings::codegen::Bindings::NodeBinding::{NodeConstants, NodeMethods};
use crate::dom::bindings::codegen::Bindings::RangeBinding::RangeMethods;
use crate::dom::bindings::codegen::Bindings::SelectionBinding::SelectionMethods;
use crate::dom::bindings::codegen::Bindings::WindowBinding::ScrollBehavior;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::DomRoot;
use crate::dom::bindings::str::DOMString;
use crate::dom::characterdata::CharacterData;
use crate::dom::document::Document;
use crate::dom::element::Element;
use crate::dom::iterators::ShadowIncluding;
use crate::dom::node::{Node, NodeTraits};
use crate::dom::range::Range;
use crate::dom::selection::Selection;
use crate::dom::text::Text;
use crate::dom::window::Window;
use crate::dom::window::scrolling_box::ScrollAxisState;

#[derive(Clone, Copy)]
struct StyleFlags {
    display_none: bool,
    /// A block box, including the document body. `display: inline` and `display: contents`
    /// are not block boxes, so text can run across them.
    is_block: bool,
    visibility_hidden: bool,
    opacity_zero: bool,
    content_hidden: bool,
}

struct Folded {
    lower: String,
    /// UTF-16 index in `lower` maps back to a UTF-16 index in the original text.
    /// One past the end is stored so a match can end on the last unit.
    map: Vec<u32>,
}

struct Segment {
    node: DomRoot<Text>,
    start: u32,
    length: u32,
    map: Vec<u32>,
}

struct Hit {
    start_node: DomRoot<Text>,
    start_offset: u32,
    end_node: DomRoot<Text>,
    end_offset: u32,
}

impl Document {
    /// The WebIDL method has no JS context argument. `temp_cx` borrows the runtime of this
    /// script thread for the reflow, the selection, and the ranges created below.
    #[allow(unsafe_code)]
    pub(crate) fn find_in_page(
        &self,
        query: &str,
        index: u32,
        highlight_all: bool,
        generation: u64,
    ) -> DOMString {
        // SAFETY: find-in-page runs on the script thread, which owns this runtime. The context
        // is only used for the duration of this call.
        let mut cx = unsafe { script_bindings::script_runtime::temp_cx() };
        let cx = &mut cx;
        if self.find_generation() > generation {
            return DOMString::from_static("0/0");
        }
        self.set_find_generation(generation);

        let Some(body) = self.GetBody() else {
            self.finish_find(cx, generation, None, Vec::new(), true);
            return DOMString::from_static("0/0");
        };
        if query.is_empty() {
            self.finish_find(cx, generation, None, Vec::new(), true);
            return DOMString::from_static("0/0");
        }

        let body_node = body.upcast::<Node>();
        let mut styles = HashMap::new();
        let text_nodes = visible_text(cx, body_node, &mut styles);
        // SAFETY: the guard only tells the binding this walk does not enter the JS heap.
        let no_gc = unsafe { NoGC::new() };
        let runs = text_runs(cx, body_node, &text_nodes, &mut styles, &no_gc);

        let needle = fold(query).lower;
        let mut hits = Vec::new();
        let mut chosen: Option<Hit> = None;
        let mut chosen_index = 0u32;
        for parts in runs {
            let mut segs = Vec::new();
            let mut combined = String::new();
            let mut combined_utf16 = 0u32;
            for text in parts {
                let data = text.upcast::<CharacterData>().data().clone();
                if data.is_empty() {
                    continue;
                }
                let folded = fold(&data);
                let length = utf16_len(&folded.lower);
                segs.push(Segment {
                    node: text,
                    start: combined_utf16,
                    length,
                    map: folded.map,
                });
                combined.push_str(&folded.lower);
                combined_utf16 += length;
            }
            let mut from = 0usize;
            let mut from_utf16 = 0u32;
            while from < combined.len() {
                let Some(at) = combined[from..].find(&needle) else {
                    break;
                };
                let at = from + at;
                from_utf16 += utf16_len(&combined[from..at]);
                let utf16_at = from_utf16;
                let utf16_end = utf16_at + utf16_len(&needle);
                from = at + needle.len();
                from_utf16 = utf16_end;
                let Some(start) = locate(&segs, combined_utf16, utf16_at, false) else {
                    continue;
                };
                let Some(end) = locate(&segs, combined_utf16, utf16_end, true) else {
                    continue;
                };
                let Some(hit) = hit_from_bounds(start, end) else {
                    continue;
                };
                let total = hits.len() as u32 + 1;
                let keep = if index < 1 {
                    total == 1
                } else {
                    total <= index
                };
                hits.push(Hit {
                    start_node: hit.start_node.clone(),
                    start_offset: hit.start_offset,
                    end_node: hit.end_node.clone(),
                    end_offset: hit.end_offset,
                });
                if keep {
                    chosen = Some(hit);
                    chosen_index = total;
                }
            }
        }

        let ranges = if highlight_all {
            hits.iter()
                .map(|hit| {
                    Range::new(
                        cx,
                        self,
                        hit.start_node.upcast(),
                        hit.start_offset,
                        hit.end_node.upcast(),
                        hit.end_offset,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        self.finish_find(cx, generation, chosen.as_ref(), ranges, hits.is_empty());
        DOMString::from(format!("{chosen_index}/{}", hits.len()))
    }

    #[allow(unsafe_code)]
    fn finish_find(
        &self,
        cx: &mut JSContext,
        generation: u64,
        chosen: Option<&Hit>,
        ranges: Vec<DomRoot<Range>>,
        clear_selection: bool,
    ) {
        if self.find_generation() != generation {
            return;
        }
        // SAFETY: the guard only marks the selection update. The ranges are already rooted.
        let no_gc = unsafe { NoGC::new() };
        if let Some(selection) = self.GetSelection(cx) {
            if let Some(hit) = chosen {
                let range = Range::new(
                    cx,
                    self,
                    hit.start_node.upcast(),
                    hit.start_offset,
                    hit.end_node.upcast(),
                    hit.end_offset,
                );
                selection.RemoveAllRanges(&no_gc);
                selection.AddRange(&no_gc, &range);
                scroll_match(cx, self, &selection, &range, &no_gc);
            } else if clear_selection {
                selection.RemoveAllRanges(&no_gc);
            }
        }
        self.AetherSetFindHighlights(ranges);
    }
}

/// Scroll the match the way Firefox does. The end marker is the point that must land on
/// screen: the rectangle from the start of a long line to the match would only move the
/// view part of the way. That point is centered vertically when it is not fully visible,
/// and shifted horizontally only far enough to bring it inside, with a margin so it
/// does not sit on the window edge. A match already inside that margin stays where it is.
fn scroll_match(
    cx: &mut JSContext,
    document: &Document,
    selection: &Selection,
    range: &Range,
    no_gc: &NoGC,
) {
    let start_node = range.start_container();
    let end_node = range.end_container();
    let start_offset = range.start_offset();
    let end_offset = range.end_offset();
    if start_node.GetParentNode().is_none() {
        return;
    }

    // The caret in the text run, not a marker element. On a long unbreakable line the
    // marker wraps to the next line while the glyphs stay past the right edge.
    if let Some(rect) = document
        .window()
        .text_offset_rect(cx, &end_node, end_offset) &&
        let Some(anchor) = end_node.GetParentElement()
    {
        scroll_to_rect(cx, &anchor, rect);
        return;
    }

    // The end marker goes in first so the start offset still refers to the same text.
    let end_marker = place_marker(cx, document, &end_node, end_offset);
    let start_marker = place_marker(cx, document, &start_node, start_offset);
    if let Some(anchor) = end_marker.as_ref().or(start_marker.as_ref()) {
        scroll_markers(
            cx,
            anchor,
            end_marker.as_ref().or(start_marker.as_ref()),
            None,
        );
    } else if let Some(host) = start_node.downcast::<Element>() {
        center(cx, host);
    } else if let Some(host) = start_node.GetParentElement() {
        center(cx, &host);
    }
    remove_marker(cx, start_marker.as_deref());
    remove_marker(cx, end_marker.as_deref());
    let _ = range.SetStart(no_gc, &start_node, start_offset);
    let _ = range.SetEnd(no_gc, &end_node, end_offset);
    selection.RemoveAllRanges(no_gc);
    selection.AddRange(no_gc, range);
}

fn place_marker(
    cx: &mut JSContext,
    document: &Document,
    node: &Node,
    offset: u32,
) -> Option<DomRoot<Element>> {
    let parent = node.GetParentNode()?;
    let marker = document.create_element(cx, "span");
    let marker_node = marker.upcast::<Node>();
    let _ = marker_node.SetTextContent(cx, Some(DOMString::from_static("\u{200b}")));
    let text_len = node
        .downcast::<CharacterData>()
        .map(|data| data.Length())
        .unwrap_or(0);
    let inserted = if node.is::<Text>() && offset == 0 {
        parent.InsertBefore(cx, marker_node, Some(node)).is_ok()
    } else if node.is::<Text>() && offset >= text_len {
        parent
            .InsertBefore(cx, marker_node, node.GetNextSibling().as_deref())
            .is_ok()
    } else {
        Range::new(cx, document, node, offset, node, offset)
            .InsertNode(cx, marker_node)
            .is_ok()
    };
    inserted.then_some(marker)
}

fn remove_marker(cx: &mut JSContext, marker: Option<&Element>) {
    let Some(marker) = marker else {
        return;
    };
    let marker_node = marker.upcast::<Node>();
    if let Some(parent) = marker_node.GetParentNode() {
        let _ = parent.RemoveChild(cx, marker_node);
        parent.Normalize(cx);
    }
}

fn scroll_to_rect(cx: &mut JSContext, anchor: &Element, rect: Rect<Au, CSSPixel>) {
    let mut scrolling_box = anchor.scrolling_box(cx, ScrollContainerQueryFlags::empty());
    while let Some(current) = scrolling_box {
        scrolling_box = current.parent(cx);
        // `rect` is in document space. The scroll helper assumes viewport space and then
        // adds the current offset, so subtract the live scroll first. Otherwise a match
        // to the left of a view parked on the right looks like it is already on screen.
        let scroll = current.scroll_position(cx);
        let visible = rect.translate(Vector2D::new(
            Au::from_f32_px(-scroll.x),
            Au::from_f32_px(-scroll.y),
        ));
        let position = current.determine_find_scroll_position(cx, with_scroll_margin(visible));
        if position != current.scroll_position(cx) {
            current.scroll_to(cx, position, ScrollBehavior::Auto);
        }
    }
}

fn scroll_markers(
    cx: &mut JSContext,
    anchor: &Element,
    start: Option<&DomRoot<Element>>,
    end: Option<&DomRoot<Element>>,
) {
    let mut scrolling_box = anchor.scrolling_box(cx, ScrollContainerQueryFlags::empty());
    while let Some(current) = scrolling_box {
        scrolling_box = current.parent(cx);
        let Some(rect) = match_rect(cx, start, end) else {
            break;
        };
        let position = current.determine_find_scroll_position(cx, with_scroll_margin(rect));
        if position != current.scroll_position(cx) {
            current.scroll_to(cx, position, ScrollBehavior::Auto);
        }
    }
}

/// Space kept between a match and the scrollport edge. Without it, the nearest-edge
/// scroll parks the caret on the window border, and a match already fully visible
/// never moves even when it sits under that border.
const FIND_SCROLL_MARGIN_PX: f32 = 64.0;

fn with_scroll_margin(rect: Rect<Au, CSSPixel>) -> Rect<Au, CSSPixel> {
    let margin = Au::from_f32_px(FIND_SCROLL_MARGIN_PX);
    rect.inflate(margin, margin)
}

/// Rectangle covering the markers that were passed. Find passes only the end marker,
/// so a match on a long line scrolls to the match rather than to the line.
fn match_rect(
    cx: &mut JSContext,
    start: Option<&DomRoot<Element>>,
    end: Option<&DomRoot<Element>>,
) -> Option<Rect<Au, CSSPixel>> {
    let start = start.and_then(|marker| marker.upcast::<Node>().border_box(cx));
    let end = end.and_then(|marker| marker.upcast::<Node>().border_box(cx));
    let rect = match (start, end) {
        (Some(start), Some(end)) => union_rect(start, end),
        (Some(rect), None) | (None, Some(rect)) => rect,
        (None, None) => return None,
    };
    Some(rect)
}

fn union_rect(a: Rect<Au, CSSPixel>, b: Rect<Au, CSSPixel>) -> Rect<Au, CSSPixel> {
    let min = Point2D::new(a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
    let max: Point2D<Au, CSSPixel> =
        Point2D::new(a.max().x.max(b.max().x), a.max().y.max(b.max().y));
    Rect::new(min, Size2D::new(max.x - min.x, max.y - min.y))
}

fn center(cx: &mut JSContext, element: &Element) {
    element.scroll_into_view_with_options(
        cx,
        ScrollBehavior::Auto,
        ScrollAxisState::new_always_scroll_position(ScrollLogicalPosition::Center),
        ScrollAxisState::new_always_scroll_position(ScrollLogicalPosition::Center),
        None,
        None,
    );
}

fn visible_text(
    cx: &mut JSContext,
    body: &Node,
    styles: &mut HashMap<*const Element, StyleFlags>,
) -> Vec<DomRoot<Text>> {
    let mut texts = Vec::new();
    for node in body.traverse_preorder(ShadowIncluding::No) {
        let Some(text) = node.downcast::<Text>() else {
            continue;
        };
        if text.upcast::<CharacterData>().data().is_empty() {
            continue;
        }
        let Some(parent) = node.GetParentElement() else {
            continue;
        };
        if on_screen(cx, &parent, styles) {
            texts.push(DomRoot::from_ref(text));
        }
    }
    texts
}

fn text_runs(
    cx: &mut JSContext,
    body: &Node,
    texts: &[DomRoot<Text>],
    styles: &mut HashMap<*const Element, StyleFlags>,
    no_gc: &NoGC,
) -> Vec<Vec<DomRoot<Text>>> {
    let mut runs = Vec::new();
    let mut current: Vec<DomRoot<Text>> = Vec::new();
    let mut owner: Option<DomRoot<Element>> = None;
    for text in texts {
        let parent = text.upcast::<Node>().GetParentElement();
        let next_owner = parent
            .as_ref()
            .map(|parent| block_owner(cx, parent, body, styles));
        let breaks = current.last().is_some_and(|previous| {
            owner.as_ref() != next_owner.as_ref() ||
                gap_breaks(cx, body, previous.upcast(), text.upcast(), styles, no_gc)
        });
        if breaks {
            runs.push(std::mem::take(&mut current));
        }
        owner = next_owner;
        current.push(text.clone());
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

fn gap_breaks(
    cx: &mut JSContext,
    body: &Node,
    from: &Node,
    to: &Node,
    styles: &mut HashMap<*const Element, StyleFlags>,
    no_gc: &NoGC,
) -> bool {
    // `following_nodes` yields the first node after `from`, not `from` itself.
    // The iterator is in document order, so the walk stops at `to` without comparing
    // positions. A `<wbr>` is only a wrap opportunity: `foo<wbr>bar` still reads as
    // `foobar`, so it does not split the search run.
    for next in from.following_nodes(body, ShadowIncluding::No) {
        if *next == *to {
            return false;
        }
        if to.CompareDocumentPosition(no_gc, &next) & NodeConstants::DOCUMENT_POSITION_FOLLOWING !=
            0
        {
            return false;
        }
        let Some(element) = next.downcast::<Element>() else {
            continue;
        };
        if hidden_by_style(cx, element, styles) {
            continue;
        }
        let name = element.local_name();
        if *name == local_name!("br") || flags(cx, element, styles).is_block {
            return true;
        }
    }
    false
}

fn block_owner(
    cx: &mut JSContext,
    element: &Element,
    body: &Node,
    styles: &mut HashMap<*const Element, StyleFlags>,
) -> DomRoot<Element> {
    let mut current = DomRoot::from_ref(element);
    loop {
        if current.upcast::<Node>() == body || flags(cx, &current, styles).is_block {
            return current;
        }
        let Some(parent) = current.upcast::<Node>().GetParentElement() else {
            return current;
        };
        current = parent;
    }
}

fn on_screen(
    cx: &mut JSContext,
    element: &Element,
    styles: &mut HashMap<*const Element, StyleFlags>,
) -> bool {
    let mut current = Some(DomRoot::from_ref(element));
    while let Some(node) = current {
        if skipped_element(&node) || hidden_by_style(cx, &node, styles) {
            return false;
        }
        current = node.upcast::<Node>().GetParentElement();
    }
    !flags(cx, element, styles).visibility_hidden
}

fn skipped_element(element: &Element) -> bool {
    matches!(
        *element.local_name(),
        local_name!("script") |
            local_name!("style") |
            local_name!("noscript") |
            local_name!("template") |
            local_name!("textarea")
    )
}

fn hidden_by_style(
    cx: &mut JSContext,
    element: &Element,
    styles: &mut HashMap<*const Element, StyleFlags>,
) -> bool {
    if element.has_attribute(&local_name!("hidden")) {
        return true;
    }
    let flags = flags(cx, element, styles);
    flags.display_none || flags.content_hidden || flags.opacity_zero
}

fn flags(
    cx: &mut JSContext,
    element: &Element,
    styles: &mut HashMap<*const Element, StyleFlags>,
) -> StyleFlags {
    let key = element as *const Element;
    if let Some(cached) = styles.get(&key) {
        return *cached;
    }
    let computed = style_flags(cx, element);
    styles.insert(key, computed);
    computed
}

fn style_flags(cx: &mut JSContext, element: &Element) -> StyleFlags {
    let node = element.upcast::<Node>();
    let window = node.owner_window();
    let addr = node.to_trusted_node_address();
    let display = resolved_property(cx, &window, addr, "display");
    let visibility = resolved_property(cx, &window, addr, "visibility");
    let opacity = resolved_property(cx, &window, addr, "opacity");
    let content = resolved_property(cx, &window, addr, "content-visibility");
    StyleFlags {
        display_none: display == "none",
        is_block: display != "inline" && display != "contents" && display != "ruby",
        visibility_hidden: visibility == "hidden" || visibility == "collapse",
        opacity_zero: opacity.parse::<f32>().unwrap_or(1.0) == 0.0,
        content_hidden: content == "hidden",
    }
}

fn resolved_property(
    cx: &mut JSContext,
    window: &Window,
    element: TrustedNodeAddress,
    name: &str,
) -> String {
    let Ok(id) = PropertyId::parse_enabled_for_all_content(name) else {
        return String::new();
    };
    window
        .resolved_style_query(cx, element, None, id)
        .str()
        .to_owned()
}

fn fold(text: &str) -> Folded {
    let mut lower = String::new();
    let mut map = Vec::new();
    let mut origin = 0u32;
    for ch in text.chars() {
        // Word-final sigma (ς) and capital sigma (Σ → σ) must compare equal.
        let folded: String = ch
            .to_lowercase()
            .map(|unit| if unit == 'ς' { 'σ' } else { unit })
            .collect();
        for unit in folded.encode_utf16() {
            let _ = unit;
            map.push(origin);
        }
        lower.push_str(&folded);
        origin += ch.len_utf16() as u32;
    }
    map.push(origin);
    Folded { lower, map }
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// Build a hit from located bounds. A case fold can expand one source character into
/// several folded units (`İ` → `i` + U+0307). A query that consumes only part of that
/// expansion maps both ends to the same source offset. Select the whole source
/// character so the match is counted and highlighted. Drop the hit if the source
/// range is still empty.
fn hit_from_bounds(start: (DomRoot<Text>, u32), end: (DomRoot<Text>, u32)) -> Option<Hit> {
    let mut hit = Hit {
        start_node: start.0,
        start_offset: start.1,
        end_node: end.0,
        end_offset: end.1,
    };
    if hit.start_node == hit.end_node && hit.start_offset == hit.end_offset {
        hit.end_offset = utf16_offset_after_char(&hit.start_node, hit.start_offset)?;
    }
    if hit.start_node == hit.end_node && hit.start_offset >= hit.end_offset {
        return None;
    }
    Some(hit)
}

fn utf16_offset_after_char(text: &Text, offset: u32) -> Option<u32> {
    let data = text.upcast::<CharacterData>().data();
    let mut utf16 = 0u32;
    for ch in data.chars() {
        let next = utf16 + ch.len_utf16() as u32;
        if utf16 == offset {
            return Some(next);
        }
        if utf16 > offset {
            return None;
        }
        utf16 = next;
    }
    None
}

/// `index` is a UTF-16 offset into the concatenated folded text.
fn locate(
    segs: &[Segment],
    combined_length: u32,
    index: u32,
    exclusive_end: bool,
) -> Option<(DomRoot<Text>, u32)> {
    if segs.is_empty() {
        return None;
    }
    if index >= combined_length {
        let last = segs.last()?;
        return Some((last.node.clone(), *last.map.last().unwrap_or(&0)));
    }
    let mut lo = 0isize;
    let mut hi = segs.len() as isize - 1;
    while lo <= hi {
        let mid = ((lo + hi) / 2) as usize;
        let seg = &segs[mid];
        if index < seg.start {
            hi = mid as isize - 1;
        } else if index >= seg.start + seg.length {
            lo = mid as isize + 1;
        } else if exclusive_end && index == seg.start && mid > 0 {
            // An exclusive end on a segment boundary belongs to the previous text
            // node. Starting the next node would pull in hidden nodes between them.
            let previous = &segs[mid - 1];
            return Some((previous.node.clone(), *previous.map.last().unwrap_or(&0)));
        } else {
            let offset = seg.map[(index - seg.start) as usize];
            return Some((seg.node.clone(), offset));
        }
    }
    None
}
