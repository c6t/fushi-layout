//! CSS Sizing 4 §5 `aspect-ratio` 与替换元素尺寸的唯一实现：比例的定点表示、按比例换算自动尺寸、
//! min/max 经比例转移、`auto && <ratio>` 的 box-sizing 语义、自动最小尺寸。正常流、浮动、
//! 行内块、弹性、网格与绝对定位的调用点都经这里，不各写一份。横排、竖排与正交的盒都在盒自身
//! 书写模式的逻辑轴上求解（Blink 的约束空间取子盒书写模式），对外接口再换回物理尺寸。
//!
//! 对照 Chromium 158（Blink 分支 refs/branch-heads/8127）：
//! - `platform/geometry/physical_size.cc` `LayoutRatioFromSizeF`：比例存分子 / 分母两个 LayoutUnit；
//! - `style/computed_style.h` `LogicalAspectRatio` / `BoxSizingForAspectRatio`：比例按书写模式转到
//!   逻辑轴（竖排时行内轴是物理高度）；只写 `<ratio>` 时随 `box-sizing`，`auto && <ratio>` 按 content-box；
//! - `layout/length_utils.cc`：`InlineSizeFromAspectRatio` / `BlockSizeFromAspectRatio`（`MulDiv`
//!   先乘后除并截断）、`ComputeInlineSizeForFragmentInternal`（何时由块尺寸反推行内尺寸、自动最小尺寸）、
//!   `ComputeBlockSizeForFragmentInternal`（由行内尺寸换算块尺寸、内容撑高）、`ComputeMinMaxInlineSizes`
//!   与 `ComputeTransferredMinMaxInlineSizes` / `BlockSizes`（另一轴 min/max 经比例转移）、
//!   `ComputeNormalizedNaturalSize` 与 `ComputeReplacedSizeInternal`（替换元素）；
//! - `layout/block_node.cc` `BlockNode::ComputeMinMaxSizes` 与 `GetReplacedAspectRatio`；
//! - `layout/flex/flex_layout_algorithm.cc`：弹性基准尺寸与自动最小尺寸（内容尺寸建议取比例换算值与
//!   min-intrinsic 的较大者），单行、交叉尺寸确定且 `stretch` 时以拉伸后的块尺寸换算；
//! - `layout/grid/grid_item.cc` `AxisEdgeFromItemPosition`：网格项目各轴的自动尺寸行为；
//! - `layout/absolute_utils.cc` `ComputeOofInlineDimensions` / `ComputeOofBlockDimensions`：绝对定位的
//!   fit-content、偏移拉伸与自动最小尺寸（竖排盒的行内偏移是 top / bottom）。
//!
//! 尺寸约定：模块内部按 Blink 用边框盒、逻辑轴计算，对外接口返回引擎通用的物理内容区尺寸。
//! 表格部件与非原子行内盒不适用比例。

use super::{LayoutContext, NodeId};
use crate::style::{
    AlignItems, BoxSizing, ComputedStyle, Display, FlexDirection, LengthOrAuto, MaxSize, MinSize,
    Overflow, TableRole,
};

/// LayoutUnit 原始值上下界（`int32_t`，`FromRawValueWithClamp` 饱和）。
const RAW_MAX: i64 = i32::MAX as i64;
const RAW_MIN: i64 = i32::MIN as i64;

fn clamp_raw(raw: i64) -> i64 {
    raw.clamp(RAW_MIN, RAW_MAX)
}

/// CSS px 转 LayoutUnit 原始值（1/64 px）。引擎的布局尺寸本就落在 1/64 网格上，取最近值。
fn to_raw(px: f64) -> i64 {
    if px.is_nan() {
        return 0;
    }
    clamp_raw((px * 64.).round() as i64)
}

fn from_raw(raw: i64) -> f64 {
    raw as f64 / 64.
}

/// `FixedPoint::MulDiv`：`int64` 乘后整除（向零截断），再饱和回 `int32`。
fn mul_div(value: i64, m: i64, d: i64) -> i64 {
    if d == 0 {
        return clamp_raw(value);
    }
    clamp_raw(value * m / d)
}

/// `aspect-ratio` 的布局表示：Blink `PhysicalSize`（`StyleAspectRatio::layout_ratio_`），
/// 两分量都是 LayoutUnit 原始值（1/64 px）。换算只用两者之比，`MulDiv` 先乘后除。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ratio {
    width: i64,
    height: i64,
}

impl Ratio {
    /// `PhysicalSize::IsEmpty`：任一分量不为正时比例为空，布局按 auto 处理。
    fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// `ToLogicalSize`：竖排时行内轴对应物理高度。返回 (行内, 块) 分量。
    fn logical(self, vertical: bool) -> (i64, i64) {
        if vertical {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// `LayoutUnit(float)`：乘 64 后截断并饱和到 `int32`。
fn layout_unit_from_f32(v: f32) -> i64 {
    let scaled = v * 64.;
    if scaled.is_nan() {
        return 0;
    }
    clamp_raw(scaled as i64)
}

/// Blink `LayoutRatioFromSizeF`（`platform/geometry/physical_size.cc`）：
/// 两分量都能无损转成 LayoutUnit 时原样使用（`16 / 9` -> `{1024, 576}`）；分量相等时为 `{1, 1}`；
/// 否则对 float 比值 `width / height` 做至多 16 步连分数逼近（误差 < 1e-6），逼近失败时退回截断值。
/// 结果为空（`IsEmpty`）时返回 `None`，对应 `StyleAspectRatio::GetType()` 把它当作 auto。
pub(super) fn layout_ratio(ratio: [f32; 2]) -> Option<Ratio> {
    let [w, h] = ratio;
    let truncated = Ratio {
        width: layout_unit_from_f32(w),
        height: layout_unit_from_f32(h),
    };
    let lossless = truncated.width as f32 / 64. == w && truncated.height as f32 / 64. == h;
    let size_empty = w.is_nan() || h.is_nan() || w <= 0. || h <= 0.;
    let out = if lossless || size_empty {
        truncated
    } else if w == h {
        Ratio {
            width: 1,
            height: 1,
        }
    } else {
        continued_fraction(w / h).unwrap_or(truncated)
    };
    (!out.is_empty()).then_some(out)
}

/// `LayoutRatioFromSizeF` 的连分数部分：`base::ClampedNumeric<int>` 饱和运算，
/// 收敛分子 / 分母直接作为原始值（`LayoutUnit::FromRawValue`）。分子或分母为 0 时返回 `None`。
fn continued_fraction(initial: f32) -> Option<Ratio> {
    let sat = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let mut x = initial;
    let (mut h0, mut h1, mut k0, mut k1): (i64, i64, i64, i64) = (0, 1, 1, 0);
    for _ in 0..16 {
        if !x.is_finite() {
            break;
        }
        let estimate = h1 as f32 / k1 as f32;
        if (initial - estimate).abs() < 0.000_001 {
            break;
        }
        // `base::ClampFloor<int>`。
        let a = sat(x.floor() as i64);
        let h2 = sat(sat(h1 * a) + h0);
        let k2 = sat(sat(k1 * a) + k0);
        if h2 == RAW_MAX || k2 == RAW_MAX {
            break;
        }
        (h0, k0, h1, k1) = (h1, k1, h2, k2);
        x = 1. / (x - a as f32);
    }
    (h1 != 0 && k1 != 0).then_some(Ratio {
        width: h1,
        height: k1,
    })
}

/// 替换元素的自然比例（`PhysicalNaturalSizingInfo::aspect_ratio`）：自然宽高都为正时就是自然尺寸
/// 本身，否则（只有 SVG viewBox 等比值）按 `SizeF(比值, 1)` 进入 `LayoutRatioFromSizeF`。
fn natural_ratio(natural: &crate::images::Intrinsic) -> Option<Ratio> {
    match natural.size() {
        [Some(w), Some(h)] if w > 0. && h > 0. => Some(Ratio {
            width: to_raw(w),
            height: to_raw(h),
        })
        .filter(|r| !r.is_empty()),
        _ => natural
            .ratio
            .filter(|r| r.is_finite() && *r > 0.)
            .and_then(|r| layout_ratio([r as f32, 1.])),
    }
}

/// 一轴的自动尺寸行为：Blink `AutoSizeBehavior`。
///
/// - `FitContent`：auto 按 fit-content（浮动、行内块、替换元素、非拉伸对齐的项目）；
/// - `StretchImplicit`：auto 按 stretch，但比例能由另一轴确定尺寸时比例优先（正常流块级盒的行内轴、
///   网格非替换项目的 `normal`、双侧偏移的绝对定位）；
/// - `StretchExplicit`：显式 `stretch`，总是拉伸，且不接受比例转移来的 min/max。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AutoSize {
    FitContent,
    StretchImplicit,
    StretchExplicit,
}

impl AutoSize {
    /// 网格 / 弹性项目解析后的对齐值对应的行为（Blink `AxisEdgeFromItemPosition`）：`stretch` 显式拉伸，
    /// `normal` 对非替换元素隐式拉伸、对替换元素 fit-content，其余对齐值 fit-content。
    pub(super) fn from_alignment(align: AlignItems, replaced: bool) -> Self {
        match align {
            AlignItems::Stretch => Self::StretchExplicit,
            AlignItems::Normal | AlignItems::Auto if !replaced => Self::StretchImplicit,
            _ => Self::FitContent,
        }
    }

    /// 本轴 auto 尺寸在另一轴已确定时是否拉伸（`ComputeBlockSizeForFragmentInternal` 的 auto_length）：
    /// 显式拉伸总是拉伸；隐式拉伸遇到比例时让给比例。
    pub(super) fn stretches(self, has_ratio: bool) -> bool {
        match self {
            Self::StretchExplicit => true,
            Self::StretchImplicit => !has_ratio,
            Self::FitContent => false,
        }
    }
}

/// 一组 min / max（边框盒，px）；`max` 为 `INFINITY` 表示 `LayoutUnit::Max()`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MinMax {
    min: f64,
    max: f64,
}

impl MinMax {
    const UNBOUNDED: Self = Self {
        min: 0.,
        max: f64::INFINITY,
    };

