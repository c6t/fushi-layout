//! 浮动与排除区（CSS 2.1 §9.5、§10.3.5；对应 Blink `ExclusionSpace` /
//! `LayoutOpportunity` / `LineLayoutOpportunity`）。
//!
//! - 一个块格式化上下文（BFC）一个 [`ExclusionSpace`]：建立独立格式化上下文的盒子进入时
//!   换入空的空间、退出时换回（见 `layout_block`）。非 BFC 的后代块共享祖先 BFC 的空间，
//!   因此浮动可以「伸出」父块，影响后续兄弟的行盒与清除。
//! - 坐标是排版期的绝对坐标，与 `box_rects` 同系。外边距折叠的事后平移会经
//!   `shift_subtree_y` 一并平移所属浮动的排除区，行盒与浮动始终在同一坐标下求交。
//! - 浮动放置、`clear` 与新格式化上下文避让只看外边距盒；行盒另按 `shape-outside`
//!   求逐行区间（见 shapes.rs）。
//! - 行盒的逐行可用区间通过 [`LineSlot`] 交给断行：`LayoutContext::line_slots` 在断行期间
//!   给出第 i 行的偏移与宽度，`line_width_at` 是断行代码读取它的唯一入口。
//!   其他需要逐行宽度的断行策略（如 `text-wrap: balance / pretty`）应复用同一入口。
//! - 行内内容中间的浮动不拆开行内格式化上下文：收集行内项时只记下锚点，断行时逐行放置
//!   （Blink `LineBreaker::HandleFloat`，见 [`LayoutContext::break_lines_around_floats`]）。
//! - 顺序填充的分栏里，不可拆分的浮动放不下当前栏时在排版期断在它之前
//!   （[`LayoutContext::place_float_in_flow`]），竖排的浮动见 vertical_floats.rs。
//!   含浮动时行盒在排版期就排在栏坐标里（[`LayoutContext::align_lines_to_columns`]），
//!   可拆分浮动续到下一栏的部分因此在那一栏的行盒旁边占据排除区。

use super::shapes::ShapeExclusion;
use super::{
    rejoin_cluster_fragments, trim_trailing_spaces, BlockResult, CollapsedMark, InlineItem,
    InlinePayload, InlineSpace, LayoutContext, LineInfo, NodeId,
};
use crate::style::{ComputedStyle, FloatSide, WritingMode};
use crate::text::floor_layout_unit;
use std::collections::HashMap;

const EPS: f64 = 1e-9;

/// 一个浮动的排除区：外边距盒，加可选的 shape-outside 几何。
#[derive(Debug, Clone)]
pub(super) struct Exclusion {
    node: NodeId,
    side: FloatSide,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    shape: Option<ShapeExclusion>,
    /// 首字下沉盒（Blink `ExclusionArea::kInitialLetterBox`）：行盒同样让开它，但它不是浮动，
    /// 不参与 `clear` 与规则 5（Blink 的 `ClearanceOffset` / `last_float_block_start_` 只看浮动）。
    initial_letter: bool,
}

impl Exclusion {
    /// 与块向区间 [top, bottom) 相交；零高度区间按单点判断。
    fn overlaps(&self, top: f64, bottom: f64) -> bool {
        if bottom > top {
            self.top < bottom && self.bottom > top
        } else {
            self.top <= top && top < self.bottom
        }
    }

    /// 外边距盒朝向内容一侧的边：左浮动取右缘，右浮动取左缘。
    fn edge(&self) -> f64 {
        if self.side == FloatSide::Left {
            self.right
        } else {
            self.left
        }
    }

    /// 行带内本浮动朝向内容一侧的边；`None` 表示本行不受它影响。
    /// 有形状时按 Blink `ShapeOutsideInfo::ComputeDeltasForContainingBlockLine`：
    /// 形状区间夹在外边距盒内，再截断到 LayoutUnit。
    fn line_edge(&self, top: f64, bottom: f64) -> Option<f64> {
        if !self.overlaps(top, bottom) {
            return None;
        }
        let Some(shape) = &self.shape else {
            return Some(self.edge());
        };
        let width = (self.right - self.left).max(0.);
        let (x1, x2) = shape.excluded_interval(top - self.top, bottom.max(top) - self.top)?;
        let x = if self.side == FloatSide::Left { x2 } else { x1 };
        Some(self.left + floor_layout_unit(x.clamp(0., width)))
    }
}

/// 块格式化上下文内的全部浮动。
#[derive(Debug, Default)]
pub(super) struct ExclusionSpace {
    list: Vec<Exclusion>,
}

/// 布局机会：从 `top` 起、行内方向 [left, right) 的可用区域。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Opportunity {
    pub(super) top: f64,
    pub(super) left: f64,
    pub(super) right: f64,
}

/// 单个行盒的可用区间：相对内容区左缘的偏移、可用宽度，以及因放不下而整体下移的距离。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct LineSlot {
    pub(crate) offset: f64,
    pub(crate) width: f64,
    pub(crate) skip: f64,
}

/// 一行至少消费一个项；群组注音每一片都必须推进基文。
/// 由原文直接给出外推所需的最大行数，避免对巨大的空浮动区作无用分配。
pub(super) fn line_capacity(items: &[InlineItem]) -> usize {
    items
        .iter()
        .map(|it| match &it.payload {
            InlinePayload::RubyColumn { base_items, .. } => base_items.len().max(1),
            _ => 1,
        })
        .sum()
}

impl LineSlot {
    fn whole(width: f64) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    fn intersection(self, other: Self) -> Option<Self> {
        if self.skip != other.skip {
            return None;
        }
        let (left, right) = if self.offset <= other.offset {
            (self, other)
        } else {
            (other, self)
        };
        // 在右侧区间自己的坐标系里相交，完整包含时原样保留其精度。
        let width = (left.width - (right.offset - left.offset)).min(right.width);
        (width > 0.).then_some(Self { width, ..right })
    }
}

/// 宽度与偏移决定断点，行高与锚点位置决定下一轮区间。正常情况
/// 一直迭代到完整向量相等。只有确实重复到非相邻的旧状态才消解周期。
#[derive(Default)]
pub(super) struct SlotRounds {
    seen: std::collections::BTreeSet<Vec<[u64; 3]>>,
    // 循环中最早变化的行先取两个机会的交集。若交集为空、起点
    // 跳变或这一行再次导致循环，则让该行避开前置浮动并后放行内浮动。
    reserved: std::collections::BTreeMap<usize, LineSlot>,
    cleared: std::collections::BTreeMap<usize, f64>,
    changed: bool,
}

impl SlotRounds {
    pub(super) fn clears(&self, i: usize) -> bool {
        self.cleared.contains_key(&i)
    }

