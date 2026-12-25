//! CSS Flexbox 1 弹性布局，按 Blink `FlexLayoutAlgorithm`（flex_layout_algorithm.cc）的机制组织：
//!
//! 1. 收集项目（`order` 稳定排序、跳过脱流子盒）→ 弹性基准尺寸、自动最小尺寸、假设主尺寸；
//! 2. 按假设外主尺寸贪心分行（`flex-wrap`），列方向的分行长度取确定高度，否则取 `max-height`；
//! 3. 每行按 §9.7 冻结迭代解析可伸缩长度（见 `LayoutContext::resolve_flexible_lengths`），
//!    并求行交叉尺寸：普通项目取外交叉尺寸，基线对齐项目按主 / 次两个基线共享组分别取
//!    上、下两段的最大值（`first baseline` 与 `last baseline`、`wrap-reverse` 会交换分组）；
//! 4. `align-content`：单行时行交叉尺寸就是容器内容交叉尺寸，多行时先按 `stretch` 分配
//!    剩余空间，再按对齐与分布求行偏移（`wrap-reverse` 反转行序，`LayoutUnitDiffuser` 分配余数）；
//! 5. 每行按 `justify-content` / 主轴 `margin: auto` 放置项目（`*-reverse` 反转项目顺序），
//!    交叉轴按 `align-self` 对齐、拉伸，并累计容器的首末基线。
//!
//! 另含：绝对定位子盒的静态位置（Blink `HandleOutOfFlowPositionedItems`）、行 / 列容器的
//! 内在宽度（Blink `ComputeMinMaxSizeOfRowContainer` 与多行列容器）、竖排书写模式中的弹性容器。
//! 所有分配都按 LayoutUnit（1/64 px）整数运算，保证全平台逐字节一致。
use super::*;
use crate::style::{AlignContent, LengthPercentage};
use std::ops::Range;

/// Blink LayoutUnit：1/64 px 定点数。
fn to_raw(v: f64) -> i64 {
    (v * 64.0).round() as i64
}

fn from_raw(r: i64) -> f64 {
    r as f64 / 64.0
}

/// LayoutUnit 除以整数：原始值整数除法，向零截断。
fn lu_div(v: f64, n: i64) -> f64 {
    from_raw(to_raw(v) / n.max(1))
}

/// Blink `LayoutUnitDiffuser`：把 `size` 均分到 `buckets` 份，余下的最小单位按 Bresenham 方式散布。
struct Diffuser {
    base: i64,
    dx: u64,
    dy: u64,
    x: u64,
    y: u64,
    count: u64,
}

impl Diffuser {
    fn new(size: f64, buckets: usize) -> Self {
        let raw = to_raw(size).max(0);
        if buckets == 0 {
            return Self::empty();
        }
        let b = buckets as i64;
        Self {
            base: raw / b,
            dx: (raw % b) as u64 * 2,
            dy: buckets as u64 * 2,
            x: 0,
            y: buckets as u64,
            count: buckets as u64,
        }
    }

    fn empty() -> Self {
        Self {
            base: 0,
            dx: 0,
            dy: 0,
            x: 0,
            y: 0,
            count: 0,
        }
    }

    fn next(&mut self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        self.count -= 1;
        self.x += self.dx;
        if self.x >= self.y {
            self.y += self.dy;
            from_raw(self.base + 1)
        } else {
            from_raw(self.base)
        }
    }
}

/// Blink `ContentPosition` 中弹性布局用到的部分（`left / right`、`flex-start / flex-end` 已解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentPos {
    FlowStart,
    FlowEnd,
    Start,
    End,
    Center,
}

/// Blink `ContentDistributionType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Distribution {
    Default,
    Between,
    Around,
    Evenly,
    Stretch,
}

/// 已解析的 `justify-content` / `align-content`。
#[derive(Debug, Clone, Copy)]
struct ContentAlign {
    pos: ContentPos,
    dist: Distribution,
    safe: bool,
}

impl ContentAlign {
    /// Blink `ResolvedJustifyContent`：`left / right` 按主轴与书写方向折算为 start / end。
    fn justify(style: &ComputedStyle, is_column: bool) -> Self {
        use ContentPos as P;
        use Distribution as D;
        let (pos, dist) = match style.justify_content {
            JustifyContent::FlexStart => (P::FlowStart, D::Default),
            JustifyContent::FlexEnd => (P::FlowEnd, D::Default),
            JustifyContent::Start => (P::Start, D::Default),
            JustifyContent::End => (P::End, D::Default),
            JustifyContent::Center => (P::Center, D::Default),
            JustifyContent::SpaceBetween => (P::FlowStart, D::Between),
            JustifyContent::SpaceAround => (P::FlowStart, D::Around),
            JustifyContent::SpaceEvenly => (P::FlowStart, D::Evenly),
            j @ (JustifyContent::Left | JustifyContent::Right) => {
                let left = j == JustifyContent::Left;
                let pos = if !is_column {
                    if left == (style.direction == Direction::Ltr) {
                        P::Start
                    } else {
                        P::End
                    }
                } else {
                    // 列方向主轴是块轴：横排时自上而下，回退为 start；竖排时按块轴的物理左右折算。
                    match style.writing_mode {
                        WritingMode::HorizontalTb => P::Start,
                        WritingMode::VerticalRl if left => P::End,
                        WritingMode::VerticalRl => P::Start,
                        WritingMode::VerticalLr if left => P::Start,
                        WritingMode::VerticalLr => P::End,
                    }
                };
                (pos, D::Default)
            }
        };
        Self {
            pos,
            dist,
            safe: style.flex_ext.justify_safe,
        }
    }

    fn align_content(style: &ComputedStyle) -> Self {
        use ContentPos as P;
        use Distribution as D;
        let (pos, dist) = match style.flex_ext.align_content {
            AlignContent::Normal => (P::FlowStart, D::Default),
            AlignContent::Stretch => (P::FlowStart, D::Stretch),
            AlignContent::FlexStart => (P::FlowStart, D::Default),
            AlignContent::FlexEnd => (P::FlowEnd, D::Default),
            AlignContent::Start => (P::Start, D::Default),
            AlignContent::End => (P::End, D::Default),
            AlignContent::Center => (P::Center, D::Default),
            AlignContent::SpaceBetween => (P::FlowStart, D::Between),
            AlignContent::SpaceAround => (P::FlowStart, D::Around),
            AlignContent::SpaceEvenly => (P::FlowStart, D::Evenly),
        };
        Self {
            pos,
            dist,
            safe: style.flex_ext.align_content_safe,
        }
    }

    /// Blink `InitialContentPositionOffset`（在已按 `is_reverse` 反转的序列上）。
    fn initial_offset(self, free: f64, n: usize, is_reverse: bool) -> f64 {
        let n = n as i64;
        match self.dist {
            Distribution::Default => {}
            Distribution::Between => {
                if free > 0.0 && n > 1 {
                    return 0.0;
                }
                return if is_reverse { free } else { 0.0 };
            }
            Distribution::Around => {
                if free > 0.0 && n > 0 {
                    return lu_div(free, 2 * n);
                }
                // 回退为 safe center。
                return lu_div(free, 2).max(0.0);
            }
            Distribution::Evenly => {
                if free > 0.0 && n > 0 {
                    return lu_div(free, n + 1);
                }
                return lu_div(free, 2).max(0.0);
            }
            Distribution::Stretch => return if is_reverse { free } else { 0.0 },
        }
        if free <= 0.0 && self.safe {
            return 0.0;
        }
        match self.pos {
            ContentPos::Center => lu_div(free, 2),
            ContentPos::Start => 0.0,
            ContentPos::End => free,
            ContentPos::FlowEnd => {
                if is_reverse {
                    0.0
                } else {
                    free
                }
            }
            ContentPos::FlowStart => {
                if is_reverse {
                    free
                } else {
                    0.0
                }
            }
        }
    }

    /// Blink `ContentDistributionSpace`：相邻项目 / 行之间的额外间距。
    fn distribution(self, free: f64, n: usize) -> Diffuser {
        if free <= 0.0 || n <= 1 {
            return Diffuser::empty();
        }
        match self.dist {
            Distribution::Default | Distribution::Stretch => Diffuser::empty(),
            Distribution::Between => Diffuser::new(free, n - 1),
            Distribution::Evenly => Diffuser::new(free, n + 1),
            Distribution::Around => Diffuser::new(free, n),
        }
    }
}

/// 交叉轴对齐（Blink `ResolvedAlignSelf` 之后的 `ItemPosition`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrossAlign {
    Start,
    End,
    Center,
    Stretch,
    Baseline { last: bool },
}

/// 一行内某个项目的主轴占位（按容器书写方向的逻辑起止边）。
#[derive(Debug, Clone, Copy)]
struct MainSlot {
    /// 主轴边框盒尺寸。
    size: f64,
    /// 主轴逻辑起、止外边距（`auto` 时为 0）。
    margin: [f64; 2],
    auto: [bool; 2],
}

/// 弹性布局结果：内容区在块轴上的自然尺寸（尚未应用容器自身 min/max）与首末基线（相对内容盒顶边）。
#[derive(Debug, Clone, Copy)]
pub(super) struct FlexOutcome {
    pub(super) size: f64,
    pub(super) first_baseline: Option<f64>,
    pub(super) last_baseline: Option<f64>,
}

/// 按主轴放置一行项目，返回各项目（按 order 顺序）边框盒相对主轴逻辑起点的偏移。
/// 对应 Blink `GiveItemsFinalPositionAndSize` 的主轴部分：正的剩余空间先分给 `margin: auto`，
/// 否则按 `justify-content`；`flex_reverse` 时在反转后的序列上计算。
fn place_main(
    slots: &[MainSlot],
    inner: f64,
    gap: f64,
    justify: ContentAlign,
    flex_reverse: bool,
) -> Vec<f64> {
    let n = slots.len();
    let used: f64 = slots
        .iter()
        .map(|s| s.size + s.margin[0] + s.margin[1])
        .sum::<f64>()
        + gap * n.saturating_sub(1) as f64;
    let free = inner - used;
    let auto_count: usize = slots
        .iter()
        .map(|s| usize::from(s.auto[0]) + usize::from(s.auto[1]))
        .sum();
    let apply_auto = auto_count > 0 && free > 0.0;
    let justify_free = if apply_auto { 0.0 } else { free };
    let mut auto_space = if apply_auto {
        Diffuser::new(free, auto_count)
    } else {
        Diffuser::empty()
    };
    let mut between = justify.distribution(justify_free, n);
    let mut offset = justify.initial_offset(justify_free, n, flex_reverse);
    let order: Vec<usize> = if flex_reverse {
        (0..n).rev().collect()
    } else {
        (0..n).collect()
    };
    let mut out = vec![0.0; n];
    for i in order {
        let s = slots[i];
        let start = if s.auto[0] {
            auto_space.next()
        } else {
            s.margin[0]
        };
        let end = if s.auto[1] {
            auto_space.next()
        } else {
            s.margin[1]
        };
        offset += start;
        out[i] = offset;
        offset += s.size + end + between.next() + gap;
    }
    out
}

