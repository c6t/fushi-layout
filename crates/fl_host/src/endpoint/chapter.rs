//! 静态章节的学习单位索引。与 Fushi reader_engine/study_unit.js 的逐文本节点口径对照。
//! 索引以源 DOM 为准，重排只重新解析字素矩形。精确定位不能顺延，只有旧进度按可绘制节点兜底。
pub(crate) mod cfi;
mod fragment;
mod freeze;
pub(crate) mod pages;
mod refresh;
use super::{Endpoint, Reply};
use crate::{
    text::{Position, Span},
    Error, Snapshot, Version, View,
};
use fl_engine::dom::{DomTree, NodeId, NodeKind};
use icu_properties::{maps, script, GeneralCategoryGroup as Group, Script};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Anchor {
    chapter: String,
    unit: usize,
    cp: u32,
}

struct Unit {
    parent: NodeId,
    node: u32,
    start: u32,
    end: u32,
    tail: u32,
    cp: char,
}

pub(crate) struct Index {
    key: String,
    units: Vec<Unit>,
}

// 只在静态章节第一次查询时建立。平移投影不改变字素顺序，
// 文档坐标的末边可复用。重排和更换文档由新快照重新建立。
#[derive(Debug, Default)]
pub(crate) struct Geometry {
    heads: Vec<Option<usize>>,
    // (学习单位序号，末码点沿阅读方向的远边)。只含有几何的单位。
    edges: Vec<(usize, f64)>,
    caret_edges: Vec<f64>,
}

/// 文档排版实际生效的主书写模式（CSS Writing Modes 3 §8），避免作者 CSS 书写方向与宿主
/// 请求的 `view.writing_mode` 不一致时读错滚动轴而将连续滚动截断为 1 屏。
fn effective_writing_mode(s: &Snapshot) -> &'static str {
    match s.layout.script_geometry.principal_writing_mode {
        fl_engine::style::WritingMode::VerticalRl => "vertical-rl",
        fl_engine::style::WritingMode::VerticalLr => "vertical-lr",
        fl_engine::style::WritingMode::HorizontalTb => "horizontal-tb",
    }
}

fn axis(s: &Snapshot) -> (f64, f64, f64, bool) {
    let [x, y] = s.layout.script_geometry.viewport_scroll;
    let [[min_x, max_x], [_, max_y]] = s.layout.script_geometry.viewport_scroll_range;
    let [top, right, _, left] = s.text.body_padding;
    match effective_writing_mode(s) {
        "vertical-rl" => (-x, s.view.width, right, x <= min_x + 1.),
        "vertical-lr" => (x, s.view.width, left, x >= max_x - 1.),
        _ => (y, s.view.height, top, y >= max_y - 1.),
    }
}

impl Geometry {
    fn build(index: &Index, s: &Snapshot) -> Self {
        let spans = &s.text.body.spans;
        let mut runs = std::collections::HashMap::new();
        for (n, span) in spans.iter().enumerate() {
            runs.entry((span.source.path.as_str(), span.source.node_index))
                .or_insert(n..n + 1)
                .end = n + 1;
        }
        let mut g = Self {
            heads: vec![None; index.units.len()],
            edges: Vec::new(),
            caret_edges: Vec::new(),
        };
        let (scroll, _, _, _) = axis(s);
        let mut far = f64::NEG_INFINITY;
        let mut line_far = far;
        for (i, u) in index.units.iter().enumerate() {
            let Some(path) = s.text.paths.get(&u.parent) else {
                continue;
            };
            let Some(range) = runs.get(&(path.as_str(), u.node)) else {
                continue;
            };
            let run = &spans[range.clone()];
            let first = run.partition_point(|v| v.source.offset < u.start);
            if run.get(first).is_some_and(|v| {
                v.source.offset == u.start && v.rects.iter().any(|r| r.width > 0. && r.height > 0.)
            }) {
                g.heads[i] = Some(range.start + first);
            }
            // 跨行单词只在末字母完全越过边界后计数，透明后缀不参与结算。
            let last = run.partition_point(|v| v.source.offset <= u.tail);
            if last == 0 {
                continue;
            }
            let tail = &run[last - 1];
            if u.tail >= tail.source.offset + tail.range.len() as u32 {
                continue;
            }
            // 视口可以沿章节平移，祖先裁剪则随其容器一起移动。不能用滚动口外的
            // 隐藏文字抬高后续各段的末边，导致已读数与重开位置长期停在不可见段落。
            let Some((r, leading)) = tail.rects.iter().find_map(|raw| {
                let r = s.content_part(&tail.source.path, raw)?;
                Some((r, tail.half_leading(raw)))
            }) else {
                continue;
            };
            let end = match effective_writing_mode(s) {
                "vertical-rl" => s.view.width - r.x,
                "vertical-lr" => r.x + r.width,
                _ => r.y + r.height,
            };
            // 以正文顺序统计完整前缀，同行内不同字号不能让计数倒退。
            far = far.max(scroll + end);
            g.edges.push((i, far));
            // 光标行框包含上下半行距，不能拿它替代已读数的字形判据。
            line_far = line_far.max(scroll + end + leading);
            g.caret_edges.push(line_far);
        }
        g
    }

