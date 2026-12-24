//! 从同一轮排版的可见字素生成阅读顺序。原始链接由宿主命中接口解析，不在语义层自动导航。
use fl_engine::dom::{DomTree, NodeId};
use fl_tree::{BoxNode, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Text,
    Heading(u8),
    Link,
    Image,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub role: Role,
    pub path: String,
    pub label: String,
    pub bounds: Rect,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Context<'a> {
    pub annotation: bool,
    hidden: bool,
    group: Option<(&'a str, Role)>,
}

impl<'a> Context<'a> {
    pub fn enter(
        self,
        dom: &DomTree,
        id: NodeId,
        node: &'a BoxNode,
        paragraph: bool,
        visible: bool,
        out: &mut crate::text::Model,
    ) -> Self {
        let annotation = self.annotation || node.tag == "rt";
        let hidden = self.hidden
            || annotation
            || node.tag == "rp"
            || dom
                .attr(id, "aria-hidden")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let mut next = Self {
            annotation,
            hidden,
            group: self.group,
        };
        if hidden {
            return next;
        }
        let role = match node.tag.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Role::Heading(node.tag.as_bytes()[1] - b'0'),
            "a" if dom.attr(id, "href").is_some() => Role::Link,
            "img" => Role::Image,
            _ if paragraph => Role::Text,
            _ => return next,
        };
        if !matches!(self.group, Some((_, Role::Link))) {
            next.group = Some((&node.path, role));
        }
        let label = dom
            .attr(id, "aria-label")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (role == Role::Image).then(|| dom.attr(id, "alt")).flatten());
        if let Some(value) = label {
            if visible && !value.trim().is_empty() {
                next.append(out, value, node.fragment_rects());
            }
            next.hidden = true;
        }
        next
    }

    pub fn append(self, model: &mut crate::text::Model, text: &str, rects: &[Rect]) {
        if self.hidden || text.is_empty() {
            return;
        }
        let (path, role) = self.group.unwrap_or(("", Role::Text));
        let entries = &mut model.semantics;
        let groups = std::sync::Arc::make_mut(&mut model.pieces.groups);
        let same = entries
            .last()
            .is_some_and(|e| e.role == role && e.path == path);
        // 换行与折行空格附到上一字素末尾，保留停顿和词界，不生成额外目标。
        let soft_space = rects.len() >= 2
            && text.chars().all(char::is_whitespace)
            && rects
                .iter()
                .all(|r| (r.width == 0. && r.height > 0.) || (r.height == 0. && r.width > 0.));
        if same && (soft_space || (rects.is_empty() && text == "\n")) {
            if let (Some(entry), Some(parts)) = (entries.last_mut(), groups.last_mut()) {
                let end = entry.label.len();
                entry.label.push_str(text);
                for p in parts.iter_mut().rev().take_while(|p| p.bytes.end == end) {
                    p.bytes.end = entry.label.len();
                }
            }
            return;
        }
        let mut visible = rects.iter().filter(|r| r.width > 0. && r.height > 0.);
        let Some(&first) = visible.next() else { return };
        if !same {
            entries.push(Entry {
                role,
                path: path.to_owned(),
                label: String::new(),
                bounds: first,
            });
            groups.push(Vec::new());
        }
        let entry = entries.last_mut().expect("已创建朗读组");
        let parts = groups.last_mut().expect("已创建朗读片段");
        let start = entry.label.len();
        entry.label.push_str(text);
        for &rect in std::iter::once(&first).chain(visible) {
            union(&mut entry.bounds, rect);
            parts.push(Piece {
                bytes: start..entry.label.len(),
                rect,
            });
        }
    }
}

// 字节区间只索引同一个朗读组的 label。一个字素有多个矩形时文字仍只追加一次。
#[derive(Clone)]
struct Piece {
    bytes: std::ops::Range<usize>,
    rect: Rect,
}

#[derive(Default, Clone)]
pub(crate) struct Pieces {
    groups: std::sync::Arc<Vec<Vec<Piece>>>,
    shift: [f64; 2],
}