/// Blink `BreakIntoLines`：按假设外主尺寸贪心分行，返回 (项目区间, 行假设主尺寸之和含间距)。
fn break_lines(outer: &[f64], limit: f64, gap: f64, multi: bool) -> Vec<(Range<usize>, f64)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < outer.len() {
        let mut sum = 0.0;
        let mut end = start;
        while end < outer.len() {
            // 1e-9 只吸收 f64 累加误差，LayoutUnit 上等价于严格大于。
            if multi && end > start && sum + outer[end] > limit + 1e-9 {
                break;
            }
            sum += outer[end] + gap;
            end += 1;
        }
        lines.push((start..end, sum - gap));
        start = end;
    }
    lines
}

/// 多行容器按 `align-content` 拉伸行并求各行相对交叉轴起点的偏移；单行时行交叉尺寸取容器内容交叉尺寸。
fn align_lines(
    style: &ComputedStyle,
    line_cross: &mut [f64],
    content_cross: f64,
    gap: f64,
    multi: bool,
) -> Vec<f64> {
    let n = line_cross.len();
    let mut offsets = vec![0.0; n];
    if n == 0 {
        return offsets;
    }
    let content_cross = content_cross.max(0.0);
    if !multi {
        line_cross[n - 1] = content_cross;
        return offsets;
    }
    let wrap_reverse = style.flex_ext.wrap_reverse;
    let order: Vec<usize> = if wrap_reverse {
        (0..n).rev().collect()
    } else {
        (0..n).collect()
    };
    let mut free = content_cross - line_cross.iter().sum::<f64>() - gap * (n - 1) as f64;
    if free >= 0.0
        && matches!(
            style.flex_ext.align_content,
            AlignContent::Normal | AlignContent::Stretch
        )
    {
        let mut extra = Diffuser::new(free, n);
        for &i in &order {
            line_cross[i] += extra.next();
        }
        free = 0.0;
    }
    let align = ContentAlign::align_content(style);
    let mut between = align.distribution(free, n);
    let mut offset = align.initial_offset(free, n, wrap_reverse);
    for &i in &order {
        offsets[i] = offset;
        offset += line_cross[i] + between.next() + gap;
    }
    offsets
}

/// 交叉轴对齐偏移（相对行交叉起点到项目外边距盒起点），对应 Blink 的 `cross_axis_offset`。
/// `baseline` 为 (是否主基线组, 组内最大上段 − 本项目上段)。
fn cross_offset(
    align: CrossAlign,
    space: f64,
    safe: bool,
    wrap_reverse: bool,
    baseline: (bool, f64),
) -> f64 {
    let space = if safe { space.max(0.0) } else { space };
    match align {
        CrossAlign::Center => lu_div(space, 2),
        CrossAlign::Start => 0.0,
        CrossAlign::End => space,
        CrossAlign::Stretch => {
            if wrap_reverse {
                space
            } else {
                0.0
            }
        }
        CrossAlign::Baseline { .. } => {
            let (major, delta) = baseline;
            if major {
                delta
            } else {
                space - delta
            }
        }
    }
}

/// Blink `BaselineAscent` 与 `DetermineBaselineGroup`：`first_b / last_b` 为从项目交叉起始边框边
/// 量起的基线，`size` 为交叉向边框尺寸。返回 (是否主基线组, 上段)。主组对齐到行交叉起点，
/// 次组对齐到行交叉终点；`last baseline` 与 `wrap-reverse` 各交换一次分组并改从终点量基线。
fn baseline_ascent(
    last: bool,
    wrap_reverse: bool,
    first_b: f64,
    last_b: f64,
    size: f64,
    margin_start: f64,
    margin_end: f64,
) -> (bool, f64) {
    let b = if last { last_b } else { first_b };
    baseline_ascent_dir(last, wrap_reverse, true, b, size, margin_start, margin_end)
}

/// Blink `DetermineBaselineGroup` + `BaselineAscent` 的一般形式：`same_dir` 表示基线书写模式的
/// 块起点与容器交叉起点同侧（平行上下文中为「与容器同一书写模式」，非平行上下文中为 LTR）；
/// 不同侧时主 / 次组再交换一次。`b` 是在基线书写模式中从项目块起始边框边量起的基线。
fn baseline_ascent_dir(
    last: bool,
    wrap_reverse: bool,
    same_dir: bool,
    b: f64,
    size: f64,
    margin_start: f64,
    margin_end: f64,
) -> (bool, f64) {
    let b = if wrap_reverse != last { size - b } else { b };
    let major = (wrap_reverse == last) == same_dir;
    (major, if major { margin_start } else { margin_end } + b)
}

/// 百分比间距：`px` 是计算值缓存（百分比按 0），有百分比时按参照尺寸重新求值并向下取到 LayoutUnit。
fn resolve_gap(px: f64, value: Option<&LengthPercentage>, base: Option<f64>) -> f64 {
    match value {
        None | Some(LengthPercentage::Px(_)) => px,
        Some(v) => floor_layout_unit(v.resolve(base).max(0.0)),
    }
}

/// `column-gap`：行内轴方向的间距，百分比相对容器内容盒行内尺寸。
fn column_gap(style: &ComputedStyle, inline_base: Option<f64>) -> f64 {
    resolve_gap(style.gap, style.columns.gap_value(), inline_base)
}

/// `row-gap`：块轴方向的间距，百分比相对容器内容盒的确定块尺寸，不确定时为 0。
fn row_gap(style: &ComputedStyle, block_base: Option<f64>) -> f64 {
    resolve_gap(style.row_gap, style.flex_ext.row_gap.as_ref(), block_base)
}

/// 主组 / 次组基线共享组的上下段。
type BaselineGroups = [Option<VExtent>; 2];

fn unite_group(groups: &mut BaselineGroups, major: bool, span: VExtent) {
    groups[usize::from(!major)].get_or_insert(span).unite(span);
}

/// 容器首末基线（Blink `BaselineAccumulator`）：首行先取主组、再取次组，末行先取次组、再取主组，
/// 都没有时取首行第一个 / 末行最后一个放置的项目的基线。
fn container_baselines(
    line_order: &[usize],
    groups: &[BaselineGroups],
    line_offsets: &[f64],
    line_cross: &[f64],
    first_fallback: Option<f64>,
    last_fallback: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    let (Some(&fl), Some(&ll)) = (line_order.first(), line_order.last()) else {
        return (None, None);
    };
    let major = |l: usize| groups[l][0].map(|g| line_offsets[l] + g.ascent);
    let minor = |l: usize| groups[l][1].map(|g| line_offsets[l] + line_cross[l] - g.ascent);
    let first = major(fl).or_else(|| minor(fl)).or(first_fallback);
    let last = minor(ll).or_else(|| major(ll)).or(last_fallback);
    (first, last)
}