    fn before(&self, boundary: f64) -> usize {
        let n = self.edges.partition_point(|&(_, end)| end <= boundary);
        if n == 0 {
            0
        } else {
            self.edges[n - 1].0 + 1
        }
    }
}

fn unspaced(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    let ext = script::script_with_extensions();
    [
        Script::Han,
        Script::Hiragana,
        Script::Katakana,
        Script::Hangul,
        Script::Bopomofo,
        Script::Yi,
        Script::Thai,
        Script::Lao,
        Script::Khmer,
        Script::Myanmar,
        Script::Tibetan,
    ]
    .iter()
    .any(|&s| ext.has_script(c as u32, s))
}

impl Index {
    fn new(dom: &DomTree, key: String, total: Option<usize>) -> Result<Self, Error> {
        if key.trim().is_empty() || key.len() > 256 {
            return Err(Error::InvalidRequest);
        }
        let mut index = Self {
            key,
            units: Vec::new(),
        };
        let body = dom
            .document_element()
            .and_then(|id| {
                dom.node(id)
                    .children
                    .iter()
                    .copied()
                    .find(|&child| dom.tag_name(child) == Some("body"))
            })
            .ok_or(Error::InvalidRequest)?;
        let mut stack = vec![(body, 0)];
        while let Some((id, n)) = stack.pop() {
            let node = dom.node(id);
            match &node.kind {
                NodeKind::Element { tag, .. } => {
                    if matches!(
                        tag.as_str(),
                        "rt" | "rp"
                            | "rtc"
                            | "style"
                            | "script"
                            | "template"
                            | "noscript"
                            | "title"
                            | "noembed"
                            | "noframes"
                            | "datalist"
                    ) || dom.attr(id, "data-fushi-chrome").is_some()
                    {
                        continue;
                    }
                    stack.extend(
                        node.children
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(i, &child)| (child, i as u32)),
                    );
                }
                NodeKind::Text(text) => {
                    index.add(node.parent.ok_or(Error::InvalidRequest)?, n, text)
                }
                _ => {}
            }
        }
        if total.is_some_and(|expected| index.units.len() != expected) {
            return Err(Error::InvalidRange);
        }
        Ok(index)
    }

    fn add(&mut self, parent: NodeId, node: u32, text: &str) {
        let mut word: Option<usize> = None;
        let mut start = 0;
        for cp in text.chars() {
            let end = start + cp.len_utf16() as u32;
            let gc = maps::general_category().get(cp);
            if Group::Mark.contains(gc)
                || matches!(cp, '\u{200c}' | '\u{200d}' | '\'' | '\u{2019}' | '\u{02bc}')
            {
                if let Some(i) = word {
                    self.units[i].end = end;
                }
            } else if Group::Letter.contains(gc) || Group::Number.contains(gc) {
                let single = unspaced(cp);
                if let Some(i) = word.filter(|_| !single) {
                    self.units[i].tail = start;
                    self.units[i].end = end;
                } else {
                    word = (!single).then_some(self.units.len());
                    self.units.push(Unit {
                        parent,
                        node,
                        start,
                        tail: start,
                        end,
                        cp,
                    });
                }
            } else {
                word = None;
            }
            start = end;
        }
    }

    pub(super) fn at(&self, model: &crate::text::Model, pos: &Position) -> Option<Value> {
        let unit = self.unit_at(model, pos)?;
        let u = &self.units[unit];
        Some(json!({"chapter":self.key,"unit":unit,"cp":u.cp as u32}))
    }

    fn unit_at(&self, model: &crate::text::Model, pos: &Position) -> Option<usize> {
        self.units.iter().position(|u| {
            u.node == pos.node_index
                && (u.start..u.end).contains(&pos.offset)
                && model.paths.get(&u.parent) == Some(&pos.path)
        })
    }

    fn geometry<'a>(&self, s: &'a Snapshot) -> &'a Geometry {
        s.text
            .chapter_geometry
            .get_or_init(|| Geometry::build(self, s))
    }
    fn span<'a>(&self, s: &'a Snapshot, unit: usize) -> Result<&'a Span, Error> {
        self.geometry(s)
            .heads
            .get(unit)
            .and_then(|p| *p)
            .and_then(|i| s.text.body.spans.get(i))
            .ok_or(Error::InvalidRange)
    }

    // 对照 reader.findNodeAtProgress。先按包含隐藏文字的总数选节点，
    // 再往后找有排版盒的正文节点，直到章末仍找不到才回看前一个。
    fn progress_unit(&self, s: &Snapshot, norm: u16) -> Option<usize> {
        let g = self.geometry(s);
        self.estimate(norm, |i| {
            g.heads[i].is_some_and(|head| s.reachable(&s.text.body.spans[head]))
        })
    }
    fn estimate(&self, norm: u16, drawn: impl Fn(usize) -> bool) -> Option<usize> {
        // 保持 JS 先除后乘的浮点顺序，短章向上取整后可能没有目标。
        let offset = (self.units.len() as f64 * (f64::from(norm) / 10000.)).ceil() as usize;
        let target = self.units.get(offset)?;
        let mut previous = None;
        let mut last = None;
        for (i, u) in self.units.iter().enumerate() {
            let node = (u.parent, u.node);
            if last == Some(node) {
                continue;
            }
            last = Some(node);
            if drawn(i) {
                if i >= offset || node == (target.parent, target.node) {
                    return Some(i);
                }
                previous = Some(i);
            }
        }
        previous
    }

    fn first_visible(&self, s: &Snapshot) -> Option<usize> {
        self.geometry(s).heads.iter().position(|head| {
            head.is_some_and(|i| {
                let span = &s.text.body.spans[i];
                span.rects
                    .iter()
                    .find(|r| r.width > 0. && r.height > 0.)
                    .is_some_and(|r| {
                        s.visible_part(&span.source.path, r).is_some_and(|v| {
                            (v.x..v.x + v.width).contains(&(r.x + r.width / 2.))
                                && (v.y..v.y + v.height).contains(&(r.y + r.height / 2.))
                        })
                    })
            })
        })
    }

    fn check(&self, a: &Anchor) -> Result<usize, Error> {
        if a.chapter != self.key || self.units.get(a.unit).map(|u| u.cp as u32) != Some(a.cp) {
            return Err(Error::InvalidRange);
        }
        Ok(a.unit)
    }

    fn point(&self, s: &Snapshot, unit: usize) -> Result<Value, Error> {
        let span = self.span(s, unit)?;
        let r = span
            .rects
            .iter()
            .find(|r| r.width > 0. && r.height > 0.)
            .ok_or(Error::InvalidRange)?;
        Ok(json!({"unit":unit,"cp":self.units[unit].cp as u32,
            "path":span.source.path,"node_index":span.source.node_index,"offset":span.source.offset,
            "start":span.range.start,"end":span.range.end,"rect":r}))
    }
}