    /// `MinMaxSizes::ClampSizeToMinAndMax`：min 优先于 max。
    fn clamp(self, value: f64) -> f64 {
        self.min.max(value.min(self.max))
    }
}

/// 盒自身书写模式下的逻辑轴视图（Blink `LogicalWidth` / `LogicalHeight` 等）。
#[derive(Clone, Copy)]
struct Axes<'a> {
    s: &'a ComputedStyle,
    vertical: bool,
}

impl<'a> Axes<'a> {
    fn of(s: &'a ComputedStyle) -> Self {
        Self {
            s,
            vertical: s.writing_mode.is_vertical(),
        }
    }

    fn inline_size(self) -> LengthOrAuto {
        if self.vertical {
            self.s.height
        } else {
            self.s.width
        }
    }

    fn block_size(self) -> LengthOrAuto {
        if self.vertical {
            self.s.width
        } else {
            self.s.height
        }
    }

    fn min_inline(self) -> MinSize {
        if self.vertical {
            self.s.min_height
        } else {
            self.s.min_width
        }
    }

    fn max_inline(self) -> MaxSize {
        if self.vertical {
            self.s.max_height
        } else {
            self.s.max_width
        }
    }

    fn min_block(self) -> MinSize {
        if self.vertical {
            self.s.min_width
        } else {
            self.s.min_height
        }
    }

    fn max_block(self) -> MaxSize {
        if self.vertical {
            self.s.max_width
        } else {
            self.s.max_height
        }
    }

    fn overflow_inline(self) -> Overflow {
        if self.vertical {
            self.s.overflow_y
        } else {
            self.s.overflow_x
        }
    }

    fn overflow_block(self) -> Overflow {
        if self.vertical {
            self.s.overflow_x
        } else {
            self.s.overflow_y
        }
    }

    /// 水平 / 垂直方向边框 + 内边距之和。
    fn hp(self) -> f64 {
        self.s.padding[1] + self.s.padding[3] + self.s.border_width[1] + self.s.border_width[3]
    }

    fn vp(self) -> f64 {
        self.s.padding[0] + self.s.padding[2] + self.s.border_width[0] + self.s.border_width[2]
    }

    /// 行内 / 块轴边框 + 内边距之和。
    fn ip(self) -> f64 {
        if self.vertical {
            self.vp()
        } else {
            self.hp()
        }
    }

    fn bp(self) -> f64 {
        if self.vertical {
            self.hp()
        } else {
            self.vp()
        }
    }

    /// 行内轴 min/max 是否用到固有尺寸关键字。
    fn inline_keyword(self) -> bool {
        matches!(
            self.min_inline(),
            MinSize::MinContent | MinSize::MaxContent | MinSize::FitContent
        ) || matches!(
            self.max_inline(),
            MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent
        )
    }
}

/// 一个盒的比例参数，逻辑轴（行内, 块）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Aspect {
    /// `LogicalAspectRatio()` 的行内 / 块分量（LayoutUnit 原始值）。
    inline: i64,
    block: i64,
    /// `BoxSizingForAspectRatio`：比例作用于边框盒还是内容盒。
    border_box: bool,
    /// 行内 / 块轴边框 + 内边距之和。
    ip: f64,
    bp: f64,
}

impl Aspect {
    fn new(ratio: Ratio, vertical: bool, border_box: bool, ip: f64, bp: f64) -> Self {
        let (inline, block) = ratio.logical(vertical);
        Self {
            inline,
            block,
            border_box,
            ip,
            bp,
        }
    }

    /// 样式里非 auto 的 `aspect-ratio`（`StyleAspectRatio` 的 kRatio / kAutoAndRatio）。
    fn of(ax: Axes<'_>) -> Option<Self> {
        let ratio = layout_ratio(ax.s.image.aspect.ratio?)?;
        Some(Self::new(
            ratio,
            ax.vertical,
            box_sizing_for_aspect_ratio(ax.s),
            ax.ip(),
            ax.bp(),
        ))
    }

    /// Blink `InlineSizeFromAspectRatio`：由边框盒块尺寸求边框盒行内尺寸。
    fn inline_from_block(&self, block: f64) -> f64 {
        let (bp_inline, bp_block) = (to_raw(self.ip), to_raw(self.bp));
        let block = to_raw(block);
        let raw = if self.border_box {
            bp_inline.max(mul_div(block, self.inline, self.block))
        } else {
            clamp_raw(mul_div(block - bp_block, self.inline, self.block) + bp_inline)
        };
        from_raw(raw)
    }

    /// Blink `BlockSizeFromAspectRatio`：由边框盒行内尺寸求边框盒块尺寸。
    fn block_from_inline(&self, inline: f64) -> f64 {
        let (bp_inline, bp_block) = (to_raw(self.ip), to_raw(self.bp));
        let inline = to_raw(inline);
        let raw = if self.border_box {
            bp_block.max(mul_div(inline, self.block, self.inline))
        } else {
            clamp_raw(mul_div(inline - bp_inline, self.block, self.inline) + bp_block)
        };
        from_raw(raw)
    }

    /// Blink `ComputeTransferredMinMaxInlineSizes`：块轴 min/max 经比例转为行内轴 min/max，
    /// 块轴 min 为 0 时不转移，max 为无穷时不转移；转移后 min 优先。
    fn transferred_inline(&self, block: MinMax) -> MinMax {
        let mut out = MinMax::UNBOUNDED;
        if block.min > 0. {
            out.min = self.inline_from_block(block.min);
        }
        if block.max.is_finite() {
            out.max = self.inline_from_block(block.max);
        }
        out.max = out.max.max(out.min);
        out
    }
}

/// `ComputedStyle::BoxSizingForAspectRatio`：只写 `<ratio>` 时随 `box-sizing`，`auto && <ratio>`
/// 与取自然比例时按 content-box。
fn box_sizing_for_aspect_ratio(style: &ComputedStyle) -> bool {
    style.image.aspect.ratio.is_some()
        && !style.image.aspect.auto
        && style.box_sizing == BoxSizing::BorderBox
}

