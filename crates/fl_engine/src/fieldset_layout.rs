//! fieldset 与 legend 的排版（HTML §15.3.13 The fieldset and legend elements；Blink
//! `LayoutFieldset` / `FieldsetLayoutAlgorithm`，refs/branch-heads/8127）。
//!
//! Blink 把 fieldset 拆成两部分：渲染的 legend 是 fieldset 容器的直接子片段，摆在块起始侧边框里；
//! 其余子节点进入一个匿名内容盒（`GetFieldsetContent`），fieldset 的内边距与滚动都落在这个
//! 匿名盒上，它建立独立格式化上下文，紧贴在边框与 legend 的较大者之下。这里不在 DOM 里新建
//! 匿名节点，而是在 fieldset 自己的内容区按同样的几何排版：legend 排进边框区，其余子节点从
//! `max(块起始边框, legend 外边距盒底) + 块起始内边距` 开始作为独立格式化上下文排版。
use super::{BoxScale, FlowResult, LayoutContext, MarginStrut, NodeId, Rect};
use crate::style::{ComputedStyle, Direction, Display, FloatSide, TextAlign, WritingMode};
use crate::text::{floor_layout_unit, snap_layout_unit};

/// fieldset 盒装饰的绘制几何（Blink `FieldsetPaintInfo`，横排），已映射到绘制坐标。
pub(super) struct FieldsetPaint {
    /// 背景、阴影与边框所用的盒：块起始侧内收 `border_outsets`，legend 比块起始边框高时
    /// 边框线穿过 legend 的竖向中点（`(legend 高 − 边框宽) / 2`）。
    pub(super) decoration: Rect,
    /// 边框在 legend 处断开的裁剪区（`legend_cutout_rect`）：legend 边框盒的行向范围，
    /// 块向从 fieldset 边框盒顶起、高为 legend 高与块起始边框宽的较大者。
    pub(super) cutout: Rect,
}

/// 把 fieldset 边框盒局部坐标里的矩形映射到绘制坐标（`BoxScale` 只有平移与逐轴缩放，可为负）。
fn map_rect(local: Rect, paint: Rect, factors: [f64; 2], r: Rect) -> Rect {
    let axis = |l0: f64, p0: f64, pw: f64, s: f64, v: f64, w: f64| {
        if s >= 0. {
            (p0 + (v - l0) * s, w * s)
        } else {
            (p0 + pw - (v + w - l0) * -s, w * -s)
        }
    };
    let (x, width) = axis(local.x, paint.x, paint.width, factors[0], r.x, r.width);
    let (y, height) = axis(local.y, paint.y, paint.height, factors[1], r.y, r.height);
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// fieldset 内容排版的几何输入（`layout_block_box` 已解出的边框盒位置与内容区）。
pub(super) struct FieldsetFrame {
    /// fieldset 边框盒左缘。
    pub(super) box_x: f64,
    /// fieldset 边框盒宽。
    pub(super) border_width: f64,
    /// 内容区左缘与宽度（等于匿名内容盒的内容区）。
    pub(super) content_x: f64,
    pub(super) content_width: f64,
    /// 本盒的可用块起点（尚未加上块起始外边距）。
    pub(super) avail_y: f64,
    pub(super) is_bfc_root: bool,
}

/// legend 在块起始边框里的行向对齐（`ComputeLegendBlockAlignment`）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LegendAlign {
    Start,
    Center,
    End,
}

/// auto 外边距优先；否则看 legend 的 text-align（left / right 按 fieldset 方向换算，其余取起始侧）。
fn legend_alignment(legend: &ComputedStyle, fieldset: &ComputedStyle) -> LegendAlign {
    let ltr = fieldset.direction != Direction::Rtl;
    let (start_auto, end_auto) = if ltr {
        (legend.margin_auto[3], legend.margin_auto[1])
    } else {
        (legend.margin_auto[1], legend.margin_auto[3])
    };
    if start_auto || end_auto {
        return match (start_auto, end_auto) {
            (true, true) => LegendAlign::Center,
            (true, false) => LegendAlign::End,
            _ => LegendAlign::Start,
        };
    }
    match (legend.text_align, ltr) {
        (TextAlign::Left, true) | (TextAlign::Right, false) => LegendAlign::Start,
        (TextAlign::Left, false) | (TextAlign::Right, true) => LegendAlign::End,
        (TextAlign::Center, _) => LegendAlign::Center,
        _ => LegendAlign::Start,
    }
}

