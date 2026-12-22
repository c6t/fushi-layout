//! 竖排书写模式（`vertical-rl` / `vertical-lr`）中的浮动（CSS Writing Modes 3 §7.1：
//! 浮动、清除与行盒避让都按逻辑方向进行；对应 Blink 在任意书写模式下共用的
//! `ExclusionSpace`，它本身就以 BFC 逻辑坐标工作）。
//!
//! 竖排的块流与行内列在本引擎里是另一条排版路径（`layout_vertical_block*`、
//! `layout_inline_vertical`），子盒先以 x = 0 排好，块向位置在整列排完后才换算成物理 x。
//! 因此竖排的浮动用逻辑坐标登记在独立的 [`ExclusionSpace`]（`vertical_exclusions`）里：
//! - 块向：距所属竖排 BFC 根内容区块起始边（rl 为右缘、lr 为左缘）的距离；
//!   `vertical_flow_base` 是当前容器内容区块起始边在这个坐标系里的偏移；
//! - 行内向：距内容区顶边的距离。`float: left` 是 line-left，竖排里就是上方。
//!
//! 块级浮动、`clear`、行内浮动与列（竖排的行盒）的逐列可用高度都在这里处理；
//! 列宽的逐列区间与横排一样经由 `line_width_at` 交给断行。

use super::floats::{anchor_on_line, first_segment_end, ExclusionSpace, LineSlot};
use super::{line_indent, rejoin_cluster_fragments, trim_trailing_spaces};
use super::{ComputedStyle, InlineItem, InlinePayload, LayoutContext, LengthOrAuto, LineInfo};
use crate::dom::NodeId;
use crate::style::{FloatSide, WritingMode};

const EPS: f64 = 1e-9;
/// 断列与逐列区间互相依赖，迭代到不动点的最大轮数（同横排）。
const MAX_COLUMN_ROUNDS: usize = 6;

/// 进入竖排块容器前保存的外层排除区与块向基准。
pub(super) struct SavedVerticalSpace(Option<(ExclusionSpace, f64)>);

/// 竖排行内内容排完后已放置的浮动：（浮动, 边框盒块起始距容器内容区块起始边的偏移,
/// 边框盒块向尺寸），由调用方在总宽确定后换算成物理 x。
pub(super) type PlacedVerticalFloats = Vec<(NodeId, f64, f64)>;

/// 由已排的列求各列（列前注解间隙, 列宽）。
type ColumnWidthsFn<'a, T> = &'a dyn Fn(&T, &[LineInfo], &[InlineItem]) -> Vec<(f64, f64)>;

