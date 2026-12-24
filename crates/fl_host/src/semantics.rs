//! 从同一轮排版的可见字素生成阅读顺序。原始链接由宿主命中接口解析，不在语义层自动导航。
mod buttons;
pub(crate) mod names;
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

/// 按每次成功导航后的实际同源策略授权。节点属性在下次导航前可能已改变，不能从新属性反推。
#[derive(Clone, Default)]
pub(crate) struct FrameAccess(pub std::collections::BTreeMap<usize, FrameAccess>);

#[derive(Clone, Copy, Default)]
pub(crate) struct Context<'a> {
    pub annotation: bool,
    names: Option<&'a names::Names<'a>>,
    hidden: bool,
    frames: Option<(&'a fl_engine::transform3d::HitMap, &'a FrameAccess)>,
    group: Option<(&'a str, Role)>,
}

impl<'a> Context<'a> {
    pub(crate) fn frame_access(self) -> FrameAccess {
        self.frames
            .map(|(_, access)| access.clone())
            .unwrap_or_default()
    }

    pub(crate) fn with_names<'b>(self, names: &'b names::Names<'b>) -> Context<'b>
    where
        'a: 'b,
    {
        Context {
            names: Some(names),
            annotation: self.annotation,
            hidden: self.hidden,
            frames: self.frames,
            group: self.group,
        }
    }

    pub(crate) fn for_frames(
        map: &'a fl_engine::transform3d::HitMap,
        access: &'a FrameAccess,
    ) -> Self {
        Self {
            frames: Some((map, access)),
            ..Default::default()
        }
    }

    fn append_frame(self, out: &mut crate::text::Model, id: NodeId, path: &str) {
        let Some((map, access)) = self.frames else {
            return;
        };
        let Some(view) = map
            .regions()
            .iter()
            .filter(|r| r.node == id)
            .find_map(|r| r.embedded_view())
        else {
            return;
        };
        let Some(allowed) = access.0.get(&view.document.ordinal) else {
            return;
        };
        let child = crate::text::Model::with_context(
            &view.document.dom,
            &view.document.layout.layout_dump.root,
            &view.document.styles,
            Context::for_frames(&view.document.layout.hit_map, allowed),
        );
        for (entry, parts) in child.semantics.iter().zip(child.pieces.groups.iter()) {
            let key = format!("{path}/::document/{}", entry.path);
            let group = Context {
                group: Some((&key, entry.role)),
                ..Context::default()
            };
            for part in parts.chunk_by(|a, b| a.bytes == b.bytes) {
                let rects: Vec<_> = part
                    .iter()
                    .filter_map(|p| view.visible_bounds(p.rect.into()).map(Rect::from))
                    .collect();
                if !rects.is_empty() {
                    group.append(out, &entry.label[part[0].bytes.clone()], &rects);
                    if let Some(target) = child.pieces.buttons.get(&entry.path) {
                        std::sync::Arc::make_mut(&mut out.pieces.buttons)
                            .entry(key.clone())
                            .or_insert_with(|| target.nested(view.document.ordinal));
                    }
                }
            }
        }
    }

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
            || dom.attr(id, "inert").is_some()
            || dom
                .attr(id, "aria-hidden")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let mut next = Self {
            annotation,
            hidden,
            group: self.group,
            frames: self.frames,
            names: self.names,
        };
        if hidden {
            return next;
        }
        if node.tag == "iframe" {
            if visible {
                self.append_frame(out, id, &node.path);
            }
            // iframe 的后备文本不属于已渲染的子文档。
            next.hidden = true;
            return next;
        }
        if self.append_button(dom, id, node, visible, out) {
            next.hidden = true;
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

    /// 只补充朗读片段，正文、选区、搜索与书签继续使用原 DOM 的偏移。
    pub fn append_generated<'b>(
        self,
        model: &mut crate::text::Model,
        pieces: impl Iterator<Item = (&'b str, &'b [fl_engine::fragments::Rect])>,
    ) {
        if self.hidden {
            return;
        }
        for (text, boxes) in pieces {
            let rects: Vec<Rect> = boxes.iter().copied().map(Into::into).collect();
            self.append(model, text, &rects);
        }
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
    buttons: std::sync::Arc<std::collections::BTreeMap<String, buttons::Button>>,
    groups: std::sync::Arc<Vec<Vec<Piece>>>,
    shift: [f64; 2],
}

impl Pieces {
    pub(crate) fn translate(&mut self, dx: f64, dy: f64) {
        self.shift[0] += dx;
        self.shift[1] += dy;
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

pub(crate) fn metadata(model: &crate::text::Model, entries: &[Entry]) -> Vec<serde_json::Value> {
    entries.iter().map(|e|{
        let (role,level)=match e.role{
            Role::Text=>("text",0),Role::Heading(n)=>("heading",n),
            Role::Link=>("link",0),Role::Image=>("image",0)
        };
        let mut value=serde_json::json!({"role":role,"level":level,"label":e.label,"path":e.path,"rect":e.bounds});
        if let Some(enabled)=model.button_enabled(&e.path) {
            value["control"]=serde_json::json!({"kind":"button","enabled":enabled});
        }
        value
    }).collect()
}