    pub(super) fn clearance(&self, i: usize, top: f64, space: &ExclusionSpace) -> f64 {
        self.cleared
            .get(&i)
            .map_or(0., |&min| min.max(space.max_bottom().unwrap_or(top) - top))
    }

    pub(super) fn constrain(&mut self, i: usize, actual: LineSlot, used: f64) -> LineSlot {
        let Some(reserved) = self.reserved.get_mut(&i) else {
            return actual;
        };
        if let Some(available) = reserved.intersection(actual) {
            if available.width + 1. / 64. >= used || available.width >= actual.width {
                *reserved = available;
                return available;
            }
        }
        // 本轮该行已经放过浮动，即使宽度碰巧与上次相同，也要重放一次。
        self.reserved.remove(&i);
        self.cleared.insert(i, 0.);
        self.changed = true;
        actual
    }

    pub(super) fn advance(
        &mut self,
        slots: &mut Vec<LineSlot>,
        mut next: Vec<LineSlot>,
        width: f64,
    ) -> bool {
        // 缺省的尾行与不提供区间等价，不能把它们的行号带入断点图。
        let full = LineSlot::whole(width);
        while next.last() == Some(&full) {
            next.pop();
        }
        if std::mem::take(&mut self.changed) {
            self.seen.clear();
        } else if *slots == next {
            return false;
        } else {
            let key = |list: &[LineSlot]| {
                list.iter()
                    .map(|s| [s.offset.to_bits(), s.width.to_bits(), s.skip.to_bits()])
                    .collect::<Vec<_>>()
            };
            self.seen.insert(key(slots));
            if self.seen.contains(&key(&next)) {
                self.break_cycle(slots, &next, full);
                self.seen.clear();
            }
        }
        *slots = next;
        true
    }

    fn break_cycle(&mut self, old: &[LineSlot], new: &[LineSlot], full: LineSlot) {
        let get = |v: &[LineSlot], i: usize| v.get(i).copied().unwrap_or(full);
        let Some(i) = (0..old.len().max(new.len())).find(|&i| get(old, i) != get(new, i)) else {
            return;
        };
        let (a, b) = (get(old, i), get(new, i));
        // 分栏避让寡行后，同一清除行的块向距离仍可能振荡。取周期内
        // 较大的下移量为下界，下一轮依然从实际排除区求安全位置。
        if let Some(min) = self.cleared.get_mut(&i) {
            *min = min.max(a.skip).max(b.skip);
        } else if let Some(common) = a
            .intersection(b)
            .filter(|_| !self.reserved.contains_key(&i))
        {
            self.reserved.insert(i, common);
        } else {
            self.reserved.remove(&i);
            self.cleared.insert(i, 0.);
        }
    }
}

