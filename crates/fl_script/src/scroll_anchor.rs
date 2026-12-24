//! CSS Scroll Anchoring 1 §2。只在非零滚动位置保留一代索引。
//! 路径只能定位同一份文档。插入、删除和槽位复用后用带代际的句柄关联相邻两帧。
use super::{ElementLayout, LayoutRect, ViewLayout, MATRIX_LAYER_MARKER};
use crate::dom::{NodeHandle, NodeId, ScriptDom};
use crate::scroll_view::{Context, Offset, Port};
use std::collections::HashMap;

#[derive(Debug, PartialEq, Eq)]
struct Node {
    handle: NodeHandle,
    parent: Option<usize>,
    replaced: bool,
    path: String,
    end: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    ranks: HashMap<NodeHandle, usize>,
}

impl Tree {
    pub(super) fn capture(dom: &ScriptDom) -> Option<Self> {
        if dom.scroll_offsets.is_empty() {
            return None;
        }
        let mut tree = Tree::default();
        let mut stack = vec![(dom.document_element()?, None, String::new())];
        while let Some((id, parent, path)) = stack.pop() {
            let rank = tree.nodes.len();
            let handle = dom.handle_of(id);
            tree.ranks.insert(handle, rank);
            let mut children = dom.element_children(id);
            children.retain(|&id| dom.attr(id, MATRIX_LAYER_MARKER).is_none());
            for (index, child) in children.into_iter().enumerate().rev() {
                let key = if path.is_empty() {
                    index.to_string()
                } else {
                    format!("{path}/{index}")
                };
                stack.push((child, Some(rank), key));
            }
            tree.nodes.push(Node {
                handle,
                parent,
                replaced: matches!(
                    dom.tag_name(id),
                    Some(
                        "img"
                            | "input"
                            | "iframe"
                            | "object"
                            | "embed"
                            | "canvas"
                            | "video"
                            | "audio"
                            | "svg"
                    )
                ),
                path,
                end: rank + 1,
            });
        }
        for i in (1..tree.nodes.len()).rev() {
            if let Some(parent) = tree.nodes[i].parent {
                tree.nodes[parent].end = tree.nodes[parent].end.max(tree.nodes[i].end);
            }
        }
        Some(tree)
    }
    fn rank(&self, handle: NodeHandle) -> Option<usize> {
        self.ranks.get(&handle).copied()
    }
}

#[derive(Clone, Copy)]
struct Frame<'a> {
    tree: &'a Tree,
    view: &'a ViewLayout,
    scroll: &'a Context,
}

impl<'a> Frame<'a> {
    fn new(tree: &'a Tree, view: &'a ViewLayout) -> Option<Self> {
        Some(Self {
            tree,
            view,
            scroll: view.scroll.as_ref()?,
        })
    }
    fn node(self, i: usize) -> &'a Node {
        &self.tree.nodes[i]
    }
    fn item(self, i: usize) -> Option<&'a ElementLayout> {
        self.view.snapshot.elements.get(&self.node(i).path)
    }
    fn style(self, i: usize, key: &str) -> Option<&'a str> {
        self.item(i)?.style.get(key).map(String::as_str)
    }
    fn properties(self, i: usize) -> Option<&'a str> {
        self.view
            .hits
            .as_ref()?
            .anchor_properties(&self.node(i).path)
    }
    fn coordinate(self, value: f64) -> f64 {
        self.view
            .hits
            .as_ref()
            .map_or(value, |h| h.anchor_coordinate(value))
    }
    fn abs(self, i: usize) -> bool {
        matches!(self.style(i, "position"), Some("absolute" | "fixed"))
    }
    fn port(self, owner: Option<NodeHandle>) -> Option<Area<'a>> {
        let (rank, port) = if let Some(owner) = owner {
            let rank = self.tree.rank(owner)?;
            (rank, self.scroll.elements.get(&self.node(rank).path)?.port?)
        } else {
            (0, self.scroll.viewport)
        };
        if !port.scrollable || self.style(rank, "overflow-anchor") == Some("none") {
            return None;
        }
        Some(Area {
            frame: self,
            port,
            rank,
            first: rank + usize::from(owner.is_some()),
        })
    }
}

struct Area<'a> {
    frame: Frame<'a>,
    port: Port,
    rank: usize,
    first: usize,
}