impl LayoutContext<'_> {
    /// 以给定内容宽度把项目排在 (x, y)（外边距盒左上角），返回边框盒高度与首末行基线（相对上边框）。
    pub(super) fn layout_flex_item_measured(
        &mut self,
        container_id: NodeId,
        item: &FlexItem,
        x: f64,
        y: f64,
        content_w: f64,
    ) -> (f64, Option<f64>, Option<f64>) {
        match &item.kind {
            FlexItemKind::Element(c) => {
                let c = *c;
                let (m, _, hp, _) = self.flex_item_mbp(item);
                self.width_override.insert(c, content_w);
                // 弹性项目建立独立格式化上下文：外边距不与子盒折叠。
                let res = self.layout_block(c, x, y + m[0], content_w + hp + m[1] + m[3], true);
                self.width_override.remove(&c);
                (res.border_height, res.first_baseline, res.last_baseline)
            }
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                let r = self.layout_inline_children(container_id, &nodes, x, y, content_w);
                (
                    r.height,
                    r.first_baseline.map(|b| b - y),
                    r.last_baseline.map(|b| b - y),
                )
            }
        }
    }

    /// Blink `ResolvedAlignSelf`：交叉轴有 `auto` 外边距时按 start；`flex-start / flex-end`
    /// 随 `wrap-reverse` 互换，`start / end` 不互换。返回 (对齐, 是否 safe)。
    pub(super) fn flex_cross_align(
        &self,
        container: &ComputedStyle,
        item: &FlexItem,
        cross_auto: bool,
    ) -> (CrossAlign, bool) {
        if cross_auto {
            return (CrossAlign::Start, false);
        }
        let (align, safe) = match item.kind {
            FlexItemKind::Element(c) => {
                let s = self.style(c);
                match s.align_self {
                    AlignItems::Auto => {
                        (container.align_items, container.flex_ext.align_items_safe)
                    }
                    a => (a, s.flex_ext.align_self_safe),
                }
            }
            FlexItemKind::Anonymous(_) => {
                (container.align_items, container.flex_ext.align_items_safe)
            }
        };
        let wrap_reverse = container.flex_ext.wrap_reverse;
        let kind = match align {
            AlignItems::FlexStart if wrap_reverse => CrossAlign::End,
            AlignItems::FlexStart | AlignItems::Start => CrossAlign::Start,
            AlignItems::FlexEnd if wrap_reverse => CrossAlign::Start,
            AlignItems::FlexEnd | AlignItems::End => CrossAlign::End,
            AlignItems::Center => CrossAlign::Center,
            // `normal` 在弹性布局里就是 stretch。
            AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto => CrossAlign::Stretch,
            AlignItems::Baseline => CrossAlign::Baseline { last: false },
            AlignItems::LastBaseline => CrossAlign::Baseline { last: true },
            // `left / right` 不是 `align-*` 的合法值，解析时已拒绝。
            AlignItems::Left | AlignItems::Right => CrossAlign::Start,
        };
        (kind, safe)
    }

    /// `flex-basis` 的使用值（内容区）：`content` 与无法解析的百分比按内容尺寸，`auto` 取主轴
    /// 尺寸属性，二者都不确定时也按内容尺寸。
    fn flex_base_size(
        &self,
        s: &ComputedStyle,
        main_size_prop: LengthOrAuto,
        percent_base: Option<f64>,
        main_bp: f64,
        content: f64,
    ) -> f64 {
        if s.flex_ext.basis_content {
            return content;
        }
        let basis = match s.flex_basis {
            LengthOrAuto::Auto => main_size_prop,
            b => b,
        };
        self.resolve_length_raw(basis, percent_base)
            .map_or(content, |b| Self::to_content_size(b, main_bp, s.box_sizing))
    }

    /// CSS Flexbox 1 横向主轴（`row` / `row-reverse`，含多行与 `wrap-reverse`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_flex_row(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        content_x: f64,
        content_y: f64,
        inner_main: f64,
        explicit_height: Option<f64>,
        min_content_h: Option<f64>,
        max_content_h: Option<f64>,
    ) -> FlexOutcome {
        let flex_reverse = style.flex_direction == FlexDirection::RowReverse;
        let rtl = style.direction == Direction::Rtl;
        let wrap_reverse = style.flex_ext.wrap_reverse;
        let multi = style.flex_wrap;
        let gap = column_gap(style, Some(inner_main));
        let line_gap = row_gap(style, explicit_height);
        // 主轴逻辑起止边对应的物理边（左 = 3，右 = 1）。
        let (ms, me) = if rtl { (1, 3) } else { (3, 1) };

        // 1. 弹性基准尺寸、自动 / 显式最小与最大尺寸、假设主尺寸（CSS Flexbox 1 §4.5 / §9.2）。
        for it in items.iter_mut() {
            let (m, _, hp, _) = self.flex_item_mbp(it);
            it.main_mbp = m[1] + m[3] + hp;
            let (min_c, max_c) = self.flex_item_intrinsic(id, it);
            match it.kind {
                FlexItemKind::Element(c) => {
                    let s = self.item_sizing_style(c, Some(inner_main), explicit_height);
                    let specified = self
                        .resolve_length_raw(s.width, Some(inner_main))
                        .map(|v| Self::to_content_size(v, hp, s.box_sizing));
                    let max_w = self
                        .resolve_max_size_content(
                            s.max_width,
                            Some(inner_main),
                            hp,
                            s.box_sizing,
                            Some((min_c, max_c)),
                        )
                        .unwrap_or(f64::INFINITY);
                    let min_w = match s.min_width {
                        MinSize::Auto => {
                            if s.overflow_scroll_or_clip {
                                0.0
                            } else {
                                let mut auto_min = min_c;
                                if let Some(sp) = specified {
                                    auto_min = auto_min.min(sp);
                                }
                                if max_w.is_finite() {
                                    auto_min = auto_min.min(max_w);
                                }
                                auto_min
                            }
                        }
                        other => self
                            .resolve_min_size_content(
                                other,
                                Some(inner_main),
                                hp,
                                s.box_sizing,
                                Some((min_c, max_c)),
                            )
                            .unwrap_or(0.0),
                    };
                    it.base = self.flex_base_size(&s, s.width, Some(inner_main), hp, max_c);
                    it.min_main = min_w.max(0.0);
                    it.max_main = max_w;
                    it.hypothetical = it.base.clamp(it.min_main, it.max_main.max(it.min_main));
                    it.grow = s.flex_grow;
                    it.shrink = s.flex_shrink;
                }
                FlexItemKind::Anonymous(_) => {
                    it.base = max_c;
                    it.min_main = min_c;
                    it.max_main = f64::INFINITY;
                    it.hypothetical = max_c.max(min_c);
                    it.grow = 0.0;
                    it.shrink = 1.0;
                }
            }
        }

        // 2. 分行。
        let outer: Vec<f64> = items
            .iter()
            .map(|it| it.hypothetical + it.main_mbp)
            .collect();
        let lines = break_lines(&outer, inner_main, gap, multi);

        // 3. 每行解析可伸缩长度、排版并求自然行交叉尺寸与基线共享组。
        let mut aligns: Vec<(CrossAlign, bool)> = Vec::with_capacity(items.len());
        let mut line_cross: Vec<f64> = Vec::with_capacity(lines.len());
        let mut groups: Vec<BaselineGroups> = Vec::with_capacity(lines.len());
        for (range, _) in &lines {
            let line_items = &mut items[range.clone()];
            let gaps = gap * line_items.len().saturating_sub(1) as f64;
            Self::resolve_flexible_lengths(line_items, inner_main, gaps);
            let mut cross: f64 = 0.0;
            let mut g: BaselineGroups = [None, None];
            for it in line_items.iter_mut() {
                let (m, ma, _, _) = self.flex_item_mbp(it);
                let paint_start = self.display_items.len();
                let (h, first, last) =
                    self.layout_flex_item_measured(id, it, content_x, content_y, it.target);
                it.paint_range = paint_start..self.display_items.len();
                it.border_cross = h;
                it.baseline = first;
                it.last_baseline = last;
                let (align, safe) = self.flex_cross_align(style, it, ma[0] || ma[2]);
                aligns.push((align, safe));
                if let CrossAlign::Baseline { last: is_last } = align {
                    let (major, ascent) = baseline_ascent(
                        is_last,
                        wrap_reverse,
                        first.unwrap_or(h),
                        last.unwrap_or(h),
                        h,
                        m[0],
                        m[2],
                    );
                    let span = VExtent {
                        ascent,
                        descent: h + m[0] + m[2] - ascent,
                    };
                    unite_group(&mut g, major, span);
                } else {
                    cross = cross.max(h + m[0] + m[2]);
                }
            }
            for e in g.iter().flatten() {
                cross = cross.max(e.ascent + e.descent);
            }
            line_cross.push(cross);
            groups.push(g);
        }

        // 4. 容器内容交叉尺寸（确定高度 / min / max）与 `align-content`。
        let n_lines = lines.len();
        let natural = line_cross.iter().sum::<f64>() + line_gap * n_lines.saturating_sub(1) as f64;
        let mut content_cross = explicit_height.unwrap_or(natural);
        if let Some(mx) = max_content_h {
            content_cross = content_cross.min(mx);
        }
        if let Some(mn) = min_content_h {
            content_cross = content_cross.max(mn);
        }
        let line_offsets = align_lines(style, &mut line_cross, content_cross, line_gap, multi);

        // 5. 逐行放置：主轴 justify-content / margin:auto，交叉轴 align-self / 拉伸。
        let justify = ContentAlign::justify(style, false);
        let mut final_pos: Vec<(f64, f64, f64)> = vec![(0.0, 0.0, 0.0); items.len()];
        for (li, (range, _)) in lines.iter().enumerate() {
            let cross = line_cross[li];
            let line_y = content_y + line_offsets[li];
            let slots: Vec<MainSlot> = items[range.clone()]
                .iter()
                .map(|it| {
                    let (m, ma, hp, _) = self.flex_item_mbp(it);
                    MainSlot {
                        size: it.target + hp,
                        margin: [m[ms], m[me]],
                        auto: [ma[ms], ma[me]],
                    }
                })
                .collect();
            let offs = place_main(&slots, inner_main, gap, justify, flex_reverse);
            for (k, idx) in range.clone().enumerate() {
                let (m, ma, _, vp) = self.flex_item_mbp(&items[idx]);
                let size = slots[k].size;
                let border_x = if rtl {
                    content_x + inner_main - offs[k] - size
                } else {
                    content_x + offs[k]
                };
                let (align, safe) = aligns[idx];
                let mut h = items[idx].border_cross;
                let mut first = items[idx].baseline;
                let mut last = items[idx].last_baseline;
                let mut relaid = false;
                let border_y;
                let stretch_elem = match items[idx].kind {
                    FlexItemKind::Element(c)
                        if align == CrossAlign::Stretch
                            && matches!(self.style(c).height, LengthOrAuto::Auto)
                            && (!self.style(c).writing_mode.is_vertical()
                                || self.style(c).height_keyword.is_none()) =>
                    {
                        Some(c)
                    }
                    _ => None,
                };
                if let Some(c) = stretch_elem {
                    // CSS Flexbox 1 §9.4 第 11 步：拉伸后的交叉尺寸是行交叉尺寸减外边距（受 min/max 约束），
                    // 单行且容器交叉尺寸确定时行可以比项目矮，项目随之变矮、内容溢出。
                    let cs = self.item_sizing_style(c, Some(inner_main), Some(cross));
                    let target_border_h = snap_layout_unit((cross - m[0] - m[2]).max(0.));
                    let target_content_h = self.clamp_content_height(
                        (target_border_h - vp).max(0.0),
                        &cs,
                        Some(cross),
                        vp,
                    );
                    let final_h = snap_layout_unit(target_content_h + vp);
                    let space = cross - final_h - m[0] - m[2];
                    border_y =
                        line_y + cross_offset(align, space, safe, wrap_reverse, (true, 0.0)) + m[0];
                    // 拉伸改变 `<button>` 或嵌套 flex 容器高度时，以新高度重排以保持内部居中 / 对齐。
                    if (final_h - h).abs() > 1e-6
                        && (cs.writing_mode.is_vertical()
                            || self.dom.tag_name(c) == Some("button")
                            || matches!(cs.display, Display::Flex | Display::InlineFlex))
                    {
                        self.display_items.discard(items[idx].paint_range.clone());
                        self.height_override.insert(c, target_content_h);
                        let it = items[idx].clone();
                        (h, first, last) = self.layout_flex_item_measured(
                            id,
                            &it,
                            border_x - m[3],
                            border_y - m[0],
                            it.target,
                        );
                        self.height_override.remove(&c);
                        relaid = true;
                    } else {
                        if let Some(r) = self.box_rects.get_mut(&c) {
                            r.height = final_h;
                        }
                        h = final_h;
                    }
                } else if ma[0] || ma[2] {
                    // 交叉轴 auto 外边距吸收非负剩余空间。
                    let margin_space = (cross - h - m[0] - m[2]).max(0.0);
                    let start = match (ma[0], ma[2]) {
                        (true, true) => lu_div(margin_space, 2),
                        (true, false) => margin_space,
                        _ => m[0],
                    };
                    border_y = line_y + start;
                } else {
                    let space = cross - h - m[0] - m[2];
                    let baseline = match align {
                        CrossAlign::Baseline { last: is_last } => {
                            let (major, ascent) = baseline_ascent(
                                is_last,
                                wrap_reverse,
                                first.unwrap_or(h),
                                last.unwrap_or(h),
                                h,
                                m[0],
                                m[2],
                            );
                            let max_ascent =
                                groups[li][usize::from(!major)].map_or(ascent, |g| g.ascent);
                            (major, max_ascent - ascent)
                        }
                        _ => (true, 0.0),
                    };
                    border_y =
                        line_y + cross_offset(align, space, safe, wrap_reverse, baseline) + m[0];
                }
                if !relaid {
                    let nodes = items[idx].nodes();
                    let dx = border_x - (content_x + m[3]);
                    let dy = border_y - (content_y + m[0]);
                    self.shift_nodes(&nodes, dx, dy);
                }
                let rel_y = border_y - content_y;
                final_pos[idx] = (rel_y, rel_y + first.unwrap_or(h), rel_y + last.unwrap_or(h));
            }
        }

        // 容器首末基线：首行（交叉起点侧）与末行，回退为首个 / 末个放置的项目。
        let line_order: Vec<usize> = if wrap_reverse {
            (0..n_lines).rev().collect()
        } else {
            (0..n_lines).collect()
        };
        let placed_first = |r: &Range<usize>| if flex_reverse { r.end - 1 } else { r.start };
        let placed_last = |r: &Range<usize>| if flex_reverse { r.start } else { r.end - 1 };
        let first_fallback = line_order
            .first()
            .map(|&l| final_pos[placed_first(&lines[l].0)].1);
        let last_fallback = line_order
            .last()
            .map(|&l| final_pos[placed_last(&lines[l].0)].2);
        let (first_baseline, last_baseline) = container_baselines(
            &line_order,
            &groups,
            &line_offsets,
            &line_cross,
            first_fallback,
            last_fallback,
        );
        FlexOutcome {
            size: natural.max(0.0),
            first_baseline,
            last_baseline,
        }
    }

    /// CSS Flexbox 1 纵向主轴（`column` / `column-reverse`，含多行 `column wrap` 与 `wrap-reverse`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_flex_column(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        content_x: f64,
        content_y: f64,
        inner_cross: f64,
        explicit_height: Option<f64>,
        min_content_h: Option<f64>,
        max_content_h: Option<f64>,
    ) -> FlexOutcome {
        let flex_reverse = style.flex_direction == FlexDirection::ColumnReverse;
        let rtl = style.direction == Direction::Rtl;
        let wrap_reverse = style.flex_ext.wrap_reverse;
        let multi = style.flex_wrap;
        let gap = row_gap(style, explicit_height);
        let line_gap = column_gap(style, Some(inner_cross));
        // 交叉轴（行内轴）逻辑起止边对应的物理边。
        let (cs_i, ce_i) = if rtl { (1, 3) } else { (3, 1) };

        // 1. 交叉轴（宽度）先定：单行且可拉伸时取满，其余（含多行的拉伸项目）收缩适应；
        //    随后按该宽度排版得到内容高度，求弹性基准尺寸与假设主尺寸。
        let mut aligns: Vec<(CrossAlign, bool)> = Vec::with_capacity(items.len());
        for it in items.iter_mut() {
            let (m, ma, hp, vp) = self.flex_item_mbp(it);
            it.main_mbp = m[0] + m[2] + vp;
            let (align, safe) = self.flex_cross_align(style, it, ma[1] || ma[3]);
            aligns.push((align, safe));
            let avail = (inner_cross - m[1] - m[3] - hp).max(0.0);
            let fills = !multi && align == CrossAlign::Stretch;
            let content_w = match it.kind {
                FlexItemKind::Element(c) => {
                    let s = self.item_sizing_style(c, Some(inner_cross), explicit_height);
                    let raw = match self.resolve_length_raw(s.width, Some(inner_cross)) {
                        Some(v) => Self::to_content_size(v, hp, s.box_sizing),
                        None if fills => avail,
                        // aspect-ratio：不拉伸时由确定高度反推宽度，并受转移的 min/max 约束。
                        None => match self.aspect_auto_width(
                            c,
                            &s,
                            InlineSpace::fit_content(inner_cross),
                        ) {
                            Some(w) => w,
                            None => {
                                let (mn, mx) = self.flex_item_intrinsic(id, it);
                                mx.min(avail.max(mn))
                            }
                        },
                    };
                    self.clamp_content_width(raw, &s, inner_cross, hp)
                }
                FlexItemKind::Anonymous(_) if fills => avail,
                FlexItemKind::Anonymous(_) => {
                    let (mn, mx) = self.flex_item_intrinsic(id, it);
                    mx.min(avail.max(mn))
                }
            };
            it.cross_content = content_w;
            // 固有尺寸测量会重建文字簇，必须在写入项目的试排几何之前完成。
            let vertical_sizes = match it.kind {
                FlexItemKind::Element(c) if self.style(c).writing_mode.is_vertical() => {
                    Some(self.vertical_intrinsic_heights(c))
                }
                _ => None,
            };
            let paint_start = self.display_items.len();
            if let FlexItemKind::Element(c) = it.kind {
                self.intrinsic_content_heights.remove(&c);
            }
            let (h, first, last) =
                self.layout_flex_item_measured(id, it, content_x, content_y, content_w);
            it.paint_range = paint_start..self.display_items.len();
            it.baseline = first;
            it.last_baseline = last;
            it.border_cross = h;
            let natural = (h - vp).max(0.0);
            match it.kind {
                FlexItemKind::Element(c) => {
                    let s = self.item_sizing_style(c, Some(inner_cross), explicit_height);
                    // 内容尺寸取内在块尺寸（Blink `IntrinsicBlockSize`：不受项目自身
                    // `height` / min / max 影响），供 `flex-basis: content` 与内容尺寸建议使用。
                    // 列主轴与竖排子项的行内轴平行。试排高度是 fit-content，
                    // 不能同时用作自动最小尺寸和内容基准尺寸。
                    let (min_content, max_content) = if let Some(sizes) = vertical_sizes {
                        sizes
                    } else {
                        let h = self
                            .intrinsic_content_heights
                            .get(&c)
                            .copied()
                            .unwrap_or(natural);
                        (h, h)
                    };
                    let specified = self
                        .resolve_length_raw(s.height, explicit_height)
                        .map(|v| Self::to_content_size(v, vp, s.box_sizing));
                    let max_h = self
                        .resolve_max_size_content(
                            s.max_height,
                            explicit_height,
                            vp,
                            s.box_sizing,
                            None,
                        )
                        .unwrap_or(f64::INFINITY);
                    let min_h = match s.min_height {
                        MinSize::Auto => {
                            if s.overflow_scroll_or_clip {
                                0.0
                            } else {
                                // 内容尺寸建议：比例盒取比例换算高度与内容高度的较大者。
                                let suggestion = self.aspect_flex_column_content_suggestion(
                                    c,
                                    &s,
                                    content_w,
                                    min_content,
                                );
                                specified
                                    .map_or(suggestion, |h| h.min(suggestion))
                                    .min(max_h)
                            }
                        }
                        other => self
                            .resolve_min_size_content(
                                other,
                                explicit_height,
                                vp,
                                s.box_sizing,
                                None,
                            )
                            .unwrap_or(0.0),
                    };
                    // 比例盒的内容基准尺寸是由交叉尺寸换算的高度，不含内容撑高。
                    let content_based = self
                        .aspect_height_from_width(c, &s, content_w)
                        .unwrap_or(max_content);
                    it.base = self.flex_base_size(&s, s.height, explicit_height, vp, content_based);
                    it.min_main = min_h.max(0.0);
                    it.max_main = max_h;
                    it.hypothetical = it.base.clamp(it.min_main, it.max_main.max(it.min_main));
                    it.grow = s.flex_grow;
                    it.shrink = s.flex_shrink;
                }
                FlexItemKind::Anonymous(_) => {
                    it.base = natural;
                    it.min_main = natural;
                    it.max_main = f64::INFINITY;
                    it.hypothetical = natural;
                    it.grow = 0.0;
                    it.shrink = 1.0;
                }
            }
        }

        // 2. 分行：分行长度为确定高度（受 min/max 约束），否则为 max-height，再否则不分行。
        let clamp_main = |v: f64| {
            let mut v = v;
            if let Some(mx) = max_content_h {
                v = v.min(mx);
            }
            if let Some(mn) = min_content_h {
                v = v.max(mn);
            }
            v
        };
        let limit = match explicit_height {
            Some(h) => clamp_main(h),
            None => max_content_h.unwrap_or(f64::INFINITY),
        };
        let outer: Vec<f64> = items
            .iter()
            .map(|it| it.hypothetical + it.main_mbp)
            .collect();
        let lines = break_lines(&outer, limit, gap, multi);
        let max_sum = lines.iter().map(|l| l.1).fold(0.0, f64::max);

        // 3. 所有行都按同一个容器内容主尺寸伸缩（Blink `MainAxisContentExtent(max_sum)`）。
        let inner_main = clamp_main(explicit_height.unwrap_or(max_sum));
        for (range, sum) in &lines {
            let line_items = &mut items[range.clone()];
            if explicit_height.is_some() || (inner_main - sum).abs() > 1e-9 {
                let gaps = gap * line_items.len().saturating_sub(1) as f64;
                Self::resolve_flexible_lengths(line_items, inner_main, gaps);
            } else {
                for it in line_items.iter_mut() {
                    it.target = it.hypothetical;
                }
            }
        }

        // 4. 行交叉尺寸：外交叉尺寸与（合成的）基线共享组。
        let mut line_cross: Vec<f64> = Vec::with_capacity(lines.len());
        let mut groups: Vec<BaselineGroups> = Vec::with_capacity(lines.len());
        for (range, _) in &lines {
            let mut cross: f64 = 0.0;
            let mut g: BaselineGroups = [None, None];
            for idx in range.clone() {
                let it = &items[idx];
                let (m, _, hp, _) = self.flex_item_mbp(it);
                let w = it.cross_content + hp;
                if let CrossAlign::Baseline { last } = aligns[idx].0 {
                    let (major, ascent) = self.column_baseline(last, wrap_reverse, rtl, w, m);
                    let span = VExtent {
                        ascent,
                        descent: w + m[1] + m[3] - ascent,
                    };
                    unite_group(&mut g, major, span);
                } else {
                    cross = cross.max(w + m[1] + m[3]);
                }
            }
            for e in g.iter().flatten() {
                cross = cross.max(e.ascent + e.descent);
            }
            line_cross.push(cross);
            groups.push(g);
        }
        let line_offsets = align_lines(style, &mut line_cross, inner_cross, line_gap, multi);

        // 5. 逐行放置。
        let justify = ContentAlign::justify(style, true);
        let mut final_pos: Vec<(f64, f64, f64)> = vec![(0.0, 0.0, 0.0); items.len()];
        for (li, (range, _)) in lines.iter().enumerate() {
            let cross = line_cross[li];
            let slots: Vec<MainSlot> = items[range.clone()]
                .iter()
                .map(|it| {
                    let (m, ma, _, vp) = self.flex_item_mbp(it);
                    MainSlot {
                        size: it.target + vp,
                        margin: [m[0], m[2]],
                        auto: [ma[0], ma[2]],
                    }
                })
                .collect();
            let offs = place_main(&slots, inner_main, gap, justify, flex_reverse);
            for (k, idx) in range.clone().enumerate() {
                let (m, ma, hp, vp) = self.flex_item_mbp(&items[idx]);
                let (align, safe) = aligns[idx];
                let border_y = content_y + offs[k];
                // 多行容器中的拉伸项目：以行交叉尺寸重新排版（主尺寸已定）。
                if let FlexItemKind::Element(c) = items[idx].kind {
                    let s = self.item_sizing_style(c, Some(inner_cross), Some(inner_main));
                    let final_w =
                        if align == CrossAlign::Stretch && matches!(s.width, LengthOrAuto::Auto) {
                            self.clamp_content_width(
                                (cross - m[1] - m[3] - hp).max(0.0),
                                &s,
                                inner_cross,
                                hp,
                            )
                        } else {
                            items[idx].cross_content
                        };
                    let final_h = snap_layout_unit(items[idx].target + vp);
                    let vertical = s.writing_mode.is_vertical();
                    if (items[idx].cross_content - final_w).abs() > 1e-6
                        || (vertical && (items[idx].border_cross - final_h).abs() > 1e-6)
                    {
                        // 一次应用最终两轴约束。正交项目的物理高度决定竖排断点，
                        // 仅修改外框会遗留旧文字位置，按轴分别试排还会重复绘制。
                        let it = &mut items[idx];
                        self.display_items.discard(it.paint_range.clone());
                        it.cross_content = final_w;
                        let previous = vertical.then(|| self.height_override.insert(c, it.target));
                        let start = self.display_items.len();
                        let (h, first, last) =
                            self.layout_flex_item_measured(id, it, content_x, content_y, final_w);
                        if let Some(saved) = previous {
                            match saved {
                                Some(value) => self.height_override.insert(c, value),
                                None => self.height_override.remove(&c),
                            };
                        }
                        it.paint_range = start..self.display_items.len();
                        it.border_cross = h;
                        it.baseline = first;
                        it.last_baseline = last;
                    }
                    if let Some(r) = self.box_rects.get_mut(&c) {
                        r.height = final_h;
                    }
                } else if align == CrossAlign::Stretch {
                    // 匿名项目的交叉尺寸总是 auto（无外边距、边框），同样以行交叉尺寸重排。
                    let w = cross.max(0.0);
                    if (w - items[idx].cross_content).abs() > 1e-6 {
                        self.display_items.discard(items[idx].paint_range.clone());
                        items[idx].cross_content = w;
                        let it = items[idx].clone();
                        let (h, first, last) =
                            self.layout_flex_item_measured(id, &it, content_x, content_y, w);
                        items[idx].border_cross = h;
                        items[idx].baseline = first;
                        items[idx].last_baseline = last;
                    }
                }
                let it = &items[idx];
                let w = it.cross_content + hp;
                let (m_start, m_end) = (m[cs_i], m[ce_i]);
                let logical = if ma[1] || ma[3] {
                    let margin_space = (cross - w - m[1] - m[3]).max(0.0);
                    let start = match (ma[cs_i], ma[ce_i]) {
                        (true, true) => lu_div(margin_space, 2),
                        (true, false) => margin_space,
                        _ => m_start,
                    };
                    line_offsets[li] + start
                } else {
                    let space = cross - w - m_start - m_end;
                    let baseline = match align {
                        CrossAlign::Baseline { last } => {
                            let (major, ascent) =
                                self.column_baseline(last, wrap_reverse, rtl, w, m);
                            let max_ascent =
                                groups[li][usize::from(!major)].map_or(ascent, |g| g.ascent);
                            (major, max_ascent - ascent)
                        }
                        _ => (true, 0.0),
                    };
                    line_offsets[li]
                        + cross_offset(align, space, safe, wrap_reverse, baseline)
                        + m_start
                };
                let border_x = if rtl {
                    content_x + inner_cross - logical - w
                } else {
                    content_x + logical
                };
                let nodes = it.nodes();
                let block_h = match it.kind {
                    FlexItemKind::Element(_) => snap_layout_unit(it.target + vp),
                    FlexItemKind::Anonymous(_) => it.border_cross,
                };
                let first = it.baseline.unwrap_or(block_h);
                let last = it.last_baseline.unwrap_or(block_h);
                self.shift_nodes(
                    &nodes,
                    border_x - (content_x + m[3]),
                    border_y - (content_y + m[0]),
                );
                let rel_y = border_y - content_y;
                final_pos[idx] = (rel_y, rel_y + first, rel_y + last);
            }
        }

        // 列方向容器的基线来自首行第一个 / 末行最后一个放置的项目（Blink 不累计列方向的行基线）。
        let n_lines = lines.len();
        let line_order: Vec<usize> = if wrap_reverse {
            (0..n_lines).rev().collect()
        } else {
            (0..n_lines).collect()
        };
        let first_baseline = line_order.first().map(|&l| {
            let r = &lines[l].0;
            final_pos[if flex_reverse { r.end - 1 } else { r.start }].1
        });
        let last_baseline = line_order.last().map(|&l| {
            let r = &lines[l].0;
            final_pos[if flex_reverse { r.start } else { r.end - 1 }].2
        });
        FlexOutcome {
            size: max_sum.max(0.0),
            first_baseline,
            last_baseline,
        }
    }

    /// 列方向的基线对齐是非平行对齐上下文：横排项目没有竖向基线，按 Blink
    /// `DetermineBaselineWritingMode` 取 vertical-lr（LTR）/ vertical-rl（RTL）合成，
    /// 即基线落在项目左边框边。返回 (是否主组, 上段)。
    fn column_baseline(
        &self,
        last: bool,
        wrap_reverse: bool,
        rtl: bool,
        width: f64,
        m: [f64; 4],
    ) -> (bool, f64) {
        let synthesized = if rtl { width } else { 0.0 };
        let (m_start, m_end) = if rtl { (m[1], m[3]) } else { (m[3], m[1]) };
        baseline_ascent(
            last,
            wrap_reverse,
            synthesized,
            synthesized,
            width,
            m_start,
            m_end,
        )
    }

    /// 弹性容器中绝对定位子盒的静态位置（Blink `HandleOutOfFlowPositionedItems`）：如同容器里
    /// 唯一的弹性项目，主轴按 `justify-content`、交叉轴按 `align-self` 取起点 / 居中 / 终点。
    /// 返回边框盒左上角。
    pub(super) fn flex_static_origin(
        &self,
        id: NodeId,
        parent: NodeId,
        rect: Rect,
        content: Rect,
    ) -> (f64, f64) {
        #[derive(Clone, Copy, PartialEq)]
        enum Edge {
            Start,
            Center,
            End,
        }
        let ps = self.style(parent);
        let s = self.style(id);
        let is_column = matches!(
            ps.flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        let flex_reverse = matches!(
            ps.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let wrap_reverse = ps.flex_ext.wrap_reverse;
        let justify = ContentAlign::justify(ps, is_column);
        let main_edge = if justify.pos == ContentPos::FlowEnd {
            if flex_reverse {
                Edge::Start
            } else {
                Edge::End
            }
        } else if justify.pos == ContentPos::Center
            || matches!(justify.dist, Distribution::Around | Distribution::Evenly)
        {
            Edge::Center
        } else if justify.dist == Distribution::Default && justify.pos == ContentPos::Start {
            Edge::Start
        } else if (justify.dist == Distribution::Default && justify.pos == ContentPos::End)
            || flex_reverse
        {
            Edge::End
        } else {
            Edge::Start
        };
        let align = match s.align_self {
            AlignItems::Auto => ps.align_items,
            a => a,
        };
        let cross_edge = match align {
            AlignItems::FlexStart if wrap_reverse => Edge::End,
            AlignItems::FlexEnd if wrap_reverse => Edge::Start,
            AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto if wrap_reverse => {
                Edge::End
            }
            AlignItems::FlexEnd | AlignItems::End | AlignItems::LastBaseline => Edge::End,
            AlignItems::Center => Edge::Center,
            _ => Edge::Start,
        };
        let (inline_edge, block_edge) = if is_column {
            (cross_edge, main_edge)
        } else {
            (main_edge, cross_edge)
        };
        let [mt, mr, mb, ml] = s.margin;
        let mw = rect.width + ml + mr;
        let mh = rect.height + mt + mb;
        // 在一条物理轴上求外边距盒低端坐标；`low_is_start` 表示逻辑起点在坐标较小的一侧。
        let place = |edge: Edge, origin: f64, size: f64, item: f64, low_is_start: bool| {
            let from_start = match edge {
                Edge::Start => 0.0,
                Edge::Center => lu_div(size, 2) - lu_div(item, 2),
                Edge::End => size - item,
            };
            if low_is_start {
                origin + from_start
            } else {
                origin + size - from_start - item
            }
        };
        let ltr = ps.direction == Direction::Ltr;
        let (x, y) = match ps.writing_mode {
            WritingMode::HorizontalTb => (
                place(inline_edge, content.x, content.width, mw, ltr),
                place(block_edge, content.y, content.height, mh, true),
            ),
            wm => (
                place(
                    block_edge,
                    content.x,
                    content.width,
                    mw,
                    wm == WritingMode::VerticalLr,
                ),
                place(inline_edge, content.y, content.height, mh, ltr),
            ),
        };
        (x + ml, y + mt)
    }

    /// 横排弹性容器内容区的 (min-content, max-content) 宽度。
    /// 行方向按 Blink `ComputeMinMaxSizeOfRowContainer`：弹性基准尺寸确定、且无法朝内容贡献方向
    /// 伸缩（不能增长或不能收缩）的项目贡献其假设主尺寸；多行时 min-content 取最大的单项贡献。
    /// 列方向取各项目贡献的最大值，多行列容器的 max-content 为按 max-content 宽度分行后各行宽之和。
    pub(super) fn flex_intrinsic_widths(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
    ) -> (f64, f64) {
        let items = self.flex_items_from_flat(children);
        let contrib: Vec<(f64, f64)> = items
            .iter()
            .map(|item| match &item.kind {
                FlexItemKind::Element(c) => self.outer_intrinsic_contribution(*c),
                FlexItemKind::Anonymous(nodes) => {
                    let nodes = nodes.clone();
                    self.inline_intrinsic(id, &nodes)
                }
            })
            .collect();
        let is_row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let largest_min = contrib.iter().map(|c| c.0).fold(0.0, f64::max);
        let largest_max = contrib.iter().map(|c| c.1).fold(0.0, f64::max);
        if !is_row {
            if !style.flex_wrap {
                return (largest_min, largest_max.max(largest_min));
            }
            let max = self.column_wrap_max_content(id, style, &items, &contrib);
            return (largest_min, max.max(largest_min));
        }
        let gaps = style.gap * items.len().saturating_sub(1) as f64;
        let mut min_sum = 0.0;
        let mut max_sum = 0.0;
        for (item, &(mn, mx)) in items.iter().zip(&contrib) {
            let (m, _, _, _) = self.flex_item_mbp(item);
            let margins = m[1] + m[3];
            let fixed = match item.kind {
                FlexItemKind::Element(c) => self.row_definite_hypothetical(c, false),
                FlexItemKind::Anonymous(_) => None,
            };
            let pick = |c: f64| match fixed {
                Some((base, hyp, grow, shrink))
                    if (c > base && grow == 0.0) || (c < base && shrink == 0.0) =>
                {
                    hyp
                }
                _ => c,
            };
            if !style.flex_wrap {
                min_sum += pick(mn - margins) + margins;
            }
            max_sum += pick(mx - margins) + margins;
        }
        let min = if style.flex_wrap {
            largest_min
        } else {
            min_sum + gaps
        };
        let max = (max_sum + gaps).max(min);
        (min.max(0.0), max.max(0.0))
    }

    /// 行方向项目在内在尺寸阶段的确定弹性基准尺寸：返回 (基准边框盒尺寸, 假设边框盒尺寸, grow, shrink)；
    /// 基准尺寸取决于内容（`content`、`auto` 且主尺寸 `auto`、无法解析的百分比）时返回 `None`。
    /// `vertical` 为竖排容器的 row：主轴是物理高度，主尺寸属性取 `height / min-height / max-height`，
    /// 内容最小尺寸取项目行内方向（物理高度）的 min-content。
    fn row_definite_hypothetical(
        &mut self,
        c: NodeId,
        vertical: bool,
    ) -> Option<(f64, f64, f64, f64)> {
        let s = self.style(c).clone();
        if s.flex_ext.basis_content {
            return None;
        }
        let (main_size, min_size, max_size, hp) = if vertical {
            (
                s.height,
                s.min_height,
                s.max_height,
                s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2],
            )
        } else {
            (
                s.width,
                s.min_width,
                s.max_width,
                s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3],
            )
        };
        let basis = match s.flex_basis {
            LengthOrAuto::Auto => main_size,
            b => b,
        };
        let base = Self::to_content_size(self.resolve_length_raw(basis, None)?, hp, s.box_sizing);
        let specified = self
            .resolve_length_raw(main_size, None)
            .map(|v| Self::to_content_size(v, hp, s.box_sizing));
        let max_w = self
            .resolve_max_size_content(max_size, None, hp, s.box_sizing, None)
            .unwrap_or(f64::INFINITY);
        let min_w = match min_size {
            MinSize::Auto if s.overflow_scroll_or_clip => 0.0,
            MinSize::Auto => {
                let content = if !vertical {
                    self.intrinsic_widths(c).0
                } else if s.writing_mode == WritingMode::HorizontalTb {
                    (self.measure_orthogonal_block(c).height - hp).max(0.0)
                } else {
                    self.vertical_intrinsic_heights(c).0
                };
                let mut auto_min = specified.map_or(content, |sp| sp.min(content));
                if max_w.is_finite() {
                    auto_min = auto_min.min(max_w);
                }
                auto_min
            }
            other => self
                .resolve_min_size_content(other, None, hp, s.box_sizing, None)
                .unwrap_or(0.0),
        };
        let hyp = base.clamp(min_w.max(0.0), max_w.max(min_w.max(0.0)));
        Some((base + hp, hyp + hp, s.flex_grow, s.flex_shrink))
    }

    /// 多行列容器的 max-content 宽度（Blink `ComputeMinMaxSizeOfMultilineColumnContainer`）：
    /// 项目按各自的 max-content 贡献宽度试排得到假设主尺寸，按容器分行长度分行，
    /// 结果为各行最宽贡献之和加列间距。
    fn column_wrap_max_content(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        contrib: &[(f64, f64)],
    ) -> f64 {
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let clamp = |ctx: &Self, h: f64| ctx.clamp_content_height(h, style, None, vp);
        // 与容器排版同一判定（Blink `ComputeDefiniteBlockSize`）：height 与 max-height 的
        // 百分比都按包含块的确定块尺寸解析。
        let cb_h = self.containing_block_definite_height(id);
        let limit = match self
            .resolve_length_raw(style.height, cb_h)
            .map(|h| Self::to_content_size(h, vp, style.box_sizing))
        {
            Some(h) => clamp(&*self, h),
            None => self
                .resolve_max_size_content(style.max_height, cb_h, vp, style.box_sizing, None)
                .unwrap_or(f64::INFINITY),
        };
        if !limit.is_finite() {
            return contrib.iter().map(|c| c.1).fold(0.0, f64::max);
        }
        let gap = style.row_gap;
        let outer: Vec<f64> = self.with_trial_layout(id, |ctx| {
            items
                .iter()
                .zip(contrib)
                .map(|(it, &(_, mx))| {
                    let (m, _, hp, vp) = ctx.flex_item_mbp(it);
                    let content_w = (mx - m[1] - m[3] - hp).max(0.0);
                    let (h, _, _) = ctx.layout_flex_item_measured(id, it, 0.0, 0.0, content_w);
                    let natural = (h - vp).max(0.0);
                    let hyp = match it.kind {
                        FlexItemKind::Element(c) => {
                            let s = ctx.style(c).clone();
                            let base = ctx.flex_base_size(&s, s.height, None, vp, natural);
                            ctx.clamp_content_height(base, &s, None, vp)
                        }
                        FlexItemKind::Anonymous(_) => natural,
                    };
                    hyp + vp + m[0] + m[2]
                })
                .collect()
        });
        let lines = break_lines(&outer, limit, gap, true);
        let line_w: f64 = lines
            .iter()
            .map(|(r, _)| contrib[r.clone()].iter().map(|c| c.1).fold(0.0, f64::max))
            .sum();
        line_w + style.gap * lines.len().saturating_sub(1) as f64
    }

    /// 试排：执行 `f` 后撤销 `root` 子树写入的几何、文字矩形与绘制命令（同 `measure_orthogonal_block`）。
    fn with_trial_layout<R>(&mut self, root: NodeId, f: impl FnOnce(&mut Self) -> R) -> R {
        let saved_boxes = std::mem::take(&mut self.box_rects);
        let saved_atomics = std::mem::take(&mut self.atomic_boxes);
        let saved_carets = std::mem::take(&mut self.cluster_caret_end);
        let saved_caret_starts = std::mem::take(&mut self.vertical_caret_start);
        let saved_log = self.collapse_log.take();
        let saved_markers = std::mem::take(&mut self.marker_edges);
        let saved_splits = std::mem::take(&mut self.split_inlines);
        let saved_display_len = self.display_items.len();
        let mut saved_text_rects = Vec::new();
        self.collect_subtree_text_rects(root, &mut saved_text_rects);
        let out = f(self);
        self.collapse_log = saved_log;
        self.marker_edges = saved_markers;
        self.split_inlines = saved_splits;
        self.box_rects = saved_boxes;
        self.atomic_boxes = saved_atomics;
        self.cluster_caret_end = saved_carets;
        self.vertical_caret_start = saved_caret_starts;
        self.tracks.rollback(saved_display_len);
        self.display_items.truncate(saved_display_len);
        for (tid, rects) in saved_text_rects {
            if let Some(tc) = self.text_clusters.get_mut(&tid) {
                tc.rects = rects;
            }
        }
        out
    }
}