impl Endpoint {
    pub(super) fn load_chapter(
        &mut self,
        html: &str,
        view: View,
        chapter: String,
        units: usize,
        entry: Option<String>,
    ) -> Result<Reply, Error> {
        if self.session.closed {
            return Err(Error::Closed);
        }
        let mut root = self.root.clone();
        root.chapter = true;
        if let Some(key) = entry {
            if !root.dir.as_os_str().is_empty() {
                return Err(Error::InvalidRequest);
            }
            root.dir = super::package_parent(&key)?;
        }
        let parsed = DomTree::parse_document_scripting(html, false);
        let index = Index::new(&parsed.dom, chapter, Some(units))?;
        let mut reply =
            self.session
                .load_parsed(parsed, root, Some(index), None, view, Self::frame)?;
        self.scripts.reset();
        reply.metadata["units"] = json!(units);
        Ok(reply)
    }

    /// 连续拼接以逻辑块轴为准。可滚动章使用真实范围，短章取正文盒的末边，
    /// 避免按整屏补白。无内容的章保留一个视口，不产生零长度的换章循环。
    pub(super) fn chapter_extent(&self, version: Version) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let s = &doc.snapshot;
        let extent = Self::logical_extent(s);
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":index.key,"extent":extent}),
            png: Vec::new(),
        })
    }

    fn logical_extent(s: &Snapshot) -> f64 {
        let (scroll, viewport, _, _) = axis(s);
        let [[min_x, max_x], [_, max_y]] = s.layout.script_geometry.viewport_scroll_range;
        let mode = effective_writing_mode(s);
        let limit = match mode {
            "vertical-rl" => -min_x,
            "vertical-lr" => max_x,
            _ => max_y,
        };
        let edge_of = |r: fl_tree::Rect| -> f64 {
            scroll
                + match mode {
                    "vertical-rl" => s.view.width - r.x,
                    "vertical-lr" => r.x + r.width,
                    _ => r.y + r.height,
                }
        };
        let body = s
            .layout
            .layout_dump
            .root
            .children
            .iter()
            .find(|n| n.tag == "body");
        // 短章（limit == 0）扫描 body 子树所有盒与字素簇的最远边界，避免浮动或溢出子元素
        // 超出 body 自身边框盒时在连续拼接模式下被下一章裁切覆盖。
        fn subtree_max_edge(
            node: &fl_tree::BoxNode,
            edge_of: &impl Fn(fl_tree::Rect) -> f64,
        ) -> f64 {
            let mut best = if node.rect.width > 0. || node.rect.height > 0. {
                edge_of(node.rect)
            } else {
                0.
            };
            for t in &node.texts {
                for c in &t.clusters {
                    for &r in &c.rects {
                        if r.width > 0. || r.height > 0. {
                            best = best.max(edge_of(r));
                        }
                    }
                }
            }
            for child in &node.children {
                best = best.max(subtree_max_edge(child, edge_of));
            }
            best
        }
        let natural = body
            .map(|b| subtree_max_edge(b, &edge_of))
            .unwrap_or(viewport);
        if limit > 0. {
            viewport + limit
        } else if natural.is_finite() && natural > 0. {
            natural.min(viewport)
        } else {
            viewport
        }
    }

    fn visible_band(s: &Snapshot, visible: Option<[f64; 2]>) -> Result<[f64; 2], Error> {
        let (_, extent, _, _) = axis(s);
        let [from, to] = visible.unwrap_or([0., extent]);
        if !(0. ..extent).contains(&from) || !to.is_finite() || to > extent || to <= from {
            return Err(Error::InvalidRange);
        }
        Ok([from, to])
    }

    pub(super) fn band_rect(s: &Snapshot, visible: [f64; 2]) -> Result<fl_tree::Rect, Error> {
        let [from, to] = Self::visible_band(s, Some(visible))?;
        let (x, y, width, height) = match effective_writing_mode(s) {
            "vertical-rl" => (s.view.width - to, 0., to - from, s.view.height),
            "vertical-lr" => (from, 0., to - from, s.view.height),
            _ => (0., from, s.view.width, to - from),
        };
        Ok(fl_tree::Rect {
            x,
            y,
            width,
            height,
        })
    }

    pub(crate) fn reading_nodes(
        &self,
        version: Version,
        visible: [f64; 2],
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let chapter = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let clip = Self::band_rect(&doc.snapshot, visible)?;
        let entries = doc.snapshot.text.reading_entries(clip, false);
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":chapter.key,"semantics":crate::semantics::metadata(&entries)}),
            png: vec![],
        })
    }

    pub(super) fn reading_window(
        &self,
        version: Version,
        visible: Option<[f64; 2]>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let s = &doc.snapshot;
        let (scroll, extent, padding, at_edge) = axis(s);
        let [from, to] = Self::visible_band(s, visible)?;
        let at_end = at_edge && to >= (Self::logical_extent(s) - scroll).min(extent) - 1.;
        let g = index.geometry(s);
        let total = index.units.len();
        let mut metadata = json!({"document":version.document,"revision":version.revision,"chapter":index.key,"total":total,"at_end":at_end});
        // 纯媒体章不发明文字锚。物理章末可以单独用于完成判定。
        let read = if at_end {
            total
        } else {
            g.before(scroll + from)
        };
        let end = if at_end { total } else { g.before(scroll + to) };
        // 首边的光标采样包含正文内边距，进度分子则以实际视口边为准。
        let probe = scroll + from.max(padding) + 2.;
        let pos = g.caret_edges.partition_point(|&far| far <= probe);
        let mode = effective_writing_mode(s);
        let start = g.edges[pos..].iter().map(|&(i, _)| i).find(|&i| {
            let Some(head) = g.heads[i] else { return false };
            let span = &s.text.body.spans[head];
            span.rects.iter().any(|raw| {
                let Some(r) = s.visible_part(&span.source.path, raw) else {
                    return false;
                };
                let (a, b) = match mode {
                    "vertical-rl" => (s.view.width - r.x - r.width, s.view.width - r.x),
                    "vertical-lr" => (r.x, r.x + r.width),
                    _ => (r.y, r.y + r.height),
                };
                b > from && a < to
            })
        });
        metadata["read"] = json!(read);
        metadata["end"] = json!(end);
        metadata["point"] = json!(start.map(|i| index.point(s, i)).transpose()?);
        Ok(Reply {
            metadata,
            png: vec![],
        })
    }

    // 无内边距的几何查询，保留与 first_visible_unit 相同的中心点判据。
    pub(super) fn first_visible_unit(&self, version: Version) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let s = &doc.snapshot;
        let unit = index.first_visible(s);
        let point = unit.map(|i| index.point(s, i)).transpose()?;
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":index.key,"point":point}),
            png: vec![],
        })
    }

    pub(super) fn chapter_points(
        &self,
        version: Version,
        offsets: &[usize],
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        if offsets.is_empty() || offsets.len() > 64 {
            return Err(Error::InvalidRequest);
        }
        let points = offsets
            .iter()
            .map(|&i| index.point(&doc.snapshot, i))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":index.key,"points":points}),
            png: vec![],
        })
    }

    pub(super) fn restore_progress(
        &mut self,
        version: Version,
        chapter: &str,
        norm: u16,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.clone().ok_or(Error::InvalidRequest)?;
        if chapter != index.key || !(1..9900).contains(&norm) {
            return Err(Error::InvalidRange);
        }
        let s = &doc.snapshot;
        let unit = index.progress_unit(s, norm);
        let mut elements = Vec::new();
        let mut target = s.layout.script_geometry.viewport_scroll;
        if let Some(i) = unit {
            let span = index.span(s, i)?;
            let mut parent = &s.layout.layout_dump.root;
            for part in span.source.path.split('/').filter(|p| !p.is_empty()) {
                let child = part.parse::<usize>().map_err(|_| Error::InvalidRange)?;
                parent = parent.children.get(child).ok_or(Error::InvalidRange)?;
            }
            if parent.path != span.source.path {
                return Err(Error::InvalidRange);
            }
            let r = &parent.rect;
            if r.width > 0. && r.height > 0. {
                let plan = s.reveal(&span.source.path, r, false, Default::default());
                target = plan.viewport.unwrap_or(target);
                elements = plan.elements;
            }
            // 旧阅读器按整数 CSS 像素计算负向最左端。只处理进度跳转的视口边界，
            // 精确锚点、内部滚动口、普通滚动和中途停靠都保留亚像素位置。
            if effective_writing_mode(s) == "vertical-rl"
                && target[0] != s.layout.script_geometry.viewport_scroll[0]
            {
                let [min, max] = s.layout.script_geometry.viewport_scroll_range[0];
                target[0] = target[0].max(min.ceil().min(max));
            }
            // 旧阅读器按整数 CSS 像素计算负向最左端。只处理进度跳转的视口边界，
            // 精确锚点、内部滚动口、普通滚动和中途停靠都保留亚像素位置。
            if effective_writing_mode(s) == "vertical-rl"
                && target[0] != s.layout.script_geometry.viewport_scroll[0]
            {
                let [min, max] = s.layout.script_geometry.viewport_scroll_range[0];
                target[0] = target[0].max(min.ceil().min(max));
            }
        }
        let movement = fl_script::scroll_view::Movement {
            elements,
            viewport: Some(target),
        };
        self.session.reveal_with(version, movement, |next| {
            let point = unit.map(|i| index.point(next, i)).transpose()?;
            let mut reply = Self::frame(next)?;
            reply.metadata["point"] = json!(point);
            reply.metadata["chapter"] = json!(index.key);
            Ok(reply)
        })
    }

    pub(super) fn restore_anchor(&mut self, version: Version, a: Anchor) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.clone().ok_or(Error::InvalidRequest)?;
        index.check(&a)?;
        let s = &doc.snapshot;
        let span = index.span(s, a.unit)?;
        let r = span
            .rects
            .iter()
            .find(|r| r.width > 0. && r.height > 0.)
            .ok_or(Error::InvalidRange)?;
        let movement = s.reveal(
            &span.source.path,
            r,
            true,
            fl_script::scroll_view::Options {
                block: fl_script::scroll_view::Align::CenterIfNeeded,
                inline: fl_script::scroll_view::Align::CenterIfNeeded,
                nearest_only: false,
            },
        );
        self.session.reveal_with(version, movement, |next| {
            let span = index.span(next, a.unit)?;
            if !span
                .rects
                .iter()
                .any(|r| next.visible_part(&span.source.path, r).is_some())
            {
                return Err(Error::InvalidRange);
            }
            let mut reply = Self::frame(next)?;
            reply.metadata["point"] = index.point(next, a.unit)?;
            reply.metadata["chapter"] = json!(index.key);
            Ok(reply)
        })
    }
}