impl ExclusionSpace {
    pub(super) fn len(&self) -> usize {
        self.list.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// 撤销试排时登记的浮动。
    pub(super) fn truncate(&mut self, len: usize) {
        self.list.truncate(len);
    }

    /// CSS 2.1 §9.5.2：被清除一侧所有浮动外边距盒底边的最大值。
    pub(super) fn clearance_offset(&self, side: FloatSide) -> Option<f64> {
        self.clearance_in(side, 0..self.list.len())
    }

    /// 只看下标在 `range` 内的浮动（区分本盒之前已有的浮动与本盒内新放的浮动）。
    pub(super) fn clearance_in(
        &self,
        side: FloatSide,
        range: std::ops::Range<usize>,
    ) -> Option<f64> {
        if side == FloatSide::None {
            return None;
        }
        self.list
            .get(range)?
            .iter()
            .filter(|a| !a.initial_letter)
            .filter(|a| side == FloatSide::Both || a.side == side)
            .map(|a| a.bottom)
            .reduce(f64::max)
    }

    /// 所有浮动外边距盒的最低底边（BFC 根的自动高度要包含它）。
    /// 首字下沉盒同样计入（Blink `ClearanceOffsetIncludingInitialLetter`），逐行区间也要外推到它之下。
    pub(super) fn max_bottom(&self) -> Option<f64> {
        self.list.iter().map(|a| a.bottom).reduce(f64::max)
    }

    /// 登记一个没有形状的矩形排除区：`inline` 为行内向 [起, 止)，`block` 为块向 [起, 止)。
    /// 竖排的浮动用逻辑坐标登记在独立的排除区里（见 vertical_floats.rs）。
    pub(super) fn push_box(
        &mut self,
        node: NodeId,
        side: FloatSide,
        inline: (f64, f64),
        block: (f64, f64),
    ) {
        self.list.push(Exclusion {
            node,
            side,
            left: inline.0,
            right: inline.1.max(inline.0),
            top: block.0,
            bottom: block.1.max(block.0),
            shape: None,
            initial_letter: false,
        });
    }

    /// 登记首字下沉盒的外边距盒（Blink `CreateExclusionSpaceForInitialLetterBox`）：
    /// `inline` 为行内向 [起, 止)，`block` 为块向 [起, 止)。
    pub(super) fn push_initial_letter(
        &mut self,
        node: NodeId,
        side: FloatSide,
        inline: (f64, f64),
        block: (f64, f64),
    ) {
        self.push_box(node, side, inline, block);
        if let Some(last) = self.list.last_mut() {
            last.initial_letter = true;
        }
    }

    /// 已登记的首字下沉盒的最低底边（Blink `ExclusionSpace::InitialLetterClearanceOffset(kBoth)`，
    /// 即 `initial_letter_left/right_clear_offset_` 的较大者）。以首字下沉开头的行内格式化上下文
    /// 要越过它（`InlineLayoutAlgorithm::Layout` 的 initial letter clearance）。
    pub(super) fn initial_letter_clearance_offset(&self) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| a.initial_letter)
            .map(|a| a.bottom)
            .reduce(f64::max)
    }

    /// CSS 2.1 §9.5.1 规则 5：浮动的顶边不能高于此前任何浮动的顶边。
    pub(super) fn last_float_top(&self) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| !a.initial_letter)
            .map(|a| a.top)
            .reduce(f64::max)
    }

    /// 前 `count` 个浮动中是否有底边低于 `y` 的。为真时，在 `y` 之下排好的内容若事后
    /// 平移，就会与这些（不随之平移的）浮动错位，需要重排。
    pub(super) fn reaches_below(&self, count: usize, y: f64) -> bool {
        self.list.iter().take(count).any(|a| a.bottom > y + EPS)
    }

    /// 浮动所在子树平移时同步平移其排除区。
    pub(super) fn shift_node(&mut self, node: NodeId, dx: f64, dy: f64) {
        for a in self.list.iter_mut().filter(|a| a.node == node) {
            a.left += dx;
            a.right += dx;
            a.top += dy;
            a.bottom += dy;
        }
    }

    /// 只看外边距盒的矩形区间：块向范围 [top, bottom) 内、限定在 [left, right) 中的可用区间。
    pub(super) fn band(&self, top: f64, bottom: f64, left: f64, right: f64) -> (f64, f64) {
        let (mut l, mut r) = (left, right);
        for a in self.list.iter().filter(|a| a.overlaps(top, bottom)) {
            match a.side {
                FloatSide::Left => l = l.max(a.right),
                FloatSide::Right => r = r.min(a.left),
                _ => {}
            }
        }
        (l, r.max(l))
    }

    /// 与块向范围相交、且确实压缩了 [left, right) 的浮动中最小的底边（下一个机会的顶边）。
    fn next_bottom(&self, top: f64, bottom: f64, left: f64, right: f64) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| a.overlaps(top, bottom))
            .filter(|a| match a.side {
                FloatSide::Left => a.right > left + EPS,
                FloatSide::Right => a.left < right - EPS,
                _ => false,
            })
            .map(|a| a.bottom)
            .filter(|&b| b > top + EPS)
            .reduce(f64::min)
    }

    /// Blink `ExclusionSpace::FindLayoutOpportunity`：从 `top` 起向下找第一个
    /// 宽度至少 `min_width`、且在 [t, t + block_size) 内都不被更窄浮动侵入的机会。
    /// 没有浮动再挡住时返回此处的区间（即使仍比 `min_width` 窄）。
    pub(super) fn find_opportunity(
        &self,
        top: f64,
        left: f64,
        right: f64,
        min_width: f64,
        block_size: f64,
    ) -> Opportunity {
        let mut t = top;
        loop {
            let bottom = t + block_size.max(0.);
            let (l, r) = self.band(t, bottom, left, right);
            if r - l + EPS >= min_width {
                return Opportunity {
                    top: t,
                    left: l,
                    right: r,
                };
            }
            match self.next_bottom(t, bottom, left, right) {
                Some(b) => t = b,
                None => {
                    return Opportunity {
                        top: t,
                        left: l,
                        right: r,
                    }
                }
            }
        }
    }

    /// 行盒的可用区间（考虑 shape-outside）。
    pub(super) fn line_band(&self, top: f64, bottom: f64, left: f64, right: f64) -> (f64, f64) {
        let (mut l, mut r) = (left, right);
        for a in &self.list {
            let Some(edge) = a.line_edge(top, bottom) else {
                continue;
            };
            match a.side {
                FloatSide::Left => l = l.max(edge),
                FloatSide::Right => r = r.min(edge),
                _ => {}
            }
        }
        (l, r.max(l))
    }

    /// 行带内实际压缩了行盒的浮动中最小的底边。
    fn next_line_bottom(&self, top: f64, bottom: f64, left: f64, right: f64) -> Option<f64> {
        self.list
            .iter()
            .filter(|a| match (a.side, a.line_edge(top, bottom)) {
                (FloatSide::Left, Some(e)) => e > left + EPS,
                (FloatSide::Right, Some(e)) => e < right - EPS,
                _ => false,
            })
            .map(|a| a.bottom)
            .filter(|&b| b > top + EPS)
            .reduce(f64::min)
    }

    /// 在已有逐行区间 `slots` 后，从块向位置 `from` 起按假设的块向尺寸 `size` 补上行，直到越过
    /// 最后一个排除区（其后各行取完整区间）。坐标是排除区自己的逻辑
    /// 坐标，横排的行与竖排的列共用（`vertical_floats` 的排除区块向沿 x 轴）。
    pub(super) fn extrapolate_slots(
        &self,
        mut slots: Vec<LineSlot>,
        mut from: f64,
        size: f64,
        inline: std::ops::Range<f64>,
        capacity: usize,
        rounds: &SlotRounds,
    ) -> Vec<LineSlot> {
        let until = self.max_bottom().unwrap_or(from);
        while from < until && slots.len() < capacity {
            let skip = rounds.clearance(slots.len(), from, self);
            let mut slot = self.line_slot(from + skip, size, inline.start, inline.end, None);
            slot.skip += skip;
            from += slot.skip + size;
            slots.push(slot);
        }
        slots
    }

    /// Blink `NGInlineLayoutAlgorithm`：在 [top, top + height) 求行盒的可用区间；`used` 是
    /// 上一轮这行内容的宽度，被浮动压窄的区间放不下时，下移到最近的浮动底边再试。
    pub(super) fn line_slot(
        &self,
        top: f64,
        height: f64,
        left: f64,
        right: f64,
        used: Option<f64>,
    ) -> LineSlot {
        let mut t = top;
        loop {
            let bottom = t + height.max(0.);
            let (l, r) = self.line_band(t, bottom, left, right);
            let narrowed = l > left + EPS || r < right - EPS;
            if narrowed && used.is_some_and(|u| u > r - l + 1. / 64.) {
                if let Some(b) = self.next_line_bottom(t, bottom, left, right) {
                    t = b;
                    continue;
                }
            }
            return LineSlot {
                offset: l - left,
                width: (r - l).max(0.),
                skip: t - top,
            };
        }
    }
}

/// 一次试排前的可撤销状态（显示列表长度、排除区数量与兄弟间的注解空白）。
#[derive(Debug, Clone, Copy)]
pub(super) struct FlowCheckpoint {
    display_len: usize,
    exclusions: usize,
    annotation: (super::AnnotationSpace, f64),
    anonymous_after_sibling: bool,
}