/// 竖排弹性项目的逻辑外边距：[行内起, 行内止, 块起, 块止]，`auto` 标记同序。
fn vertical_logical<T: Copy>(v: [T; 4], ltr: bool, lr: bool) -> [T; 4] {
    let (is, ie) = if ltr { (v[0], v[2]) } else { (v[2], v[0]) };
    let (bs, be) = if lr { (v[3], v[1]) } else { (v[1], v[3]) };
    [is, ie, bs, be]
}

/// 竖排弹性项目的一次排版结果：物理边框盒尺寸与首末基线。基线在项目自身书写模式中从边框盒
/// 块起点量起：竖排项目为距块起始边（rl 右缘 / lr 左缘）的物理 x 距离，横排项目为距上边框的 y 距离。
#[derive(Debug, Clone, Copy)]
struct VItemBox {
    w: f64,
    h: f64,
    first: Option<f64>,
    last: Option<f64>,
}

impl LayoutContext<'_> {
    /// 竖排（`vertical-rl` / `vertical-lr`）弹性容器。弹性算法与横排相同，只是轴映射不同：
    /// 行内轴沿物理 y（LTR 自上而下），块轴沿物理 x（rl 自右向左、lr 自左向右）；
    /// `row` 的主轴是行内轴，`column` 的主轴是块轴。先在逻辑空间求偏移，最后按容器最终块尺寸
    /// 映射到物理坐标。返回 (内容区块尺寸 = 物理宽度, 自然块尺寸)。
    ///
    /// 基线对齐按 Blink `DetermineBaselineWritingMode`：`row` 是平行对齐上下文（交叉轴为块轴），
    /// 竖排项目读自身的 central 基线、横排项目按容器书写模式合成；`column` 是非平行上下文
    /// （交叉轴为行内轴），基线书写模式恒为 horizontal-tb，横排项目读自身字母基线、竖排项目合成。
    /// 容器自身的首末基线写入 `vertical_baselines`（相对内容块起点）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_flex(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        content_x: f64,
        content_y: f64,
        inline_size: f64,
        explicit_block: Option<f64>,
        block_min: f64,
        block_max: f64,
        wm: WritingMode,
    ) -> (f64, f64) {
        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children);
        let is_column = matches!(
            style.flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        let flex_reverse = matches!(
            style.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let ltr = style.direction == Direction::Ltr;
        let lr = wm == WritingMode::VerticalLr;
        let wrap_reverse = style.flex_ext.wrap_reverse;
        let multi = style.flex_wrap;
        let inline_gap = column_gap(style, Some(inline_size));
        let block_gap = row_gap(style, explicit_block);
        let clamp_block = |v: f64| v.min(block_max).max(block_min);
        // 主轴与交叉轴上的间距、对齐。
        let (main_gap, line_gap) = if is_column {
            (block_gap, inline_gap)
        } else {
            (inline_gap, block_gap)
        };
        // 交叉轴逻辑起止边在 `vertical_logical` 结果中的下标。
        let (cs, ce) = if is_column { (0, 1) } else { (2, 3) };

        // 1. 交叉尺寸先定（column：行内尺寸），排版求自然尺寸，再求弹性基准尺寸与假设主尺寸。
        let mut aligns: Vec<(CrossAlign, bool)> = Vec::with_capacity(items.len());
        // 每个项目的物理 (宽, 高) 边框盒与首末基线。
        let mut sizes: Vec<(f64, f64)> = Vec::with_capacity(items.len());
        let mut vbase: Vec<(Option<f64>, Option<f64>)> = Vec::with_capacity(items.len());
        for it in items.iter_mut() {
            let (m, ma, hp, vp) = self.flex_item_mbp(it);
            let lm = vertical_logical(m, ltr, lr);
            let la = vertical_logical(ma, ltr, lr);
            let (align, safe) = self.flex_cross_align(style, it, la[cs] || la[ce]);
            aligns.push((align, safe));
            let (min_i, max_i) = self.vflex_inline_intrinsic(id, it);
            // aspect-ratio：`row` 的主轴是项目行内轴（物理高度），块尺寸（宽度）确定或单行拉伸时
            // 内容尺寸取比例换算值（同横排行方向的 `flex_item_intrinsic`）。
            let ratio_main = match it.kind {
                FlexItemKind::Element(c) if !is_column => self.aspect_flex_item_intrinsic(id, c),
                _ => None,
            };
            let s = match it.kind {
                FlexItemKind::Element(c) => {
                    Some(self.item_sizing_style(c, explicit_block, Some(inline_size)))
                }
                FlexItemKind::Anonymous(_) => None,
            };
            let specified_h = s.as_ref().and_then(|s| {
                self.resolve_length_raw(s.height, Some(inline_size))
                    .map(|v| Self::to_content_size(v, vp, s.box_sizing))
            });
            let specified_w = s.as_ref().and_then(|s| {
                self.resolve_length_raw(s.width, explicit_block)
                    .map(|v| Self::to_content_size(v, hp, s.box_sizing))
            });
            if is_column {
                // 交叉轴是行内轴（物理高度）。
                let avail = (inline_size - lm[0] - lm[1] - vp).max(0.0);
                let raw = match specified_h {
                    Some(h) => h,
                    None if !multi && align == CrossAlign::Stretch => avail,
                    // aspect-ratio：不拉伸时由确定宽度反推高度，并受转移的 min/max 约束。
                    None => match (&it.kind, &s) {
                        (FlexItemKind::Element(c), Some(st)) => self.aspect_auto_inline_size(
                            *c,
                            st,
                            InlineSpace::fit_content(inline_size),
                        ),
                        _ => None,
                    }
                    .unwrap_or_else(|| max_i.min(avail.max(min_i))),
                };
                let h = s.as_ref().map_or(raw, |s| {
                    self.clamp_content_height(raw, s, Some(inline_size), vp)
                });
                let paint_start = self.display_items.len();
                let r = self.vflex_layout_item(id, it, specified_w, h, inline_size, wm);
                it.paint_range = paint_start..self.display_items.len();
                sizes.push((r.w, r.h));
                vbase.push((r.first, r.last));
                it.cross_content = h;
                let natural = (r.w - hp).max(0.0);
                it.main_mbp = lm[2] + lm[3] + hp;
                match &s {
                    Some(s) => {
                        let max_w = self
                            .resolve_max_size_content(
                                s.max_width,
                                explicit_block,
                                hp,
                                s.box_sizing,
                                None,
                            )
                            .unwrap_or(f64::INFINITY);
                        let min_w = match s.min_width {
                            MinSize::Auto if s.overflow_scroll_or_clip => 0.0,
                            MinSize::Auto => {
                                specified_w.map_or(natural, |w| w.min(natural)).min(max_w)
                            }
                            other => self
                                .resolve_min_size_content(
                                    other,
                                    explicit_block,
                                    hp,
                                    s.box_sizing,
                                    None,
                                )
                                .unwrap_or(0.0),
                        };
                        // 比例盒的内容基准尺寸是由交叉尺寸（高度）换算的宽度，不含内容撑宽。
                        let c = match it.kind {
                            FlexItemKind::Element(c) => Some(c),
                            FlexItemKind::Anonymous(_) => None,
                        };
                        let content_based = c
                            .and_then(|c| self.aspect_block_from_inline(c, s, h))
                            .unwrap_or(natural);
                        it.base =
                            self.flex_base_size(s, s.width, explicit_block, hp, content_based);
                        it.min_main = min_w.max(0.0);
                        it.max_main = max_w;
                        it.grow = s.flex_grow;
                        it.shrink = s.flex_shrink;
                    }
                    None => {
                        it.base = natural;
                        it.min_main = natural;
                        it.max_main = f64::INFINITY;
                        it.grow = 0.0;
                        it.shrink = 1.0;
                    }
                }
            } else {
                // 主轴是行内轴（物理高度）。
                it.main_mbp = lm[0] + lm[1] + vp;
                match &s {
                    Some(s) => {
                        let max_h = self
                            .resolve_max_size_content(
                                s.max_height,
                                Some(inline_size),
                                vp,
                                s.box_sizing,
                                Some((min_i, max_i)),
                            )
                            .unwrap_or(f64::INFINITY);
                        let min_h = match s.min_height {
                            MinSize::Auto if s.overflow_scroll_or_clip => 0.0,
                            MinSize::Auto => {
                                let suggestion = ratio_main.map_or(min_i, |r| r.0);
                                specified_h
                                    .map_or(suggestion, |h| h.min(suggestion))
                                    .min(max_h)
                            }
                            other => self
                                .resolve_min_size_content(
                                    other,
                                    Some(inline_size),
                                    vp,
                                    s.box_sizing,
                                    Some((min_i, max_i)),
                                )
                                .unwrap_or(0.0),
                        };
                        let content = ratio_main.map_or(max_i, |r| r.1);
                        it.base = self.flex_base_size(s, s.height, Some(inline_size), vp, content);
                        it.min_main = min_h.max(0.0);
                        it.max_main = max_h;
                        it.grow = s.flex_grow;
                        it.shrink = s.flex_shrink;
                    }
                    None => {
                        it.base = max_i;
                        it.min_main = min_i;
                        it.max_main = f64::INFINITY;
                        it.grow = 0.0;
                        it.shrink = 1.0;
                    }
                }
                sizes.push((0.0, 0.0));
                vbase.push((None, None));
            }
            it.hypothetical = it.base.clamp(it.min_main, it.max_main.max(it.min_main));
        }

        // 2. 分行与伸缩。
        let limit = if is_column {
            explicit_block.map_or(block_max, clamp_block)
        } else {
            inline_size
        };
        let outer: Vec<f64> = items
            .iter()
            .map(|it| it.hypothetical + it.main_mbp)
            .collect();
        let lines = break_lines(&outer, limit, main_gap, multi);
        let max_sum = lines.iter().map(|l| l.1).fold(0.0, f64::max);
        let inner_main = if is_column {
            clamp_block(explicit_block.unwrap_or(max_sum))
        } else {
            inline_size
        };
        for (range, sum) in &lines {
            let line_items = &mut items[range.clone()];
            if !is_column || explicit_block.is_some() || (inner_main - sum).abs() > 1e-9 {
                let gaps = main_gap * line_items.len().saturating_sub(1) as f64;
                Self::resolve_flexible_lengths(line_items, inner_main, gaps);
            } else {
                for it in line_items.iter_mut() {
                    it.target = it.hypothetical;
                }
            }
        }

        // 3. 按最终主尺寸排版（row：首次排版；column：主尺寸变化时以新块尺寸重排，
        //    匿名项目同样按新主尺寸重排），求行交叉尺寸。
        for idx in 0..items.len() {
            let (_, _, hp, _) = self.flex_item_mbp(&items[idx]);
            let it = items[idx].clone();
            if is_column {
                if (sizes[idx].0 - hp - it.target).abs() > 1e-6 {
                    self.display_items.discard(it.paint_range.clone());
                    let paint_start = self.display_items.len();
                    let r = self.vflex_layout_item(
                        id,
                        &it,
                        Some(it.target),
                        it.cross_content,
                        inline_size,
                        wm,
                    );
                    sizes[idx] = (r.w, r.h);
                    vbase[idx] = (r.first, r.last);
                    items[idx].paint_range = paint_start..self.display_items.len();
                }
            } else {
                // 正交横排项目的宽度是它自己的行内尺寸，交给正交流统一做首选值与
                // min/max 计算。把未经约束的 width 直接设为覆盖值会跳过这一步。
                let specified_w = match it.kind {
                    FlexItemKind::Element(c) if self.style(c).writing_mode.is_vertical() => {
                        let s = self.style(c);
                        self.resolve_length_raw(s.width, explicit_block)
                            .map(|v| Self::to_content_size(v, hp, s.box_sizing))
                    }
                    _ => None,
                };
                let paint_start = self.display_items.len();
                let r = self.vflex_layout_item(id, &it, specified_w, it.target, inline_size, wm);
                sizes[idx] = (r.w, r.h);
                vbase[idx] = (r.first, r.last);
                items[idx].paint_range = paint_start..self.display_items.len();
                items[idx].cross_content = (r.w - hp).max(0.0);
            }
        }
        // 行交叉尺寸：普通项目取外交叉尺寸，基线对齐项目按主 / 次基线共享组取上下段之和。
        let mut line_cross: Vec<f64> = Vec::with_capacity(lines.len());
        let mut groups: Vec<BaselineGroups> = Vec::with_capacity(lines.len());
        for (range, _) in &lines {
            let mut cross: f64 = 0.0;
            let mut g: BaselineGroups = [None, None];
            for idx in range.clone() {
                let (m, _, _, _) = self.flex_item_mbp(&items[idx]);
                let lm = vertical_logical(m, ltr, lr);
                let size = if is_column {
                    sizes[idx].1
                } else {
                    sizes[idx].0
                };
                let outer = size + lm[cs] + lm[ce];
                if let CrossAlign::Baseline { last } = aligns[idx].0 {
                    let (major, ascent) = self.vflex_baseline_ascent(
                        &items[idx],
                        last,
                        is_column,
                        wm,
                        ltr,
                        wrap_reverse,
                        sizes[idx],
                        vbase[idx],
                        (lm[cs], lm[ce]),
                    );
                    let span = VExtent {
                        ascent,
                        descent: outer - ascent,
                    };
                    unite_group(&mut g, major, span);
                } else {
                    cross = cross.max(outer);
                }
            }
            for e in g.iter().flatten() {
                cross = cross.max(e.ascent + e.descent);
            }
            line_cross.push(cross);
            groups.push(g);
        }
        let natural_cross =
            line_cross.iter().sum::<f64>() + line_gap * lines.len().saturating_sub(1) as f64;
        let content_cross = if is_column {
            inline_size
        } else {
            clamp_block(explicit_block.unwrap_or(natural_cross))
        };
        let line_offsets = align_lines(style, &mut line_cross, content_cross, line_gap, multi);
        let block_size = if is_column { inner_main } else { content_cross };

        // 4. 逐行放置。`block_pos` 记录各项目边框盒块起点距容器内容块起点的逻辑距离。
        let justify = ContentAlign::justify(style, is_column);
        let mut block_pos: Vec<f64> = vec![0.0; items.len()];
        for (li, (range, _)) in lines.iter().enumerate() {
            let cross = line_cross[li];
            let slots: Vec<MainSlot> = range
                .clone()
                .map(|idx| {
                    let (m, ma, _, _) = self.flex_item_mbp(&items[idx]);
                    let (lm, la) = (vertical_logical(m, ltr, lr), vertical_logical(ma, ltr, lr));
                    let (s, e) = if is_column { (2, 3) } else { (0, 1) };
                    MainSlot {
                        size: if is_column {
                            sizes[idx].0
                        } else {
                            sizes[idx].1
                        },
                        margin: [lm[s], lm[e]],
                        auto: [la[s], la[e]],
                    }
                })
                .collect();
            let offs = place_main(&slots, inner_main, main_gap, justify, flex_reverse);
            for (k, idx) in range.clone().enumerate() {
                let (m, ma, hp, vp) = self.flex_item_mbp(&items[idx]);
                let (lm, la) = (vertical_logical(m, ltr, lr), vertical_logical(ma, ltr, lr));
                let (align, safe) = aligns[idx];
                // 拉伸：交叉尺寸属性为 auto 时以行交叉尺寸减外边距重排；匿名项目的交叉尺寸
                // 总是 auto，同样拉伸（Blink 中匿名块项目的 `align-self` 随容器为 normal）。
                if align == CrossAlign::Stretch {
                    let (auto_cross, s) = match items[idx].kind {
                        FlexItemKind::Element(c) => {
                            let s =
                                self.item_sizing_style(c, Some(content_cross), Some(inline_size));
                            let auto = if is_column {
                                matches!(s.height, LengthOrAuto::Auto)
                            } else {
                                matches!(s.width, LengthOrAuto::Auto)
                            };
                            (auto, Some(s))
                        }
                        FlexItemKind::Anonymous(_) => (true, None),
                    };
                    let it = items[idx].clone();
                    if auto_cross && is_column {
                        let raw = (cross - lm[0] - lm[1] - vp).max(0.0);
                        let h = s.as_ref().map_or(raw, |s| {
                            self.clamp_content_height(raw, s, Some(inline_size), vp)
                        });
                        if (sizes[idx].1 - vp - h).abs() > 1e-6 {
                            self.display_items.discard(it.paint_range.clone());
                            let paint_start = self.display_items.len();
                            let r = self.vflex_layout_item(
                                id,
                                &it,
                                Some(it.target),
                                h,
                                inline_size,
                                wm,
                            );
                            sizes[idx] = (r.w, r.h);
                            vbase[idx] = (r.first, r.last);
                            items[idx].paint_range = paint_start..self.display_items.len();
                        }
                    } else if auto_cross {
                        let raw = (cross - lm[2] - lm[3] - hp).max(0.0);
                        let w = s
                            .as_ref()
                            .map_or(raw, |s| self.clamp_content_width(raw, s, content_cross, hp));
                        if (sizes[idx].0 - hp - w).abs() > 1e-6 {
                            self.display_items.discard(it.paint_range.clone());
                            let paint_start = self.display_items.len();
                            let r = self.vflex_layout_item(
                                id,
                                &it,
                                Some(w),
                                it.target,
                                inline_size,
                                wm,
                            );
                            sizes[idx] = (r.w, r.h);
                            vbase[idx] = (r.first, r.last);
                            items[idx].paint_range = paint_start..self.display_items.len();
                        }
                    }
                }
                let (bw, bh) = sizes[idx];
                let cross_size = if is_column { bh } else { bw };
                let cross_logical = if la[cs] || la[ce] {
                    let margin_space = (cross - cross_size - lm[cs] - lm[ce]).max(0.0);
                    let start = match (la[cs], la[ce]) {
                        (true, true) => lu_div(margin_space, 2),
                        (true, false) => margin_space,
                        _ => lm[cs],
                    };
                    line_offsets[li] + start
                } else {
                    let space = cross - cross_size - lm[cs] - lm[ce];
                    let baseline = match align {
                        CrossAlign::Baseline { last } => {
                            let (major, ascent) = self.vflex_baseline_ascent(
                                &items[idx],
                                last,
                                is_column,
                                wm,
                                ltr,
                                wrap_reverse,
                                sizes[idx],
                                vbase[idx],
                                (lm[cs], lm[ce]),
                            );
                            let max_ascent =
                                groups[li][usize::from(!major)].map_or(ascent, |g| g.ascent);
                            (major, max_ascent - ascent)
                        }
                        _ => (true, 0.0),
                    };
                    line_offsets[li]
                        + cross_offset(align, space, safe, wrap_reverse, baseline)
                        + lm[cs]
                };
                block_pos[idx] = if is_column { offs[k] } else { cross_logical };
                // 逻辑偏移 → 物理坐标。
                let (inline_off, inline_len, block_off, block_len) = if is_column {
                    (cross_logical, bh, offs[k], bw)
                } else {
                    (offs[k], bh, cross_logical, bw)
                };
                let y = if ltr {
                    content_y + inline_off
                } else {
                    content_y + inline_size - inline_off - inline_len
                };
                let x = if lr {
                    content_x + block_off
                } else {
                    content_x + block_size - block_off - block_len
                };
                let (cur_x, cur_y) = self.vflex_item_origin(&items[idx]);
                let nodes = items[idx].nodes();
                self.shift_nodes(&nodes, x - cur_x, y - cur_y);
            }
        }

        // 容器首末基线（容器书写模式，Blink `BaselineAccumulator`）：row 先取首 / 末行的基线共享组，
        // 都没有时与 column 一样取首行第一个 / 末行最后一个放置的项目；项目与容器书写模式不同或
        // 没有行盒时按 central 从块尺寸中线合成。
        let own: Vec<(f64, f64)> = (0..items.len())
            .map(|idx| {
                let same = match items[idx].kind {
                    FlexItemKind::Element(c) => self.style(c).writing_mode == wm,
                    FlexItemKind::Anonymous(_) => true,
                };
                let synth = lu_div(sizes[idx].0, 2);
                if same {
                    (vbase[idx].0.unwrap_or(synth), vbase[idx].1.unwrap_or(synth))
                } else {
                    (synth, synth)
                }
            })
            .collect();
        let n_lines = lines.len();
        let line_order: Vec<usize> = if wrap_reverse {
            (0..n_lines).rev().collect()
        } else {
            (0..n_lines).collect()
        };
        let placed_first = |r: &Range<usize>| if flex_reverse { r.end - 1 } else { r.start };
        let placed_last = |r: &Range<usize>| if flex_reverse { r.start } else { r.end - 1 };
        let first_fallback = line_order.first().map(|&l| {
            let i = placed_first(&lines[l].0);
            block_pos[i] + own[i].0
        });
        let last_fallback = line_order.last().map(|&l| {
            let i = placed_last(&lines[l].0);
            block_pos[i] + own[i].1
        });
        let (first_baseline, last_baseline) = if is_column {
            (first_fallback, last_fallback)
        } else {
            container_baselines(
                &line_order,
                &groups,
                &line_offsets,
                &line_cross,
                first_fallback,
                last_fallback,
            )
        };
        match first_baseline {
            Some(f) => {
                self.vertical_baselines
                    .insert(id, (f, last_baseline.unwrap_or(f)));
            }
            None => {
                self.vertical_baselines.remove(&id);
            }
        }
        (block_size, if is_column { max_sum } else { natural_cross })
    }

    /// 竖排弹性项目的基线上段（Blink `BaselineAscent` / `SynthesizedBaselineAscent`）。
    /// `size` 为物理边框盒 (宽, 高)，`base` 为 `VItemBox` 的首末基线，`margins` 为交叉轴逻辑起止外边距。
    #[allow(clippy::too_many_arguments)]
    fn vflex_baseline_ascent(
        &self,
        it: &FlexItem,
        last: bool,
        is_column: bool,
        wm: WritingMode,
        ltr: bool,
        wrap_reverse: bool,
        size: (f64, f64),
        base: (Option<f64>, Option<f64>),
        margins: (f64, f64),
    ) -> (bool, f64) {
        let item_wm = match it.kind {
            FlexItemKind::Element(c) => self.style(c).writing_mode,
            FlexItemKind::Anonymous(_) => wm,
        };
        let (same_dir, block_size, real) = if is_column {
            // 非平行上下文：基线书写模式为 horizontal-tb，主组随容器方向（LTR 为交叉起点）；
            // 只有横排项目能直接读出基线。
            let real = if item_wm == WritingMode::HorizontalTb {
                base
            } else {
                (None, None)
            };
            (ltr, size.1, real)
        } else if item_wm.is_vertical() {
            // 平行上下文、平行项目：读项目自身书写模式的基线；块起点与容器不同侧时归次组。
            (item_wm == wm, size.0, base)
        } else {
            // 平行上下文、正交项目：按容器书写模式读取，书写模式不同只能合成。
            (true, size.0, (None, None))
        };
        // 竖排容器的字体基线是 central：合成基线位于块尺寸中线（LayoutUnit 截断除法）。
        let synthesized = lu_div(block_size, 2);
        let b = (if last { real.1 } else { real.0 }).unwrap_or(synthesized);
        baseline_ascent_dir(
            last,
            wrap_reverse,
            same_dir,
            b,
            block_size,
            margins.0,
            margins.1,
        )
    }

    /// 竖排弹性项目内容区的行内（物理高度）(min-content, max-content)。
    fn vflex_inline_intrinsic(&mut self, container: NodeId, it: &FlexItem) -> (f64, f64) {
        match &it.kind {
            FlexItemKind::Element(c) => {
                let c = *c;
                let cs = self.style(c).clone();
                if cs.writing_mode == WritingMode::HorizontalTb {
                    let vp =
                        cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
                    let h = (self.measure_orthogonal_block(c).height - vp).max(0.0);
                    (h, h)
                } else {
                    self.vertical_intrinsic_heights(c)
                }
            }
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                self.vertical_inline_intrinsic(container, &nodes)
            }
        }
    }

    /// 以给定内容区物理宽（`None` 为按内容）与高把竖排弹性项目排在原点，返回物理边框盒与首末基线。
    /// 匿名项目同样服从给定宽度（块尺寸），主尺寸变化后按新尺寸重排其中的列。
    fn vflex_layout_item(
        &mut self,
        container: NodeId,
        it: &FlexItem,
        phys_w: Option<f64>,
        phys_h: f64,
        inline_size: f64,
        wm: WritingMode,
    ) -> VItemBox {
        match &it.kind {
            FlexItemKind::Element(c) => {
                let c = *c;
                let cs = self.style(c).clone();
                let hp = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
                let (first, last) = if cs.writing_mode == WritingMode::HorizontalTb {
                    let w = phys_w.unwrap_or_else(|| {
                        self.resolve_orthogonal_horizontal_content_width(c, &cs)
                    });
                    self.width_override.insert(c, w);
                    self.height_override.insert(c, phys_h);
                    let res =
                        self.layout_block(c, 0.0, 0.0, w + hp + cs.margin[1] + cs.margin[3], true);
                    self.height_override.remove(&c);
                    self.width_override.remove(&c);
                    (res.first_baseline, res.last_baseline)
                } else {
                    if let Some(w) = phys_w {
                        self.width_override.insert(c, w);
                    }
                    self.layout_vertical_block(
                        c,
                        0.0,
                        0.0,
                        inline_size,
                        true,
                        false,
                        Some(phys_h),
                        cs.writing_mode,
                    );
                    if phys_w.is_some() {
                        self.width_override.remove(&c);
                    }
                    (
                        self.vertical_first_baseline(c, cs.writing_mode),
                        self.vertical_last_baseline(c, cs.writing_mode),
                    )
                };
                let r = self.box_rects.get(&c).copied().unwrap_or_default();
                VItemBox {
                    w: r.width,
                    h: r.height,
                    first,
                    last,
                }
            }
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                // 行内排版把基线记在容器名下（相对内容块起点；匿名项目在原点、无边框，即边框盒块起点），
                // 读出后立即移除，容器自身的基线在弹性布局结束时另行写入。
                self.vertical_baselines.remove(&container);
                let w = self
                    .layout_inline_vertical_nodes(container, &nodes, 0.0, 0.0, phys_h, phys_w, wm);
                let b = self.vertical_baselines.remove(&container);
                VItemBox {
                    w: phys_w.unwrap_or(w),
                    h: phys_h,
                    first: b.map(|b| b.0),
                    last: b.map(|b| b.1),
                }
            }
        }
    }

    /// 项目当前边框盒左上角（匿名项目在原点排版，左上角即原点）。
    fn vflex_item_origin(&self, it: &FlexItem) -> (f64, f64) {
        match it.kind {
            FlexItemKind::Element(c) => self.box_rects.get(&c).map_or((0.0, 0.0), |r| (r.x, r.y)),
            FlexItemKind::Anonymous(_) => (0.0, 0.0),
        }
    }

    /// 竖排弹性容器内容区的行内（物理高度）(min-content, max-content)：
    /// `column` 取各项最大值；`row` 主轴是行内轴，与横排行容器同一机制（Blink
    /// `ComputeMinMaxSizeOfRowContainer`）：单行时累加、多行时 min 取最大单项，弹性基准尺寸确定
    /// 且无法朝内容贡献方向伸缩的项目贡献其假设主尺寸。
    pub(super) fn vertical_flex_intrinsic_heights(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
    ) -> (f64, f64) {
        let items = self.flex_items_from_flat(children);
        let contrib: Vec<(f64, f64)> = items
            .iter()
            .map(|item| match &item.kind {
                FlexItemKind::Element(c) => self.vertical_outer_intrinsic_contribution(*c),
                FlexItemKind::Anonymous(nodes) => {
                    let nodes = nodes.clone();
                    self.vertical_inline_intrinsic(id, &nodes)
                }
            })
            .collect();
        let largest_min = contrib.iter().map(|c| c.0).fold(0.0, f64::max);
        let largest_max = contrib.iter().map(|c| c.1).fold(0.0, f64::max);
        if matches!(
            style.flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        ) {
            return (largest_min, largest_max.max(largest_min));
        }
        let gaps = style.gap * items.len().saturating_sub(1) as f64;
        let mut min_sum = 0.0;
        let mut max_sum = 0.0;
        for (item, &(mn, mx)) in items.iter().zip(&contrib) {
            let (m, _, _, _) = self.flex_item_mbp(item);
            // 竖排 row 的主轴外边距是上下外边距。
            let margins = m[0] + m[2];
            let fixed = match item.kind {
                FlexItemKind::Element(c) => self.row_definite_hypothetical(c, true),
                FlexItemKind::Anonymous(_) => None,
            };
            let pick = |c: f64| match fixed {
                Some((base, hyp, grow, shrink))
                    if (c > base && grow == 0.0) || (c < base && shrink == 0.0) =>
                {
                    hyp
                }
                _ => c,
            };
            if !style.flex_wrap {
                min_sum += pick(mn - margins) + margins;
            }
            max_sum += pick(mx - margins) + margins;
        }
        let min = if style.flex_wrap {
            largest_min
        } else {
            min_sum + gaps
        };
        let max = (max_sum + gaps).max(min);
        (min.max(0.0), max.max(0.0))
    }
}