impl Pieces {
    /// 百分比变换可能把片段放在非布局单位的位置。沿用初次排版的合并顺序，
    /// 从原始片段求朗读框，避免直接平移旧外框导致尺寸与本帧的字素范围不一致。
    pub(crate) fn translate(&mut self, dx: f64, dy: f64, entries: &mut [Entry]) {
        self.shift[0] += dx;
        self.shift[1] += dy;
        let [tx, ty] = self.shift;
        for (entry, group) in entries.iter_mut().zip(self.groups.iter()) {
            let shifted = |p: &Piece| Rect {
                x: p.rect.x + tx,
                y: p.rect.y + ty,
                ..p.rect
            };
            if let Some(first) = group.first() {
                entry.bounds = shifted(first);
                for r in group.iter().map(shifted) {
                    union(&mut entry.bounds, r);
                }
            }
        }
    }

    pub(crate) fn finish(&mut self, entries: &mut Vec<Entry>) {
        let mut n = 0;
        std::sync::Arc::make_mut(&mut self.groups).retain(|_| {
            let keep = !entries[n].label.trim().is_empty();
            n += 1;
            keep
        });
        entries.retain(|e| !e.label.trim().is_empty());
    }
}

fn intersection(r: Rect, b: Rect) -> Option<Rect> {
    let x = r.x.max(b.x);
    let y = r.y.max(b.y);
    let width = (r.x + r.width).min(b.x + b.width) - x;
    let height = (r.y + r.height).min(b.y + b.height) - y;
    (width > 0. && height > 0.).then_some(Rect {
        x,
        y,
        width,
        height,
    })
}

fn union(b: &mut Rect, r: Rect) {
    let right = (b.x + b.width).max(r.x + r.width);
    let bottom = (b.y + b.height).max(r.y + r.height);
    b.x = b.x.min(r.x);
    b.y = b.y.min(r.y);
    b.width = right - b.x;
    b.height = bottom - b.y;
}

impl crate::text::Model {
    /// 分页转成页盒局部坐标；连续章节保留位图坐标，Flutter 再按切片平移。
    pub(crate) fn reading_entries(&self, clip: Rect, paged: bool) -> Vec<Entry> {
        let [dx, dy] = self.pieces.shift;
        let mut entries = Vec::new();
        for (e, pieces) in self.semantics.iter().zip(self.pieces.groups.iter()) {
            if intersection(e.bounds, clip).is_none() {
                continue;
            }
            let mut label = String::new();
            let mut bounds = None;
            let mut previous = None;
            for piece in pieces {
                let mut r = piece.rect;
                r.x += dx;
                r.y += dy;
                if paged && !crate::text::page_owns(clip, &r) {
                    continue;
                }
                let Some(r) = intersection(r, clip) else {
                    continue;
                };
                if previous != Some(piece.bytes.start) {
                    label.push_str(&e.label[piece.bytes.clone()]);
                    previous = Some(piece.bytes.start);
                }
                match bounds.as_mut() {
                    Some(b) => union(b, r),
                    None => bounds = Some(r),
                }
            }
            if let Some(mut bounds) = bounds {
                if label.trim().is_empty() {
                    continue;
                }
                if paged {
                    bounds.x -= clip.x;
                    bounds.y -= clip.y;
                }
                entries.push(Entry {
                    label,
                    bounds,
                    path: e.path.clone(),
                    role: e.role,
                });
            }
        }
        entries
    }
}

pub(crate) fn metadata(entries: &[Entry]) -> Vec<serde_json::Value> {
    entries.iter().map(|e|{
        let (role,level)=match e.role{
            Role::Text=>("text",0),Role::Heading(n)=>("heading",n),
            Role::Link=>("link",0),Role::Image=>("image",0)
        };
        serde_json::json!({"role":role,"level":level,"label":e.label,"path":e.path,"rect":e.bounds})
    }).collect()
}
