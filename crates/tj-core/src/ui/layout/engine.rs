//! The flexbox engine (Taffy). See the parent module for the rules.

use super::{Frame, Measure};
use crate::ui::tree::{Node, Tree};
use serde_json::{Map, Value as Json};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use taffy::prelude::*;
use taffy::{compute_leaf_layout, AlignContent, AlignItems, Direction, LayoutInput, LayoutOutput, Overflow, Point as TPoint};

struct Leaf {
    id: u32,
    /// Fingerprint of the props, so cached measurements are dropped when a widget changes.
    props: u64,
}

#[derive(Default)]
pub struct Layout {
    previous: HashMap<u32, Frame>,
    cache: HashMap<(u32, u64, i32), (f32, f32)>,
}

/// A widget the host measures: every catalog component that holds no child nodes (apart
/// from `Spacer`, which only fills space), plus `<Scene>`, whose children live in 3D space
/// rather than 2D flexbox layout.
fn is_leaf(kind: &str) -> bool {
    kind == "Scene" || crate::ui::catalog::kind(kind).is_some_and(|k| k.content != crate::ui::catalog::Content::Nodes && k.name != "Spacer")
}

/// Custom native components (`<Native name="MapView" />`) are measured when they have no
/// children, and act as flexbox containers when they hold children.
fn is_measured(n: &Node) -> bool {
    if crate::ui::catalog::kind(&n.kind).is_some() {
        is_leaf(&n.kind)
    } else {
        n.children.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollAxis {
    None,
    Vertical,
    Horizontal,
}

fn scroll_axis(n: &Node) -> ScrollAxis {
    match &*n.kind {
        "Scroll" => ScrollAxis::Vertical,
        "List" => {
            if n.props.get("horizontal").and_then(Json::as_bool).unwrap_or(false) {
                ScrollAxis::Horizontal
            } else {
                ScrollAxis::Vertical
            }
        }
        _ => ScrollAxis::None,
    }
}

fn num(props: &Map<String, Json>, key: &str) -> Option<f32> {
    props.get(key).and_then(Json::as_f64).map(|v| v as f32)
}

/// A number is points/dp; `"50%"` is a percentage; anything else is automatic.
fn dimension(props: &Map<String, Json>, key: &str) -> Dimension {
    match props.get(key) {
        Some(Json::Number(n)) => Dimension::length(n.as_f64().unwrap_or(0.0) as f32),
        Some(Json::String(s)) => s.strip_suffix('%').and_then(|p| p.trim().parse::<f32>().ok()).map_or(Dimension::auto(), |p| Dimension::percent(p / 100.0)),
        _ => Dimension::auto(),
    }
}

fn length_auto(props: &Map<String, Json>, key: &str) -> LengthPercentageAuto {
    match props.get(key) {
        Some(Json::Number(n)) => LengthPercentageAuto::length(n.as_f64().unwrap_or(0.0) as f32),
        Some(Json::String(s)) => s.strip_suffix('%').and_then(|p| p.trim().parse::<f32>().ok()).map_or(LengthPercentageAuto::auto(), |p| LengthPercentageAuto::percent(p / 100.0)),
        _ => LengthPercentageAuto::auto(),
    }
}

fn style(n: &Node, direction: Direction, in_scroll_parent: bool) -> Style {
    let p = &n.props;
    let kind = &*n.kind;
    let axis = scroll_axis(n);
    let mut s = Style {
        direction,
        size: Size { width: dimension(p, "width"), height: dimension(p, "height") },
        min_size: Size { width: length_auto(p, "minWidth"), height: LengthPercentageAuto::auto() },
        max_size: Size { width: length_auto(p, "maxWidth"), height: LengthPercentageAuto::auto() },
        ..Style::default()
    };
    s.flex_direction = if kind == "Row" || axis == ScrollAxis::Horizontal { FlexDirection::Row } else { FlexDirection::Column };
    if kind == "Row" && p.get("wrap").and_then(Json::as_bool).unwrap_or(false) {
        s.flex_wrap = FlexWrap::Wrap;
    }
    s.align_items = match p.get("align").and_then(Json::as_str) {
        Some("start") => AlignItems::FLEX_START,
        Some("center") => AlignItems::CENTER,
        Some("end") => AlignItems::FLEX_END,
        Some("stretch") => AlignItems::STRETCH,
        _ if kind == "Row" => AlignItems::CENTER,
        _ => AlignItems::STRETCH,
    };
    s.justify_content = match p.get("justify").and_then(Json::as_str) {
        Some("center") => AlignContent::CENTER,
        Some("end") => AlignContent::FLEX_END,
        Some("between") => AlignContent::SPACE_BETWEEN,
        Some("around") => AlignContent::SPACE_AROUND,
        _ => AlignContent::FLEX_START,
    };
    if let Some(g) = num(p, "gap") {
        s.gap = Size { width: LengthPercentage::length(g), height: LengthPercentage::length(g) };
    }
    if let Some(m) = num(p, "margin") {
        let m = LengthPercentageAuto::length(m);
        s.margin = Rect { left: m, right: m, top: m, bottom: m };
    }
    // Leaves draw their own padding natively (it is part of their measured size).
    if !is_measured(n) {
        let base = num(p, "padding").unwrap_or(0.0);
        let px = num(p, "paddingX").unwrap_or(base);
        let py = num(p, "paddingY").unwrap_or(base);
        if px != 0.0 || py != 0.0 {
            s.padding = Rect {
                left: LengthPercentage::length(px),
                right: LengthPercentage::length(px),
                top: LengthPercentage::length(py),
                bottom: LengthPercentage::length(py),
            };
        }
    }
    if let Some(g) = num(p, "grow") {
        s.flex_grow = g;
    }
    if in_scroll_parent {
        s.flex_shrink = 0.0;
    } else if !is_measured(n) && (s.flex_grow > 0.0 || s.size.height != Dimension::auto()) {
        s.min_size.height = LengthPercentageAuto::length(0.0);
    }
    if kind == "Spacer" {
        s.flex_grow = s.flex_grow.max(1.0);
        s.flex_basis = Dimension::length(0.0);
    }
    match axis {
        ScrollAxis::Vertical => {
            s.overflow = TPoint { x: Overflow::Visible, y: Overflow::Scroll };
            s.scrollbar_width = 0.0;
        }
        ScrollAxis::Horizontal => {
            s.overflow = TPoint { x: Overflow::Scroll, y: Overflow::Visible };
            s.scrollbar_width = 0.0;
        }
        ScrollAxis::None => {}
    }
    s
}

fn fingerprint(props: &Map<String, Json>) -> u64 {
    let mut h = DefaultHasher::new();
    serde_json::to_string(props).unwrap_or_default().hash(&mut h);
    h.finish()
}

impl Layout {
    /// Drops cached leaf measurements (e.g. when the active locale changes and host-formatted
    /// `<Format>` / `<Time>` widgets change width without changing props).
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Lays the tree out in a `width` x `height` viewport and returns the frames that changed.
    /// Right-to-left locales (`rtl`) mirror it: rows run from the right, start and end swap.
    pub fn compute(&mut self, tree: &Tree, width: f32, height: f32, rtl: bool, measure: &mut dyn Measure) -> Vec<Frame> {
        let direction = if rtl { Direction::Rtl } else { Direction::Ltr };
        let mut t: TaffyTree<Leaf> = TaffyTree::new();
        let mut ids: Vec<(NodeId, u32, ScrollAxis)> = Vec::new();
        let mut overlays: Vec<&Node> = Vec::new();
        let roots: Vec<NodeId> = tree
            .roots()
            .iter()
            .filter_map(|n| build(&mut t, n, &mut ids, &mut overlays, direction, false))
            .collect();
        // A full-screen column matching the viewport (`100dvh` on the web).
        let root_style = Style {
            direction,
            flex_direction: FlexDirection::Column,
            size: Size { width: Dimension::length(width), height: Dimension::length(height) },
            ..Style::default()
        };
        let Ok(root) = t.new_with_children(root_style, &roots) else { return Vec::new() };
        let mut layout_roots = vec![root];

        let mut oi = 0;
        while oi < overlays.len() {
            let ov = overlays[oi];
            oi += 1;
            let ov_children: Vec<NodeId> = ov
                .children
                .iter()
                .filter_map(|c| build(&mut t, c, &mut ids, &mut overlays, direction, false))
                .collect();
            let mut s = style(ov, direction, false);
            s.flex_direction = FlexDirection::Column;
            s.margin = Rect::zero();
            s.min_size = Size::auto();
            s.max_size = Size::auto();
            s.size = Size { width: Dimension::length(width), height: Dimension::length(height) };
            let ov_node = t.new_with_children(s, &ov_children).expect("taffy accepts overlay");
            ids.push((ov_node, ov.id, ScrollAxis::None));
            layout_roots.push(ov_node);
        }

        let cache = &mut self.cache;
        let avail = Size { width: AvailableSpace::Definite(width), height: AvailableSpace::Definite(height) };
        for lr in layout_roots {
            let result = t.compute_layout_with_measure(lr, avail, |input: LayoutInput, _, leaf: Option<&mut Leaf>, style| -> LayoutOutput {
                compute_leaf_layout(input, style, |_, _| 0.0, |known, available| {
                    let Some(leaf) = leaf.as_deref() else { return Size { width: known.width.unwrap_or(0.0), height: known.height.unwrap_or(0.0) } };
                    if let (Some(w), Some(h)) = (known.width, known.height) {
                        return Size { width: w, height: h };
                    }
                    let max_width = known.width.or(match available.width {
                        AvailableSpace::Definite(w) => Some(w),
                        AvailableSpace::MinContent => Some(0.0),
                        AvailableSpace::MaxContent => None,
                    });
                    let key = (leaf.id, leaf.props, max_width.map_or(-1, |w| w.round() as i32));
                    let (w, h) = *cache.entry(key).or_insert_with(|| measure.measure(leaf.id, max_width));
                    Size { width: known.width.unwrap_or(w), height: known.height.unwrap_or(h) }
                })
            });
            if result.is_err() {
                return Vec::new();
            }
        }

        let mut now = HashMap::with_capacity(ids.len());
        let mut changed = Vec::new();
        // In RTL, Taffy lays out overflowing horizontal List children leftward into negative x.
        // Native scroll views (Android HorizontalScrollView / iOS UIScrollView) only scroll 0..content,
        // so shift RTL horizontal List children rightward into 0..content and report the full span.
        // `build()` pushes parents after children, so iterating in reverse visits parents first.
        let mut shifts: Vec<(NodeId, f32)> = Vec::new();
        for &(node, id, axis) in ids.iter().rev() {
            let Ok(l) = t.layout(node) else { continue };
            let content = match axis {
                ScrollAxis::Vertical => {
                    let children = t.children(node).unwrap_or_default();
                    let bottom = children.iter().filter_map(|c| t.layout(*c).ok()).map(|c| c.location.y + c.size.height + c.margin.bottom).fold(0.0, f32::max);
                    Some(bottom + l.padding.bottom)
                }
                ScrollAxis::Horizontal => {
                    let children = t.children(node).unwrap_or_default();
                    let mut min_left = f32::INFINITY;
                    let mut max_right = f32::NEG_INFINITY;
                    for &c in &children {
                        if let Ok(cl) = t.layout(c) {
                            min_left = min_left.min(cl.location.x - cl.margin.left);
                            max_right = max_right.max(cl.location.x + cl.size.width + cl.margin.right);
                        }
                    }
                    if !min_left.is_finite() {
                        Some(l.padding.left + l.padding.right)
                    } else if rtl && min_left < l.padding.left {
                        let shift = l.padding.left - min_left;
                        for c in children {
                            shifts.push((c, shift));
                        }
                        Some(max_right + shift + l.padding.right)
                    } else {
                        Some(max_right.max(0.0) + l.padding.right)
                    }
                }
                ScrollAxis::None => None,
            };
            let shift = shifts.iter().find(|(n, _)| *n == node).map_or(0.0, |(_, s)| *s);
            let f = Frame { id, x: l.location.x + shift, y: l.location.y, w: l.size.width, h: l.size.height, content };
            if self.previous.get(&id) != Some(&f) {
                changed.push(f.clone());
            }
            now.insert(id, f);
        }
        self.previous = now;
        // Drop measurements of widgets that are gone.
        self.cache.retain(|(id, _, _), _| self.previous.contains_key(id));
        changed
    }
}

fn build<'a>(
    t: &mut TaffyTree<Leaf>,
    n: &'a Node,
    ids: &mut Vec<(NodeId, u32, ScrollAxis)>,
    overlays: &mut Vec<&'a Node>,
    direction: Direction,
    in_scroll_parent: bool,
) -> Option<NodeId> {
    if &*n.kind == "Overlay" {
        overlays.push(n);
        return None;
    }
    let axis = scroll_axis(n);
    let s = style(n, direction, in_scroll_parent);
    let node = if is_measured(n) {
        t.new_leaf_with_context(s, Leaf { id: n.id, props: fingerprint(&n.props) })
    } else {
        let child_in_scroll = axis != ScrollAxis::None;
        let children: Vec<NodeId> = n
            .children
            .iter()
            .filter_map(|c| build(t, c, ids, overlays, direction, child_in_scroll))
            .collect();
        t.new_with_children(s, &children)
    }
    .expect("taffy accepts new nodes");
    ids.push((node, n.id, axis));
    Some(node)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tree::VNode;
    use serde_json::json;
    use std::rc::Rc;

    /// Every character is 8 wide and a line is 20 tall; text wraps at word boundaries.
    struct Fake(HashMap<u32, String>);

    impl Measure for Fake {
        fn measure(&mut self, node: u32, max_width: Option<f32>) -> (f32, f32) {
            let text = self.0.get(&node).cloned().unwrap_or_default();
            let full = text.chars().count() as f32 * 8.0;
            match max_width {
                Some(max) if full > max => {
                    let longest = text.split(' ').map(|w| w.chars().count()).max().unwrap_or(0) as f32 * 8.0;
                    let lines = (full / max.max(longest)).ceil();
                    (max.max(longest).min(full), lines * 20.0)
                }
                _ => (full, 20.0),
            }
        }
    }

    fn v(kind: &str, props: Json, children: Vec<VNode>) -> VNode {
        VNode { kind: Rc::from(kind), key: None, props: props.as_object().cloned().unwrap_or_default(), handlers: Vec::new(), children }
    }

    fn text(t: &str, props: Json) -> VNode {
        let mut p = props.as_object().cloned().unwrap_or_default();
        p.insert("text".into(), json!(t));
        v("Text", Json::Object(p), Vec::new())
    }

    /// Renders, lays out at 300x600 and returns frames by the order nodes were created.
    fn lay(render: Vec<VNode>) -> Vec<Frame> {
        let mut tree = Tree::default();
        tree.update(render);
        let mut texts = HashMap::new();
        fn collect(nodes: &[Node], out: &mut HashMap<u32, String>) {
            for n in nodes {
                if let Some(t) = n.props.get("text").and_then(Json::as_str) {
                    out.insert(n.id, t.to_string());
                }
                collect(&n.children, out);
            }
        }
        collect(tree.roots(), &mut texts);
        let mut frames = Layout::default().compute(&tree, 300.0, 600.0, false, &mut Fake(texts));
        frames.sort_by_key(|f| f.id);
        frames
    }

    fn rect(f: &Frame) -> [f32; 4] {
        [f.x, f.y, f.w, f.h]
    }

    #[test]
    fn columns_stack_and_stretch_with_padding_and_gap() {
        let f = lay(vec![v("Column", json!({ "padding": 10, "gap": 5 }), vec![text("one", json!({})), text("two", json!({}))])]);
        assert_eq!(rect(&f[0]), [0.0, 0.0, 300.0, 65.0], "full width, as tall as its content (like the web)");
        assert_eq!(rect(&f[1]), [10.0, 10.0, 280.0, 20.0]);
        assert_eq!(rect(&f[2]), [10.0, 35.0, 280.0, 20.0]);
    }

    #[test]
    fn every_catalog_widget_without_children_is_measured() {
        // The host knows what a <Time> shows; the layout must ask it (found in Milestone 1:
        // a time in a row came out zero wide on Android).
        let mut time = v("Time", json!({ "value": 0 }), Vec::new());
        time.props.insert("text".into(), json!("Dec 1, 2026"));
        let f = lay(vec![v("Row", json!({}), vec![time, text("Dentist", json!({}))])]);
        assert_eq!(f[1].w, 88.0, "measured like text");
        assert_eq!(f[2].x, 88.0);
        for k in crate::ui::catalog::KINDS {
            let want = k.name == "Scene" || (k.content != crate::ui::catalog::Content::Nodes && k.name != "Spacer");
            assert_eq!(is_leaf(k.name), want, "{}", k.name);
        }
    }

    #[test]
    fn grow_takes_the_free_space_in_a_row() {
        // name | message (grow) | time — the time ends at the right edge.
        let f = lay(vec![v("Column", json!({}), vec![v("Row", json!({ "gap": 10 }), vec![
            text("ana", json!({})),
            text("hello", json!({ "grow": 1 })),
            text("21:13", json!({})),
        ])])]);
        let (name, message, time) = (&f[2], &f[3], &f[4]);
        assert_eq!((name.x, name.w), (0.0, 24.0));
        assert_eq!(message.x, 34.0);
        assert_eq!(time.x + time.w, 300.0, "the last item reaches the right edge");
        assert_eq!(message.w, 300.0 - 24.0 - 40.0 - 20.0);
    }

    #[test]
    fn long_text_wraps_inside_a_row_instead_of_overflowing() {
        let long = "a long message that needs to wrap onto several lines of text";
        let f = lay(vec![v("Column", json!({}), vec![v("Row", json!({}), vec![text(long, json!({ "grow": 1 })), text("now", json!({}))])])]);
        let (message, time) = (&f[2], &f[3]);
        assert!(message.h > 20.0, "wrapped: {message:?}");
        assert_eq!(time.x + time.w, 300.0);
    }

    #[test]
    fn justify_between_spacer_and_sizes() {
        let f = lay(vec![v("Column", json!({}), vec![
            v("Row", json!({ "justify": "between" }), vec![text("left", json!({})), text("right", json!({}))]),
            v("Row", json!({}), vec![text("a", json!({})), v("Spacer", json!({}), vec![]), text("b", json!({}))]),
            v("Column", json!({ "width": "50%", "height": 40 }), vec![]),
        ])]);
        assert_eq!(f[3].x + f[3].w, 300.0, "between pushes the last item right");
        assert_eq!(f[7].x + f[7].w, 300.0, "a spacer pushes what follows to the end");
        assert_eq!([f[8].w, f[8].h], [150.0, 40.0]);
    }

    #[test]
    fn scroll_reports_its_content_height_and_only_changes_are_returned() {
        let items: Vec<VNode> = (0..10).map(|i| text(&format!("item {i}"), json!({}))).collect();
        let mut tree = Tree::default();
        tree.update(vec![v("Scroll", json!({ "height": 100 }), items)]);
        let mut layout = Layout::default();
        let mut fake = Fake(HashMap::new());
        let first = layout.compute(&tree, 300.0, 600.0, false, &mut fake);
        let scroll = first.iter().find(|f| f.content.is_some()).unwrap();
        assert_eq!((scroll.h, scroll.content), (100.0, Some(200.0)));
        assert!(layout.compute(&tree, 300.0, 600.0, false, &mut fake).is_empty(), "nothing moved");
        assert!(!layout.compute(&tree, 320.0, 600.0, false, &mut fake).is_empty(), "a resize moves things");
    }

    #[test]
    fn rtl_mirrors_rows() {
        let mut tree = Tree::default();
        tree.update(vec![v("Row", json!({ "gap": 10 }), vec![text("first", json!({})), text("second", json!({}))])]);
        let texts: HashMap<u32, String> = [(2, "first".to_string()), (3, "second".to_string())].into_iter().collect();
        let ltr = Layout::default().compute(&tree, 300.0, 600.0, false, &mut Fake(texts.clone()));
        let rtl = Layout::default().compute(&tree, 300.0, 600.0, true, &mut Fake(texts));
        let x = |frames: &[Frame], id: u32| frames.iter().find(|f| f.id == id).map(|f| (f.x, f.w)).unwrap();
        assert_eq!(x(&ltr, 2), (0.0, 40.0), "left to right: the first item starts at the left");
        let (fx, fw) = x(&rtl, 2);
        assert_eq!(fx + fw, 300.0, "right to left: the first item starts at the right");
        let (sx, sw) = x(&rtl, 3);
        assert_eq!(sx + sw + 10.0, fx, "the second item follows it leftwards");
    }

    #[test]
    fn list_theme_tabs_icon_and_custom_native_views_lay_out() {
        // Horizontal List computes horizontal content width; Theme acts as column container;
        // custom native leaf is measured via Measure, and native container lays out children.
        let mut map = v("MapView", json!({}), vec![]);
        map.props.insert("text".into(), json!("1234567890"));
        let hlist = v(
            "List",
            json!({ "horizontal": true, "width": 100, "gap": 10 }),
            vec![text("first", json!({})), text("second", json!({})), text("third", json!({}))],
        );
        let theme = v("Theme", json!({ "mode": "dark", "padding": 10 }), vec![map, hlist]);
        let f = lay(vec![theme]);
        let map_frame = &f[1];
        assert_eq!((map_frame.x, map_frame.y, map_frame.h), (10.0, 10.0, 20.0), "custom native leaf is measured");
        let list_frame = &f[2];
        assert_eq!(list_frame.w, 100.0);
        // 40 + 10 + 48 + 10 + 40 = 148
        assert_eq!(list_frame.content, Some(148.0), "horizontal list reports horizontal content width");

        // RTL overflowing horizontal List shifts children into 0..content so native scroll views never clip them.
        let mut rtl_tree = Tree::default();
        rtl_tree.update(vec![v(
            "List",
            json!({ "horizontal": true, "width": 100, "gap": 10 }),
            vec![text("first", json!({})), text("second", json!({})), text("third", json!({}))],
        )]);
        let rtl_texts: HashMap<u32, String> = [(2, "first".into()), (3, "second".into()), (4, "third".into())].into_iter().collect();
        let mut rtl_frames = Layout::default().compute(&rtl_tree, 300.0, 600.0, true, &mut Fake(rtl_texts));
        rtl_frames.sort_by_key(|fr| fr.id);
        assert_eq!(rtl_frames[0].content, Some(148.0), "RTL horizontal list reports full content width");
        for child in &rtl_frames[1..] {
            assert!(child.x >= 0.0 && child.x + child.w <= 148.0 + 0.01, "RTL child frame must be in 0..content: {child:?}");
        }
        assert!(rtl_frames[1].x > rtl_frames[2].x && rtl_frames[2].x > rtl_frames[3].x, "RTL order runs right-to-left: {rtl_frames:?}");
    }

    #[test]
    fn root_scroll_clamps_to_viewport_and_scrolls_content() {
        let items: Vec<VNode> = (0..30).map(|i| v("Column", json!({ "height": 40 }), vec![text(&format!("row {i}"), json!({}))])).collect();
        let mut tree = Tree::default();
        tree.update(vec![v("Scroll", json!({ "gap": 4 }), items)]);
        let mut frames = Layout::default().compute(&tree, 390.0, 844.0, false, &mut Fake(HashMap::new()));
        frames.sort_by_key(|f| f.id);
        let scroll = &frames[0];
        assert_eq!(scroll.h, 844.0, "root Scroll must clamp to viewport height");
        // 30 * 40 + 29 * 4 = 1316
        assert_eq!(scroll.content, Some(1316.0), "content height includes all rows and gaps");
        assert_eq!(frames[1].h, 40.0, "children inside Scroll must not shrink below their height");
        assert_eq!(frames[2].h, 20.0, "Text inside first row keeps its natural height");
        assert_eq!(frames[3].h, 40.0, "second row keeps its height too");
    }

    #[test]
    fn full_height_shell_pins_bottom_bar_with_growing_scroll() {
        let rows: Vec<VNode> = (0..30).map(|i| text(&format!("row {i}"), json!({}))).collect();
        let mut texts = HashMap::new();
        texts.insert(2, "Header".to_string());
        for i in 0..30 {
            texts.insert((4 + i) as u32, format!("row {i}"));
        }
        texts.insert(34, "Bottom bar".to_string());
        let mut tree = Tree::default();
        tree.update(vec![v("Column", json!({ "height": "100%" }), vec![
            text("Header", json!({})),
            v("Scroll", json!({ "grow": 1 }), rows),
            text("Bottom bar", json!({})),
        ])]);
        let mut frames = Layout::default().compute(&tree, 390.0, 844.0, false, &mut Fake(texts));
        frames.sort_by_key(|f| f.id);
        let root = &frames[0];
        let header = &frames[1];
        let scroll = &frames[2];
        let bottom = &frames[33];
        assert_eq!(root.h, 844.0);
        assert_eq!(header.h, 20.0);
        assert_eq!(bottom.h, 20.0);
        assert_eq!(bottom.y + bottom.h, 844.0, "bottom bar must sit at the bottom of the screen");
        assert_eq!(scroll.h, 804.0, "growing Scroll fills the remaining space between header and bottom bar");
        assert_eq!(scroll.content, Some(600.0), "Scroll still reports content height");

        // Also check when content overflows the Scroll (e.g. 50 rows = 1000px > 804px).
        let many_rows: Vec<VNode> = (0..50).map(|i| text(&format!("row {i}"), json!({}))).collect();
        let mut many_texts = HashMap::new();
        many_texts.insert(2, "Header".to_string());
        for i in 0..50 {
            many_texts.insert((4 + i) as u32, format!("row {i}"));
        }
        many_texts.insert(54, "Bottom bar".to_string());
        let mut tree2 = Tree::default();
        tree2.update(vec![v("Column", json!({ "height": "100%" }), vec![
            text("Header", json!({})),
            v("Scroll", json!({ "grow": 1 }), many_rows),
            text("Bottom bar", json!({})),
        ])]);
        let mut frames2 = Layout::default().compute(&tree2, 390.0, 844.0, false, &mut Fake(many_texts));
        frames2.sort_by_key(|f| f.id);
        let scroll2 = &frames2[2];
        let bottom2 = &frames2[53];
        assert_eq!(bottom2.y + bottom2.h, 844.0, "bottom bar stays pinned on screen when Scroll overflows");
        assert_eq!(scroll2.h, 804.0);
        assert_eq!(scroll2.content, Some(1000.0));
    }

    #[test]
    fn style_props_min_max_width_padding_axes_and_row_wrap() {
        let mut texts = HashMap::new();
        texts.insert(2, "ABCDEFGHIJ".into()); // 80x20
        texts.insert(3, "ABCDEFGHIJ".into()); // 80x20
        texts.insert(4, "ABCDEFGHIJ".into()); // 80x20
        texts.insert(5, "ABCDEFGHIJ".into()); // 80x20
        let mut tree = Tree::default();
        tree.update(vec![v("Row", json!({ "wrap": true, "padding": 10, "paddingX": 20, "gap": 10 }), vec![
            text("ABCDEFGHIJ", json!({})),
            text("ABCDEFGHIJ", json!({})),
            text("ABCDEFGHIJ", json!({})),
            text("ABCDEFGHIJ", json!({})),
        ])]);
        let mut frames = Layout::default().compute(&tree, 300.0, 600.0, false, &mut Fake(texts));
        frames.sort_by_key(|f| f.id);
        // Inner width = 300 - 2*20 = 260; 3 * 80 + 2 * 10 = 260 fits on row 1, 4th wraps onto row 2.
        assert_eq!(frames[1].x, 20.0);
        assert_eq!(frames[1].y, 10.0);
        assert_eq!(frames[4].y, 40.0); // 10 top pad + 20 line + 10 gap

        let mut texts2 = HashMap::new();
        texts2.insert(3, "ABCDEFGHIJKLMNO".into()); // 120 wide unwrapped
        let mut tree2 = Tree::default();
        tree2.update(vec![v("Column", json!({ "align": "start" }), vec![
            v("Column", json!({ "minWidth": 150, "maxWidth": 200, "paddingX": 12, "paddingY": 6 }), vec![
                text("ABCDEFGHIJKLMNO", json!({})),
            ]),
        ])]);
        let mut frames2 = Layout::default().compute(&tree2, 300.0, 600.0, false, &mut Fake(texts2));
        frames2.sort_by_key(|f| f.id);
        assert_eq!(frames2[1].w, 150.0);
        assert_eq!(frames2[1].h, 32.0); // 20 + 2*6

        // maxWidth clamps wide child text and triggers wrapping.
        let mut texts3 = HashMap::new();
        texts3.insert(2, "1234567890 1234567890".into()); // 168px wide; wraps at space inside 100px
        let mut tree3 = Tree::default();
        tree3.update(vec![v("Column", json!({ "maxWidth": 100 }), vec![
            text("1234567890 1234567890", json!({})),
        ])]);
        let mut frames3 = Layout::default().compute(&tree3, 300.0, 600.0, false, &mut Fake(texts3));
        frames3.sort_by_key(|f| f.id);
        assert!(frames3[0].w <= 100.0, "maxWidth=100 must clamp width: {:?}", frames3[0]);
        assert!(frames3[1].h >= 40.0, "clamped text must wrap onto >=2 lines: {:?}", frames3[1]);
    }

    #[test]
    fn overlay_takes_zero_parent_space_and_lays_out_independently() {
        let mut texts = HashMap::new();
        texts.insert(2, "Top".into());
        texts.insert(5, "Sheet".into());
        texts.insert(6, "Bottom".into());
        texts.insert(9, "Dialog".into());
        let mut tree = Tree::default();
        tree.update(vec![v("Column", json!({ "padding": 16 }), vec![
            text("Top", json!({})),
            v("Overlay", json!({ "justify": "end" }), vec![
                v("Column", json!({ "padding": 12 }), vec![text("Sheet", json!({}))]),
            ]),
            text("Bottom", json!({})),
            v("Overlay", json!({ "justify": "center", "align": "center" }), vec![
                v("Column", json!({ "width": 160, "height": 80 }), vec![text("Dialog", json!({}))]),
            ]),
        ])]);
        let mut frames = Layout::default().compute(&tree, 390.0, 844.0, false, &mut Fake(texts));
        frames.sort_by_key(|f| f.id);
        let top = frames.iter().find(|f| f.id == 2).unwrap();
        let ov_sheet = frames.iter().find(|f| f.id == 3).unwrap();
        let sheet = frames.iter().find(|f| f.id == 4).unwrap();
        let bottom = frames.iter().find(|f| f.id == 6).unwrap();
        let ov_dialog = frames.iter().find(|f| f.id == 7).unwrap();
        let dialog = frames.iter().find(|f| f.id == 8).unwrap();
        // Siblings Top and Bottom pack directly with 0 space for the Overlay between them.
        assert_eq!(top.y, 16.0);
        assert_eq!(bottom.y, top.y + top.h);
        // Bottom sheet overlay spans full viewport and aligns sheet at bottom.
        assert_eq!((ov_sheet.x, ov_sheet.y, ov_sheet.w, ov_sheet.h), (0.0, 0.0, 390.0, 844.0));
        assert_eq!(sheet.w, 390.0);
        assert_eq!(sheet.y + sheet.h, 844.0);
        // Second stacked overlay centers its dialog independently at viewport center.
        assert_eq!((ov_dialog.x, ov_dialog.y, ov_dialog.w, ov_dialog.h), (0.0, 0.0, 390.0, 844.0));
        assert_eq!((dialog.x, dialog.y, dialog.w, dialog.h), (115.0, 382.0, 160.0, 80.0));
    }

    #[test]
    fn nested_growing_wrapper_clamps_inner_scroll_on_short_viewport() {
        let mut texts = HashMap::new();
        for i in 0..30u32 {
            texts.insert(5 + i, format!("Row {i}"));
        }
        let rows: Vec<_> = (0..30).map(|i| text(&format!("Row {i}"), json!({}))).collect();
        let mut tree = Tree::default();
        tree.update(vec![v("Column", json!({ "width": "100%", "height": "100%" }), vec![
            v("Row", json!({ "grow": 1, "width": "100%" }), vec![
                v("Column", json!({ "width": 320, "height": "100%" }), vec![
                    v("Scroll", json!({ "grow": 1, "width": "100%" }), vec![
                        v("Column", json!({ "gap": 8 }), rows),
                    ]),
                ]),
            ]),
        ])]);
        let frames = Layout::default().compute(&tree, 960.0, 680.0, false, &mut Fake(texts));
        let shell = frames.iter().find(|f| f.id == 1).unwrap();
        let workspace = frames.iter().find(|f| f.id == 2).unwrap();
        let scroll = frames.iter().find(|f| f.id == 4).unwrap();
        assert_eq!(shell.h, 680.0);
        assert_eq!(workspace.h, 680.0);
        assert_eq!(scroll.h, 680.0);
        assert!(scroll.content.unwrap_or(0.0) > 680.0);
    }
}