impl LayoutContext<'_> {
    /// 有渲染 legend 的 fieldset 的装饰绘制几何（Blink `FieldsetPainter::PaintBoxDecorationBackground`
    /// 与 `FieldsetPaintInfo`，refs/branch-heads/8127）。没有 legend 时按普通盒绘制，返回 `None`。
    pub(super) fn fieldset_paint(
        &self,
        id: NodeId,
        paint: Rect,
        scale: BoxScale,
    ) -> Option<FieldsetPaint> {
        if !self.is_fieldset_container(id) {
            return None;
        }
        let legend = self.rendered_legend(id)?;
        let local = *self.box_rects.get(&id)?;
        let legend_box = *self.box_rects.get(&legend)?;
        let border_top = self.style(id).border_width[0];
        // `legend_excess_size / 2`：LayoutUnit 除以整数按 1/64 截断。
        let excess = legend_box.height - border_top;
        let outset = if excess > 0. {
            floor_layout_unit(excess / 2.)
        } else {
            0.
        };
        let factors = scale.factors();
        let decoration = Rect {
            y: local.y + outset,
            height: (local.height - outset).max(0.),
            ..local
        };
        let cutout = Rect {
            x: legend_box.x,
            y: local.y,
            width: legend_box.width,
            height: legend_box.height.max(border_top),
        };
        Some(FieldsetPaint {
            decoration: map_rect(local, paint, factors, decoration),
            cutout: map_rect(local, paint, factors, cutout),
        })
    }

    /// 按 fieldset 排版的盒：块流 display 的横排 `<fieldset>`（`LayoutFieldset`）。
    /// 弹性 / 网格 display 与竖排 fieldset 仍走各自的通用路径。
    pub(super) fn is_fieldset_container(&self, id: NodeId) -> bool {
        let style = self.style(id);
        self.dom.tag_name(id) == Some("fieldset")
            && matches!(
                style.display,
                Display::Block | Display::InlineBlock | Display::ListItem
            )
            && !style.grid.active
            && style.writing_mode == WritingMode::HorizontalTb
    }

    /// 渲染的 legend：首个不浮动、不脱离文档流的 `<legend>` 子元素
    /// （`LayoutObject::IsRenderedLegendCandidate` 与 `LayoutFieldset::FindInFlowLegend`）。
    pub(super) fn rendered_legend(&self, fieldset: NodeId) -> Option<NodeId> {
        self.dom.node(fieldset).children.iter().copied().find(|&c| {
            self.dom.tag_name(c) == Some("legend") && {
                let style = self.style(c);
                !matches!(style.display, Display::None | Display::Contents)
                    && style.float == FloatSide::None
                    && !self.is_out_of_flow(c)
            }
        })
    }

    /// `FieldsetLayoutAlgorithm::LayoutLegend`：legend 按 fit-content 排版，边框盒在块起始边框里
    /// 居中（边框比 legend 高时），否则顶到边框盒顶；行向从边框、内边距与起始外边距之后开始，
    /// 再按对齐分配剩余空间。返回 legend 外边距盒底到边框盒顶的距离（不小于块起始边框）。
    fn layout_legend(
        &mut self,
        legend: NodeId,
        fieldset: &ComputedStyle,
        frame: &FieldsetFrame,
        box_y: f64,
    ) -> f64 {
        let mut style = self.style(legend).clone();
        if !style.writing_mode.is_vertical() {
            self.resolve_inline_keywords(legend, &mut style, Some(frame.content_width));
        }
        let [_, mr, mb, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let avail = frame.content_width;
        let raw = match self.resolve_length_raw(style.width, Some(avail)) {
            Some(v) => Self::to_content_size(v, hp, style.box_sizing),
            None => {
                let (min_c, max_c) = self.intrinsic_widths(legend);
                max_c.min((avail - ml - mr - hp).max(0.).max(min_c))
            }
        };
        let intrinsic = self.size_intrinsic.get(&legend).copied();
        let content_w = self.clamp_content_width_with(raw, &style, avail, hp, intrinsic);
        self.width_override.insert(legend, content_w);
        self.layout_block(legend, 0., 0., avail, true);
        self.width_override.remove(&legend);

        let rect = self.box_rects[&legend];
        let [bt, br, _, bl] = fieldset.border_width;
        let [_, pr, _, pl] = fieldset.padding;
        let space_left = bt - rect.height;
        let block_offset = if space_left > 0. {
            floor_layout_unit(space_left / 2.)
        } else {
            0.
        };
        let margin_end = block_offset + rect.height + mb;

        let ltr = fieldset.direction != Direction::Rtl;
        let (border_start, padding_start, margin_start, margin_end_inline) = if ltr {
            (bl, pl, ml, mr)
        } else {
            (br, pr, mr, ml)
        };
        let mut inline_start = border_start + padding_start + margin_start;
        let available_space = avail - rect.width;
        if available_space > 0. {
            match legend_alignment(&style, fieldset) {
                LegendAlign::Center => inline_start += available_space / 2.,
                LegendAlign::End => inline_start += available_space - margin_end_inline,
                LegendAlign::Start => {}
            }
        }
        let x = if ltr {
            frame.box_x + inline_start
        } else {
            frame.box_x + frame.border_width - inline_start - rect.width
        };
        let dx = snap_layout_unit(x) - rect.x;
        let dy = snap_layout_unit(box_y + block_offset) - rect.y;
        self.shift_nodes(&[legend], dx, dy);
        margin_end.max(bt)
    }

    /// fieldset 的子节点排版。返回流结果（内容高度含 legend 占去的块起始空间）与
    /// legend 占去的块尺寸（`legend_size_contribution`，显式高度时用作最小值）。
    pub(super) fn layout_fieldset_children(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
        frame: &FieldsetFrame,
    ) -> (FlowResult, f64) {
        let [mt, _, mb, _] = style.margin;
        let [bt, _, _, _] = style.border_width;
        let pt = style.padding[0];
        let box_y = if frame.is_bfc_root {
            frame.avail_y
        } else {
            frame.avail_y + mt
        };
        let legend = self.rendered_legend(id);
        let start = match legend {
            Some(legend) => self.layout_legend(legend, style, frame, box_y),
            None => bt,
        };
        let legend_size = start - bt;

        // 匿名内容盒：独立格式化上下文，子节点外边距不与 fieldset 折叠。
        let rest: Vec<NodeId> = children
            .iter()
            .copied()
            .filter(|&c| Some(c) != legend)
            .collect();
        let top_inset = start + pt;
        let flow = if rest.iter().any(|&c| self.is_block_level(c)) {
            self.layout_block_children(
                id,
                &rest,
                frame.avail_y,
                frame.content_x,
                frame.content_width,
                mt,
                mb,
                top_inset,
                true,
                true,
                frame.is_bfc_root,
            )
        } else {
            let r = self.layout_inline_children_with_marker(
                id,
                &rest,
                frame.content_x,
                box_y + top_inset,
                frame.content_width,
                self.inside_marker_width(id),
            );
            FlowResult {
                box_y,
                content_height: r.height,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                end_strut: MarginStrut::default(),
                content_collapsible: false,
                first_baseline: r.first_baseline,
                last_baseline: r.last_baseline,
            }
        };
        (
            FlowResult {
                content_height: legend_size + flow.content_height,
                content_collapsible: false,
                ..flow
            },
            legend_size,
        )
    }
}
