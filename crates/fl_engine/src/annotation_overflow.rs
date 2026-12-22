//! 横排行盒的注解溢出，对齐 Blink `ComputeAnnotationOverflow` 与
//! `RubyBlockPositionCalculator::ComputeRelativeOffsets`（`ruby_utils.cc`）：
//! - 行内内容的上下界取各文本项（含 ruby 基文）的 em 盒，不取段落支柱；
//! - 同一行同侧的注音共用一条基线：基文 em 盒取该侧全部 ruby 柱基文的并集，注音高度取全部
//!   注音 em 盒的并集；基文没有 em 盒（只有块级内容或字号为 0）时改用行盒度量；
//! - 内容高度不足段落字号时视作空行，上下界取半行距处；没有注解或着重号的一侧不越出行盒。

use super::{
    floor_layout_unit, visible_ruby_text, InlineItem, InlinePayload, LayoutContext, NodeId, VExtent,
};

/// 一行的注解溢出与留白。
pub(super) struct LineAnnotationOverflow {
    /// 内容上界到行盒顶边的距离；负值为向上溢出量（Blink `space_over` / `-overflow_over`）。
    pub start: f64,
    /// 行盒底边到内容下界的距离；负值为向下溢出量（Blink `space_under` / `-overflow_under`）。
    pub end: f64,
    /// 上侧有注音或着重号。
    pub has_over: bool,
    /// 下侧有注音或着重号。
    pub has_under: bool,
    /// 上置注音基线相对行基线的偏移（向下为正）。
    pub over_offset: Option<f64>,
    /// 下置注音基线相对行基线的偏移（向下为正）。
    pub under_offset: Option<f64>,
}

/// Blink 控制项：制表符与零宽空格不参与内容上下界。
fn is_control_text(it: &InlineItem) -> bool {
    it.shaped_text
        .chars()
        .all(|c| matches!(c, '\t' | '\u{200B}'))
}

/// 一侧注音的累积量。
#[derive(Default)]
struct SideAccum {
    /// 该侧存在 ruby 柱。
    present: bool,
    /// 该侧全部 ruby 柱基文 em 盒的并集（相对行基线）。
    base: Option<VExtent>,
    /// 该侧全部首层注音 em 盒的并集。
    rt: Option<VExtent>,
    /// 同侧显式叠放第二层注音（`<rtc>` 与 `<rt>` 同侧）的外推高度。
    outer_rt: f64,
    /// 该侧 ruby 柱基文上同侧着重号的最大高度。
    base_emphasis: f64,
}

impl SideAccum {
    fn rt_height(&self) -> f64 {
        self.rt.map_or(0.0, |rt| rt.ascent + rt.descent) + self.outer_rt
    }
}

fn unite_opt(slot: &mut Option<VExtent>, other: VExtent) {
    match slot {
        Some(cur) => cur.unite(other),
        None => *slot = Some(other),
    }
}