impl Area<'_> {
    fn end(&self) -> usize {
        self.frame.node(self.rank).end
    }
    fn path(&self) -> &str {
        &self.frame.node(self.rank).path
    }
    fn excluded(&self, i: usize) -> bool {
        let f = self.frame;
        f.style(i, "overflow-anchor") == Some("none")
            || f.style(i, "display") == Some("none")
            || f.style(i, "position") == Some("fixed")
            || (f.abs(i) && self.rect(i, false).is_none())
    }
    fn inline(&self, i: usize) -> bool {
        match self.frame.style(i, "display") {
            Some("contents") => true,
            Some("inline") => !self.frame.node(i).replaced,
            _ => false,
        }
    }
    fn rect(&self, i: usize, clip: bool) -> Option<LayoutRect> {
        let f = self.frame;
        let item = f.item(i).filter(|x| x.has_box)?;
        let mut b = item.border_box;
        // 可见溢出也属于锚定矩形。独立滚动口自身用外框，不将内部滚动混入外层。
        if item.layout_box.is_none() {
            if f.style(i, "overflow-x") == Some("visible") {
                let width = b.width.max(item.scroll_size[0]);
                if self.port.reverse[0] {
                    b.x -= width - b.width;
                }
                b.width = width;
            }
            if f.style(i, "overflow-y") == Some("visible") {
                let height = b.height.max(item.scroll_size[1]);
                if self.port.reverse[1] {
                    b.y -= height - b.height;
                }
                b.height = height;
            }
        }
        f.scroll.anchor_rect(&f.node(i).path, self.path(), b, clip)
    }
    fn edge(&self, i: usize) -> Option<f64> {
        let b = self.rect(i, false)?;
        let p = self.port;
        if p.vertical {
            let mut x = b.x - p.rect.x;
            if p.reverse[0] {
                x += b.width - p.rect.width;
            }
            Some(self.frame.coordinate(x + p.offset[0]))
        } else {
            Some(self.frame.coordinate(b.y - p.rect.y + p.offset[1]))
        }
    }
    fn visible(&self, i: usize, requested: Offset) -> Option<bool> {
        let mut b = self.rect(i, true)?;
        let p = self.port;
        b.x += p.offset[0] - requested[0];
        b.y += p.offset[1] - requested[1];
        let [t, r, d, l] = p.padding;
        let (left, top, right, bottom) = (
            p.rect.x + l,
            p.rect.y + t,
            p.rect.x + p.rect.width - r,
            p.rect.y + p.rect.height - d,
        );
        let (x2, y2) = (b.x + b.width, b.y + b.height);
        if x2.min(right) <= b.x.max(left) || y2.min(bottom) <= b.y.max(top) {
            return None;
        }
        Some(b.x >= left && b.y >= top && x2 <= right && y2 <= bottom)
    }
}

struct Change<'a> {
    old: Area<'a>,
    new: Area<'a>,
    requested: Offset,
}

type Candidate = (usize, usize);
const TRIGGERS: &[&str] = &[
    "position",
    "margin-left",
    "margin-right",
    "margin-top",
    "margin-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "padding-bottom",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
];

impl Change<'_> {
    fn target(&self, i: usize) -> Option<usize> {
        let j = self.new.frame.tree.rank(self.old.frame.node(i).handle)?;
        (self.new.first..self.new.end()).contains(&j).then_some(j)
    }
    fn absolute_change(&self) -> bool {
        (self.old.first..self.old.end()).any(|i| {
            self.target(i)
                .is_some_and(|j| self.old.frame.abs(i) != self.new.frame.abs(j))
        })
    }
    fn suppressed(&self, (mut i, mut j): Candidate) -> bool {
        let a = self.old.frame;
        let b = self.new.frame;
        loop {
            if TRIGGERS
                .iter()
                .any(|key| a.style(i, key) != b.style(j, key))
            {
                return true;
            }
            if a.properties(i) != b.properties(j) {
                return true;
            }
            if i == self.old.rank {
                return j != self.new.rank;
            }
            let (Some(parent), Some(next)) = (a.node(i).parent, b.node(j).parent) else {
                return true;
            };
            if a.node(parent).handle != b.node(next).handle {
                return true;
            }
            (i, j) = (parent, next);
        }
    }

    fn viable(&self, i: usize) -> Option<Candidate> {
        let j = self.target(i)?;
        if self.new.excluded(j)
            || self.new.inline(j)
            || self.new.frame.item(j).is_none_or(|v| !v.has_box)
        {
            return None;
        }
        Some((i, j))
    }

    fn focus(&self, handle: NodeHandle) -> Option<Candidate> {
        let f = self.old.frame;
        let mut i = f.tree.rank(handle)?;
        while self.old.inline(i) {
            i = f.node(i).parent?;
        }
        let pair = self.viable(i)?;
        self.old.visible(i, self.requested)?;
        for (area, rank) in [(&self.old, i), (&self.new, pair.1)] {
            let mut cur = rank;
            while cur >= area.first {
                if area.excluded(cur) {
                    return None;
                }
                let Some(parent) = area.frame.node(cur).parent else {
                    break;
                };
                cur = parent;
            }
        }
        Some(pair)
    }

    /// 先序扫描。完整可见立即选中，部分可见保留为备选，只在它的子树里继续查找。
    fn select(&self) -> Option<Candidate> {
        let mut i = self.old.first;
        let mut end = self.old.end();
        let mut fallback = None;
        while i < end {
            let stop = self.old.frame.node(i).end;
            if self.old.excluded(i) || self.target(i).is_some_and(|j| self.new.excluded(j)) {
                i = stop;
                continue;
            }
            if self.old.inline(i) || self.old.frame.item(i).is_none() {
                i += 1;
                continue;
            }
            let Some(full) = self.old.visible(i, self.requested) else {
                i = stop;
                continue;
            };
            if let Some(pair) = self.viable(i) {
                if full {
                    return Some(pair);
                }
                fallback = Some(pair);
                end = stop;
            }
            i += 1;
        }
        fallback
    }

    fn offset(
        &self,
        focus: Option<NodeHandle>,
        inner: &HashMap<NodeHandle, Offset>,
    ) -> Option<Offset> {
        let port = self.new.port;
        let axis = usize::from(!port.vertical);
        let mut to = self.requested;
        if to[axis] == 0. || self.old.port.vertical != port.vertical || self.absolute_change() {
            return None;
        }
        let pair = focus
            .and_then(|h| self.focus(h))
            .or_else(|| self.select())?;
        if self.suppressed(pair) {
            return None;
        }
        let mut delta = self.new.edge(pair.1)? - self.old.edge(pair.0)?;
        // 从内向外结算。子滚动口已经抵消的位移不重复计入外层。
        let mut cur = self.new.frame.node(pair.1).parent;
        while let Some(i) = cur.filter(|&i| i > self.new.rank) {
            let node = self.new.frame.node(i);
            if let Some(j) = self.old.frame.tree.rank(node.handle) {
                let old = self.old.frame.item(j)?.scroll_offset[axis];
                let new = self.new.frame.item(i)?.scroll_offset[axis];
                delta += self.new.frame.coordinate(new) - self.old.frame.coordinate(old);
            }
            if let Some(move_by) = inner.get(&node.handle) {
                delta -= move_by[axis];
            }
            cur = node.parent;
        }
        let [lo, hi] = port.range[axis];
        if lo > hi || !delta.is_finite() || delta.abs() < 1e-9 {
            return None;
        }
        to[axis] = (to[axis] + delta).clamp(lo, hi);
        (to != self.requested).then_some(to)
    }
}