impl LayoutContext<'_> {
    pub(super) fn flow_checkpoint(&self) -> FlowCheckpoint {
        FlowCheckpoint {
            display_len: self.display_items.len(),
            exclusions: self.exclusions.len(),
            annotation: (
                self.horizontal_annotation_space,
                self.horizontal_annotation_end,
            ),
            anonymous_after_sibling: self.anonymous_after_sibling,
        }
    }

    /// 撤销试排：几何表（`box_rects` 等）由重排覆盖，这里只回退会累加的状态。
    pub(super) fn restore_flow(&mut self, cp: FlowCheckpoint) {
        self.tracks.rollback(cp.display_len);
        self.display_items.truncate(cp.display_len);
        self.exclusions.truncate(cp.exclusions);
        (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        ) = cp.annotation;
        self.anonymous_after_sibling = cp.anonymous_after_sibling;
    }

    /// 断行读取第 `line` 行可用宽度的唯一入口：没有逐行区间时返回整个内容宽度。
    /// 第 `line` 行因浮动让出的行起始侧偏移（Blink `LineBreaker::ComputeFloatOffset`：
    /// LTR 为行左缘到内容区左缘的距离，RTL 为行右缘到内容区右缘的距离），制表位从内容区
    /// 起点量起时要加上它。`width` 为不计浮动的内容区行内尺寸。
    pub(super) fn line_float_offset(&self, line: usize, width: f64, rtl: bool) -> f64 {
        self.line_slots
            .as_ref()
            .and_then(|slots| slots.get(line))
            .map_or(0.0, |s| {
                if rtl {
                    (width - s.offset - s.width).max(0.0)
                } else {
                    s.offset.max(0.0)
                }
            })
    }

    pub(super) fn line_width_at(&self, line: usize, width: f64) -> f64 {
        self.line_slots
            .as_ref()
            .and_then(|slots| slots.get(line))
            .map_or(width, |s| s.width)
    }

    /// 浮动的内容宽度与外边距盒行内尺寸（CSS 2.1 §10.3.5 收缩包裹；Blink
    /// `ComputeMarginBoxInlineSizeForUnpositionedFloat`）。
    fn float_inline_sizes(&mut self, id: NodeId, cb_width: f64) -> (f64, f64) {
        let mut s = self.style(id).clone();
        s.resolve_box_percentages(cb_width);
        let [_, mr, _, ml] = s.margin;
        let hp = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
        let natural = if let Some(kw) = s.width_keyword {
            let (min, max) = self.intrinsic_widths(id);
            match kw {
                crate::style::IntrinsicSize::MinContent => min,
                crate::style::IntrinsicSize::MaxContent => max,
                crate::style::IntrinsicSize::FitContent => {
                    (cb_width - ml - mr - hp).max(min).min(max)
                }
            }
        } else {
            match self.resolve_length_raw(s.width, Some(cb_width)) {
                Some(v) => Self::to_content_size(v, hp, s.box_sizing),
                // 正交竖排浮动（Blink `ComputeMinMaxSizes` 对正交子盒先排版取块尺寸）：
                // 收缩适应宽度就是它按自身书写模式排版后的块尺寸。
                None if self.is_orthogonal_vertical_auto_width(id) => {
                    (self.measure_orthogonal_block(id).width - hp).max(0.0)
                }
                // aspect-ratio 由确定的块尺寸换算出行内尺寸，在收缩适应的可用空间里求值。
                None => match self.aspect_auto_width(id, &s, InlineSpace::fit_content(cb_width)) {
                    Some(w) => w,
                    None => {
                        let (min, max) = self.intrinsic_widths(id);
                        (cb_width - ml - mr - hp).max(min).min(max)
                    }
                },
            }
        };
        self.prepare_size_keywords(id);
        let intrinsic = self.size_intrinsic.get(&id).copied();
        let content = self.clamp_content_width_with(natural, &s, cb_width, hp, intrinsic);
        (content, ml + content + hp + mr)
    }

    /// CSS 2.1 §9.5.1：放置一个浮动并登记其排除区。
    ///
    /// `cb_left` / `cb_width` 为包含块内容区（绝对坐标），`top` 为浮动外边距盒可以开始的最高位置
    /// （当前行或块的位置）。规则 5 与 `clear` 再把它往下推，然后自上而下找第一个放得下
    /// 外边距盒宽度的机会；放不下的过宽浮动停在不再有浮动阻挡的位置。
    pub(super) fn place_float(&mut self, id: NodeId, cb_left: f64, cb_width: f64, top: f64) {
        self.place_float_in_flow(id, cb_left, cb_width, top, &|boundary| boundary);
    }

    /// 同 [`Self::place_float`]，并处理分栏（Blink `PositionFloat` 在块分片中的行为）：
    /// 不可拆分的浮动在当前栏放不下、且不在栏顶时断在它之前（break-before），整体移到下一栏
    /// 的栏顶。排版期整段内容排在一条连续的长条上（见 column_layout.rs），下一栏的栏顶就是
    /// 下一条栏界；`column_start` 把栏界换成下一栏实际开始的位置（行内浮动取跨过栏界的那一行
    /// 的顶边，块级浮动就是栏界本身）。浮动让到下一栏后，原栏里它旁边的行与块自然按全宽排版。
    pub(super) fn place_float_in_flow(
        &mut self,
        id: NodeId,
        cb_left: f64,
        cb_width: f64,
        top: f64,
        column_start: &dyn Fn(f64) -> f64,
    ) {
        let mut s = self.style(id).clone();
        s.resolve_box_percentages(cb_width);
        let [mt, _, mb, _] = s.margin;
        let (content, outer) = self.float_inline_sizes(id, cb_width);
        let containing = if s.padding_pct.iter().any(Option::is_some)
            || s.margin_pct.iter().any(Option::is_some)
        {
            cb_width
        } else {
            content
        };
        let mut top = top;
        if let Some(t) = self.exclusions.last_float_top() {
            top = top.max(t);
        }
        if let Some(c) = self.exclusions.clearance_offset(s.clear) {
            top = top.max(c);
        }
        let monolithic = self.is_monolithic(id, WritingMode::HorizontalTb);
        let mut pushed = false;
        loop {
            let opp = self
                .exclusions
                .find_opportunity(top, cb_left, cb_left + cb_width, outer, 0.);
            let x = if s.float == FloatSide::Left {
                opp.left
            } else {
                opp.right - outer
            };
            let checkpoint = self.flow_checkpoint();
            let saved = self.width_override.insert(id, content);
            let res: BlockResult = self.layout_block(id, x, opp.top + mt, containing, true);
            if let Some(w) = saved {
                self.width_override.insert(id, w);
            } else {
                self.width_override.remove(&id);
            }
            // 按实际边框盒登记高度。空宽浮动不占据行内空间，仍可由 clear 清除。
            let height = (mt + res.border_height + mb).max(0.);
            if !pushed && monolithic {
                if let Some(next) = self.column_break_before(opp.top, height) {
                    // 断在浮动之前：撤销这次排版，从下一栏的栏顶重新放置。
                    self.restore_flow(checkpoint);
                    top = top.max(column_start(next));
                    pushed = true;
                    continue;
                }
            }
            let shape = self.float_shape(id, &s, (outer.max(0.), height), cb_width);
            self.exclusions.list.push(Exclusion {
                node: id,
                side: s.float,
                left: x,
                right: x + outer.max(0.),
                top: opp.top,
                bottom: opp.top + height,
                shape,
                initial_letter: false,
            });
            return;
        }
    }

    /// 在分栏长条上，从 `top` 起高 `height` 的不可拆分内容若越过所在栏的底边、且不在栏顶，
    /// 返回下一栏的栏界（Blink：单体内容放不下时断在其前；已在栏顶时只能溢出）。
    fn column_break_before(&self, top: f64, height: f64) -> Option<f64> {
        let frag = self.fragmentainer?;
        if frag.height <= 0. {
            return None;
        }
        let index = libm::floor((top - frag.top) / frag.height + EPS).max(0.);
        let start = frag.top + index * frag.height;
        let end = start + frag.height;
        (top > start + 1e-6 && top + height > end + 1e-6).then_some(end)
    }

    /// CSS 2.1 §9.5 / Blink `LayoutNewFormattingContext`：建立独立格式化上下文的流内块，
    /// 其边框盒不能与本 BFC 中浮动的外边距盒重叠。自 `top`（边框盒顶的假设位置）起逐个
    /// 机会试排：在机会内排版，若排出的边框盒在整个块向高度内都不碰到浮动就采用。
    ///
    /// 返回（子盒排版起点 x、可用宽度、被浮动推下后的边框盒顶）。正的相邻外边距可以与浮动
    /// 区域重叠，百分比宽度仍相对原包含块。
    pub(super) fn place_beside_floats(
        &mut self,
        child: NodeId,
        content_x: f64,
        content_width: f64,
        top: f64,
    ) -> (f64, f64, Option<f64>) {
        let style = self.style(child).clone();
        let [mt, mr, _, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let fixed = self.resolve_length_raw(style.width, Some(content_width));
        let required = Self::to_content_size(fixed.unwrap_or(0.), hp, style.box_sizing);
        let border_width = self.clamp_content_width(required, &style, content_width, hp) + hp;
        let right_limit = content_x + content_width;
        let mut min_width = border_width.max(1. / 64.);
        let geometry = |opp: Opportunity| {
            let inset_left = (opp.left - content_x - ml.max(0.)).max(0.);
            let inset_right = (right_limit - opp.right - mr.max(0.)).max(0.);
            let width = if fixed.is_none() {
                (content_width - inset_left - inset_right).max(0.)
            } else {
                content_width
            };
            (content_x + inset_left, width)
        };
        let mut opp = self
            .exclusions
            .find_opportunity(top, content_x, right_limit, min_width, 0.);
        let mut chosen = None;
        for _ in 0..=2 * self.exclusions.len() + 1 {
            let (x, width) = geometry(opp);
            chosen = Some((x, width, opp.top));
            // 试排得到实际边框盒，再检查整个块向高度。
            let cp = self.flow_checkpoint();
            let res = self.layout_block(child, x, opp.top - mt, width, false);
            let rect = self.box_rects.get(&child).copied();
            self.restore_flow(cp);
            let Some(rect) = rect else { break };
            let h = res.border_height;
            let (l, r) = self
                .exclusions
                .band(opp.top, opp.top + h, content_x, right_limit);
            if l <= rect.x + EPS && r + EPS >= rect.x + rect.width {
                break;
            }
            // 放不下：至少要在整个高度内容下这次的边框盒宽度。同一顶边处更窄的区间
            // （下方有浮动从侧面伸入）也是新的机会，自动宽度的盒子会随之收窄。
            min_width = min_width.max(rect.width.min(content_width));
            let next =
                self.exclusions
                    .find_opportunity(opp.top, content_x, right_limit, min_width, h);
            if next == opp {
                // 已没有浮动可以让开：就地放下（溢出）。
                break;
            }
            opp = next;
        }
        let (x, width, placed_top) = chosen.unwrap_or((content_x, content_width, top));
        (x, width, (placed_top > top + EPS).then_some(placed_top))
    }

    /// 与浮动相交的一段行内内容：逐行求可用区间，再按区间宽度断行。行高决定下一行的
    /// 位置，下一行的位置又决定它的区间，因此反复「断行 → 求行高 → 求区间」直到区间不变。
    /// 返回断行结果与断行所用的逐行区间（二者一致）。
    ///
    /// `anchors` 是行内内容中间的浮动（Blink 的 `InlineItem::kFloating`），按文档顺序给出
    /// 浮动与它之前的行内项数。每一轮都撤销上一轮放下的这些浮动，再逐行重新放置：
    /// - 行内项之前的浮动是前导浮动，在首行之前放在 `origin_y`（Blink `PositionLeadingFloats`）；
    /// - 其余浮动属于它所在的行。恰在行尾的浮动也属于本行：断行器在本行内容之后、下一段
    ///   内容溢出之前先遇到它（Blink `HandleFloat` 在断行前处理），只有强制换行之后的才属于下一行。
    ///   本行已有内容宽度加上浮动外边距盒宽度放得进本行区间、本行还没有推迟的浮动、且规则 5
    ///   与 `clear` 都不会把它推到行顶之下时，放在本行顶边，并按放下后的区间收窄本行
    ///   （Blink `LineBreaker::HandleFloat` + `UpdateLineOpportunity`）；否则推迟到本行之后，
    ///   以下一行的顶边为起点放置（`ShouldPushFloatAfterLine` 与 `CreateLine` 中的
    ///   unpositioned float）。
    ///
    /// 浮动只是零宽的锚点，不进入行内项，因此前后文字留在同一个行内格式化上下文里，
    /// 不会凭空多出一次换行。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn break_lines_around_floats(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
        collapsed: &mut Vec<CollapsedMark>,
        marker_width: Option<f64>,
        after_sibling: bool,
        anchors: &[(NodeId, usize)],
        first_line: Option<&super::inline_lines::FirstLine>,
    ) -> (Vec<LineInfo>, Vec<LineSlot>) {
        let style = self.style(container).clone();
        let (left, right) = (origin_x, origin_x + max_width);
        let default_height = self.resolve_line_height(&style).max(1. / 64.);
        let base_items = items.clone();
        let base_collapsed = collapsed.clone();
        // 本段行内内容开始前的状态：每一轮从这里重新放置段内的浮动。
        let start = self.flow_checkpoint();
        let leading = anchors.iter().take_while(|a| a.1 == 0).count();
        for &(f, _) in &anchors[..leading] {
            self.place_float(f, left, max_width, origin_y);
        }
        // 初始假设：每行都是支柱行高，从 origin_y 依次排下。
        let mut rounds = SlotRounds::default();
        let capacity = line_capacity(items);
        let mut slots = self.exclusions.extrapolate_slots(
            Vec::new(),
            origin_y,
            default_height,
            left..right,
            capacity,
            &rounds,
        );
        loop {
            self.line_slots = Some(slots.clone());
            // 与无浮动时同一个断行入口（贪心断行、ruby 柱拆分与 `text-wrap-style` 重排）；
            // 逐行宽度经 `line_width_at` 读取，`float_band` 告诉重排有浮动收窄。
            let lines = self.with_first_line(first_line, |ctx| {
                ctx.wrap_inline_lines(
                    container,
                    items,
                    text,
                    max_width,
                    false,
                    collapsed,
                    Some(max_width),
                )
            });
            self.line_slots = None;
            let anchors = remap_float_anchors(anchors, &base_items, items);
            let (geoms, end_y, _) = self.line_geoms(
                container,
                &style,
                &lines,
                items,
                origin_y,
                marker_width,
                after_sibling,
                first_line,
            );
            let targets = self.align_lines_to_columns(&style, &geoms, end_y, &slots);
            let first_ends = self.first_segment_ends(container, items, text, &style, false);
            // 撤销上一轮放下的段内浮动，按本轮的行重新放置。
            if anchors.len() > leading {
                self.restore_flow(start);
                for &(f, _) in &anchors[..leading] {
                    self.place_float(f, left, max_width, origin_y);
                }
            }
            // 上一轮的避让只参与选择换栏行号。本轮从自然坐标重放该栏的
            // 绝对栏顶，再求本行的避让，绝不从已对齐的栏顶减去旧避让。
            let mut next = Vec::with_capacity(slots.len());
            let mut shift = 0.0_f64;
            let mut a = leading;
            for (i, line) in lines.iter().enumerate() {
                if let Some(&Some(start)) = targets.get(i) {
                    shift = shift.max(start - geoms[i].top);
                }
                let top = geoms[i].top + shift;
                let height = geoms[i].bottom - geoms[i].top;
                let indent = super::line_indent(&style, max_width, i == 0);
                let first_end = first_segment_end(&first_ends, line);
                let prefix = |ctx: &mut Self, end| {
                    ctx.with_line_style(first_line.filter(|_| i == 0), |ctx| {
                        ctx.line_content_width(items, line.range.start, end) + indent
                    })
                };
                let used = prefix(self, first_end);
                let skip = rounds.clearance(i, top, &self.exclusions);
                let mut slot =
                    self.exclusions
                        .line_slot(top + skip, height, left, right, Some(used));
                slot.skip += skip;
                let line_top = top + slot.skip;
                let is_last = i + 1 == lines.len();
                let mut deferred = Vec::new();
                while a < anchors.len() && anchor_on_line(anchors[a].1, line, items, is_last) {
                    let (f, k) = anchors[a];
                    a += 1;
                    let k = k.clamp(line.range.start, line.range.end);
                    let before = prefix(self, k);
                    let (_, outer) = self.float_inline_sizes(f, max_width);
                    let clear = self.style(f).clear;
                    let fits = !rounds.clears(i)
                        && deferred.is_empty()
                        && before + outer <= slot.width + 1. / 64.
                        && self
                            .exclusions
                            .last_float_top()
                            .is_none_or(|t| t <= line_top + EPS)
                        && self
                            .exclusions
                            .clearance_offset(clear)
                            .is_none_or(|c| c <= line_top + EPS);
                    if fits {
                        let delta = line_top - geoms[i].top;
                        let column_start = |b: f64| next_line_top(&geoms, &targets, i, delta, b);
                        self.place_float_in_flow(f, left, max_width, line_top, &column_start);
                        let narrowed = self
                            .exclusions
                            .line_slot(line_top, height, left, right, None);
                        slot = LineSlot {
                            skip: slot.skip,
                            ..narrowed
                        };
                    } else {
                        deferred.push(f);
                    }
                }
                shift += slot.skip;
                next.push(rounds.constrain(i, slot, used));
                // 推迟的浮动以下一行的顶边（本行底边）为起点（Blink `CreateLine`）。
                let bottom = line_top + height;
                let delta = line_top - geoms[i].top;
                for f in deferred {
                    let column_start = |b: f64| next_line_top(&geoms, &targets, i, delta, b);
                    self.place_float_in_flow(f, left, max_width, bottom, &column_start);
                }
            }
            let tail_y = end_y + shift;
            for &(f, _) in &anchors[a.min(anchors.len())..] {
                self.place_float(f, left, max_width, tail_y);
            }
            let next = self.exclusions.extrapolate_slots(
                next,
                tail_y,
                default_height,
                left..right,
                capacity,
                &rounds,
            );
            if !rounds.advance(&mut slots, next, max_width) {
                return (lines, slots);
            }
            items.clone_from(&base_items);
            collapsed.clone_from(&base_collapsed);
        }
    }

    /// 从每个断点起的第一个不可断段的终点（按 0 宽、min-content 规则断行），键为段起点。
    ///
    /// 被浮动压窄的行区间只要放得下行首这一段，Blink 就在窄区间里断行；连这一段都放不下
    /// （`LineInfo::HasOverflow`）才移到下一个排除机会（`InlineLayoutAlgorithm::Layout`
    /// 逐个尝试 `LayoutOpportunity`）。因此判断「放不放得下」看的是行首这一段，而不是上一轮
    /// 按别的宽度断出来的整行内容。
    pub(super) fn first_segment_ends(
        &self,
        container: NodeId,
        items: &[InlineItem],
        text: &str,
        style: &ComputedStyle,
        vertical: bool,
    ) -> HashMap<usize, usize> {
        self.compute_line_breaks(container, items, text, style, 0., vertical, true)
            .into_iter()
            .map(|l| (l.range.start, l.range.end))
            .collect()
    }

    /// 行内项 [start, end) 去掉行尾可折叠空格后的行内尺寸（Blink `LineBreaker::position_`
    /// 扣除 `TrailingCollapsibleSpaceWidth`）。
    fn line_content_width(&self, items: &[InlineItem], start: usize, end: usize) -> f64 {
        if end <= start {
            return 0.;
        }
        let trim_end = trim_trailing_spaces(items, start, end);
        let merged = rejoin_cluster_fragments(&items[start..trim_end]);
        let para = super::ParagraphContext::around(items, start, trim_end);
        self.measure_line_inline_size(merged.as_ref(), false, para)
    }
}