impl LayoutContext<'_> {
    /// 文本项相对行基线的 em 盒（Blink `ComputeEmHeight` / `AdjustTextOverUnderOffsetsForEmHeight`），
    /// 以及同侧着重号的高度与是否在下侧。控制字符与空项返回 `None`。
    fn text_em_extent(
        &self,
        it: &InlineItem,
        container: NodeId,
    ) -> Option<(VExtent, Option<(f64, bool)>)> {
        if !it.is_plain_text() || it.shaped_text.is_empty() || is_control_text(it) {
            return None;
        }
        let style = self.style(it.owner_elem);
        let em = self.ruby_em_box(style);
        let shift = self.inline_shift(it.owner_elem, container, None);
        let extent = VExtent {
            ascent: em.ascent + shift,
            descent: em.descent - shift,
        };
        // 着重号高度沿用绘制端的半字号标记盒（按整像素向外取整）。
        let emphasis = style.text_emphasis.as_ref().map(|_| {
            let under = if style.writing_mode.is_vertical() {
                style.emphasis_left
            } else {
                style.emphasis_under
            };
            ((style.font_size / 2.0).ceil(), under)
        });
        Some((extent, emphasis))
    }

    /// Blink `ComputeAnnotationOverflow`（横排）。`line` 为行盒度量（含半行距），
    /// `line_font_size` 为段落字号。
    pub(super) fn horizontal_annotation_overflow(
        &self,
        line_items: &[InlineItem],
        container: NodeId,
        line: VExtent,
        line_font_size: f64,
    ) -> LineAnnotationOverflow {
        // 第一遍：按 ruby 位置汇总基文与注音的 em 盒（`RubyBlockPositionCalculator`）。
        let mut over = SideAccum::default();
        let mut under = SideAccum::default();
        // 整行文本的同侧着重号高度（`ComputeLevelEmphasisHeights`）。
        let mut line_emphasis_over: f64 = 0.0;
        let mut line_emphasis_under: f64 = 0.0;
        let note_emphasis = |emphasis: Option<(f64, bool)>, over: &mut f64, under: &mut f64| {
            if let Some((height, is_under)) = emphasis {
                if is_under {
                    *under = under.max(height);
                } else {
                    *over = over.max(height);
                }
            }
        };
        for it in line_items {
            match &it.payload {
                InlinePayload::Text { .. } => {
                    if let Some((_, emphasis)) = self.text_em_extent(it, container) {
                        note_emphasis(emphasis, &mut line_emphasis_over, &mut line_emphasis_under);
                    }
                }
                InlinePayload::RubyColumn {
                    ruby_elem,
                    base_items,
                    rt_elem,
                    rt_items,
                    rtc_elem,
                    rtc_items,
                    ..
                } => {
                    let (rt_under, rtc_side) =
                        self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
                    let side = self
                        .inter_character_width(base_items, *rt_elem, rt_items)
                        .is_some();
                    let has_over_ann = (!side && rt_elem.is_some() && !rt_under)
                        || rtc_side.is_some_and(|(under_side, _)| !under_side);
                    let has_under_ann = (rt_elem.is_some() && rt_under)
                        || rtc_side.is_some_and(|(under_side, _)| under_side);
                    if has_over_ann {
                        over.present = true;
                    }
                    if has_under_ann {
                        under.present = true;
                    }
                    for base in base_items {
                        if let Some((extent, emphasis)) = self.text_em_extent(base, container) {
                            if extent.ascent + extent.descent > 0.0 {
                                if has_over_ann {
                                    unite_opt(&mut over.base, extent);
                                }
                                if has_under_ann {
                                    unite_opt(&mut under.base, extent);
                                }
                            }
                            if let Some((height, emphasis_under)) = emphasis {
                                if emphasis_under && has_under_ann {
                                    under.base_emphasis = under.base_emphasis.max(height);
                                } else if !emphasis_under && has_over_ann {
                                    over.base_emphasis = over.base_emphasis.max(height);
                                }
                            }
                            note_emphasis(
                                emphasis,
                                &mut line_emphasis_over,
                                &mut line_emphasis_under,
                            );
                        }
                    }
                    if let Some(rt) = rt_elem.as_ref().filter(|_| !side) {
                        let visible = visible_ruby_text(rt_items);
                        if visible.iter().any(InlineItem::is_plain_text) {
                            let side = if rt_under { &mut under } else { &mut over };
                            unite_opt(&mut side.rt, self.ruby_run_extent(visible, *rt));
                        }
                    }
                    if let (Some(rtc), Some((rtc_under, stacked_same_side))) = (rtc_elem, rtc_side)
                    {
                        let visible = visible_ruby_text(rtc_items);
                        if visible.iter().any(InlineItem::is_plain_text) {
                            let ext = self.ruby_run_extent(visible, *rtc);
                            let side = if rtc_under { &mut under } else { &mut over };
                            if stacked_same_side {
                                side.outer_rt = side.outer_rt.max(ext.ascent + ext.descent);
                            } else {
                                unite_opt(&mut side.rt, ext);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // 基层 em 盒：有上置注音时优先取上置柱基文，否则取下置柱基文；高度为零时用行盒度量。
        let node = over
            .base
            .or(under.base)
            .filter(|n| n.ascent + n.descent > 0.0)
            .unwrap_or(line);

        let baseline = line.ascent;
        let line_height = line.ascent + line.descent;
        let mut content_over = baseline;
        let mut content_under = baseline;
        let mut has_over_emphasis = false;
        let mut has_under_emphasis = false;

        // 注音（含基文着重号）在基线上下占用的距离（Blink `AnnotationMetrics()`）。
        let over_annotation = over.present.then(|| {
            (node.ascent + over.rt_height() + over.base_emphasis)
                .max(node.ascent + line_emphasis_over)
        });
        let under_annotation = under.present.then(|| {
            (node.descent + under.rt_height() + under.base_emphasis)
                .max(node.descent + line_emphasis_under)
        });

        // 第二遍：文本项与原子行内盒的 em 盒；着重号在 em 盒外侧，位于带注音的基文上时在同侧注音外侧。
        // `column_sides` 为 `(has_over_ann, has_under_ann)`；返回（上界, 下界, 上侧着重号, 下侧着重号）。
        let text_bounds = |it: &InlineItem, column_sides: (bool, bool)| {
            let (extent, emphasis) = self.text_em_extent(it, container)?;
            let mut item_over = baseline - extent.ascent;
            let mut item_under = baseline + extent.descent;
            let mut emphasis_over = false;
            let mut emphasis_under = false;
            if let Some((height, is_under)) = emphasis {
                if is_under {
                    let edge = if column_sides.1 && under_annotation.is_some() {
                        baseline + node.descent + under.rt_height()
                    } else {
                        item_under
                    };
                    item_under = edge + height;
                    emphasis_under = true;
                } else {
                    let edge = if column_sides.0 && over_annotation.is_some() {
                        baseline - node.ascent - over.rt_height()
                    } else {
                        item_over
                    };
                    item_over = edge - height;
                    emphasis_over = true;
                }
            }
            Some((item_over, item_under, emphasis_over, emphasis_under))
        };
        for it in line_items {
            let mut bounds: Vec<(f64, f64, bool, bool)> = Vec::new();
            match &it.payload {
                InlinePayload::Text { .. } => bounds.extend(text_bounds(it, (false, false))),
                InlinePayload::RubyColumn {
                    ruby_elem,
                    base_items,
                    rt_elem,
                    rt_items,
                    rtc_elem,
                    ..
                } => {
                    let (rt_under, rtc_side) =
                        self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
                    let side = self
                        .inter_character_width(base_items, *rt_elem, rt_items)
                        .is_some();
                    let has_over_ann = (!side && rt_elem.is_some() && !rt_under)
                        || rtc_side.is_some_and(|(under_side, _)| !under_side);
                    let has_under_ann = (rt_elem.is_some() && rt_under)
                        || rtc_side.is_some_and(|(under_side, _)| under_side);
                    bounds.extend(
                        base_items
                            .iter()
                            .filter_map(|base| text_bounds(base, (has_over_ann, has_under_ann))),
                    );
                }
                InlinePayload::Atomic { elem_id } => {
                    let style = self.style(*elem_id);
                    if style.align_top || style.align_bottom {
                        continue;
                    }
                    if let Some(atom) = self.atomic_boxes.get(elem_id) {
                        let shift = self.inline_shift(*elem_id, container, None);
                        // Blink 此处的下界取原子盒 em 高度本身（`ComputeEmHeight(item).LineHeight()`），
                        // 不加行内偏移；行内尺寸为零时 em 高度为零。
                        let under = if atom.margin_width > 0.0 {
                            atom.margin_height
                        } else {
                            baseline
                        };
                        bounds.push((baseline - shift - atom.baseline, under, false, false));
                    }
                }
                _ => {}
            }
            for (item_over, item_under, emphasis_over, emphasis_under) in bounds {
                content_over = content_over.min(item_over);
                content_under = content_under.max(item_under);
                has_over_emphasis |= emphasis_over;
                has_under_emphasis |= emphasis_under;
            }
        }

        let mut has_over_annotation = false;
        let mut has_under_annotation = false;
        if let Some(ascent) = over_annotation.filter(|&a| a != 0.0) {
            content_over = content_over.min(baseline - ascent);
            has_over_annotation = true;
        }
        if let Some(descent) = under_annotation.filter(|&d| d != 0.0) {
            content_under = content_under.max(baseline + descent);
            has_under_annotation = true;
        }

        // 内容不足一个字号高时视作空行，保留字号所需的空间。
        if content_under - content_over < line_font_size {
            let half_leading =
                floor_layout_unit((line_height - floor_layout_unit(line_font_size)) / 2.0).max(0.0);
            content_over = half_leading;
            content_under = line_height - half_leading;
        }
        // 字形可能高出行高；只在有注解的一侧才算溢出。
        if content_over < 0.0 && !has_over_annotation && !has_over_emphasis {
            content_over = 0.0;
        }
        if content_under > line_height && !has_under_annotation && !has_under_emphasis {
            content_under = line_height;
        }

        LineAnnotationOverflow {
            start: content_over,
            end: line_height - content_under,
            has_over: has_over_annotation || has_over_emphasis,
            has_under: has_under_annotation || has_under_emphasis,
            over_offset: over
                .present
                .then(|| -(node.ascent + over.rt.map_or(0.0, |rt| rt.descent))),
            under_offset: under
                .present
                .then(|| node.descent + under.rt.map_or(0.0, |rt| rt.ascent)),
        }
    }
}