#[derive(Debug)]
pub(super) struct Adjustment {
    pub id: NodeId,
    pub from: Offset,
    pub to: Offset,
}

impl Adjustment {
    pub fn apply(&self, dom: &mut ScriptDom, forward: bool) {
        let value = if forward { self.to } else { self.from };
        if self.id == dom.document {
            dom.set_viewport_scroll(value);
        } else {
            dom.set_scroll_offset(self.id, value);
        }
    }
}

/// 视口或元素的范围缩短时，引擎已按新边界绘制。把同一个已用值写回 DOM，
/// 防止稍后范围增大时复活旧位置。此步骤独立于 overflow-anchor。
pub(super) fn clamped(tree: &Tree, view: &ViewLayout, dom: &ScriptDom) -> Vec<Adjustment> {
    let Some(frame) = Frame::new(tree, view) else {
        return Vec::new();
    };
    dom.scroll_offsets
        .iter()
        .filter_map(|(&id, &from)| {
            let range = if id == dom.document {
                view.snapshot.viewport_scroll_range
            } else {
                frame.item(tree.rank(dom.handle_of(id))?)?.scroll_range
            };
            let mut to = from;
            for (v, [lo, hi]) in to.iter_mut().zip(range) {
                if lo <= hi {
                    *v = v.clamp(lo, hi);
                }
            }
            (from != to).then_some(Adjustment { id, from, to })
        })
        .collect()
}

pub(super) fn plan(
    old: (&Tree, &ViewLayout),
    new: (&Tree, &ViewLayout),
    dom: &ScriptDom,
    focus: Option<NodeHandle>,
) -> Vec<Adjustment> {
    let (Some(a), Some(b)) = (Frame::new(old.0, old.1), Frame::new(new.0, new.1)) else {
        return Vec::new();
    };
    let mut changes = dom
        .scroll_offsets
        .iter()
        .filter_map(|(&id, &requested)| {
            let owner = (id != dom.document).then(|| dom.handle_of(id));
            Some((
                id,
                Change {
                    old: a.port(owner)?,
                    new: b.port(owner)?,
                    requested,
                },
            ))
        })
        .collect::<Vec<_>>();
    changes.sort_by_key(|(_, change)| std::cmp::Reverse(change.new.rank));
    let mut inner = HashMap::new();
    let mut adjustments = Vec::new();
    for (id, change) in changes {
        if let Some(to) = change.offset(focus, &inner) {
            let from = change.requested;
            inner.insert(dom.handle_of(id), [to[0] - from[0], to[1] - from[1]]);
            adjustments.push(Adjustment { id, from, to });
        }
    }
    adjustments
}