/// 行 `line` 的行首不可断段的终点（见 `first_segment_ends`）；行首不是 min-content 断点时
/// （如 `overflow-wrap: break-word` 在词内断开）退回整行。
pub(super) fn first_segment_end(first_ends: &HashMap<usize, usize>, line: &LineInfo) -> usize {
    first_ends
        .get(&line.range.start)
        .map_or(line.range.end, |&e| e.min(line.range.end))
}

/// 原始锚点记录的是柱前后的项数。每轮重新断行后，一个原柱可能已变成多片，
/// 必须越过该柱的最后一片。按缓冲区末端对齐，不把相邻的零宽项计入该柱。
pub(super) fn remap_float_anchors<'a>(
    anchors: &'a [(NodeId, usize)],
    original: &[InlineItem],
    items: &[InlineItem],
) -> std::borrow::Cow<'a, [(NodeId, usize)]> {
    if items.len() == original.len() || anchors.is_empty() {
        return std::borrow::Cow::Borrowed(anchors);
    }
    let (mut old, mut new) = (0, 0);
    let mut mapped = Vec::with_capacity(anchors.len());
    for &(id, before) in anchors {
        while old < before && old < original.len() && new < items.len() {
            let end = original[old].buf_end;
            while new + 1 < items.len()
                && items[new].ends_line_in_ruby()
                && items[new].buf_end < end
            {
                new += 1;
            }
            new += 1;
            old += 1;
        }
        mapped.push((id, new));
    }
    std::borrow::Cow::Owned(mapped)
}

