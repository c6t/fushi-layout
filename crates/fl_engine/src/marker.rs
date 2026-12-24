//! CSS Lists 3。列表符号位置由首行基线、标记字体和书写方向决定，不把宿主生成的标签导出到 L1。
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/layout/list/list_marker.cc
//! https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/paint/text_fragment_painter.cc
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::{
    ceil_layout_unit, floor_layout_unit, pick_font_for_cluster, shape_run, ComputedStyle,
    Direction, Display, DisplayItem, LayoutContext, LineHeight, ListStylePosition, ListStyleType,
    LoadedFont, NodeId, PaintRuns, PositionedGlyph, Rect, Scene, ShapeOptions, VExtent,
    WritingMode, IDENTITY,
};
use super::{vertical_line_box::ColumnExtent, InlineItem, InlinePayload};
use crate::text::ShapedRun;

use crate::{
    style::{generated::Piece, image_style::ImageValue, TextTransform},
    writing_modes::{self, FontBaseline},
};

#[derive(Clone, Copy)]
struct MarkerImage<'a> {
    image: &'a ImageValue,
    width: f64,
    height: f64,
}

enum Part<'a> {
    Text { run: ShapedRun, upright: bool },
    Image(MarkerImage<'a>),
}

impl Part<'_> {
    fn advance(&self, vertical: bool) -> f64 {
        match self {
            Self::Text { run, .. } => run.total_advance,
            Self::Image(image) if vertical => image.height,
            Self::Image(image) => image.width,
        }
    }
}

enum Marker<'a> {
    Content {
        parts: Vec<Part<'a>>,
        advance: f64,
        gap: f64,
    },
    Bullet {
        shape: ListStyleType,
        ascent: f64,
    },
    Disclosure {
        open: bool,
        size: f64,
    },
}

impl Marker<'_> {
    fn inside_advance(&self, style: &ComputedStyle) -> f64 {
        match self {
            Self::Content { advance, gap, .. } => advance + gap,
            Self::Bullet { ascent, .. } => {
                bullet_size(*ascent) + 1. + floor_layout_unit(style.font_size)
            }
            Self::Disclosure { size, .. } => size + floor_layout_unit(style.font_size * 0.4),
        }
    }
}

fn disclosure_size(style: &ComputedStyle) -> f64 {
    floor_layout_unit(style.font_size * 0.66)
}
fn bullet_size(ascent: f64) -> f64 {
    ((ascent * 2. / 3.).floor() + 1.).div_euclid(2.)
}
/// 默认 list-style-image 的行末间隙不属于作者的 content 图片。
const MARKER_PADDING: f64 = 7.;

/// 在同一段内对所有文字和图片应用 UAX #9。占位符只用来求层级，
/// 图片由其插入位置识别，不把作者输入的 U+FFFC 当成图片。
#[derive(Default)]
struct Content<'a> {
    text: String,
    images: Vec<(usize, MarkerImage<'a>)>,
}

impl<'a> Content<'a> {
    fn push_text(&mut self, text: &str, style: &ComputedStyle, lang: Option<&str>) {
        if style.text_transform == TextTransform::None {
            self.text.push_str(text);
        } else {
            for part in crate::case_map::transform_text_node(
                &crate::text::segment_graphemes(text),
                style.text_transform,
                lang,
            ) {
                self.text.push_str(&part);
            }
        }
    }

    fn push_image(&mut self, image: MarkerImage<'a>) {
        self.images.push((self.text.len(), image));
        self.text.push('\u{fffc}');
    }
}

struct Segment<'a> {
    range: Range<usize>,
    font: &'a LoadedFont,
    upright: bool,
}