// 只投影请求页或视口的可见交集。文本按正文顺序返回一次，不能把未选中间隙复制进来。
fn selection(
    text: &crate::text::Text,
    ranges: &[std::ops::Range<usize>],
    b: fl_tree::Rect,
    paged: bool,
    ruby: bool,
    backward: bool,
) -> Result<Value, Error> {
    if ranges.len() > 4096 {
        return Err(Error::Exhausted);
    }
    let mut value = String::new();
    let mut rects = Vec::new();
    let mut offsets = Vec::with_capacity(ranges.len());
    for range in ranges {
        let lo = text.spans.partition_point(|s| s.range.end <= range.start);
        let hi = text.spans.partition_point(|s| s.range.start < range.end);
        let start = text.spans.get(lo).ok_or(Error::InvalidRange)?.byte_start;
        let end = text
            .spans
            .get(hi)
            .map_or(text.value.len(), |s| s.byte_start);
        let part = text.value.get(start..end).ok_or(Error::InvalidRange)?;
        if value.len() + part.len() > 65536 {
            return Err(Error::Exhausted);
        }
        value.push_str(part);
        offsets.push([range.start, range.end]);
        for span in &text.spans[lo..hi] {
            for r in &span.rects {
                if paged && !crate::text::page_owns(b, r) {
                    continue;
                }
                let x = (r.x - b.x).max(0.);
                let y = (r.y - b.y).max(0.);
                let w = (r.x + r.width - b.x).min(b.width) - x;
                let h = (r.y + r.height - b.y).min(b.height) - y;
                if w > 0. && h > 0. {
                    if rects.len() >= 8192 {
                        return Err(Error::Exhausted);
                    }
                    rects.push(fl_tree::Rect {
                        x,
                        y,
                        width: w,
                        height: h,
                    });
                }
            }
        }
    }
    Ok(json!({"text":value,"ruby":ruby,"backward":backward,"ranges":offsets,"rects":rects}))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Boundary {
    Head,
    Tail,
    Point { x: f64, y: f64 },
}

impl Endpoint {
    pub(super) fn flow_select(
        &self,
        version: Version,
        origin: Boundary,
        focus: Boundary,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let snap = &doc.snapshot;
        let resolve = |b: Boundary, head: bool| -> Result<(Option<usize>, bool), Error> {
            match b {
                Boundary::Head if head => Ok((None, false)),
                Boundary::Tail if !head => Ok((None, false)),
                Boundary::Point { x, y } => {
                    let pos = self
                        .session
                        .hit(version, x, y)?
                        .and_then(|h| h.position)
                        .ok_or(Error::InvalidPoint)?;
                    if let Some(i) = snap.text.body.offset(pos) {
                        return Ok((Some(i), false));
                    }
                    let i = snap.text.ruby.offset(pos).ok_or(Error::InvalidRange)?;
                    Ok((Some(i), true))
                }
                _ => Err(Error::InvalidRequest),
            }
        };
        let (a, ruby) = resolve(origin, true)?;
        let (b, last_ruby) = resolve(focus, false)?;
        if ruby != last_ruby {
            return Err(Error::InvalidRange);
        }
        let text = if ruby {
            &snap.text.ruby
        } else {
            &snap.text.body
        };
        let ranges = text.through(a, b).ok_or(Error::InvalidRange)?;
        if ranges.is_empty() && (a.is_some() || b.is_some()) {
            return Err(Error::InvalidRange);
        }
        let viewport = fl_tree::Rect {
            x: 0.,
            y: 0.,
            width: snap.view.width,
            height: snap.view.height,
        };
        let selected = if ranges.is_empty() {
            Value::Null
        } else {
            selection(
                text,
                &ranges,
                viewport,
                false,
                ruby,
                a.zip(b).is_some_and(|(i, j)| i > j),
            )?
        };
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,
            "chapter":index.key,"selection":selected}),
            png: Vec::new(),
        })
    }
}