/// 锚点 `k`（浮动之前的行内项数）是否属于行 `line`：在行内，或恰在行尾且本行不是强制换行
/// 结束的（见 `break_lines_around_floats`）；末行收下其后全部锚点。
pub(super) fn anchor_on_line(
    k: usize,
    line: &LineInfo,
    items: &[InlineItem],
    is_last: bool,
) -> bool {
    let (start, end) = (line.range.start, line.range.end);
    k < end || is_last || (k == end && end > start && !items[end - 1].is_forced_break())
}

/// 按已选的换栏位置预估跨过栏界的第一行。当前行后的浮动尚未放置，
/// 不能把上一轮这些浮动造成的避让反馈给它们自身。
fn next_line_top(
    geoms: &[super::LineGeom],
    targets: &[Option<f64>],
    first: usize,
    mut shift: f64,
    boundary: f64,
) -> f64 {
    for (i, g) in geoms.iter().enumerate().skip(first) {
        if let Some(&Some(start)) = targets.get(i) {
            shift = shift.max(start - g.top);
        }
        if g.bottom + shift > boundary + 1e-6 {
            return (g.top + shift).min(boundary);
        }
    }
    boundary
}

/// 分栏容器的一栏：排版期整段内容排在一条连续的长条上，第 k 栏对应长条上
/// [top + k·height, top + (k + 1)·height)（见 column_layout.rs 的事后分片）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fragmentainer {
    pub(super) top: f64,
    pub(super) height: f64,
    /// 排版期就把行盒排在栏坐标里（越过栏底的行移到下一栏的栏顶，见
    /// [`LayoutContext::align_lines_to_columns`]）。只在分栏里有浮动时需要：排除区与行盒求交
    /// 依赖绝对块向位置，长条坐标必须与栏坐标一致，浮动续到下一栏的部分才会在那一栏的
    /// 行盒旁边占据排除区（Blink 在每个碎片容器里带着延续的 exclusion space 排版）。
    /// 没有浮动时行盒排版与块向位置无关，事后平移即可。
    pub(super) align_lines: bool,
}