/// `MinMaxSizes::ShrinkToFit`：`max(min-content, min(max-content, 可用空间))`。
fn shrink_to_fit(min: f64, max: f64, available: f64) -> f64 {
    min.max(max.min(available))
}

/// 元素 `BlockNode::ComputeMinMaxSizes(kContent)` 的结果（边框盒）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ContentSizes {
    min: f64,
    max: f64,
    /// 块尺寸确定、min/max-content 直接取自比例（Blink `applied_aspect_ratio`）。
    applied: bool,
}

/// 非替换盒按比例求 auto 行内尺寸时的约束空间（Blink `ConstraintSpace` 的相关部分）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InlineSpace {
    /// 行内轴百分比 min/max 的基准；`None` 表示不确定。
    pub containing: Option<f64>,
    /// 扣除外边距前的可用行内空间。
    pub available: f64,
    /// 行内 / 块轴的自动尺寸行为。
    pub inline: AutoSize,
    pub block: AutoSize,
    /// 块轴 auto 且拉伸时的确定块尺寸（边框盒），例如单行弹性容器的拉伸高度、上下偏移都给定的
    /// 绝对定位盒的高度。
    pub stretched_block: Option<f64>,
    /// 绝对定位（`ComputeOofInlineDimensions` 的判定略有不同）。
    pub out_of_flow: bool,
}

impl InlineSpace {
    /// 浮动、行内块等 fit-content 盒。
    pub(super) fn fit_content(containing: f64) -> Self {
        Self {
            containing: Some(containing),
            available: containing,
            inline: AutoSize::FitContent,
            block: AutoSize::FitContent,
            stretched_block: None,
            out_of_flow: false,
        }
    }
}

/// `auto` 解析成的长度（`ResolveMainInlineLength` 的 auto_length）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoLength {
    Stretch,
    FitContent,
}

/// 替换元素长度经 box-sizing 换成边框盒：content-box 加上边框与内边距，border-box 不小于它。
fn border_box_length(v: f64, pb: f64, box_sizing: BoxSizing) -> f64 {
    match box_sizing {
        BoxSizing::ContentBox => v.max(0.) + pb,
        BoxSizing::BorderBox => v.max(pb),
    }
}

/// `ComputeReplacedSize` 的模式（Blink `ReplacedSizeMode`）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacedMode {
    Normal,
    IgnoreBlockLengths,
    IgnoreInlineLengths,
}

/// 替换元素一次尺寸计算的输入（逻辑轴、边框盒）。
struct ReplacedInput {
    aspect: Option<Aspect>,
    /// `ComputeNormalizedNaturalSize`：(行内, 块) 边框盒自然尺寸。
    natural: Option<(f64, f64)>,
    ip: f64,
    bp: f64,
    /// 父级给定的固定尺寸（`IsFixedInlineSize` / `IsFixedBlockSize`，边框盒）。
    fixed_inline: Option<f64>,
    fixed_block: Option<f64>,
    /// 可解析的首选尺寸（边框盒）；`None` 表示 auto 或百分比不可解析。
    inline_len: Option<f64>,
    inline_keyword: bool,
    block_len: Option<f64>,
    min_inline: Limit,
    max_inline: Limit,
    min_block: Limit,
    max_block: Limit,
    /// 行内 stretch-fit 的可用尺寸（已扣除外边距）。
    stretch_inline: f64,
}

/// 已解析的 min / max 长度。
#[derive(Clone, Copy, PartialEq)]
enum Limit {
    /// auto / none / 不可解析：min 取边框 + 内边距，max 取无穷。
    Unset,
    /// 边框盒长度。
    Px(f64),
    /// 固有尺寸关键字：取 min/max-content 函数的值。
    Keyword,
}

impl Limit {
    fn resolve_min(self, bp: f64, func: impl FnOnce() -> Option<f64>) -> f64 {
        match self {
            Self::Unset => bp,
            Self::Px(v) => v,
            Self::Keyword => func().unwrap_or(bp),
        }
    }

    fn resolve_max(self, func: impl FnOnce() -> Option<f64>) -> f64 {
        match self {
            Self::Unset => f64::INFINITY,
            Self::Px(v) => v,
            Self::Keyword => func().unwrap_or(f64::INFINITY),
        }
    }
}

