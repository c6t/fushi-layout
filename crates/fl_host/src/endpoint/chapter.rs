//! 静态章节的学习单位索引。与 Fushi reader_engine/study_unit.js 的逐文本节点口径对照。
//! 索引以源 DOM 为准，重排只重新解析字素矩形。精确定位不能顺延，只有旧进度按可绘制节点兜底。
pub(crate) mod pages;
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
            let Some(r) = tail.rects.iter().find(|r| r.width > 0. && r.height > 0.) else {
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
            line_far = line_far.max(scroll + end + tail.half_leading(r));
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
    fn new(dom: &DomTree, key: String, total: usize) -> Result<Self, Error> {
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
        if index.units.len() != total {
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
        let (unit, u) = self.units.iter().enumerate().find(|(_, u)| {
            u.node == pos.node_index
                && (u.start..u.end).contains(&pos.offset)
                && model.paths.get(&u.parent) == Some(&pos.path)
        })?;
        Some(json!({"chapter":self.key,"unit":unit,"cp":u.cp as u32}))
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
        self.estimate(norm, |i| g.heads[i].is_some())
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
        if let Some(key) = entry {
            if !root.dir.as_os_str().is_empty() {
                return Err(Error::InvalidRequest);
            }
            root.dir = super::package_parent(&key)?;
        }
        let parsed = DomTree::parse_document_scripting(html, false);
        let index = Index::new(&parsed.dom, chapter, units)?;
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
        let start = g
            .edges
            .get(pos)
            .map(|&(i, _)| i)
            .filter(|&i| i < total && g.heads[i].is_some());
        metadata["read"] = json!(read);
        metadata["end"] = json!(end);
        metadata["point"] = match start {
            Some(i) => {
                let span = index.span(s, i)?;
                if span.rects.iter().any(|r| {
                    let (a, b) = match effective_writing_mode(s) {
                        "vertical-rl" => (s.view.width - r.x - r.width, s.view.width - r.x),
                        "vertical-lr" => (r.x, r.x + r.width),
                        _ => (r.y, r.y + r.height),
                    };
                    b > from
                        && a < to
                        && r.width > 0.
                        && r.height > 0.
                        && r.x < s.view.width
                        && r.y < s.view.height
                        && r.x + r.width > 0.
                        && r.y + r.height > 0.
                }) {
                    index.point(s, i)?
                } else {
                    Value::Null
                }
            }
            None => Value::Null,
        };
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
        let unit = index.geometry(s).heads.iter().position(|head| {
            head.is_some_and(|i| {
                s.text.body.spans[i]
                    .rects
                    .iter()
                    .find(|r| r.width > 0. && r.height > 0.)
                    .is_some_and(|r| {
                        (0. ..s.view.width).contains(&(r.x + r.width / 2.))
                            && (0. ..s.view.height).contains(&(r.y + r.height / 2.))
                    })
            })
        });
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
                match effective_writing_mode(s) {
                    "vertical-rl" => target[0] += r.x + r.width - s.view.width,
                    "vertical-lr" => target[0] += r.x,
                    _ => target[1] += r.y,
                }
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
        self.session.scroll_with(version, target, |next| {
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
        if a.chapter != index.key || index.units.get(a.unit).map(|u| u.cp as u32) != Some(a.cp) {
            return Err(Error::InvalidRange);
        }
        let s = &doc.snapshot;
        let span = index.span(s, a.unit)?;
        let r = span
            .rects
            .iter()
            .find(|r| r.width > 0. && r.height > 0.)
            .ok_or(Error::InvalidRange)?;
        let mut target = s.layout.script_geometry.viewport_scroll;
        for (axis, (start, len, size)) in
            [(r.x, r.width, s.view.width), (r.y, r.height, s.view.height)]
                .into_iter()
                .enumerate()
        {
            if start < 0. || start + len > size {
                target[axis] += start + (len - size) / 2.;
            }
        }
        self.session.scroll_with(version, target, |next| {
            let span = index.span(next, a.unit)?;
            if !span.rects.iter().any(|r| {
                r.width > 0.
                    && r.height > 0.
                    && r.x < next.view.width
                    && r.y < next.view.height
                    && r.x + r.width > 0.
                    && r.y + r.height > 0.
            }) {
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
    map: &fl_engine::transform3d::HitMap,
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
    let mut needs_overlay = false;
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
            for (i, r) in span.rects.iter().enumerate() {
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
                    needs_overlay |= map.needs_text_groups(span.fragment(i).node);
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
    let mut result =
        json!({"text":value,"ruby":ruby,"backward":backward,"ranges":offsets,"rects":rects});
    // rects 保留定位语义。只为当前可见范围附加路径，不把跨章选区的屏外部分写入回复。
    if needs_overlay {
        use crate::overlay::{layer_commands, Scope};
        let scope = if paged { Scope::Page } else { Scope::Window };
        result["overlay"] = json!(layer_commands(
            map,
            text,
            ranges,
            b,
            scope,
            [241, 177, 37, 92]
        )?);
    }
    Ok(result)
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
                &snap.layout.hit_map,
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