/// 行间断点的吸引力（与 column_layout.rs 的 `line_appeal` 同一规则）：断点前本栏至少
/// `orphans` 行、断点后至少 `widows` 行才是完美断点。
fn line_break_perfect(before: usize, after: usize, orphans: usize, widows: usize) -> bool {
    before >= orphans && after >= widows
}

impl LayoutContext<'_> {
    /// 栏坐标排版（Blink 在碎片容器里排行盒）：一段行内内容的某行越过栏底时，在本段内选
    /// 断点并把断点后的行整体下移到下一栏的栏顶。断点按碎片化一侧相同的规则选：
    /// 越过栏底的那一行之前的断点若违反 `orphans` / `widows`，取本栏里最靠后的完美断点
    /// （Blink `BreakAppeal` / `EarlyBreak` 在行间的效果）。
    ///
    /// 只处理段内的行间断点。首行就放不下（断在整个块之前）或本栏找不到完美断点时
    /// 不移动：这类断点可能落在本段之外（前面的兄弟、整块移走），交给事后碎片化决定。
    ///
    /// 记录被推进下一栏的行及其绝对栏顶。浮动避让属于受影响的本行，
    /// 不得扩大前一行，从而反过来挪动该浮动的锚点。
    pub(super) fn align_lines_to_columns(
        &self,
        style: &ComputedStyle,
        geoms: &[super::LineGeom],
        mut end_y: f64,
        slots: &[LineSlot],
    ) -> Vec<Option<f64>> {
        let Some(frag) = self
            .fragmentainer
            .filter(|f| f.align_lines && f.height > 0.)
        else {
            return Vec::new();
        };
        let count = geoms.len();
        let mut targets = vec![None; count];
        let mut skip = 0.;
        let mut tops = Vec::with_capacity(count);
        for (i, g) in geoms.iter().enumerate() {
            skip += slots.get(i).map_or(0., |s| s.skip);
            tops.push(g.top + skip);
        }
        end_y += skip;
        let (orphans, widows) = (style.orphans as usize, style.widows as usize);
        let mut shift = 0.;
        let column_end = |y: f64| {
            let k = libm::floor((y - frag.top) / frag.height + EPS).max(0.);
            frag.top + (k + 1.) * frag.height
        };
        let mut first = 0;
        let mut i = 0;
        while i < count {
            let end = column_end(tops[first] + shift);
            // 跨过栏界的空档没有行盒。避让已经把下一行送到新栏时，
            // 本行仍然能留在原栏，下一行也不再另加一次换栏距离。
            let bottom = tops.get(i + 1).map_or(end_y, |&next| {
                next - slots.get(i + 1).map_or(0., |s| s.skip)
            });
            if bottom + shift <= end + 1e-6 {
                i += 1;
                continue;
            }
            if tops[i] + shift >= end - 1e-6 {
                // 已经整行落在后面的栏里（例如被浮动挤下）：从这一行起算新的一栏。
                first = i;
                continue;
            }
            if i == first {
                // 本栏的首行就放不下：在栏顶时只能溢出；不在栏顶是断在整块之前，交给事后碎片化。
                let start = end - frag.height;
                if tops[i] + shift > start + 1e-6 {
                    return targets;
                }
                i += 1;
                continue;
            }
            // 在 (first, i] 里取最靠后的完美断点。本栏的行不从栏顶开始时，没有完美断点意味着
            // 更好的断点可能在本段之外，不在这里决定；从栏顶开始时本栏只有本段的断点，
            // 都不完美就在越界的那一行之前断开（放宽孤行寡行）。
            let perfect = (first + 1..=i)
                .rev()
                .find(|&b| line_break_perfect(b - first, count - b, orphans, widows));
            let b = match perfect {
                Some(b) => b,
                None if tops[first] + shift <= end - frag.height + 1e-6 => i,
                None => return targets,
            };
            targets[b] = Some(end);
            shift = end - tops[b];
            first = b;
            i = b;
        }
        targets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tall_exclusion_uses_the_input_extent_not_a_fixed_number_of_slots() {
        let mut space = ExclusionSpace::default();
        space.push_box(
            NodeId::default(),
            FloatSide::Left,
            (0., 20.),
            (0., 100_000.),
        );
        let rounds = SlotRounds::default();
        let slots = space.extrapolate_slots(Vec::new(), 0., 10., 0.0..100., 5073, &rounds);
        assert_eq!(slots.len(), 5073);
        assert!(slots
            .iter()
            .all(|s| (s.offset, s.width, s.skip) == (20., 80., 0.)));
        let slots = space.extrapolate_slots(Vec::new(), 99990., 10., 0.0..100., 5073, &rounds);
        assert_eq!(slots.len(), 1);
    }

    #[test]
    fn distinct_float_positions_keep_iterating_until_the_last_slot_agrees() {
        let mut rounds = SlotRounds::default();
        let mut slots = Vec::new();
        for step in 1..=19 {
            let mut next = vec![LineSlot::whole(100.); 80];
            next[79].width -= f64::from(step);
            assert!(rounds.advance(&mut slots, next, 100.));
        }
        let mut next = slots.clone();
        next.push(LineSlot::whole(100.));
        assert!(!rounds.advance(&mut slots, next, 100.));
        assert_eq!(slots.last().unwrap().width, 81.);
        assert!(rounds.reserved.is_empty() && rounds.cleared.is_empty());
    }

    #[test]
    fn oscillating_exclusions_reuse_only_the_common_band_or_move_below() {
        let a = LineSlot {
            offset: 10.,
            ..LineSlot::whole(90.)
        };
        let b = LineSlot::whole(90.);
        let mut slots = vec![a];
        let mut rounds = SlotRounds::default();
        assert!(rounds.advance(&mut slots, vec![b], 100.));
        assert!(rounds.advance(&mut slots, vec![a], 100.));
        let common = rounds.constrain(0, b, 70.);
        assert_eq!(
            common,
            LineSlot {
                offset: 10.,
                ..LineSlot::whole(80.)
            }
        );
        assert!(rounds.advance(&mut slots, vec![common], 100.));
        let again = rounds.constrain(0, a, 70.);
        assert!(!rounds.advance(&mut slots, vec![again], 100.));
        // 若实际首个不可拆段已宽于交集，则改放整行并重排它的行内浮动。
        assert_eq!(rounds.constrain(0, b, 85.), b);
        assert!(rounds.clears(0));
        let mut space = ExclusionSpace::default();
        space.push_box(NodeId::default(), FloatSide::Right, (90., 100.), (0., 47.));
        assert_eq!(rounds.clearance(0, 25., &space), 22.);
        let next = space.extrapolate_slots(Vec::new(), 25., 10., 0.0..100., 5, &rounds);
        assert_eq!(
            next,
            [LineSlot {
                skip: 22.,
                ..LineSlot::whole(100.)
            }]
        );
        assert!(rounds.advance(&mut slots, next.clone(), 100.));
        assert!(!rounds.advance(&mut slots, next, 100.));
    }

    #[test]
    fn oscillating_fragmentainer_clearance_honours_the_larger_displacement() {
        let mut rounds = SlotRounds::default();
        let a = LineSlot {
            skip: 8.,
            ..LineSlot::whole(100.)
        };
        let b = LineSlot {
            skip: 15.,
            ..LineSlot::whole(100.)
        };
        let mut slots = vec![b];
        for _ in 0..2 {
            assert!(rounds.advance(&mut slots, vec![a], 100.));
            assert!(rounds.advance(&mut slots, vec![b], 100.));
            assert!(rounds.clears(0));
        }
        assert_eq!(rounds.clearance(0, 20., &ExclusionSpace::default()), 15.);
        assert!(!rounds.advance(&mut slots, vec![b], 100.));
    }

    fn rect(side: FloatSide, left: f64, right: f64, top: f64, bottom: f64) -> Exclusion {
        Exclusion {
            node: NodeId::default(),
            side,
            left,
            right,
            top,
            bottom,
            shape: None,
            initial_letter: false,
        }
    }

    #[test]
    fn initial_letter_boxes_narrow_lines_but_are_not_cleared() {
        let mut space = ExclusionSpace::default();
        space.push_initial_letter(NodeId::default(), FloatSide::Left, (0., 40.), (0., 36.));
        // 行盒与首字下沉盒重叠时让开，越过底边恢复全宽。
        let slot = space.line_slot(0., 18., 0., 100., None);
        assert_eq!((slot.offset, slot.width), (40., 60.));
        let below = space.line_slot(36., 18., 0., 100., None);
        assert_eq!((below.offset, below.width), (0., 100.));
        // 它不是浮动：clear 与规则 5 不看它；BFC 根的自动高度仍包含它。
        assert_eq!(space.clearance_offset(FloatSide::Both), None);
        assert_eq!(space.last_float_top(), None);
        assert_eq!(space.max_bottom(), Some(36.));
        // 只有下一个以首字下沉开头的段落越过它（InitialLetterClearanceOffset）。
        assert_eq!(space.initial_letter_clearance_offset(), Some(36.));
        space.push_box(NodeId::default(), FloatSide::Left, (0., 10.), (0., 90.));
        assert_eq!(space.initial_letter_clearance_offset(), Some(36.));
    }

    #[test]
    fn opposing_floats_release_space_at_the_nearest_bottom() {
        let space = ExclusionSpace {
            list: vec![
                rect(FloatSide::Left, 0., 30., 0., 20.),
                rect(FloatSide::Right, 90., 100., 0., 40.),
            ],
        };
        let at = |w: f64| {
            let o = space.find_opportunity(0., 0., 100., w, 0.);
            (o.top, o.left, o.right)
        };
        assert_eq!(at(45.), (0., 30., 90.));
        assert_eq!(at(65.), (20., 0., 90.));
        assert_eq!(at(115.), (40., 0., 100.));
        assert_eq!(space.clearance_offset(FloatSide::Left), Some(20.));
        assert_eq!(space.clearance_offset(FloatSide::Both), Some(40.));
    }

    #[test]
    fn block_size_sees_floats_that_start_lower() {
        // 30px 高的盒子从 0 开始会碰到 10px 处开始的左浮动。
        let space = ExclusionSpace {
            list: vec![rect(FloatSide::Left, 0., 50., 10., 25.)],
        };
        let o = space.find_opportunity(0., 0., 100., 80., 30.);
        assert_eq!((o.top, o.left), (25., 0.));
        let o = space.find_opportunity(0., 0., 100., 40., 30.);
        assert_eq!((o.top, o.left), (0., 50.));
    }

    #[test]
    fn lines_overflowing_a_narrowed_band_move_below_the_float() {
        let space = ExclusionSpace {
            list: vec![rect(FloatSide::Left, 0., 60., 0., 30.)],
        };
        let fits = space.line_slot(0., 10., 0., 100., Some(35.));
        assert_eq!(
            fits,
            LineSlot {
                offset: 60.,
                width: 40.,
                skip: 0.
            }
        );
        let pushed = space.line_slot(0., 10., 0., 100., Some(55.));
        assert_eq!(
            pushed,
            LineSlot {
                offset: 0.,
                width: 100.,
                skip: 30.
            }
        );
        // 浮动在行中间结束：整行都受影响。
        let partial = space.line_slot(25., 10., 0., 100., None);
        assert_eq!(partial.offset, 60.);
    }
}
