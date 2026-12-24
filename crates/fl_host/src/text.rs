//! 在布局转储与源 DOM 间建立文本映射。宿主偏移与 DOM Range 一样按 UTF-16 计数。
#[path = "nearest.rs"]
mod nearest;

use crate::{Error, Session, Version};
use fl_engine::dom::{DomTree, NodeId, NodeKind};
use fl_engine::style::{ComputedStyle, Direction, TextCombineUpright, UserSelect, Visibility};
use fl_tree::{BoxNode, Rect};
use std::collections::BTreeMap;
use std::{collections::HashMap, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Position {
    pub path: String,
    pub node_index: u32,
    pub offset: u32,
}

#[derive(Debug, Clone)]
pub struct Span {
    pub range: Range<usize>,
    pub(crate) byte_start: usize,
    pub source: Position,
    pub rects: Vec<Rect>,
    axis: Axis,
    syllable: Range<usize>,
    selection: Selection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Selection {
    None,
    #[default]
    Text,
    All(NodeId),
}

#[derive(Clone, Copy, Default, Debug)]
struct Axis {
    node: NodeId,
    vertical: bool,
    reversed: bool,
    line_height: f64,
    annotation: bool,
}

impl Span {
    pub(crate) fn fragment(&self, i: usize) -> fl_engine::transform3d::CaretFragment {
        let r = &self.rects[i];
        fl_engine::transform3d::CaretFragment {
            node: self.axis.node,
            offset: self.source.offset,
            fragment: i,
            viewport: fl_engine::fragments::Rect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            vertical: self.axis.vertical,
            reversed: self.axis.reversed,
        }
    }

    pub(crate) fn half_leading(&self, rect: &Rect) -> f64 {
        let size = if self.axis.vertical {
            rect.width
        } else {
            rect.height
        };
        (self.axis.line_height - size).max(0.) / 2.
    }
}

#[derive(Default, Debug, Clone)]
pub struct Text {
    pub value: String,
    pub spans: Vec<Span>,
    len: usize,
    paragraphs: Vec<Range<usize>>,
    sentences: Vec<Range<usize>>,
    paragraph_byte_start: usize,
}

impl Text {
    fn push(
        &mut self,
        value: &str,
        source: Position,
        rects: &[Rect],
        axis: Axis,
        selection: Selection,
    ) {
        let start = self.len;
        self.len += value.encode_utf16().count();
        self.value.push_str(value);
        self.spans.push(Span {
            range: start..self.len,
            syllable: self.spans.len()..self.spans.len() + 1,
            byte_start: self.value.len() - value.len(),
            source,
            rects: rects.to_vec(),
            axis,
            selection,
        });
    }

    /// 只在段落结束时切句，行内元素和注音不能提前打断句子。
    fn finish_paragraph(&mut self) {
        let start = self.paragraphs.last().map_or(0, |p| p.end);
        if start == self.len {
            return;
        }
        let byte_start = self.paragraph_byte_start;
        self.paragraph_byte_start = self.value.len();
        // 在段落拼接完成后分簇，保留各 DOM 片段的路径与矩形，交互端点按整簇移动。
        let paragraph = &self.value[byte_start..];
        if !paragraph.is_ascii() {
            let breaks = fl_engine::akshara::akshara_boundaries(paragraph);
            let mut first = self.spans.partition_point(|s| s.range.end <= start);
            for end in first + 1..=self.spans.len() {
                if end == self.spans.len()
                    || self.spans[end].selection != self.spans[first].selection
                    || breaks
                        .binary_search(&(self.spans[end].byte_start - byte_start))
                        .is_ok()
                {
                    for s in &mut self.spans[first..end] {
                        s.syllable = first..end;
                    }
                    first = end;
                }
            }
        }
        let mut pos = start;
        for sentence in self.value[byte_start..].split_sentence_bounds() {
            let end = pos + sentence.encode_utf16().count();
            self.sentences.push(pos..end);
            pos = end;
        }
        self.paragraphs.push(start..self.len);
    }

    fn context(&self, offset: usize, ranges: &[Range<usize>]) -> Option<Range<usize>> {
        self.position(offset)?;
        let i = ranges.partition_point(|range| range.end <= offset);
        ranges.get(i).cloned()
    }

    /// 返回包含给定字素的语义段落。CSS 自动折行不产生新段落。
    pub fn paragraph(&self, offset: usize) -> Option<Range<usize>> {
        self.context(offset, &self.paragraphs)
    }

    /// 按 Unicode 句界取句子，坐标同 DOM Range。
    pub fn sentence(&self, offset: usize) -> Option<Range<usize>> {
        self.context(offset, &self.sentences)
    }

    /// 用户点选受选择策略约束。保留全文偏移，搜索、朗读和脚本范围不裁剪。
    pub(crate) fn user_ranges(&self, offset: usize) -> Vec<Range<usize>> {
        self.selected_ranges(offset, None)
    }

    /// 端点是点中的字素起点。单击按句选择，拖拽包括两端完整字素。
    pub(crate) fn selected_ranges(&self, offset: usize, focus: Option<usize>) -> Vec<Range<usize>> {
        let Some(bounds) = self.selection_bounds(offset, focus.is_none()) else {
            return Vec::new();
        };
        let bounds = if let Some(other) = focus {
            let Some(other) = self.selection_bounds(other, false) else {
                return Vec::new();
            };
            bounds.start.min(other.start)..bounds.end.max(other.end)
        } else {
            bounds
        };
        self.selectable(bounds)
    }

    // 跨章时只向实际经过的章节边缘延伸。端点沿用选区策略，内层禁选片段仍要剔除。
    pub(crate) fn through(
        &self,
        origin: Option<usize>,
        focus: Option<usize>,
    ) -> Option<Vec<Range<usize>>> {
        match (origin, focus) {
            (Some(a), Some(b)) => Some(self.selected_ranges(a, Some(b))),
            (Some(a), None) => {
                Some(self.selectable(self.selection_bounds(a, false)?.start..self.len))
            }
            (None, Some(b)) => Some(self.selectable(0..self.selection_bounds(b, false)?.end)),
            (None, None) => Some(self.selectable(0..self.len)),
        }
    }

    fn selection_bounds(&self, offset: usize, sentence: bool) -> Option<Range<usize>> {
        let i = self.spans.partition_point(|s| s.range.end <= offset);
        let span = self.spans.get(i)?;
        Some(match span.selection {
            Selection::None => return None,
            Selection::All(_) => {
                let mut first = i;
                let mut last = i;
                while first > 0 && self.spans[first - 1].selection == span.selection {
                    first -= 1;
                }
                while last + 1 < self.spans.len()
                    && self.spans[last + 1].selection == span.selection
                {
                    last += 1;
                }
                self.spans[first].range.start..self.spans[last].range.end
            }
            Selection::Text if sentence => self.sentence(offset)?,
            Selection::Text => {
                self.spans[span.syllable.start].range.start
                    ..self.spans[span.syllable.end - 1].range.end
            }
        })
    }

    fn selectable(&self, bounds: Range<usize>) -> Vec<Range<usize>> {
        let start = self.spans.partition_point(|s| s.range.end <= bounds.start);
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for s in self.spans[start..]
            .iter()
            .take_while(|s| s.range.start < bounds.end)
        {
            if s.selection == Selection::None {
                continue;
            }
            if let Some(last) = ranges.last_mut().filter(|r| r.end == s.range.start) {
                last.end = s.range.end;
            } else {
                ranges.push(s.range.clone());
            }
        }
        ranges
    }

    /// 从字素起点查 DOM 位置，拒绝落入代理对或组合字素中间的偏移。
    pub fn position(&self, offset: usize) -> Option<&Position> {
        let i = self
            .spans
            .binary_search_by_key(&offset, |s| s.range.start)
            .ok()?;
        (self.spans[i].syllable.start == i).then_some(&self.spans[i].source)
    }

    pub fn offset(&self, position: &Position) -> Option<usize> {
        self.cluster(position).map(|s| s.range.start)
    }

    fn cluster(&self, position: &Position) -> Option<&Span> {
        let span = self.spans.iter().find(|s| s.source == *position)?;
        Some(&self.spans[span.syllable.start])
    }

    pub(crate) fn cluster_end(&self, span: &Span) -> Position {
        let tail = &self.spans[span.syllable.end - 1];
        let mut end = tail.source.clone();
        end.offset += tail.range.len() as u32;
        end
    }

    /// 精确查找，不跨段落，不把代理对或组合字素切开。返回的范围可直接用于高亮。
    pub fn find_ranges(&self, query: &str) -> Vec<Range<usize>> {
        if query.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        let mut byte = 0;
        let mut offset = 0;
        let length = query.encode_utf16().count();
        for (pos, _) in self.value.match_indices(query) {
            offset += self.value[byte..pos].encode_utf16().count();
            byte = pos;
            let end = offset + length;
            if self.position(offset).is_some()
                && self.paragraph(offset).is_some_and(|p| end <= p.end)
                && (end == self.len || self.position(end).is_some())
            {
                matches.push(offset..end);
            }
        }
        matches
    }

    pub fn rects(&self, range: Range<usize>) -> Option<Vec<Rect>> {
        Some(
            self.spans_in(range)?
                .iter()
                .flat_map(|s| s.rects.iter().cloned())
                .collect(),
        )
    }

    pub(crate) fn spans_in(&self, range: Range<usize>) -> Option<&[Span]> {
        if range.start > range.end
            || [range.start, range.end]
                .iter()
                .any(|&p| p != self.len && self.position(p).is_none())
        {
            return None;
        }
        let start = self.spans.partition_point(|s| s.range.end <= range.start);
        let end = self.spans.partition_point(|s| s.range.start < range.end);
        self.spans.get(start..end)
    }
}

#[derive(Default, Clone)]
pub struct Model {
    pub body: Text,
    pub ruby: Text,
    pub semantics: Vec<crate::semantics::Entry>,
    pub(crate) pieces: crate::semantics::Pieces,
    pub(crate) paths: HashMap<NodeId, String>,
    pub(crate) body_padding: [f64; 4],
    pub(crate) chapter_geometry:
        std::sync::Arc<std::sync::OnceLock<crate::endpoint::chapter::Geometry>>,
}

impl Model {
    pub(crate) fn translated(&self, dx: f64, dy: f64) -> Self {
        let mut model = self.clone();
        let shift = |r: &mut Rect| {
            r.x += dx;
            r.y += dy;
        };
        for text in [&mut model.body, &mut model.ruby] {
            for span in &mut text.spans {
                span.rects.iter_mut().for_each(shift);
            }
        }
        model.pieces.translate(dx, dy);
        for entry in &mut model.semantics {
            shift(&mut entry.bounds);
        }
        model
    }

    pub(crate) fn build(
        dom: &DomTree,
        root: &BoxNode,
        styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> Self {
        Self::with_context(dom, root, styles, crate::semantics::Context::default())
    }

    pub(crate) fn with_context<'a>(
        dom: &DomTree,
        root: &'a BoxNode,
        styles: &BTreeMap<NodeId, ComputedStyle>,
        context: crate::semantics::Context<'a>,
    ) -> Self {
        let mut model = Self::default();
        if let Some(id) = dom.document_element() {
            model.walk(dom, id, root, context, styles, Selection::Text);
        }
        model.pieces.finish(&mut model.semantics);
        model.body.finish_paragraph();
        model.ruby.finish_paragraph();
        model
    }

    fn walk<'a>(
        &mut self,
        dom: &DomTree,
        id: NodeId,
        node: &'a BoxNode,
        mut parent: crate::semantics::Context<'a>,
        styles: &BTreeMap<NodeId, ComputedStyle>,
        inherited: Selection,
    ) {
        let style = styles.get(&id);
        let selection = match style.map(|s| s.user_select) {
            Some(UserSelect::None) => Selection::None,
            Some(UserSelect::All) => {
                if matches!(inherited, Selection::All(_)) {
                    inherited
                } else {
                    Selection::All(id)
                }
            }
            _ => Selection::Text,
        };
        let visible = style.is_none_or(|s| s.visibility == Visibility::Visible);
        let axis = style
            .map(|s| Axis {
                node: id,
                vertical: s.writing_mode.is_vertical()
                    && s.text_combine_upright != TextCombineUpright::All,
                reversed: s.direction == Direction::Rtl,
                annotation: false,
                line_height: match s.line_height {
                    fl_engine::style::LineHeight::Number(n) => n * s.font_size,
                    fl_engine::style::LineHeight::LengthPx(px) => px,
                    fl_engine::style::LineHeight::Normal => 0.,
                },
            })
            .unwrap_or_default();
        self.paths.insert(id, node.path.clone());
        if node.tag == "body" {
            self.body_padding = style.map(|v| v.padding).unwrap_or_default();
        }
        // 双侧注音的第二轨可直接写在 rtc 内。CSS 生成的 ruby-text 也属于
        // 注音，不能进入正文语义、阅读偏移或跨轨搜索。
        let annotation_root = matches!(node.tag.as_str(), "rt" | "rtc")
            || style.is_some_and(|s| s.display == fl_engine::style::Display::RubyText);
        parent.annotation |= annotation_root;
        let paragraph = !parent.annotation
            && matches!(
                node.tag.as_str(),
                "p" | "div"
                    | "li"
                    | "blockquote"
                    | "section"
                    | "article"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "pre"
                    | "td"
                    | "th"
            );
        if paragraph {
            self.body.finish_paragraph();
        }
        let ctx = parent.enter(dom, id, node, paragraph, visible, self);
        if let Some(style) = style {
            ctx.append_generated(self, style.spoken_prefix());
        }
        let annotation = ctx.annotation;
        let axis = Axis { annotation, ..axis };
        if visible && node.tag == "br" && (node.rect.width > 0. || node.rect.height > 0.) {
            ctx.append(self, "\n", &[]);
            let text = if annotation {
                &mut self.ruby
            } else {
                &mut self.body
            };
            text.push(
                "\n",
                Position {
                    path: node.path.clone(),
                    node_index: 0,
                    offset: 0,
                },
                node.fragment_rects(),
                axis,
                selection,
            );
            text.finish_paragraph();
        }
        let mut elements = node.children.iter();
        let mut runs = node.texts.iter().peekable();
        for (index, &child) in dom.node(id).children.iter().enumerate() {
            match &dom.node(child).kind {
                NodeKind::Element { .. }
                    if dom.attr(child, "data-fl-matrix-layer-order").is_none() =>
                {
                    if let Some(next) = elements.next() {
                        self.walk(dom, child, next, ctx, styles, selection)
                    }
                }
                NodeKind::Text(_) if visible => {
                    if let Some(run) = runs.next_if(|run| run.node_index as usize == index) {
                        for cluster in &run.clusters {
                            if cluster.rects.is_empty() || cluster.text.is_empty() {
                                continue;
                            }
                            ctx.append(self, &cluster.text, &cluster.rects);
                            let text = if annotation {
                                &mut self.ruby
                            } else {
                                &mut self.body
                            };
                            text.push(
                                &cluster.text,
                                Position {
                                    path: node.path.clone(),
                                    node_index: run.node_index,
                                    offset: cluster.offset,
                                },
                                &cluster.rects,
                                Axis {
                                    node: child,
                                    ..axis
                                },
                                selection,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(style) = style {
            ctx.append_generated(self, style.spoken_suffix());
        }
        if paragraph {
            self.body.finish_paragraph();
        }
        if annotation_root {
            self.ruby.finish_paragraph();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hit<'a> {
    pub path: &'a str,
    pub href: Option<&'a str>,
    pub image: Option<&'a str>,
    pub position: Option<&'a Position>,
    /// 距点击点更近的字素边界，偏移量沿用源 DOM 文本节点的 UTF-16 单位。
    pub caret: Option<Position>,
}

impl Session {
    /// 先按变换和裁剪命中最上层元素，再取该元素子树内的字素。URL 仅作数据，调用端另行判权。
    pub fn hit(&self, version: Version, x: f64, y: f64) -> Result<Option<Hit<'_>>, Error> {
        let doc = self.current(version)?;
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::InvalidPoint);
        }
        let snap = &doc.snapshot;
        if x < 0. || y < 0. || x >= snap.view.width || y >= snap.view.height {
            return Ok(None);
        }
        Ok(snap
            .text
            .hit(&doc.parsed.dom, &snap.layout.hit_map, x, y, None))
    }
}

// 原生页盒沿 x 轴排成一条带。与首字素归页使用同一判据，避免字形边缘
// 的分数外扩被算到相邻页。连续流无需此过滤。
pub(crate) fn page_owns(b: Rect, r: &Rect) -> bool {
    (b.x..b.x + b.width).contains(&(r.x + r.width / 2.))
        && r.y < b.y + b.height
        && r.y + r.height > b.y
}

impl Model {
    pub(crate) fn track(&self, pos: &Position) -> Option<(&Text, &Span, bool)> {
        if let Some(span) = self.body.cluster(pos) {
            return Some((&self.body, span, false));
        }
        self.ruby.cluster(pos).map(|span| (&self.ruby, span, true))
    }

    /// 先由实际片段选中邻近边缘，再把端点扩展到该轨道的整个正字法音节。
    fn snap_syllable<'a>(&'a self, span: &Span, hit: &mut Hit<'a>) {
        if span.syllable.len() == 1 {
            return;
        }
        let text = if span.axis.annotation {
            &self.ruby
        } else {
            &self.body
        };
        let head = &text.spans[span.syllable.start];
        let after = hit
            .caret
            .as_ref()
            .is_some_and(|p| p.offset > span.source.offset);
        hit.position = Some(&head.source);
        hit.caret = Some(if after {
            text.cluster_end(span)
        } else {
            head.source.clone()
        });
    }

    pub(crate) fn hit<'a>(
        &'a self,
        dom: &'a DomTree,
        map: &fl_engine::transform3d::HitMap,
        x: f64,
        y: f64,
        page: Option<Rect>,
    ) -> Option<Hit<'a>> {
        let id = map.hit_test(x, y)?;
        let path = self.paths.get(&id)?;
        let mut hit = Hit {
            path,
            href: None,
            image: None,
            position: None,
            caret: None,
        };
        let mut current = Some(id);
        while let Some(i) = current {
            match dom.tag_name(i) {
                Some("a") if hit.href.is_none() => hit.href = dom.attr(i, "href"),
                Some("img") if hit.image.is_none() => hit.image = dom.attr(i, "src"),
                _ => {}
            }
            current = dom.node(i).parent;
        }
        let span = self
            .ruby
            .spans
            .iter()
            .chain(&self.body.spans)
            .find_map(|s| {
                let p = &s.source.path;
                if !(path.is_empty()
                    || p == path
                    || p.strip_prefix(path).is_some_and(|v| v.starts_with('/')))
                {
                    return None;
                }
                s.rects.iter().enumerate().find_map(|(i, r)| {
                    if page.is_some_and(|b| !page_owns(b, r)) {
                        return None;
                    }
                    map.caret_after(s.fragment(i), [x, y])
                        .map(|after| (s, after))
                })
            });
        if let Some((s, after)) = span {
            hit.position = Some(&s.source);
            let mut caret = s.source.clone();
            if after {
                caret.offset += s.range.len() as u32;
            }
            hit.caret = Some(caret);
            self.snap_syllable(s, &mut hit);
        }
        Some(hit)
    }
}