impl LayoutContext<'_> {
    /// 字素簇的字体回退与 UAX #50 朝向共同决定分段。层级边界另在整形前切开。
    fn marker_segments(
        &self,
        style: &ComputedStyle,
        text: &str,
        bytes: Range<usize>,
    ) -> Vec<Segment<'_>> {
        let mut out: Vec<Segment<'_>> = Vec::new();
        for (at, cluster) in text[bytes.clone()].grapheme_indices(true) {
            let Some(font) = pick_font_for_cluster(self.fonts, &style.font_family, cluster) else {
                continue;
            };
            let upright = cluster
                .chars()
                .next()
                .is_some_and(|c| writing_modes::is_upright_in_vertical(style, c));
            let start = bytes.start + at;
            let end = start + cluster.len();
            match out.last_mut() {
                Some(last)
                    if std::ptr::eq(last.font, font)
                        && last.upright == upright
                        && last.range.end == start =>
                {
                    last.range.end = end
                }
                _ => out.push(Segment {
                    range: start..end,
                    font,
                    upright,
                }),
            }
        }
        out
    }

    fn shape_marker<'s>(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        content: Content<'s>,
    ) -> Option<Marker<'s>> {
        let Content { text, images } = content;
        let lang = self.dom.effective_lang(id);
        let levels = bidi_levels(&text, style.direction == Direction::Rtl);
        let mut shaped = Vec::new();
        let mut start = 0;
        for (end, image) in images
            .into_iter()
            .map(|(i, image)| (i, Some(image)))
            .chain(std::iter::once((text.len(), None)))
        {
            for segment in self.marker_segments(style, &text, start..end) {
                for (range, level) in split_by_level(segment.range, &levels) {
                    let run = shape_run(
                        &text[range.clone()],
                        segment.font,
                        ShapeOptions {
                            font_size: self.subrun_effective_font_size(style, &segment.font.family),
                            font_weight: style.font_weight,
                            rtl: level % 2 == 1,
                            vertical: segment.upright,
                            lang: lang.as_deref(),
                            letter_spacing: style.letter_spacing,
                            word_spacing: style.word_spacing,
                            han_kerning: false,
                            prev_char: text[..range.start].chars().next_back(),
                            next_char: text[range.end..].chars().next(),
                            extra_features: &[],
                            font: crate::font_features::FontContext::new(style, self.fonts),
                        },
                    );
                    shaped.push((
                        level,
                        Part::Text {
                            run,
                            upright: segment.upright,
                        },
                    ));
                }
            }
            if let Some(image) = image {
                shaped.push((levels[end], Part::Image(image)));
                start = end + '\u{fffc}'.len_utf8();
            }
        }
        if shaped.is_empty() {
            return None;
        }
        let parts = reorder_visual(shaped);
        let advance = ceil_layout_unit(
            parts
                .iter()
                .map(|part| part.advance(style.writing_mode.is_vertical()))
                .sum(),
        );
        Some(Marker::Content {
            parts,
            advance,
            gap: 0.,
        })
    }

    /// CSS Lists 3 §3.2 依次选择显式 content、默认图片和列表类型。只有默认
    /// 图片缺失时才回退到列表类型，显式空内容或未解码的图片不会复活默认标记。
    fn marker_for<'s>(&self, id: NodeId, style: &'s ComputedStyle) -> Option<Marker<'s>> {
        let (marker, explicit) = style.marker_content();
        let mut content = Content::default();
        let lang = self.dom.effective_lang(id);
        if let Some(text) = explicit {
            for piece in text.pieces() {
                match piece {
                    Piece::Text(value) => content.push_text(value, marker, lang.as_deref()),
                    Piece::Image(image) => {
                        if let Some(img) = self.marker_image(marker, image) {
                            content.push_image(img);
                        }
                    }
                }
            }
            return self.shape_marker(id, marker, content);
        }
        if let Some(image) = style
            .list_style_image
            .as_deref()
            .and_then(|v| self.marker_image(marker, v))
        {
            let part = Part::Image(image);
            return Some(Marker::Content {
                advance: part.advance(style.writing_mode.is_vertical()),
                parts: vec![part],
                gap: MARKER_PADDING,
            });
        }
        if let Some(text) = style.marker_string.as_deref() {
            content.push_text(text, marker, lang.as_deref());
        } else if let Some((text, suffix)) = &style.marker_counter {
            content.push_text(&format!("{text}{suffix}"), marker, lang.as_deref());
        } else {
            return self.graphic_marker(marker, &style.list_style_type);
        }
        self.shape_marker(id, marker, content)
    }

    fn graphic_marker(
        &self,
        style: &ComputedStyle,
        kind: &ListStyleType,
    ) -> Option<Marker<'static>> {
        match kind {
            ListStyleType::DisclosureOpen | ListStyleType::DisclosureClosed => {
                Some(Marker::Disclosure {
                    open: *kind == ListStyleType::DisclosureOpen,
                    size: disclosure_size(style),
                })
            }
            ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => {
                Some(Marker::Bullet {
                    shape: kind.clone(),
                    ascent: self.resolve_font_metrics(style).ascent,
                })
            }
            _ => None,
        }
    }
    /// 图片标记的地址与尺寸。Blink `LayoutListMarkerImage`：有固有尺寸时取固有尺寸，
    /// 否则按默认对象尺寸（边长为标记字体 ascent 的一半的正方形）求具体尺寸；
    /// 图片无法解码时回退到 `list-style-type`（返回 `None`）。
    fn marker_image<'s>(
        &self,
        marker: &ComputedStyle,
        image: &'s ImageValue,
    ) -> Option<MarkerImage<'s>> {
        let side = self.resolve_font_metrics(marker).ascent / 2.;
        if image.gradient(self.dpr).is_some() {
            return Some(MarkerImage {
                image,
                width: side,
                height: side,
            });
        }
        let (url, density) = image.pick(self.dpr)?;
        let (w, h, ratio) = crate::images::data_url_intrinsic(url)?;
        let (w, h) = (w.map(|v| v / density), h.map(|v| v / density));
        let (w, h) = match (w, h, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) if r > 0. => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (Some(w), None, _) => (w, side),
            (None, Some(h), _) => (side, h),
            // 只有比例：在默认正方形内按 contain 适配。
            (None, None, Some(r)) if r > 0. => {
                if r >= 1. {
                    (side, side / r)
                } else {
                    (side * r, side)
                }
            }
            _ => (side, side),
        };
        Some(MarkerImage {
            image,
            width: w,
            height: h,
        })
    }

    /// 分块时由流内第一个节点确定标记归属。忽略脱流节点，逐层展开无盒的
    /// display:contents。首个块盒之前单独生成的空匿名行也须带上标记。
    pub(super) fn starts_vertical_list(&self, id: NodeId, children: &[NodeId]) -> bool {
        let style = self.style(id);
        if style.display != Display::ListItem
            || style.list_style_position != ListStylePosition::Inside
        {
            return false;
        }
        let direct = &self.dom.node(id).children;
        children.is_empty()
            || direct.first() == children.first()
            || self.first_flow_child(direct) == children.first().copied()
    }

    fn first_flow_child(&self, children: &[NodeId]) -> Option<NodeId> {
        children.iter().find_map(|&id| {
            if self.is_out_of_flow(id) {
                return None;
            }
            let node = self.dom.node(id);
            if matches!(node.kind, super::NodeKind::Element { .. })
                && self.style(id).display == Display::Contents
            {
                self.first_flow_child(&node.children)
            } else {
                Some(id)
            }
        })
    }

    /// 正文和注音已按整段对齐。若首列标记越过网格，按其实际左右伸展扩充
    /// 到完整格，不缩减正文所需的任一侧，也不改变后续列间距。
    pub(super) fn fit_marker_to_grid(
        &self,
        id: NodeId,
        items: &[InlineItem],
        mut extents: Vec<ColumnExtent>,
        mut widths: Vec<f64>,
    ) -> (Vec<ColumnExtent>, Vec<f64>) {
        let style = self.style(id);
        if style.line_snap == crate::style::LineSnap::None
            || !items
                .first()
                .is_some_and(|it| matches!(it.payload, InlinePayload::ListMarker { .. }))
        {
            return (extents, widths);
        }
        let grid_step = self.resolve_line_grid_step(id, style);
        if let (Some(first), Some(width)) = (extents.first_mut(), widths.first_mut()) {
            let (over, under) =
                self.vertical_marker_extent(id, writing_modes::font_baseline(style));
            if over > first.over || under > first.under {
                (first.over, first.under) = crate::line_grid::snap_line_box_to_grid(
                    first.over.max(over),
                    first.under.max(under),
                    0.,
                    0.,
                    grid_step,
                    style.line_snap,
                );
                *width = first.width();
            }
        }
        (extents, widths)
    }

    pub(super) fn inside_marker_width(&self, id: NodeId) -> Option<f64> {
        let style = self.style(id);
        if style.display != Display::ListItem
            || style.list_style_position != ListStylePosition::Inside
        {
            return None;
        }
        let advance = self
            .marker_for(id, style)?
            .inside_advance(style.marker_content().0);
        (advance > 0.).then_some(advance)
    }

    /// 横排图片的下缘与基线对齐。normal 行高还须容纳实际用到的回退字体。
    pub(super) fn include_marker_extent(
        &self,
        id: NodeId,
        inside: bool,
        natural: bool,
        ext: &mut VExtent,
    ) {
        let style = self.style(id);
        if !inside && style.list_style_position != ListStylePosition::Outside {
            return;
        }
        let Some(spec) = self.marker_for(id, style) else {
            return;
        };
        let (marker, _) = style.marker_content();
        let mut used = if natural {
            let metrics = self.resolve_font_metrics(marker);
            VExtent {
                ascent: metrics.ascent,
                descent: metrics.descent,
            }
        } else {
            self.box_extent(marker)
        };
        if let Marker::Content { parts, .. } = spec {
            let primary = self.fonts.primary_font(&marker.font_family);
            for part in parts {
                match part {
                    Part::Image(image) => used.ascent = used.ascent.max(image.height),
                    Part::Text { run, .. } if marker.line_height == LineHeight::Normal => {
                        if let Some(font) = self
                            .fonts
                            .get(&run.font_family)
                            .filter(|f| !primary.is_some_and(|p| std::ptr::eq(p, *f)))
                        {
                            used.unite(Self::used_font_extent(
                                font,
                                self.subrun_effective_font_size(marker, &run.font_family),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if inside {
            ext.unite(used);
        } else {
            ext.ascent = ext.ascent.max(used.ascent);
        }
    }

    /// 竖排图片的物理宽度决定列的左右伸展，物理高度只参与列内的行进量。
    pub(super) fn vertical_marker_extent(&self, id: NodeId, baseline: FontBaseline) -> (f64, f64) {
        let style = self.style(id);
        let (marker, _) = style.marker_content();
        let (mut over, mut under) = self.vertical_box_height(marker, baseline);
        // 绘制原点跟随根行内盒的字面中线，列伸展却从主基线量起。
        // 侧排字母基线和奇数像素字面都可能偏离中线，两侧要分开换算。
        let (root_over, root_under) = self.vertical_text_height(style, baseline);
        let offset = (root_over - root_under) / 2.;
        if let Some(Marker::Content { parts, .. }) = self.marker_for(id, style) {
            for part in parts {
                if let Part::Image(image) = part {
                    over = over.max(image.width / 2. + offset);
                    under = under.max(image.width / 2. - offset);
                }
            }
        }
        (over, under)
    }

    fn marker_position(&self, id: NodeId, rect: Rect, inside: bool, advance: f64) -> Position {
        let style = self.style(id);
        let reversed = writing_modes::inline_axis_direction(style) == Direction::Rtl;
        let (delta, baseline) = self.marker_edges.get(&id).copied().unzip();
        let padding = self
            .resolved_insets
            .get(&id)
            .map_or(style.padding, |pair| pair.0);
        let inset = |side: usize| style.border_width[side] + padding[side];
        let left = rect.x + inset(3);
        let right = rect.x + rect.width - inset(1);
        let top = rect.y + inset(0);
        let bottom = rect.y + rect.height - inset(2);
        let (edge, cross) = if style.writing_mode.is_vertical() {
            let center = baseline.unwrap_or_else(|| self.resolve_line_height(style) / 2.);
            let cross = if style.writing_mode == WritingMode::VerticalLr {
                left + center
            } else {
                right - center
            };
            let edge = match (inside, delta) {
                (true, Some(y)) => top + y + if reversed { advance } else { 0. },
                _ if reversed => bottom,
                _ => top,
            };
            (edge, cross)
        } else {
            let ascent = baseline.unwrap_or_else(|| {
                let fm = self.resolve_font_metrics(style);
                fm.ascent + ((self.resolve_line_height(style) - fm.line_height_normal) / 2.).floor()
            });
            let edge = delta.unwrap_or_default() + if reversed { right } else { left };
            (edge, top + ascent)
        };
        Position {
            edge,
            cross,
            inside,
            reversed,
            mode: style.writing_mode,
        }
    }

    pub(super) fn paint_marker(&self, id: NodeId, rect: Rect, scene: &mut Scene) {
        let style = self.style(id);
        let implicit = self.dom.tag_name(id) == Some("details")
            && !self
                .dom
                .node(id)
                .children
                .iter()
                .any(|&c| self.dom.tag_name(c) == Some("summary"));
        let (marker, _) = style.marker_content();
        let spec = if implicit {
            Marker::Disclosure {
                open: self.dom.attr(id, "open").is_some(),
                size: disclosure_size(marker),
            }
        } else if style.display == Display::ListItem {
            let Some(spec) = self.marker_for(id, style) else {
                return;
            };
            spec
        } else {
            return;
        };
        let inside = implicit || style.list_style_position == ListStylePosition::Inside;
        let advance = spec.inside_advance(marker);
        let pos = self.marker_position(id, rect, inside, advance);
        self.record_marker_speech(scene, id, marker, pos, &spec);
        self.paint_marker_body(scene, id, marker, pos, spec);
        if implicit {
            let mut label = Content::default();
            label.push_text("Details", marker, self.dom.effective_lang(id).as_deref());
            if let Some(line) = self.shape_marker(id, marker, label) {
                let edge = if pos.reversed {
                    pos.edge - advance
                } else {
                    pos.edge + advance
                };
                self.paint_marker_body(scene, id, marker, Position { edge, ..pos }, line);
            }
        }
    }

    /// 朗读只取实际排入首行的标记。默认图片加载成功时不重复读出备用序号。
    fn record_marker_speech(
        &self,
        scene: &mut Scene,
        id: NodeId,
        style: &ComputedStyle,
        pos: Position,
        spec: &Marker<'_>,
    ) {
        let Marker::Content {
            parts,
            advance,
            gap,
        } = spec
        else {
            return;
        };
        let image = parts.iter().any(|part| matches!(part, Part::Image(_)));
        let Some(text) = self.style(id).spoken_marker(image) else {
            return;
        };
        let mut over = 0_f64;
        let mut under = 0_f64;
        for part in parts {
            let (a, b) = match part {
                Part::Image(img) if pos.mode.is_vertical() => (img.width / 2., img.width / 2.),
                Part::Image(img) => (img.height, 0.),
                Part::Text { .. } if pos.mode.is_vertical() => {
                    (style.font_size / 2., style.font_size / 2.)
                }
                Part::Text { .. } => {
                    let metrics = self.resolve_font_metrics(style);
                    (metrics.ascent, metrics.descent)
                }
            };
            over = over.max(a);
            under = under.max(b);
        }
        let start = pos.start(*advance, *gap);
        let rect = if pos.mode.is_vertical() {
            pos.image(start, over + under, *advance)
        } else {
            pos.image(start, *advance, over + under)
        };
        let rect = if pos.mode.is_vertical() {
            rect
        } else {
            Rect {
                y: rect.y + under,
                ..rect
            }
        };
        scene.speech.entry(id).or_default().set_marker(text, rect);
    }

    fn paint_marker_body(
        &self,
        scene: &mut Scene,
        id: NodeId,
        style: &ComputedStyle,
        pos: Position,
        spec: Marker<'_>,
    ) {
        let visible = style.font_size > 0. && style.color[3] != 0;
        match spec {
            Marker::Content {
                parts,
                advance,
                gap,
            } => {
                let start = pos.start(advance, gap);
                let backward = writing_modes::is_inline_reversed(style);
                let mut cursor = if backward { start + advance } else { start };
                for part in parts {
                    let size = part.advance(pos.mode.is_vertical());
                    match part {
                        Part::Image(image) => {
                            let at = if backward { cursor - size } else { cursor };
                            self.paint_marker_image(
                                scene,
                                style,
                                image,
                                pos.image(at, image.width, image.height),
                            );
                        }
                        Part::Text { run, upright } if visible => {
                            self.paint_marker_run(scene, id, style, pos.at(cursor), run, upright);
                        }
                        _ => {}
                    }
                    cursor += if backward { -size } else { size };
                }
            }
            Marker::Disclosure { open, size } if visible => {
                pos.disclosure(scene, open, size, style.color)
            }
            Marker::Bullet { shape, ascent } if visible => {
                pos.bullet(scene, shape, ascent, style.color)
            }
            _ => {}
        }
    }

    fn paint_marker_image(
        &self,
        scene: &mut Scene,
        style: &ComputedStyle,
        image: MarkerImage<'_>,
        bounds: Rect,
    ) {
        if let Some((url, _)) = image.image.pick(self.dpr) {
            scene.image(url, bounds);
        } else {
            let style = style.generated_image_style(image.image, self.dpr);
            crate::style::gradient::enqueue(
                scene,
                &style,
                bounds,
                [[0.; 2]; 4],
                false,
                [self.viewport_width, self.viewport_height],
            );
        }
    }

    fn paint_marker_run(
        &self,
        scene: &mut Scene,
        id: NodeId,
        style: &ComputedStyle,
        pos: Position,
        run: ShapedRun,
        upright: bool,
    ) {
        let vertical = pos.mode.is_vertical();
        let sideways = vertical && !upright;
        let linear = if sideways {
            writing_modes::sideways_linear(style)
        } else {
            IDENTITY
        };
        let linear = self.glyph_transform(style, &run.font_family, linear);
        let em = self.subrun_effective_font_size(style, &run.font_family);
        let size = crate::fonts::cached_font_size(em);
        let face = self
            .fonts
            .get(&run.font_family)
            .filter(|_| upright && size > 0.)
            .and_then(|font| font.ttf_face(style.font_weight))
            .filter(|f| f.tables().vmtx.is_some() && f.tables().vorg.is_none());
        let sign = if writing_modes::is_inline_reversed(style) {
            -1.
        } else {
            1.
        };
        let baseline = if sideways {
            let m = self.resolve_font_metrics(style);
            super::snap_layout_unit(pos.cross + sign * (m.descent - m.ascent) / 2.)
        } else if vertical {
            super::snap_layout_unit(pos.cross)
        } else {
            (pos.cross + 0.5).floor()
        };
        let mut cursor = pos.edge;
        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        let mut sizes = Vec::with_capacity(run.glyphs.len());
        for g in run.glyphs {
            let (x, y) = if upright {
                (
                    baseline + g.x_offset,
                    cursor + g.vertical_origin(face.as_ref(), g.synthetic_size.unwrap_or(size)),
                )
            } else if sideways {
                (baseline + sign * g.y_offset, cursor + g.x_offset)
            } else {
                (cursor + g.x_offset, baseline - g.y_offset)
            };
            glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                x,
                y,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            sizes.push(g.synthetic_size);
            cursor += g.inline_advance(upright);
        }
        let mut runs = PaintRuns::default();
        for (font_size, glyphs) in crate::font_features::group_by_size(glyphs, &sizes, em) {
            runs.push_linear(
                id,
                linear,
                DisplayItem::GlyphRun {
                    font_family: run.font_family.clone(),
                    font_size,
                    font_weight: style.font_weight,
                    color: style.color,
                    baseline_y: baseline,
                    glyphs,
                    source: crate::style::paint_color::PaintColor::from_color(
                        style.current_color(),
                    )
                    .source,
                },
            );
        }
        // 标记在列排完后绘制。与正文一样在合成斜体之后镜像原点和线性变换。
        if writing_modes::is_inline_reversed(style) {
            runs.mirror_y_from(0, 2. * pos.edge);
        }
        scene.text_shadowed(&mut runs, id, &style.used_text_shadows());
    }
}

/// 统一以物理行内坐标记录锚点。outside 向行首外侧伸展，inside 向行末伸展。
#[derive(Clone, Copy)]
struct Position {
    edge: f64,
    cross: f64,
    inside: bool,
    reversed: bool,
    mode: WritingMode,
}

impl Position {
    fn at(self, edge: f64) -> Self {
        Self { edge, ..self }
    }

    fn start(self, size: f64, gap: f64) -> f64 {
        let gap = if self.inside { 0. } else { gap };
        if self.inside == self.reversed {
            self.edge - size - gap
        } else {
            self.edge + gap
        }
    }

    fn image(self, at: f64, width: f64, height: f64) -> Rect {
        if self.mode.is_vertical() {
            Rect {
                x: self.cross - width / 2.,
                y: at,
                width,
                height,
            }
        } else {
            Rect {
                x: at,
                y: self.cross - height,
                width,
                height,
            }
        }
    }

    fn disclosure(self, scene: &mut Scene, open: bool, size: f64, color: [u8; 4]) {
        let mut bounds = self.image(self.start(size, 8.), size, size);
        if !self.mode.is_vertical() {
            bounds.y = (self.cross + 0.5).floor() - size;
        }
        // 展开时指向块末，折叠时指向行末。sideways-lr 的物理行末与 vertical-lr 相反。
        let path = match (self.mode, open, self.reversed) {
            (WritingMode::HorizontalTb, true, _)
            | (WritingMode::VerticalLr | WritingMode::VerticalRl, false, false) => {
                "M0 0.07 L0.5 0.93 L1 0.07 Z"
            }
            (WritingMode::VerticalRl, true, _) | (WritingMode::HorizontalTb, false, true) => {
                "M1 0 L0.14 0.5 L1 1 Z"
            }
            (WritingMode::VerticalLr, true, _) | (WritingMode::HorizontalTb, false, false) => {
                "M0 0 L0.86 0.5 L0 1 Z"
            }
            _ => "M0 0.93 L0.5 0.07 L1 0.93 Z",
        };
        triangle(scene, bounds, path, color)
    }

    fn bullet(self, scene: &mut Scene, shape: ListStyleType, ascent: f64, color: [u8; 4]) {
        let offset = (ascent * 2. / 3.).floor();
        let size = bullet_size(ascent);
        let mut bounds = self.image(self.start(size, offset + MARKER_PADDING - size), size, size);
        if !self.mode.is_vertical() {
            bounds.y = self.cross - ascent + ((ascent - offset) * 1.5).floor();
        }
        bounds.x = bounds.x.round();
        bounds.y = bounds.y.round();
        if shape == ListStyleType::Square {
            scene.box_item(bounds, [[0.; 2]; 4], None, color);
            return;
        }
        let stroke = if shape == ListStyleType::Circle {
            bounds.x -= 0.5;
            bounds.y -= 0.5;
            bounds.width += 1.;
            bounds.height += 1.;
            Some([1.; 4])
        } else {
            None
        };
        scene.box_item(bounds, [[bounds.width * 0.5; 2]; 4], stroke, color);
    }
}

/// 用受控内嵌矢量资源承载三角形，避免透明位图预合成使边缘再次量化。
/// 图元坐标与方向由排版端给出，不包含页面提供的 URL、脚本或 XML 文本。
fn triangle(scene: &mut Scene, rect: Rect, path: &str, [r, g, b, a]: [u8; 4]) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    // 标记不应沿三角形本身的外框再裁剪一次。保留透明边距，使 SVG 视口
    // 裁剪与路径的抗锯齿像素互不重叠，图元仍占据原来的排版位置。
    let rect = Rect {
        x: rect.x - rect.width / 2.,
        y: rect.y - rect.height / 2.,
        width: rect.width * 2.,
        height: rect.height * 2.,
    };
    let alpha = f64::from(a) / 255.;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2" viewBox="-0.5 -0.5 2 2" preserveAspectRatio="none"><path d="{path}" fill="#{r:02x}{g:02x}{b:02x}" fill-opacity="{alpha}"/></svg>"##
    );
    scene.image(
        &format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
        rect,
    );
}

/// 标记文字每个字节的双向嵌入层级（段落方向由标记的 `direction` 给定）。
fn bidi_levels(text: &str, rtl: bool) -> Vec<u8> {
    let base = if rtl {
        unicode_bidi::Level::rtl()
    } else {
        unicode_bidi::Level::ltr()
    };
    let info = unicode_bidi::BidiInfo::new(text, Some(base));
    info.levels.iter().map(|l| l.number()).collect()
}

/// 把字节区间按层级切成层级不变的子区间。
fn split_by_level(range: Range<usize>, levels: &[u8]) -> Vec<(Range<usize>, u8)> {
    let mut out: Vec<(Range<usize>, u8)> = Vec::new();
    for i in range {
        let level = levels.get(i).copied().unwrap_or(0);
        match out.last_mut() {
            Some((r, l)) if *l == level && r.end == i => r.end = i + 1,
            _ => out.push((i..i + 1, level)),
        }
    }
    out
}

/// UAX #9 L2：从最高层级到最低奇数层级，依次把层级不低于它的连续段整体反转。
fn reorder_visual<T>(mut runs: Vec<(u8, T)>) -> Vec<T> {
    let max = runs.iter().map(|(l, _)| *l).max().unwrap_or(0);
    let min_odd = runs
        .iter()
        .map(|(l, _)| *l)
        .filter(|l| l % 2 == 1)
        .min()
        .unwrap_or(max + 1);
    let mut level = max;
    while level >= min_odd && level > 0 {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].0 >= level {
                let start = i;
                while i < runs.len() && runs[i].0 >= level {
                    i += 1;
                }
                runs[start..i].reverse();
            } else {
                i += 1;
            }
        }
        level -= 1;
    }
    runs.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod bidi_tests {
    use super::*;

    #[test]
    fn rtl_decimal_marker_puts_the_suffix_visually_left() {
        // 「1. 」在 RTL 段落里：数字层级 2，句点与空格层级 1。
        let text = "1. ";
        let levels = bidi_levels(text, true);
        assert_eq!(levels, [2, 1, 1]);
        let runs = split_by_level(0..text.len(), &levels);
        assert_eq!(runs, [(0..1, 2), (1..3, 1)]);
        // 视觉次序：后缀在左、数字在右（CfT 158 实测「.1」）。
        let visual = reorder_visual(runs.into_iter().map(|(r, l)| (l, &text[r])).collect());
        assert_eq!(visual, [". ", "1"]);
        // LTR 标记保持逻辑次序。
        let levels = bidi_levels(text, false);
        let runs = split_by_level(0..text.len(), &levels);
        let visual = reorder_visual(runs.into_iter().map(|(r, l)| (l, &text[r])).collect());
        assert_eq!(visual, ["1. "]);
    }
}