impl LayoutContext<'_> {
    /// 建立独立格式化上下文的竖排盒子使用自己的排除区，块向基准归零；返回外层状态。
    pub(super) fn enter_vertical_bfc(&mut self, owns_space: bool) -> SavedVerticalSpace {
        SavedVerticalSpace(owns_space.then(|| {
            (
                std::mem::take(&mut self.vertical_exclusions),
                std::mem::replace(&mut self.vertical_flow_base, 0.),
            )
        }))
    }

    pub(super) fn leave_vertical_bfc(&mut self, saved: SavedVerticalSpace) {
        if let Some((space, base)) = saved.0 {
            self.vertical_exclusions = space;
            self.vertical_flow_base = base;
        }
    }

    /// 竖排 BFC 根的自动块尺寸要包含其中全部浮动的外边距盒（同横排 CSS 2.1 §10.6.7）。
    pub(super) fn vertical_floats_extent(&self) -> Option<f64> {
        self.vertical_exclusions.max_bottom()
    }

    /// 浮动在竖排中的行内尺寸（物理高度）：内容高度与外边距盒高度。auto 时按收缩包裹
    /// `min(max-content, max(min-content, 可用空间))`（CSS 2.1 §10.3.5 的逻辑对应）。
    fn vertical_float_sizes(&mut self, id: NodeId, inline_size: f64) -> (f64, f64) {
        let s = self.style(id).clone();
        let [mt, _, mb, _] = s.margin;
        let vp = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
        let content = match self.resolve_length_raw(s.height, Some(inline_size)) {
            Some(h) => Self::to_content_size(h, vp, s.box_sizing),
            None => {
                let (min, max) = self.vertical_intrinsic_heights(id);
                (inline_size - mt - mb - vp).max(min).min(max)
            }
        };
        let content = self
            .clamp_content_height(content, &s, Some(inline_size), vp)
            .max(0.);
        (content, mt + content + vp + mb)
    }

    /// 竖排的 CSS 2.1 §9.5.1：在块向 `block_start`（BFC 逻辑坐标）起放置浮动并登记排除区。
    /// `content_y` / `inline_size` 是包含块内容区的顶边与高度。返回边框盒块起始（BFC 逻辑
    /// 坐标）与边框盒块向尺寸（物理宽度）；物理 x 由调用方在容器总宽确定后换算。
    pub(super) fn place_vertical_float(
        &mut self,
        id: NodeId,
        block_start: f64,
        content_y: f64,
        inline_size: f64,
        writing_mode: WritingMode,
    ) -> (f64, f64) {
        let s = self.style(id).clone();
        let is_lr = writing_mode == WritingMode::VerticalLr;
        // 块向起止外边距：rl 的块起始在右，lr 在左。
        let (ms, me) = if is_lr {
            (s.margin[3], s.margin[1])
        } else {
            (s.margin[1], s.margin[3])
        };
        let mt = s.margin[0];
        let (content_h, outer_inline) = self.vertical_float_sizes(id, inline_size);
        let mut top = block_start;
        if let Some(t) = self.vertical_exclusions.last_float_top() {
            top = top.max(t);
        }
        if let Some(c) = self.vertical_exclusions.clearance_offset(s.clear) {
            top = top.max(c);
        }
        let opp = self
            .vertical_exclusions
            .find_opportunity(top, 0., inline_size, outer_inline, 0.);
        let inline_start = if s.float == FloatSide::Left {
            opp.left
        } else {
            opp.right - outer_inline
        };
        let height_override = matches!(s.height, LengthOrAuto::Auto).then_some(content_h);
        let res = self.layout_vertical_block(
            id,
            0.,
            content_y + inline_start + mt,
            inline_size,
            true,
            false,
            height_override,
            writing_mode,
        );
        let outer_block = (ms + res.border_width + me).max(0.);
        self.vertical_exclusions.push_box(
            id,
            s.float,
            (inline_start, inline_start + outer_inline.max(0.)),
            (opp.top, opp.top + outer_block),
        );
        (opp.top + ms, res.border_width)
    }

    /// 竖排流内块的清除位置（BFC 逻辑坐标）：被清除一侧浮动外边距盒块结束边的最大值。
    pub(super) fn vertical_clearance(&self, id: NodeId) -> Option<f64> {
        self.vertical_exclusions
            .clearance_offset(self.style(id).clear)
    }

    /// 竖排行内内容在浮动旁断列：与横排 `break_lines_around_floats` 相同的不动点迭代，
    /// 只是块向沿列推进（列宽为列的块向尺寸），可用区间是列的可用高度。
    ///
    /// `column_width(lines)` 给出各列的（列前注解间隙, 列宽），与调用方最终定位列时的
    /// 计算一致。返回断列结果、逐列区间与本段放下的浮动。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn break_columns_around_floats(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        style: &ComputedStyle,
        content_y: f64,
        max_height: f64,
        default_width: f64,
        writing_mode: WritingMode,
        anchors: &[(NodeId, usize)],
        column_width: ColumnWidthsFn<'_, Self>,
    ) -> (Vec<LineInfo>, Vec<LineSlot>, PlacedVerticalFloats) {
        let base = self.vertical_flow_base;
        let start = self.flow_checkpoint();
        let space_len = self.vertical_exclusions.len();
        let leading = anchors.iter().take_while(|a| a.1 == 0).count();
        let mut placed: PlacedVerticalFloats = Vec::new();
        let place = |this: &mut Self, f: NodeId, b: f64, placed: &mut PlacedVerticalFloats| {
            let (border_start, size) =
                this.place_vertical_float(f, b, content_y, max_height, writing_mode);
            placed.push((f, border_start - base, size));
        };
        for &(f, _) in &anchors[..leading] {
            place(self, f, base, &mut placed);
        }
        // 外推的假设列宽（与横排的支柱行高同理），至少一个 LayoutUnit 以保证前进。
        let column = default_width.max(1. / 64.);
        let floats_end = |this: &Self, b: f64| this.vertical_exclusions.max_bottom().unwrap_or(b);
        let end = floats_end(self, base);
        let mut slots = self.vertical_exclusions.extrapolate_slots(
            Vec::new(),
            base,
            column,
            0.,
            max_height,
            end,
        );
        let mut result = Vec::new();
        // 每次排除区变动后都从原柱重排，不能沿用上一轮宽度产生的注音切片。
        let original = items.clone();
        for round in 0..MAX_COLUMN_ROUNDS {
            if round != 0 {
                items.clone_from(&original);
            }
            self.line_slots = Some(slots.clone());
            let lines = self.wrap_inline_lines(
                container,
                items,
                text,
                max_height,
                true,
                &mut [],
                Some(max_height),
            );
            self.line_slots = None;
            let anchors = super::floats::remap_float_anchors(anchors, &original, items);
            let widths = column_width(self, &lines, items);
            let first_ends = self.first_segment_ends(container, items, text, style, true);
            if anchors.len() > leading {
                // 撤销上一轮放下的段内浮动，按本轮的列重新放置。
                self.restore_flow(start);
                self.vertical_exclusions.truncate(space_len);
                placed.clear();
                for &(f, _) in &anchors[..leading] {
                    place(self, f, base, &mut placed);
                }
            }
            let mut next = Vec::with_capacity(lines.len());
            let mut b = base;
            let mut a = leading;
            for (i, line) in lines.iter().enumerate() {
                let (gap, width) = widths.get(i).copied().unwrap_or((0., default_width));
                b += gap;
                let indent = line_indent(style, max_height, i == 0);
                let first_end = first_segment_end(&first_ends, line);
                let used = self.column_content_height(items, line.range.start, first_end) + indent;
                let mut slot =
                    self.vertical_exclusions
                        .line_slot(b, width, 0., max_height, Some(used));
                let col_b = b + slot.skip;
                let is_last = i + 1 == lines.len();
                let mut deferred = Vec::new();
                while a < anchors.len() && anchor_on_line(anchors[a].1, line, items, is_last) {
                    let (f, k) = anchors[a];
                    a += 1;
                    let k = k.clamp(line.range.start, line.range.end);
                    let before = self.column_content_height(items, line.range.start, k) + indent;
                    let (_, outer) = self.vertical_float_sizes(f, max_height);
                    let clear = self.style(f).clear;
                    let fits = deferred.is_empty()
                        && before + outer <= slot.width + 1. / 64.
                        && self
                            .vertical_exclusions
                            .last_float_top()
                            .is_none_or(|t| t <= col_b + EPS)
                        && self
                            .vertical_exclusions
                            .clearance_offset(clear)
                            .is_none_or(|c| c <= col_b + EPS);
                    if fits {
                        place(self, f, col_b, &mut placed);
                        let narrowed = self
                            .vertical_exclusions
                            .line_slot(col_b, width, 0., max_height, None);
                        slot = LineSlot {
                            skip: slot.skip,
                            ..narrowed
                        };
                    } else {
                        deferred.push(f);
                    }
                }
                next.push(slot);
                b = col_b + width;
                for f in deferred {
                    place(self, f, b, &mut placed);
                }
            }
            for &(f, _) in &anchors[a.min(anchors.len())..] {
                place(self, f, b, &mut placed);
            }
            let end = floats_end(self, b);
            let next = self
                .vertical_exclusions
                .extrapolate_slots(next, b, column, 0., max_height, end);
            let converged = next == slots;
            result = lines;
            if converged || round + 1 == MAX_COLUMN_ROUNDS {
                break;
            }
            slots = next;
        }
        (result, slots, placed)
    }

    /// 行内项 [start, end) 去掉列尾可折叠空格后的竖排行内尺寸。
    fn column_content_height(&self, items: &[InlineItem], start: usize, end: usize) -> f64 {
        if end <= start {
            return 0.;
        }
        let trim_end = trim_trailing_spaces(items, start, end);
        let merged = rejoin_cluster_fragments(&items[start..trim_end]);
        let para = super::ParagraphContext::around(items, start, trim_end);
        self.measure_line_inline_size(merged.as_ref(), true, para)
    }

    /// 各列的块向尺寸：支柱列宽与列内原子盒外边距盒宽度取大（与 `layout_inline_vertical`
    /// 定位列时一致）。
    pub(super) fn vertical_column_widths(
        &self,
        lines: &[LineInfo],
        items: &[InlineItem],
        line_height: f64,
    ) -> Vec<f64> {
        lines
            .iter()
            .map(|line| {
                items[line.range.clone()]
                    .iter()
                    .filter_map(|it| match it.payload {
                        InlinePayload::Atomic { elem_id } => {
                            self.atomic_boxes.get(&elem_id).map(|b| b.margin_width)
                        }
                        _ => None,
                    })
                    .fold(line_height, f64::max)
            })
            .collect()
    }
}