impl LayoutContext<'_> {
    /// 本盒适用的比例参数：非替换、非表格部件、非行内盒且 `aspect-ratio` 非 auto；比例按盒自身的
    /// 书写模式转到逻辑轴。
    fn aspect_for(&self, id: NodeId, style: &ComputedStyle) -> Option<Aspect> {
        if style.table.role != TableRole::Other
            || matches!(
                style.display,
                Display::Inline | Display::None | Display::Contents
            )
            || crate::images::is_replaced(self.dom.tag_name(id))
        {
            return None;
        }
        Aspect::of(Axes::of(style))
    }

    /// 横排盒的比例参数：调用方按物理宽度求行内尺寸时使用。竖排盒在横排父级里的宽度是它的
    /// 块尺寸，由竖排排版自身处理（见 `aspect_vertical_*`）。
    fn horizontal_aspect(&self, id: NodeId, style: &ComputedStyle) -> Option<Aspect> {
        if style.writing_mode.is_vertical() {
            return None;
        }
        self.aspect_for(id, style)
    }

    /// 本盒的尺寸是否受 `aspect-ratio` 约束（非替换盒）。
    pub(super) fn aspect_applies(&self, id: NodeId, style: &ComputedStyle) -> bool {
        self.aspect_for(id, style).is_some()
    }

    /// 块轴百分比的基准：横排为包含块的确定高度，竖排为确定宽度。
    fn block_percent_base(&self, id: NodeId, ax: Axes<'_>) -> Option<f64> {
        if ax.vertical {
            self.containing_block_definite_width(id)
        } else {
            self.containing_block_definite_height(id)
        }
    }

    /// 父级给定的块尺寸（内容区）：横排为 `height_override`，竖排为 `width_override`。
    fn block_override(&self, id: NodeId, ax: Axes<'_>) -> Option<f64> {
        if ax.vertical {
            self.width_override.get(&id).copied()
        } else {
            self.height_override.get(&id).copied()
        }
    }

    /// 块轴 min/max 约束内容区块尺寸（无关键字）。
    fn clamp_block_content(&self, content: f64, ax: Axes<'_>, base: Option<f64>) -> f64 {
        let s = ax.s;
        let bp = ax.bp();
        let mut v = content;
        if let Some(max) =
            self.resolve_max_size_content(ax.max_block(), base, bp, s.box_sizing, None)
        {
            v = v.min(max);
        }
        if let Some(min) =
            self.resolve_min_size_content(ax.min_block(), base, bp, s.box_sizing, None)
        {
            v = v.max(min);
        }
        v.max(0.)
    }

    /// 元素内容区的行内 (min-content, max-content)：横排为固有宽度，竖排为固有高度。
    fn aspect_inline_intrinsic(&mut self, id: NodeId, ax: Axes<'_>) -> (f64, f64) {
        if ax.vertical {
            self.vertical_intrinsic_heights(id)
        } else {
            self.intrinsic_widths(id)
        }
    }

    /// 初始几何的确定块尺寸（边框盒）：父级指定的块尺寸，或可解析的块轴首选尺寸，再经块轴 min/max。
    /// 对应 Blink `CalculateInitialFragmentGeometry` 里不依赖内容的 `ComputeBlockSizeForFragment`。
    fn aspect_definite_block(&self, id: NodeId, ax: Axes<'_>, asp: &Aspect) -> Option<f64> {
        let base = self.block_percent_base(id, ax);
        let content = match self.block_override(id, ax) {
            Some(v) => v,
            None => {
                let raw = self.resolve_length_raw(ax.block_size(), base)?;
                Self::to_content_size(raw, asp.bp, ax.s.box_sizing)
            }
        };
        Some(self.clamp_block_content(content, ax, base) + asp.bp)
    }

    /// Blink `ComputeInitialMinMaxBlockSizes`（边框盒）：不可解析的 min 取边框 + 内边距，max 取无穷。
    fn aspect_initial_block_min_max(&self, id: NodeId, ax: Axes<'_>, asp: &Aspect) -> MinMax {
        let base = self.block_percent_base(id, ax);
        let s = ax.s;
        let min = self
            .resolve_min_size_content(ax.min_block(), base, asp.bp, s.box_sizing, None)
            .map_or(asp.bp, |v| v + asp.bp);
        let max = self
            .resolve_max_size_content(ax.max_block(), base, asp.bp, s.box_sizing, None)
            .map_or(f64::INFINITY, |v| v + asp.bp);
        MinMax {
            min,
            max: max.max(min),
        }
    }

    /// Blink `BlockNode::ComputeMinMaxSizes(kContent)`：块尺寸确定时 min/max-content 都是比例换算值；
    /// 否则取内容的 min/max-content，再被块轴 min/max 转移来的范围约束。
    fn aspect_content_sizes(
        &mut self,
        id: NodeId,
        ax: Axes<'_>,
        asp: &Aspect,
        block: Option<f64>,
    ) -> ContentSizes {
        if let Some(b) = block {
            let w = asp.inline_from_block(b);
            return ContentSizes {
                min: w,
                max: w,
                applied: true,
            };
        }
        let (mn, mx) = self.aspect_inline_intrinsic(id, ax);
        let t = asp.transferred_inline(self.aspect_initial_block_min_max(id, ax, asp));
        ContentSizes {
            min: t.clamp(mn + asp.ip),
            max: t.clamp(mx + asp.ip),
            applied: false,
        }
    }

    /// 自动最小尺寸 `min-intrinsic`（Blink `SizeType::kIntrinsic`）：不经比例的内容 min-content（边框盒）。
    fn aspect_min_intrinsic(&mut self, id: NodeId, ax: Axes<'_>, asp: &Aspect) -> f64 {
        self.aspect_inline_intrinsic(id, ax).0 + asp.ip
    }

    /// Blink `ComputeMinMaxInlineSizes`（`width: auto`）：`min-width`（auto 时取自动最小尺寸，并被
    /// max 夹住）、`max-width`，再并入块轴转移来的范围（`transfer`，显式拉伸时不转移）：转移的 min
    /// 先被本轴 max 夹住，转移的 max 只能收紧。
    #[allow(clippy::too_many_arguments)]
    fn aspect_inline_min_max(
        &self,
        id: NodeId,
        ax: Axes<'_>,
        asp: &Aspect,
        containing: Option<f64>,
        auto_min: Option<f64>,
        keyword_sizes: (f64, f64),
        transfer: bool,
    ) -> MinMax {
        let ip = asp.ip;
        let s = ax.s;
        let keywords = Some((
            (keyword_sizes.0 - ip).max(0.),
            (keyword_sizes.1 - ip).max(0.),
        ));
        let mut min = match (ax.min_inline(), auto_min) {
            (MinSize::Auto, Some(a)) => a,
            (other, _) => self
                .resolve_min_size_content(other, containing, ip, s.box_sizing, keywords)
                .map_or(ip, |v| v + ip),
        };
        let mut max = self
            .resolve_max_size_content(ax.max_inline(), containing, ip, s.box_sizing, keywords)
            .map_or(f64::INFINITY, |v| v + ip);
        if auto_min.is_some() && ax.min_inline() == MinSize::Auto {
            min = min.min(max);
        }
        if transfer {
            let t = asp.transferred_inline(self.aspect_initial_block_min_max(id, ax, asp));
            min = min.max(t.min.min(max));
            max = max.min(t.max);
        }
        MinMax {
            min,
            max: max.max(min),
        }
    }

    /// 行内轴 auto 的非替换比例盒的内容区行内尺寸（逻辑轴）。正常流对应 Blink
    /// `ComputeInlineSizeForFragmentInternal`，绝对定位对应 `ComputeOofInlineDimensions`：
    ///
    /// - 块尺寸能不依赖内容确定时（块轴首选尺寸可解析、父级给定，或块轴 auto 且显式拉伸 / 绝对定位
    ///   双侧偏移得到的 `stretched_block`），比例可以生效；
    /// - auto 的解析：显式拉伸 -> stretch；比例生效 -> fit-content（即比例换算值）并施加自动最小尺寸
    ///   （内容 min-content，行内轴可滚动时除外）；隐式拉伸 -> stretch；否则 fit-content 适应内容；
    /// - 再并入块轴 min/max 经比例转移的范围（显式拉伸时不转移）。
    ///
    /// 不适用（无比例、行内轴首选尺寸非 auto）时返回 `None`。
    fn aspect_auto_inline(
        &mut self,
        id: NodeId,
        ax: Axes<'_>,
        asp: &Aspect,
        space: InlineSpace,
    ) -> Option<f64> {
        let s = ax.s;
        if !matches!(ax.inline_size(), LengthOrAuto::Auto) || s.inline_keyword().is_some() {
            return None;
        }
        let ip = asp.ip;
        let block_auto =
            matches!(ax.block_size(), LengthOrAuto::Auto) && self.block_override(id, ax).is_none();
        let definite = self.aspect_definite_block(id, ax, asp);
        let block = if space.out_of_flow {
            // `ResolveMainBlockLength` 以 fit-content / stretch 解析 auto。
            definite.or(if block_auto && space.block != AutoSize::FitContent {
                space.stretched_block
            } else {
                None
            })
        } else if block_auto
            && (space.block == AutoSize::FitContent
                || (space.block == AutoSize::StretchImplicit
                    && space.inline != AutoSize::FitContent))
        {
            // 块轴 auto 且 fit-content；或块轴隐式拉伸而行内轴自身也拉伸：即使隐式拉伸能得到
            // 尺寸也优先用行内轴。行内轴 fit-content 时，隐式拉伸得到的确定块尺寸让比例生效
            // （CfT 158：网格项目 `justify-self: start` 且行轨道确定时，块尺寸拉伸到区域、行内尺寸
            // 由比例换算）。
            None
        } else {
            definite.or(if block_auto {
                space.stretched_block
            } else {
                None
            })
        };
        let may_apply = block.is_some();
        let (auto_length, auto_min_allowed) = if space.out_of_flow {
            let visible = ax.overflow_inline() == Overflow::Visible;
            match space.inline {
                AutoSize::FitContent => (AutoLength::FitContent, may_apply && visible),
                AutoSize::StretchExplicit => (AutoLength::Stretch, false),
                AutoSize::StretchImplicit => {
                    let explicit_block = !block_auto || space.block == AutoSize::StretchExplicit;
                    if explicit_block && may_apply {
                        (AutoLength::FitContent, visible)
                    } else {
                        (AutoLength::Stretch, false)
                    }
                }
            }
        } else {
            let length = if space.inline == AutoSize::StretchExplicit {
                AutoLength::Stretch
            } else if may_apply || space.inline == AutoSize::FitContent {
                AutoLength::FitContent
            } else {
                AutoLength::Stretch
            };
            let allowed =
                may_apply && length == AutoLength::FitContent && !ax.overflow_inline().scrollable();
            (length, allowed)
        };
        let (start, end) = if ax.vertical { (0, 2) } else { (3, 1) };
        let margins = [start, end]
            .iter()
            .map(|&i| if s.margin_auto[i] { 0. } else { s.margin[i] })
            .sum::<f64>();
        let available = (space.available - margins).max(0.);
        let needs_content = auto_length == AutoLength::FitContent || ax.inline_keyword();
        let sizes = if needs_content {
            Some(self.aspect_content_sizes(id, ax, asp, block))
        } else {
            None
        };
        let extent = match sizes {
            Some(c) if auto_length == AutoLength::FitContent => {
                shrink_to_fit(c.min, c.max, available)
            }
            _ => available.max(ip),
        };
        let auto_min = if auto_min_allowed {
            Some(self.aspect_min_intrinsic(id, ax, asp))
        } else {
            None
        };
        let keyword_sizes = sizes.map_or((ip, ip), |c| (c.min, c.max));
        let range = self.aspect_inline_min_max(
            id,
            ax,
            asp,
            space.containing,
            auto_min,
            keyword_sizes,
            space.inline != AutoSize::StretchExplicit,
        );
        Some((range.clamp(extent) - ip).max(0.))
    }

    /// `width: auto` 的横排非替换比例盒的内容区宽度；调用方按 `space` 给出自身布局的自动尺寸行为。
    /// 不适用（无比例、竖排、替换元素、`width` 非 auto）时返回 `None`。
    pub(super) fn aspect_auto_width(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        space: InlineSpace,
    ) -> Option<f64> {
        let asp = self.horizontal_aspect(id, style)?;
        self.aspect_auto_inline(id, Axes::of(style), &asp, space)
    }

    /// 行内轴 auto 的非替换比例盒的内容区行内尺寸，按盒自身书写模式取轴（竖排为物理高度）：
    /// 竖排的弹性 / 网格项目、绝对定位盒与正交流根用它，与横排的 [`Self::aspect_auto_width`]
    /// 是同一个 `aspect_auto_inline`。不适用时返回 `None`。
    pub(super) fn aspect_auto_inline_size(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        space: InlineSpace,
    ) -> Option<f64> {
        let asp = self.aspect_for(id, style)?;
        self.aspect_auto_inline(id, Axes::of(style), &asp, space)
    }

    /// 正常流块级盒（含弹性 / 网格容器自身）的 `width: auto` 按比例解析后写回本地样式副本，
    /// 后续的外边距、`margin: auto` 与 RTL 对齐照常按确定宽度处理。父级已指定宽度时不处理。
    /// 正常流块级盒的行内轴是隐式拉伸，块轴 fit-content。
    pub(super) fn aspect_resolve_block_width(
        &mut self,
        id: NodeId,
        style: &mut ComputedStyle,
        containing: f64,
    ) {
        if self.width_override.contains_key(&id) {
            return;
        }
        let space = InlineSpace {
            inline: AutoSize::StretchImplicit,
            ..InlineSpace::fit_content(containing)
        };
        if let Some(w) = self.aspect_auto_width(id, style, space) {
            let hp = Axes::of(style).hp();
            let specified = if style.box_sizing == BoxSizing::BorderBox {
                w + hp
            } else {
                w
            };
            style.width = LengthOrAuto::Px(specified);
        }
    }

    /// 块轴 auto 时由边框盒行内尺寸换算的内容区块尺寸（Blink `ComputeBlockSizeForFragmentInternal`，
    /// 逻辑轴）：auto 按 fit-content 取比例换算值；块轴 `min-*: auto` 且不可滚动时，自动最小尺寸为
    /// 内容块尺寸（`content_block`），内容溢出时盒子随之撑高。块轴 max 由调用方随后统一夹住
    /// （与 Blink「自动最小尺寸先被 max 夹住」等价）。
    fn aspect_auto_block(
        ax: Axes<'_>,
        asp: &Aspect,
        border_inline: f64,
        content_block: f64,
    ) -> f64 {
        let ratio_block = (asp.block_from_inline(border_inline) - asp.bp).max(0.);
        let auto_min = ax.min_block() == MinSize::Auto && !ax.overflow_block().scrollable();
        if auto_min {
            ratio_block.max(content_block)
        } else {
            ratio_block
        }
    }

    /// 横排盒 `height: auto` 时由边框盒宽度换算的内容区高度，见 [`Self::aspect_auto_block`]。
    /// 不适用时返回 `None`。
    pub(super) fn aspect_auto_block_size(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        border_width: f64,
        content_height: f64,
    ) -> Option<f64> {
        let asp = self.horizontal_aspect(id, style)?;
        Some(Self::aspect_auto_block(
            Axes::of(style),
            &asp,
            border_width,
            content_height,
        ))
    }

    /// 由确定的内容区宽度换算的内容区高度（不含内容撑高），供列方向弹性项目的弹性基准尺寸
    /// （Blink flex 的 `BlockSizeFunc(kContent)`）。
    pub(super) fn aspect_height_from_width(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        content_width: f64,
    ) -> Option<f64> {
        let asp = self.horizontal_aspect(id, style)?;
        Some((asp.block_from_inline(content_width + asp.ip) - asp.bp).max(0.))
    }

    /// 由确定的内容区行内尺寸换算的内容区块尺寸（盒自身书写模式的逻辑轴，不含内容撑高）：
    /// 竖排列方向弹性项目的弹性基准尺寸（主轴是块轴，物理宽度）。不适用时返回 `None`。
    pub(super) fn aspect_block_from_inline(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        content_inline: f64,
    ) -> Option<f64> {
        let asp = self.aspect_for(id, style)?;
        Some((asp.block_from_inline(content_inline + asp.ip) - asp.bp).max(0.))
    }

    /// 列方向弹性项目主轴（块轴）自动最小尺寸的内容尺寸建议（内容区）：Blink
    /// `ConstructAndAppendFlexItems` 中非替换比例盒取 `BlockSizeFunc(kContent)`（由交叉尺寸换算的
    /// 比例高度）与 `BlockSizeFunc(kIntrinsic)`（内容高度）的较大者；无比例时就是内容高度。
    pub(super) fn aspect_flex_column_content_suggestion(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        content_width: f64,
        content_height: f64,
    ) -> f64 {
        self.aspect_height_from_width(id, style, content_width)
            .map_or(content_height, |h| h.max(content_height))
    }

    /// 固有尺寸关键字用内容尺寸，块轴已定时先按比例换算。
    /// 首选尺寸才能取自动最小尺寸，显式的 min/max 不得反过来钳制自身。
    pub(super) fn aspect_keyword_sizes(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> Option<(f64, f64)> {
        let asp = self.aspect_for(id, style)?;
        let ax = Axes::of(style);
        let block = self.aspect_definite_block(id, ax, &asp);
        let c = self.aspect_content_sizes(id, ax, &asp, block);
        let floor = if c.applied
            && style.inline_keyword().is_some()
            && matches!(ax.min_inline(), MinSize::Auto)
            && !ax.overflow_inline().scrollable()
        {
            self.aspect_min_intrinsic(id, ax, &asp)
        } else {
            asp.ip
        };
        Some((c.min.max(floor) - asp.ip, c.max.max(floor) - asp.ip))
    }

    /// 子盒对父盒内在宽度的贡献（内容区，`width: auto`），见 [`Self::aspect_contribution_inline`]。
    /// 无比例或竖排盒时就是 `intrinsic_widths`。
    pub(super) fn aspect_contribution_widths(&mut self, id: NodeId) -> (f64, f64) {
        if self.style(id).writing_mode.is_vertical() {
            return self.intrinsic_widths(id);
        }
        self.aspect_contribution_inline(id)
            .unwrap_or_else(|| self.intrinsic_widths(id))
    }

    /// 比例盒对父盒行内轴内在尺寸的贡献（内容区，盒自身行内轴 auto；竖排为物理高度），Blink
    /// `ComputeMinAndMaxContentContributionInternal`：取 `kContent` 尺寸，块尺寸确定（比例生效）时
    /// 施加自动最小尺寸，再经行内轴 min/max 与转移范围约束。不适用时返回 `None`。
    pub(super) fn aspect_contribution_inline(&mut self, id: NodeId) -> Option<(f64, f64)> {
        let style = self.style(id).clone();
        let asp = self.aspect_for(id, &style)?;
        let ax = Axes::of(&style);
        let block = self.aspect_definite_block(id, ax, &asp);
        let c = self.aspect_content_sizes(id, ax, &asp, block);
        let auto_min = if c.applied && !ax.overflow_inline().scrollable() {
            Some(self.aspect_min_intrinsic(id, ax, &asp))
        } else {
            None
        };
        let range = self.aspect_inline_min_max(id, ax, &asp, None, auto_min, (c.min, c.max), true);
        // `sizes.Constrain(max)` 后 `sizes.Encompass(min)`。
        let min = c.min.min(range.max).max(range.min);
        let max = c.max.min(range.max).max(range.min);
        Some(((min - asp.ip).max(0.), (max - asp.ip).max(0.)))
    }

    /// 行方向、单行、交叉尺寸确定且 `stretch` 的弹性项目（块尺寸 auto）在测量时的块尺寸
    /// （边框盒）：Blink `BuildSpaceForLayout` 给它 `kStretchExplicit`，初始几何即拉伸后的块尺寸。
    /// 行方向的交叉轴是容器的块轴：横排为高度，竖排为宽度；项目与容器同向（平行）。
    fn flex_stretched_block(
        &self,
        container: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
    ) -> Option<f64> {
        let cs = self.style(container);
        let (cax, ax) = (Axes::of(cs), Axes::of(style));
        if cs.grid.active
            || cs.flex_wrap
            || cax.vertical != ax.vertical
            || !matches!(
                cs.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
            || !matches!(ax.block_size(), LengthOrAuto::Auto)
        {
            return None;
        }
        if !style.align_self.or_items(cs.align_items).flex_stretches() {
            return None;
        }
        let cbp = cax.bp();
        let container_b = match self.block_override(container, cax) {
            Some(v) => v,
            None => {
                let raw = self.resolve_length_raw(cax.block_size(), None)?;
                Self::to_content_size(raw, cbp, cs.box_sizing)
            }
        };
        let margins = if ax.vertical {
            style.margin[1] + style.margin[3]
        } else {
            style.margin[0] + style.margin[2]
        };
        if !ax.vertical {
            let container_h = self.clamp_content_height(container_b, cs, None, cbp);
            let border = (container_h - margins).max(asp.bp);
            return Some(
                self.clamp_content_height(border - asp.bp, style, Some(container_h), asp.bp)
                    + asp.bp,
            );
        }
        let container_w = self.clamp_block_content(container_b, cax, None);
        let border = (container_w - margins).max(asp.bp);
        Some(self.clamp_block_content(border - asp.bp, ax, Some(container_w)) + asp.bp)
    }

    /// 行方向弹性项目的 `(自动最小尺寸的内容尺寸建议, max-content)`（内容区，项目行内轴），Blink
    /// `FlexLayoutAlgorithm::ConstructAndAppendFlexItems`：`MinMaxSizesFunc(kContent)` 在块尺寸
    /// （显式块尺寸或单行拉伸）确定时就是比例换算值；非替换的比例盒的内容尺寸建议还要不小于
    /// `kIntrinsic` 的 min-content。弹性基准尺寸（`flex-basis: auto` 且主尺寸 auto）取 max-content。
    /// 行方向的主轴是容器的行内轴，只处理与容器同向的项目（横排容器里的横排项目、竖排容器里的
    /// 竖排项目）。
    pub(super) fn aspect_flex_item_intrinsic(
        &mut self,
        container: NodeId,
        id: NodeId,
    ) -> Option<(f64, f64)> {
        let style = self.style(id).clone();
        let ax = Axes::of(&style);
        if ax.vertical != self.style(container).writing_mode.is_vertical() {
            return None;
        }
        let asp = self.aspect_for(id, &style)?;
        let block = self
            .aspect_definite_block(id, ax, &asp)
            .or_else(|| self.flex_stretched_block(container, &style, &asp));
        let c = self.aspect_content_sizes(id, ax, &asp, block);
        let suggestion = c.min.max(self.aspect_min_intrinsic(id, ax, &asp));
        Some(((suggestion - asp.ip).max(0.), (c.max - asp.ip).max(0.)))
    }

    /// 横排行方向弹性容器里正交（竖排）比例项目的弹性基准内容尺寸（物理宽度，即项目的块轴）：
    /// 单行、容器交叉尺寸确定、`stretch` 且项目行内尺寸（物理高度）auto 时，项目以拉伸后的交叉
    /// 尺寸为确定行内尺寸（Blink 对拉伸项目给 `kStretchExplicit`），块尺寸由比例换算。
    /// 不适用时返回 `None`，由调用方按正交盒试排求块尺寸。
    pub(super) fn aspect_orthogonal_flex_main(&self, container: NodeId, id: NodeId) -> Option<f64> {
        let style = self.style(id);
        let cs = self.style(container);
        let (ax, cax) = (Axes::of(style), Axes::of(cs));
        if !ax.vertical
            || cax.vertical
            || cs.grid.active
            || cs.flex_wrap
            || !matches!(
                cs.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
            || !matches!(ax.inline_size(), LengthOrAuto::Auto)
            || !style.align_self.or_items(cs.align_items).flex_stretches()
        {
            return None;
        }
        let asp = self.aspect_for(id, style)?;
        let cbp = cax.bp();
        let container_h = match self.block_override(container, cax) {
            Some(v) => v,
            None => {
                let raw = self.resolve_length_raw(cax.block_size(), None)?;
                Self::to_content_size(raw, cbp, cs.box_sizing)
            }
        };
        let container_h = self.clamp_content_height(container_h, cs, None, cbp);
        let border = (container_h - style.margin[0] - style.margin[2]).max(asp.ip);
        let inline =
            self.clamp_content_height(border - asp.ip, style, Some(container_h), asp.ip) + asp.ip;
        Some((asp.block_from_inline(inline) - asp.bp).max(0.))
    }

    /// 竖排块级盒 `height: auto`（行内轴）按比例解析的内容区高度：块轴（宽度）确定时比例优先，
    /// 否则隐式拉伸到可用高度；两种情况都并入块轴 min/max 经比例转移的范围（同横排的
    /// [`Self::aspect_resolve_block_width`]）。`containing` 是行内轴百分比的基准，
    /// `available` 是扣除外边距前的可用高度。
    pub(super) fn aspect_vertical_auto_height(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        containing: Option<f64>,
        available: f64,
    ) -> Option<f64> {
        if !style.writing_mode.is_vertical() {
            return None;
        }
        let asp = self.aspect_for(id, style)?;
        let ax = Axes::of(style);
        let space = InlineSpace {
            containing,
            available,
            inline: AutoSize::StretchImplicit,
            block: AutoSize::FitContent,
            stretched_block: None,
            out_of_flow: false,
        };
        self.aspect_auto_inline(id, ax, &asp, space)
    }

    /// 竖排块级盒 `width: auto`（块轴）由边框盒高度（行内尺寸）换算的内容区宽度，并按块轴自动最小
    /// 尺寸不小于内容宽度 `content_width`，见 [`Self::aspect_auto_block`]。不适用时返回 `None`。
    pub(super) fn aspect_vertical_auto_width(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        border_height: f64,
        content_width: f64,
    ) -> Option<f64> {
        if !style.writing_mode.is_vertical() {
            return None;
        }
        let asp = self.aspect_for(id, style)?;
        Some(Self::aspect_auto_block(
            Axes::of(style),
            &asp,
            border_height,
            content_width,
        ))
    }

    /// 替换元素的内容区 (宽, 高)：Blink `ComputeReplacedSize`（`ReplacedSizeMode::kNormal`）。
    ///
    /// 比例取 `GetReplacedAspectRatio`：只写 `<ratio>` 时用它，否则用自然比例，`auto && <ratio>`
    /// 在没有自然比例时用给定比例；比例换算的 box-sizing 见 [`box_sizing_for_aspect_ratio`]。
    /// 父级给定的宽 / 高（`width_override` / `height_override`）是固定尺寸，不再经 min/max。
    ///
    /// 按元素自身书写模式的逻辑轴求解（Blink 的约束空间取子盒书写模式）：自然尺寸与比例经
    /// `ToLogicalSize` 转到 (行内, 块)，竖排时行内轴是物理高度。先定块轴、再由比例与转移的
    /// min/max 定行内轴，只有比例、没有任何尺寸时拉伸到可用行内尺寸。`containing` 是行内轴的
    /// 可用尺寸与百分比基准（横排为包含块宽度，竖排为包含块高度）。
    pub(super) fn replaced_content_size(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        containing: f64,
    ) -> (f64, f64) {
        let ax = Axes::of(style);
        let (ip, bp) = (ax.ip(), ax.bp());
        let natural = if self.dom.tag_name(id) == Some("svg") {
            crate::images::Intrinsic::svg_root(self.dom, id, style.font_size)
        } else {
            crate::images::Intrinsic::of_selected(self.dom, id, self.image_sources.get(&id))
        };
        // `GetReplacedAspectRatio`。
        let style_ratio = style.image.aspect.ratio.and_then(layout_ratio);
        let ratio = match style_ratio {
            Some(r) if !style.image.aspect.auto => Some(r),
            _ => natural_ratio(&natural).or(style_ratio),
        };
        let border_box = box_sizing_for_aspect_ratio(style);
        let aspect = ratio.map(|r| Aspect::new(r, ax.vertical, border_box, ip, bp));
        // `ComputeNormalizedNaturalSize`：缺失的自然尺寸在没有比例时取默认 300×150（物理）。
        let [mut nw, mut nh] = natural.size();
        if aspect.is_none() {
            nw = nw.or(Some(300.));
            nh = nh.or(Some(150.));
        }
        let (ni, nb) = if ax.vertical { (nh, nw) } else { (nw, nh) };
        let mut n_inline = ni.map(|v| v + ip);
        let mut n_block = nb.map(|v| v + bp);
        if let (None, Some(b), Some(a)) = (n_inline, n_block, aspect) {
            n_inline = Some(a.inline_from_block(b));
        }
        // 有比例时自然块尺寸总是按比例从自然行内尺寸换算。
        if let (Some(i), Some(a)) = (n_inline, aspect) {
            n_block = Some(a.block_from_inline(i));
        }
        let natural_size = n_inline.zip(n_block);

        // 块轴百分比基准：横排为包含块的确定高度（quirks 下 min / max-height 按可用块尺寸解析，
        // 见 quirky_sizing.rs），竖排为包含块的确定宽度。
        let (block_base, min_max_block_base) = if ax.vertical {
            let w = self.containing_block_definite_width(id);
            (w, w)
        } else {
            let h = self.containing_block_definite_height(id);
            (h, self.replaced_min_max_percentage_base(id, h))
        };
        let limit_min = |m: MinSize, base: Option<f64>, pb: f64| match m {
            MinSize::Auto => Limit::Unset,
            MinSize::MinContent | MinSize::MaxContent | MinSize::FitContent => Limit::Keyword,
            other => self
                .resolve_min_size_content(other, base.or(Some(0.)), pb, style.box_sizing, None)
                .map_or(Limit::Unset, |v| Limit::Px(v + pb)),
        };
        let limit_max = |m: MaxSize, base: Option<f64>, pb: f64| match m {
            MaxSize::None => Limit::Unset,
            MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent => Limit::Keyword,
            other => self
                .resolve_max_size_content(other, base, pb, style.box_sizing, None)
                .map_or(Limit::Unset, |v| Limit::Px(v + pb)),
        };
        let (fixed_inline, fixed_block) = if ax.vertical {
            (self.height_override.get(&id), self.width_override.get(&id))
        } else {
            (self.width_override.get(&id), self.height_override.get(&id))
        };
        let inline_margins = if ax.vertical {
            style.margin[0] + style.margin[2]
        } else {
            style.margin[1] + style.margin[3]
        };
        let input = ReplacedInput {
            aspect,
            natural: natural_size,
            ip,
            bp,
            fixed_inline: fixed_inline.map(|v| v + ip),
            fixed_block: fixed_block.map(|v| v + bp),
            inline_len: self
                .resolve_length_raw(ax.inline_size(), Some(containing))
                .map(|v| border_box_length(v, ip, style.box_sizing)),
            inline_keyword: style.inline_keyword().is_some(),
            block_len: self
                .resolve_length_raw(ax.block_size(), block_base)
                .map(|v| border_box_length(v, bp, style.box_sizing)),
            min_inline: limit_min(ax.min_inline(), Some(containing), ip),
            max_inline: limit_max(ax.max_inline(), Some(containing), ip),
            min_block: limit_min(ax.min_block(), min_max_block_base, bp),
            max_block: limit_max(ax.max_block(), min_max_block_base, bp),
            stretch_inline: (containing - inline_margins).max(ip),
        };
        let (i, b) = Self::replaced_size(&input, ReplacedMode::Normal);
        let (w, h) = if ax.vertical { (b, i) } else { (i, b) };
        ((w - ax.hp()).max(0.), (h - ax.vp()).max(0.))
    }

    /// Blink `ComputeReplacedSizeInternal`（边框盒，逻辑轴）。
    fn replaced_size(inp: &ReplacedInput, mode: ReplacedMode) -> (f64, f64) {
        let natural = inp.natural;
        let aspect = inp.aspect;
        let block_func = || -> Option<f64> {
            if aspect.is_none() {
                return natural.map(|n| n.1);
            }
            if mode == ReplacedMode::Normal {
                return Some(Self::replaced_size(inp, ReplacedMode::IgnoreBlockLengths).1);
            }
            natural.map(|n| n.1)
        };

        let mut block_mm = MinMax::UNBOUNDED;
        let mut replaced_block = None;
        if mode != ReplacedMode::IgnoreBlockLengths {
            let min = inp.min_block.resolve_min(inp.bp, block_func);
            let max = inp.max_block.resolve_max(block_func);
            block_mm = MinMax {
                min,
                max: max.max(min),
            };
            replaced_block = match inp.fixed_block {
                Some(b) => Some(b),
                // auto 按 fit-content：取 `BlockSizeFunc`；百分比不可解析时同样。
                None => inp.block_len.or_else(block_func).map(|b| block_mm.clamp(b)),
            };
        }

        let transferred = aspect.map_or(MinMax::UNBOUNDED, |a| a.transferred_inline(block_mm));

        let inline_func = || -> Option<f64> {
            let Some(a) = aspect else {
                return natural.map(|n| n.0);
            };
            if let Some(b) = replaced_block {
                return Some(a.inline_from_block(b));
            }
            natural.map(|n| {
                if mode == ReplacedMode::Normal {
                    Self::replaced_size(inp, ReplacedMode::IgnoreInlineLengths).0
                } else {
                    n.0
                }
            })
        };

        let mut inline_mm = transferred;
        let mut replaced_inline = None;
        if mode != ReplacedMode::IgnoreInlineLengths {
            let min = inp.min_inline.resolve_min(inp.ip, inline_func);
            let max = inp.max_inline.resolve_max(inline_func);
            inline_mm = MinMax {
                min,
                max: max.max(min),
            };
            replaced_inline = match inp.fixed_inline {
                Some(i) => Some(i),
                None => {
                    let main = if inp.inline_keyword {
                        inline_func()
                    } else {
                        // auto 按 fit-content：min = max = `MinMaxSizesFunc` 的值。
                        inp.inline_len.or_else(inline_func)
                    };
                    main.map(|i| inline_mm.clamp(i))
                }
            };
            if replaced_inline.is_none() {
                inline_mm.min = inline_mm.min.max(transferred.min.min(inline_mm.max));
                inline_mm.max = inline_mm.max.min(transferred.max);
            }
        }

        if let (Some(i), Some(b)) = (replaced_inline, replaced_block) {
            return (i, b);
        }
        // 只有比例、没有任何尺寸：拉伸到可用行内尺寸。
        if natural.is_none() && replaced_inline.is_none() && replaced_block.is_none() {
            replaced_inline = Some(inline_mm.clamp(inp.stretch_inline));
        }
        if let Some(i) = replaced_inline {
            let b = match aspect {
                Some(a) => a.block_from_inline(i),
                None => natural.map_or(inp.bp, |n| n.1),
            };
            return (i, block_mm.clamp(b));
        }
        if let Some(b) = replaced_block {
            let i = match aspect {
                Some(a) => a.inline_from_block(b),
                None => natural.map_or(inp.ip, |n| n.0),
            };
            return (inline_mm.clamp(i), b);
        }
        let (ni, nb) = natural.unwrap_or((inp.ip, inp.bp));
        (inline_mm.clamp(ni), block_mm.clamp(nb))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aspect(ratio: [f32; 2], border_box: bool, hp: f64, vp: f64) -> Aspect {
        Aspect::new(layout_ratio(ratio).unwrap(), false, border_box, hp, vp)
    }

    #[test]
    fn layout_ratio_matches_blink_representation() {
        // 分子分母都能无损表示时原样保留：SizeF(16, 9) -> {1024, 576}。
        assert_eq!(
            layout_ratio([16., 9.]).unwrap(),
            Ratio {
                width: 1024,
                height: 576
            }
        );
        assert_eq!(
            layout_ratio([1.5, 1.]).unwrap(),
            Ratio {
                width: 96,
                height: 64
            }
        );
        // 分量相等且不能无损表示：{1, 1}。
        assert_eq!(
            layout_ratio([0.1, 0.1]).unwrap(),
            Ratio {
                width: 1,
                height: 1
            }
        );
        // 1.1 / 3.3 不能无损表示：对 float 比值连分数逼近到 1:3。
        assert_eq!(
            layout_ratio([1.1, 3.3]).unwrap(),
            Ratio {
                width: 1,
                height: 3
            }
        );
        // 小于 1/64 的分量无法直接表示：0.001 / 1 逼近到 1:1000。
        assert_eq!(
            layout_ratio([0.001, 1.]).unwrap(),
            Ratio {
                width: 1,
                height: 1000
            }
        );
        // 逼近得到 0 分子时退回截断值 {0, 64}，为空，等同 auto。
        assert!(layout_ratio([1e-9, 1.]).is_none());
        assert!(layout_ratio([0., 1.]).is_none());
        // 超出 LayoutUnit 范围：截断值饱和为 {i32::MAX, 64}，仍是有效比例。
        assert_eq!(
            layout_ratio([f32::MAX, 1.]).unwrap(),
            Ratio {
                width: RAW_MAX,
                height: 64
            }
        );
    }

    #[test]
    fn mul_div_truncates_toward_zero() {
        // 10px 宽、ratio 3：640 * 64 / 192 = 213.33 -> 213 -> 3.328125px。
        let a = aspect([3., 1.], false, 0., 0.);
        assert_eq!(a.block_from_inline(10.), 3.328125);
        // 16:9（{1024, 576}）：50px -> 3200 * 576 / 1024 = 1800 -> 28.125px。
        let a = aspect([16., 9.], false, 0., 0.);
        assert_eq!(a.block_from_inline(50.), 28.125);
        // 反推：30px 高 -> 1920 * 1024 / 576 = 3413.33 -> 3413 -> 53.328125px。
        assert_eq!(a.inline_from_block(30.), 53.328125);
    }

    #[test]
    fn logical_ratio_swaps_in_vertical_writing_modes() {
        // 竖排：行内轴是物理高度，2:1（宽:高）的行内:块为 1:2。
        let a = Aspect::new(layout_ratio([2., 1.]).unwrap(), true, false, 0., 0.);
        assert_eq!(a.block_from_inline(30.), 60.);
        assert_eq!(a.inline_from_block(60.), 30.);
    }

    #[test]
    fn box_sizing_selects_the_sized_box() {
        // content-box：边框 + 内边距在比例之外（水平 10、垂直 6）。
        let a = aspect([2., 1.], false, 10., 6.);
        // 边框盒宽 50 -> 内容 40 -> 内容高 20 -> 边框盒高 26。
        assert_eq!(a.block_from_inline(50.), 26.);
        // 边框盒高 26 -> 内容 20 -> 内容宽 40 -> 边框盒宽 50。
        assert_eq!(a.inline_from_block(26.), 50.);
        // border-box：比例作用于边框盒，且不小于边框 + 内边距。
        let b = aspect([2., 1.], true, 10., 6.);
        assert_eq!(b.block_from_inline(50.), 25.);
        assert_eq!(b.block_from_inline(10.), 6.);
        assert_eq!(b.inline_from_block(4.), 10.);
    }

    #[test]
    fn transferred_min_max_follow_blink() {
        let a = aspect([2., 1.], false, 0., 0.);
        // min-height 20、max-height 30 -> min-width 40、max-width 60。
        let t = a.transferred_inline(MinMax { min: 20., max: 30. });
        assert_eq!(t, MinMax { min: 40., max: 60. });
        // 块轴 min 为 0、max 无穷时不转移。
        let t = a.transferred_inline(MinMax::UNBOUNDED);
        assert_eq!(t, MinMax::UNBOUNDED);
        // border-box 下块轴最小值即边框 + 内边距（8）时，转移的 min 为 max(hp, 8 * 2) = 16。
        let b = aspect([2., 1.], true, 4., 8.);
        let t = b.transferred_inline(MinMax {
            min: 8.,
            max: f64::INFINITY,
        });
        assert_eq!(t.min, 16.);
        // 转移后 min 优先于 max。
        let t = a.transferred_inline(MinMax { min: 30., max: 20. });
        assert_eq!(t, MinMax { min: 60., max: 60. });
    }

    #[test]
    fn clamp_and_shrink_to_fit() {
        let range = MinMax { min: 40., max: 30. };
        // min 优先。
        assert_eq!(range.clamp(10.), 40.);
        let range = MinMax { min: 10., max: 30. };
        assert_eq!(range.clamp(50.), 30.);
        assert_eq!(range.clamp(20.), 20.);
        // 比例生效时 min-content = max-content = 比例值，fit-content 即比例值（可超出可用空间）。
        assert_eq!(shrink_to_fit(120., 120., 80.), 120.);
        assert_eq!(shrink_to_fit(20., 100., 80.), 80.);
        assert_eq!(shrink_to_fit(20., 60., 80.), 60.);
    }

    #[test]
    fn inline_size_from_height_with_transferred_limits() {
        // height 30、ratio 2、max-height 无、max-width 50：fit-content 得 60，再被 max-width 夹到 50。
        let a = aspect([2., 1.], false, 0., 0.);
        let w = a.inline_from_block(30.);
        assert_eq!(w, 60.);
        let range = MinMax { min: 0., max: 50. };
        assert_eq!(range.clamp(shrink_to_fit(w, w, 300.)), 50.);
        // 自动最小尺寸：内容 min-content 70 > 比例值 60 时取 70（被 max 夹住前）。
        let range = MinMax {
            min: 70.,
            max: f64::INFINITY,
        };
        assert_eq!(range.clamp(w), 70.);
    }

    fn replaced(aspect: Option<Aspect>, natural: Option<(f64, f64)>) -> ReplacedInput {
        ReplacedInput {
            aspect,
            natural,
            ip: 0.,
            bp: 0.,
            fixed_inline: None,
            fixed_block: None,
            inline_len: None,
            inline_keyword: false,
            block_len: None,
            min_inline: Limit::Unset,
            max_inline: Limit::Unset,
            min_block: Limit::Unset,
            max_block: Limit::Unset,
            stretch_inline: 300.,
        }
    }

    #[test]
    fn replaced_size_transfers_block_limits_through_the_ratio() {
        // 自然 20×30：height 320 被 max-height 64 夹住后，宽度由比例换算（4096 * 1280 / 1920 截断）。
        let r = layout_ratio([20., 30.]).unwrap();
        let mut inp = replaced(Some(Aspect::new(r, false, false, 0., 0.)), Some((20., 30.)));
        inp.block_len = Some(320.);
        inp.max_block = Limit::Px(64.);
        assert_eq!(
            LayoutContext::replaced_size(&inp, ReplacedMode::Normal),
            (42.65625, 64.)
        );
        // 只给宽度：高度按比例换算。
        let mut inp = replaced(Some(Aspect::new(r, false, false, 0., 0.)), Some((20., 30.)));
        inp.inline_len = Some(40.);
        assert_eq!(
            LayoutContext::replaced_size(&inp, ReplacedMode::Normal),
            (40., 60.)
        );
    }

    #[test]
    fn replaced_size_without_ratio_keeps_natural_block() {
        // 没有自然比例（如无帧的 video）：宽度给定时高度仍取默认自然高度 150。
        let mut inp = replaced(None, Some((300., 150.)));
        inp.inline_len = Some(120.);
        assert_eq!(
            LayoutContext::replaced_size(&inp, ReplacedMode::Normal),
            (120., 150.)
        );
        // 只有比例、没有任何尺寸：拉伸到可用宽度。
        let a = aspect([2., 1.], false, 0., 0.);
        let inp = replaced(Some(a), None);
        assert_eq!(
            LayoutContext::replaced_size(&inp, ReplacedMode::Normal),
            (300., 150.)
        );
    }
}
