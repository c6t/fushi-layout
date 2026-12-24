//! CSS 样式解析、自定义属性（`var(--*)`）、`@font-face` 提取、选择器级联与计算值。
//!
//! 覆盖冒烟语料与查词弹窗核心子集，严格遵守 CSS 级联优先级（CSS Cascade 5 §6）：
//! UA 普通 < 作者普通（`@layer` 分层规则 < 未分层规则；同层按特异度与出现顺序） < 行内普通
//! < 作者 `!important`（未分层 < 后声明层 < 先声明层） < 行内 `!important` < UA `!important`。
//!
//! 对照矩阵的基准字号 / 行高不在引擎里写死优先级：调用方按参考端提取器实际的注入方式
//! （[`MatrixInjection`]）把同一段 CSS 交给本模块，由层叠规则自然决定谁覆盖谁。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[path = "table_hints.rs"]
mod table_hints;
#[path = "table_style.rs"]
mod table_style;
pub(crate) use table_style::anonymous_box as anonymous_table_box;
pub use table_style::{BorderKind, CellAlign, Role as TableRole, TableStyle};
#[path = "button.rs"]
mod button;
#[path = "clip_path.rs"]
pub(crate) mod clip_path;
#[path = "columns.rs"]
mod columns;
#[path = "page_style.rs"]
mod page_style;
pub(crate) use columns::{BoxDecorationBreak, BreakBetween, ColumnStride, FragmentationKind};
#[path = "box_align.rs"]
pub(crate) mod box_align;
#[path = "counters.rs"]
mod counters;
#[path = "css_position.rs"]
pub(crate) mod css_position;
#[path = "effects.rs"]
mod effects;
#[path = "flex_style.rs"]
pub(crate) mod flex_style;
#[path = "forms.rs"]
pub(crate) mod forms;
#[path = "fx_style.rs"]
pub(crate) mod fx_style;
#[path = "gradient.rs"]
pub(crate) mod gradient;
pub use flex_style::AlignContent;
#[path = "font_size.rs"]
mod font_size;
#[path = "grid_style.rs"]
pub(crate) mod grid_style;
#[path = "host_images.rs"]
mod host_images;
#[path = "image_style.rs"]
pub(crate) mod image_style;
#[path = "list_ordinal.rs"]
mod list_ordinal;
#[path = "media.rs"]
pub(crate) mod media;
#[path = "overflow_style.rs"]
pub(crate) mod overflow_style;
#[path = "position_style.rs"]
mod position_style;
#[path = "quirks.rs"]
mod quirks;
#[path = "quirks_sheet.rs"]
mod quirks_sheet;
#[path = "quotes.rs"]
pub(crate) mod quotes;
#[path = "visibility.rs"]
mod visibility;
pub use visibility::{UserSelect, Visibility};
#[path = "selector_match.rs"]
mod selector_match;
#[path = "shadow.rs"]
pub(crate) mod shadow;
#[path = "shape_style.rs"]
pub(crate) mod shape_style;
#[path = "stacking_style.rs"]
pub(crate) mod stacking_style;
#[path = "style_keywords.rs"]
pub(crate) mod style_keywords;
#[path = "svg_color.rs"]
pub(crate) mod svg_color;
#[path = "svg_style.rs"]
pub(crate) mod svg_style;
#[path = "text_shadow.rs"]
pub(crate) mod text_shadow;
#[path = "transform_style.rs"]
pub(crate) mod transform_style;
pub use style_keywords::{BorderLineStyle, FontStyleKeyword};
#[path = "font_shorthand.rs"]
mod font_shorthand;
pub use effects::{inset_radii, Overflow};
pub use position_style::Position;

use crate::css_math::{eval_length_px, parse_cqw, LengthContext};
use crate::data_url::{
    is_data_url, is_remote_or_unsupported_scheme, parse_data_url, percent_decode_str,
};
use crate::dom::{DomTree, NodeId, NodeKind, StyleSource};
use crate::fonts::FontRegistry;
use crate::frame::{BorderEdge, BorderLine};
#[path = "font_units.rs"]
mod font_units;
use font_units::FontUnits;
#[path = "css_colors.rs"]
mod css_colors;
use css_colors::parse_color;
#[path = "animation/mod.rs"]
pub(crate) mod animation;
#[path = "color_parse.rs"]
mod color_parse;
#[path = "color_scheme.rs"]
mod color_scheme;
#[path = "color_space.rs"]
pub(crate) mod color_space;
#[path = "contrast_color.rs"]
mod contrast_color;
#[path = "decoration.rs"]
pub(crate) mod decoration;
#[path = "emphasis_style.rs"]
pub(crate) mod emphasis_style;
#[path = "first_letter.rs"]
pub(crate) mod first_letter;
#[path = "generated.rs"]
pub(crate) mod generated;
// 复现 Chrome / Skia 运算的 glibc 单精度函数，全仓共用 fl_blur 里的一份。
pub(crate) use fl_blur::glibc_mathf;
#[path = "hyphenate_style.rs"]
pub(crate) mod hyphenate_style;
pub use hyphenate_style::HyphenateLimitLast;
#[path = "paint_color.rs"]
pub mod paint_color;
#[path = "pseudo_style.rs"]
mod pseudo_style;
pub(crate) use pseudo_style::InitialLetter;
#[path = "supports.rs"]
mod supports;
#[path = "unsupported.rs"]
pub mod unsupported;
// 样式表结构与条件规则：嵌套、@media / @supports / @container / @layer / @import / @scope /
// @property 与 var() 计算期语义。
#[path = "cascade_fixup.rs"]
mod cascade_fixup;
#[path = "cascade_layers.rs"]
mod cascade_layers;
#[path = "container_query.rs"]
mod container_query;
pub use container_query::ContainerSizes;
#[path = "css_scope.rs"]
mod css_scope;
#[path = "custom_props.rs"]
mod custom_props;
#[path = "query_cond.rs"]
mod query_cond;
#[path = "sheet_items.rs"]
mod sheet_items;
#[path = "stylesheet.rs"]
mod stylesheet;
pub(crate) use container_query::measure as measure_containers;
use fl_selectors::tree::Tree;
use fl_selectors::Complex;
use generated::Pseudo;
pub use media::{MediaEnv, Pointer, Pointers};
use selector_match::{matches_selector, MatchEnv};
use sheet_items::{find_top_level_byte, strip_important};
pub use stylesheet::snapshot_at_rules;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    ListItem,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Contents,
    Ruby,
    RubyText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    None,
    DisclosureClosed,
    DisclosureOpen,
    Circle,
    Square,
    /// 文字型计数器标记：预定义或 `@counter-style` 样式名，或 `symbols()` 匿名样式的原文。
    /// 文字在级联结束后由 [`crate::counter_style::CounterStyleMap`] 生成（见 `marker_counter`）。
    Counter(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    Outside,
    Inside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WritingMode {
    #[default]
    HorizontalTb,
    VerticalRl,
    VerticalLr,
}

impl WritingMode {
    /// 是否为竖排书写模式（`vertical-rl` 或 `vertical-lr`）。
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::VerticalRl | Self::VerticalLr)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
    FullWidth,
    FullSizeKana,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    Anywhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RubyAlign {
    Start,
    Center,
    SpaceBetween,
    SpaceAround,
}

/// `ruby-overhang`（CSS Ruby 1 §4.3 与扩展 `spaces`）：
/// - `Auto`：按 JLREQ §3.3.7 向假名、空格及特定约物探出，严禁探入相邻汉字；
/// - `Spaces`：仅向相邻空格与可挤压 CJK 标点探出；
/// - `None`：完全禁止向任何相邻字符探出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RubyOverhang {
    Auto,
    Spaces,
    None,
}

/// `tab-size` 的计算值，对齐 Blink `TabSize`：`spaces` 为真时 `value` 是空格宽度的倍数，
/// 否则是 CSS 像素长度。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabSize {
    pub value: f64,
    pub spaces: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            value: 8.0,
            spaces: true,
        }
    }
}

impl TabSize {
    /// Blink `TabSize::GetPixelSize`。
    pub fn pixel_size(&self, space_width: f64, letter_spacing: f64, word_spacing: f64) -> f64 {
        if self.spaces {
            self.value * (space_width + letter_spacing + word_spacing)
        } else {
            self.value
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RubyPosition {
    Over,
    Under,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    KeepAll,
    BreakAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineBreak {
    Auto,
    Loose,
    Normal,
    Strict,
    Anywhere,
}

/// CSS Text 3 §3 `white-space`（断行层用：决定 `line-break: anywhere` 下哪些空白悬挂、
/// `nowrap` / `pre` 是否允许软换行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

/// CSS Text 4 `text-wrap-style`（继承属性）。出版模式默认全段求解，`stable` 保留贪心断行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextWrapStyle {
    Auto,
    Balance,
    Pretty,
    Stable,
}

/// CSS Text 3 `hyphens`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hyphens {
    None,
    Manual,
    Auto,
}

/// CSS Flexbox `flex-direction`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

/// CSS Flexbox `justify-content`。`normal` / `stretch` 解析为 `FlexStart`；
/// `Start / End / Left / Right` 按容器书写方向解析，不随 `*-reverse` 翻转。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Start,
    End,
    Left,
    Right,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// 项目自身对齐 `align-items / align-self / justify-items / justify-self` 的计算值
/// （CSS Box Alignment 3 §6），弹性与网格共用同一个枚举与同一份解析（`box_align`）。
///
/// - `Auto` 只用于 `*-self`，取容器的 `*-items`；
/// - `Normal`：弹性布局按 `stretch`（Blink `FlexLayoutAlgorithm::ResolvedAlignSelf`）；网格按各轴的自动
///   尺寸行为，非替换元素隐式拉伸、替换元素按 start（Blink `AxisEdgeFromItemPosition`，见
///   `aspect_ratio::AutoSize`）；
/// - `FlexStart / FlexEnd` 在弹性布局随 `wrap-reverse` 互换，在网格等同 `Start / End`；
/// - `Left / Right` 只出现在 `justify-*`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Auto,
    Normal,
    Baseline,
    LastBaseline,
    Start,
    End,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Left,
    Right,
}

impl AlignItems {
    /// `*-self: auto` 取容器的 `*-items`。
    pub(crate) fn or_items(self, items: AlignItems) -> AlignItems {
        if self == AlignItems::Auto {
            items
        } else {
            self
        }
    }

    /// 弹性项目在交叉轴上是否按 stretch 对齐（`normal` 在弹性布局里就是 stretch）。
    pub(crate) fn flex_stretches(self) -> bool {
        matches!(
            self,
            AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto
        )
    }
}

/// 矩阵基准字号 / 行高注入方式：必须与生成参考答案的提取器一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixInjection {
    /// main 的 `extract.mjs`（#22 / #28 合入后）：`adoptedStyleSheets` 注入
    /// `@layer __fl_matrix_base { :where(html) { ... } }`（作者来源、最早声明的层、特异度 0，不改 DOM）。
    Layer,
    /// #22 之前 main 版 `extract.mjs` 的写法：在 `<head>` 最前插入普通 `<style>`（作者来源、未分层、
    /// 出现顺序最早，DOM 里 `head` 多出一个子元素）。
    StyleElement,
    /// 不注入（根元素取 CSS 初始值）。
    None,
}

/// 经 `document.adoptedStyleSheets` 进入层叠的注入样式表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptedSheet {
    pub css: String,
    /// 参考端另在 `<head>` 首位用 `<style data-fl-matrix-layer-order>@layer <名字>;</style>` 声明的层
    /// （`docs/matrix-injection.md` §1）。引擎不改 DOM，改为在解析全部文档样式表之前先登记这个层，
    /// 使它成为序号 0、最早声明的层。
    pub predeclared_layer: Option<&'static str>,
}

impl MatrixInjection {
    /// `layer` 方式的矩阵基准层名（与 `conformance/reference/matrix_inject.mjs` 的 `MATRIX_LAYER` 一致）。
    pub const LAYER_NAME: &'static str = "__fl_matrix_base";

    /// 命令行取值：`layer` / `style-element` / `none`。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "layer" => Some(Self::Layer),
            "style-element" => Some(Self::StyleElement),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// 生成与提取器逐字一致的注入 CSS 文本（对齐 `conformance/reference/matrix_inject.mjs` 默认维度）。
    pub fn css(self, font_size_px: f64, line_height: &str) -> Option<String> {
        match self {
            Self::Layer => Some(crate::pipeline::Axes::default().css(font_size_px, line_height)),
            Self::StyleElement => Some(format!(
                "html{{font-size:{font_size_px}px;line-height:{line_height}}}"
            )),
            Self::None => None,
        }
    }

    /// 经 `adoptedStyleSheets` 注入的部分：只有 `layer` 方式有，并带上需要预先登记的层名。
    pub fn adopted_sheet(self, font_size_px: f64, line_height: &str) -> Option<AdoptedSheet> {
        match self {
            Self::Layer => self.css(font_size_px, line_height).map(|css| AdoptedSheet {
                css,
                predeclared_layer: Some(Self::LAYER_NAME),
            }),
            Self::StyleElement | Self::None => None,
        }
    }

    /// 以 `<head>` 首位 `<style>` 元素注入的部分：只有 `style-element` 方式有。
    pub fn head_style_element(self, font_size_px: f64, line_height: &str) -> Option<String> {
        match self {
            Self::StyleElement => self.css(font_size_px, line_height),
            Self::Layer | Self::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f64),
    LengthPx(f64),
}

/// CSS Sizing 3 固有尺寸关键字（`width` / `inline-size` 等）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntrinsicSize {
    MinContent,
    MaxContent,
    FitContent,
}

impl IntrinsicSize {
    fn parse(val: &str) -> Option<Self> {
        let lower = val.trim().to_ascii_lowercase();
        match lower.as_str() {
            "min-content" => Some(Self::MinContent),
            "max-content" => Some(Self::MaxContent),
            "fit-content" => Some(Self::FitContent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LengthOrAuto {
    Auto,
    Px(f64),
    Percent(f64),
    Cqw(f64),
    /// 含百分比的线性数学表达式 `base * percent / 100.0 + px`（如 `calc(50% + 0.25em + 1px)`）。
    Calc {
        percent: f64,
        px: f64,
    },
}

/// CSS Sizing 3 `min-width` / `min-height`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MinSize {
    Auto,
    Px(f64),
    Percent(f64),
    Cqw(f64),
    MinContent,
    MaxContent,
}

/// CSS Sizing 3 `max-width` / `max-height`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaxSize {
    None,
    Px(f64),
    Percent(f64),
    Cqw(f64),
    MinContent,
    MaxContent,
    /// CSS Sizing 3 §3.2 `fit-content`：`min(max-content, max(min-content, 可用空间))`。
    FitContent,
}

/// 装箱的 `<length-percentage>` 数学表达式负载，避免把 `String + LengthContext` 内联到每个
/// `LengthPercentage`（`ComputedStyle` 含 28+ 处该枚举，装箱可缩小约 2 KB）。
#[derive(Debug, Clone, PartialEq)]
pub struct LengthExpr {
    pub raw: String,
    pub ctx: LengthContext,
}

/// CSS `<length-percentage>`（支持确定长度、百分比与含百分比的数学表达式）。
#[derive(Debug, Clone, PartialEq)]
pub enum LengthPercentage {
    Px(f64),
    Percent(f64),
    Expr(Box<LengthExpr>),
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    /// 按参照尺寸求值为 CSS px（`percent_base` 为 `None` 时百分比按 0 处理）。
    pub fn resolve(&self, percent_base: Option<f64>) -> f64 {
        match self {
            Self::Px(v) => *v,
            Self::Percent(p) => percent_base.map_or(0.0, |b| b * p / 100.0),
            Self::Expr(expr) => {
                let eval_ctx = LengthContext {
                    percent_base: Some(percent_base.unwrap_or(0.0)),
                    ..expr.ctx
                };
                eval_length_px(&expr.raw, eval_ctx).unwrap_or(0.0)
            }
        }
    }
}

/// CSS Transforms 1 单个 2D 变换操作（保留列表顺序，以支持 `translate` 与 `scale` 组合）。
#[derive(Debug, Clone, PartialEq)]
pub enum TransformOp {
    Translate(LengthPercentage, LengthPercentage),
    Scale(f64, f64),
}

/// CSS Writing Modes 4 §9.1 `text-combine-upright`（纵中横）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCombineUpright {
    None,
    All,
    /// `digits <integer [2,4]>?`：竖排自动合并连续 1..=n 位 ASCII 数字（省略整数时默认 2）。
    Digits(u8),
}

/// EPUB 3.3 附录 E.1.3 的旧版 horizontal <number> 没有无前缀等价值。
pub(crate) fn epub_combine_limit(value: &str) -> Option<f64> {
    let mut parts = value.split_ascii_whitespace();
    if !parts.next()?.eq_ignore_ascii_case("horizontal") {
        return None;
    }
    let number = parts.next()?;
    if parts.next().is_some() || number.split(['e', 'E']).next()?.ends_with('.') {
        return None;
    }
    animation::easing::parse_number(number)
}

fn apply_combine(style: &mut ComputedStyle, parent: &ComputedStyle, key: &str, val: &str) {
    use TextCombineUpright as T;
    let legacy = key == "-epub-text-combine";
    let value = val.trim().to_ascii_lowercase();
    let (combine, limit) = match value.as_str() {
        "initial" | "none" => (T::None, None),
        "inherit" if legacy => (parent.text_combine_upright, parent.epub_combine_limit),
        "inherit" | "unset" => (parent.text_combine_upright, None),
        "horizontal" if legacy || key == "-webkit-text-combine" => (T::All, None),
        _ if legacy => {
            let Some(n) = epub_combine_limit(&value) else {
                return;
            };
            (T::None, Some(n))
        }
        _ if key == "-webkit-text-combine" => return,
        _ => {
            let Some(parsed) = parse_text_combine_upright(&value) else {
                return;
            };
            (parsed, None)
        }
    };
    style.text_combine_upright = combine;
    style.epub_combine_limit = limit;
}

/// 解析 CSS Writing Modes 4 §9.1 `text-combine-upright` 声明值（不含 CSS 全局关键字）。
///
/// 接受 `none`、`all`、`digits`（默认 `2`）及 `digits <integer [2,4]>`（允许可选前导 `+`）。
pub(crate) fn parse_text_combine_upright(val: &str) -> Option<TextCombineUpright> {
    let mut parts = val.trim().split_ascii_whitespace();
    let first = parts.next()?;
    if first.eq_ignore_ascii_case("none") {
        return parts.next().is_none().then_some(TextCombineUpright::None);
    }
    if first.eq_ignore_ascii_case("all") {
        return parts.next().is_none().then_some(TextCombineUpright::All);
    }
    if first.eq_ignore_ascii_case("digits") {
        let Some(num_tok) = parts.next() else {
            return Some(TextCombineUpright::Digits(2));
        };
        if parts.next().is_some() {
            return None;
        }
        let digits = num_tok.strip_prefix('+').unwrap_or(num_tok);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u8 = digits.parse().ok()?;
        return (2..=4)
            .contains(&n)
            .then_some(TextCombineUpright::Digits(n));
    }
    None
}

/// 解析 CSS Ruby 1 `ruby-position` 及 EPUB 3 / WebKit 旧别名取值（不含 CSS 全局关键字）。
///
/// 接受 `over` / `before` / `under` / `after` / `inter-character`，以及 `alternate` 与 `over` / `under` 的无重复组合。
pub(crate) fn parse_ruby_position(val: &str) -> Option<RubyPosition> {
    let lower = val.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
    match tokens.as_slice() {
        ["over"] | ["before"] | ["inter-character"] | ["alternate"] => Some(RubyPosition::Over),
        ["under"] | ["after"] => Some(RubyPosition::Under),
        ["alternate", "over"] | ["over", "alternate"] => Some(RubyPosition::Over),
        ["alternate", "under"] | ["under", "alternate"] => Some(RubyPosition::Under),
        _ => None,
    }
}

/// 解析 CSS Text 4 `text-spacing` 简写（`none | normal | auto | [ <spacing-trim> || <autospace> ]`）。
pub(crate) fn parse_text_spacing_shorthand(
    lower: &str,
) -> Option<(TextSpacingTrim, TextAutospace)> {
    match lower {
        "none" => return Some((TextSpacingTrim::SpaceAll, TextAutospace::NoAutospace)),
        "normal" | "auto" => return Some((TextSpacingTrim::Normal, TextAutospace::Normal)),
        _ => {}
    }
    let mut trim: Option<TextSpacingTrim> = None;
    let mut autospace: Option<TextAutospace> = None;
    for tok in lower.split_whitespace() {
        match tok {
            "space-all" if trim.is_none() => trim = Some(TextSpacingTrim::SpaceAll),
            "space-first" if trim.is_none() => trim = Some(TextSpacingTrim::SpaceFirst),
            "trim-start" if trim.is_none() => trim = Some(TextSpacingTrim::TrimStart),
            "no-autospace" if autospace.is_none() => autospace = Some(TextAutospace::NoAutospace),
            "normal" if autospace.is_none() && trim.is_some() => {
                autospace = Some(TextAutospace::Normal);
            }
            _ => return None,
        }
    }
    if trim.is_none() && autospace.is_none() {
        return None;
    }
    Some((
        trim.unwrap_or(TextSpacingTrim::Normal),
        autospace.unwrap_or(TextAutospace::Normal),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSpacingTrim {
    Normal,
    SpaceAll,
    /// Blink `kSpaceFirst`：段首不挤压，折行后的行首挤压开标点。
    SpaceFirst,
    TrimStart,
}

/// CSS Text 4 `text-autospace`。Blink（CfT 158）只接受 `no-autospace`（初始值）与 `normal`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAutospace {
    NoAutospace,
    Normal,
}

/// CSS Text 4 `text-justify`（含阿拉伯/波斯文书法延展 `kashida`）；`distribute` 在解析时映射为 `inter-character`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextJustify {
    Auto,
    None,
    InterWord,
    InterCharacter,
    Kashida,
}

/// CSS Text 4 §9.2 `hanging-punctuation`（继承属性，初始值 `NONE`）。
///
/// 语法：`none | [ first || [ force-end | allow-end ] || last ]`，其中 `force-end` 与 `allow-end` 互斥。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HangingPunctuation {
    pub first: bool,
    pub last: bool,
    pub allow_end: bool,
    pub force_end: bool,
}

impl HangingPunctuation {
    pub const NONE: Self = Self {
        first: false,
        last: false,
        allow_end: false,
        force_end: false,
    };

    #[inline]
    pub fn is_none(self) -> bool {
        !self.first && !self.last && !self.allow_end && !self.force_end
    }

    /// 解析 `hanging-punctuation` 声明值（不含 CSS 全局关键字）。
    ///
    /// 仅接受 `none`，或 `first`、`last` 与互斥的 `force-end` / `allow-end` 的无重复组合；
    /// 出现重复关键字、未知关键字、空串或同时出现 `force-end` 与 `allow-end` 均判无效返回 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
        if tokens.is_empty() {
            return None;
        }
        if tokens.len() == 1 && tokens[0] == "none" {
            return Some(Self::NONE);
        }
        let mut out = Self::NONE;
        for tok in tokens {
            match tok {
                "first" if !out.first => out.first = true,
                "last" if !out.last => out.last = true,
                "allow-end" if !out.allow_end && !out.force_end => out.allow_end = true,
                "force-end" if !out.allow_end && !out.force_end => out.force_end = true,
                _ => return None,
            }
        }
        Some(out)
    }
}

/// CSS Line Grid 1 `line-grid`（非继承属性，供东亚基本版面 `kihon-hanmen` 建立行网格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineGrid {
    #[default]
    MatchParent,
    Create,
    /// 东亚基本版面（JLREQ §2.2 / §4.2 `kihon-hanmen`）：建立行网格并将行长对齐至整数全角字宽。
    CreateKihonHanmen,
}

impl LineGrid {
    /// 解析 `line-grid` 的非全局关键字值。
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
        match tokens.as_slice() {
            ["match-parent"] => Some(Self::MatchParent),
            ["create"] => Some(Self::Create),
            ["kihon-hanmen"] | ["create", "kihon-hanmen"] | ["kihon-hanmen", "create"] => {
                Some(Self::CreateKihonHanmen)
            }
            _ => None,
        }
    }
}

/// CSS Fonts 5 `font-size-adjust` 的非 `none` 计算值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FontSizeAdjust {
    /// `ex-height <number>` 或 `<number>`。
    ExHeight(f64),
    /// `from-font` 或 `ex-height from-font`。
    ExFromFont,
    /// `ic-width <number>`。
    IcWidth(f64),
    /// `ic-width from-font`。
    IcFromFont,
}

impl FontSizeAdjust {
    /// 解析 `font-size-adjust` 的非全局关键字值；`Some(None)` 表示 `none`。
    pub(crate) fn parse(raw: &str) -> Option<Option<Self>> {
        let lower = raw.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
        let parse_num = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0);
        match tokens.as_slice() {
            ["none"] => Some(None),
            ["from-font"] | ["ex-height", "from-font"] => Some(Some(Self::ExFromFont)),
            ["ic-width", "from-font"] => Some(Some(Self::IcFromFont)),
            [num] | ["ex-height", num] => Some(Some(Self::ExHeight(parse_num(num)?))),
            ["ic-width", num] => Some(Some(Self::IcWidth(parse_num(num)?))),
            _ => None,
        }
    }
}

/// CLREQ 东亚标点宽度制度（`-fl-punctuation-style`，继承属性）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PunctuationStyle {
    /// 默认制度：连续约物挤压 + 折行行首开括弧挤压。
    #[default]
    Normal,
    /// CLREQ 开明制：保留连续约物挤压，句末全角句号/叹号/问号（`。！？`）收窄为半宽，
    /// 逗号/顿号/分号/冒号保持全角 `1em`。
    Kaiming,
    /// 严格全身制：除行末超宽应急挤压外，关闭句内连续标点挤压与折行行首开括弧挤压。
    Fullwidth,
}

/// CSS Line Grid 1 `line-snap`（继承属性，控制行盒向行网格吸附的方式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineSnap {
    #[default]
    None,
    Baseline,
    Contain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatSide {
    None,
    Left,
    Right,
    Both,
}

/// 单个元素的计算样式（ComputedStyle）。
#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    /// Blink `ComputedStyle::IsOriginalDisplayInlineType`：块化（绝对 / 固定定位）之前的
    /// 外部显示类型为行内级。脱流盒的静态位置据此取行内位置还是下一行起点。
    pub(crate) original_display_inline: bool,
    pub(crate) float: FloatSide,
    pub(crate) clear: FloatSide,
    pub(crate) flow_root: bool,
    pub position: Position,
    pub(crate) z_index: Option<i32>,
    /// 物理上、右、下、左，None 表示 auto。
    pub inset: [Option<LengthPercentage>; 4],
    pub table: TableStyle,
    /// `visibility`（继承），见 visibility.rs。
    pub visibility: Visibility,
    pub user_select: UserSelect,
    /// HTML 盒的 pointer-events，继承后仍允许后代显式恢复 auto。
    pub(crate) pointer_events: bool,
    pub box_sizing: BoxSizing,
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub(crate) marker_string: Option<String>,
    pub(crate) marker_ordinal: i32,
    marker_override: bool,
    /// `list-style-image` 的图片地址（继承属性）。
    pub(crate) list_style_image: Option<std::sync::Arc<str>>,
    /// 计数器标记文字 (prefix + 表示, suffix)，级联后按列表项序号生成；不继承。
    pub(crate) marker_counter: Option<(String, String)>,
    /// `quotes`（继承属性）。
    pub(crate) quotes: quotes::Quotes,
    pub white_space: WhiteSpace,
    pub text_wrap_style: TextWrapStyle,
    pub(crate) baseline_shift: f64,
    pub(crate) align_middle: bool,
    pub(crate) align_top: bool,
    pub(crate) align_bottom: bool,
    pub(crate) align_text_bottom: bool,
    /// `vertical-align: text-top`：盒顶对齐父元素主字体的上缘（Blink `kTextTop`）。
    pub(crate) align_text_top: bool,
    /// 四边含百分比的内边距（上、右、下、左）；布局时按包含块行内尺寸解析，不继承。
    pub(crate) padding_pct: [Option<LengthPercentage>; 4],
    /// 四边含百分比的外边距（上、右、下、左）；布局时按包含块行内尺寸解析，不继承。
    pub(crate) margin_pct: [Option<LengthPercentage>; 4],
    generated: Vec<(Pseudo, generated::Text, ComputedStyle)>,
    /// `::first-letter` 的 `initial-letter`（非继承，见 pseudo_style.rs）。
    pub(crate) initial_letter: Option<InitialLetter>,
    counters: counters::Counters,
    counter_content: Option<String>,
    pub direction: Direction,
    pub writing_mode: WritingMode,
    /// `writing-mode: sideways-rl / sideways-lr`：块流方向记在 `writing_mode`，此标志表示横排排版模式
    /// （字形全部侧转、alphabetic 基线；`sideways-lr` 的行内方向自下而上）。
    pub sideways: bool,
    /// CSS Writing Modes 4 `text-orientation`（继承）。
    pub text_orientation: crate::writing_modes::TextOrientation,
    /// CSS Writing Modes 4 `unicode-bidi`（不继承）。
    pub unicode_bidi: crate::writing_modes::UnicodeBidi,
    pub font_family: Vec<String>,
    /// `font-family` 恰为单个 `monospace` 通用族（决定关键字字号的中号，见 [`font_size`]）。
    pub(crate) font_monospace: bool,
    pub font_size: f64,
    /// 计算字号的来历：是否来自绝对尺寸关键字、是否与祖先字号无关。
    pub(crate) font_size_origin: font_size::SizeOrigin,
    pub font_weight: u16,
    /// 合成斜体在字形局部坐标系中的切变系数。单独继承，避免把合成开关当作样式。
    pub(crate) font_skew: f64,
    pub(crate) synthesize_style: bool,
    /// OpenType 特性相关的继承属性（font-variant-*、font-feature-settings 等）。
    pub(crate) font_variant: crate::font_features::FontVariantStyle,
    /// 字体匹配的请求与合成开关（CSS Fonts 4 §5.2），见 [`crate::fonts::font_match`]。
    pub(crate) font_match: crate::fonts::font_match::FontMatchStyle,
    // 保留独立的计算值，子元素继承后再算出实际用于整形的字号、字重和断行策略。
    pub(crate) font_size_adjust: Option<FontSizeAdjust>,
    /// 跨脚本回退字体自动视觉字号协调（`-fl-font-harmonize: none | auto`，继承）。
    pub font_harmonize: bool,
    weight_axis: Option<u16>,
    pub(crate) legacy_break_word: bool,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub text_align_last: Option<TextAlign>,
    pub text_transform: TextTransform,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub line_break: LineBreak,
    pub ruby_position: RubyPosition,
    /// 未指定时由注音内容与有效语种决定是否采用字间注音。
    pub(crate) ruby_inter_character: Option<bool>,
    pub ruby_align: RubyAlign,
    pub ruby_overhang: RubyOverhang,
    pub text_combine_upright: TextCombineUpright,
    /// 旧 EPUB 限定当前元素的字素总数，与可继承的 digits 数字分组不同。
    pub(crate) epub_combine_limit: Option<f64>,
    pub text_spacing_trim: TextSpacingTrim,
    pub text_autospace: TextAutospace,
    pub text_justify: TextJustify,
    /// CSS Text 4 §9.2 `hanging-punctuation`（继承）。
    pub hanging_punctuation: HangingPunctuation,
    /// 区分继承的作者关闭声明与尚未指定的初值，避免正文缺省值覆盖显式 none。
    pub(crate) hanging_punctuation_specified: bool,
    /// CSS Line Grid 1 `line-grid`（非继承）。
    pub line_grid: LineGrid,
    /// CSS Line Grid 1 `line-snap`（继承）。
    pub line_snap: LineSnap,
    /// CLREQ 东亚标点宽度制度（`-fl-punctuation-style`，继承）。
    pub punctuation_style: PunctuationStyle,
    pub(crate) text_emphasis: Option<emphasis_style::EmphasisMark>,
    pub(crate) emphasis_color: Option<[u8; 4]>,
    pub(crate) emphasis_under: bool,
    pub(crate) emphasis_left: bool,
    pub(crate) text_indent: LengthPercentage,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    /// `tab-size`（CSS Text 3 §4.2，继承）。
    pub tab_size: TabSize,
    pub color: [u8; 4],
    dark_scheme: bool,
    pub(crate) button: Option<button::Button>,
    /// 表单控件的种类与状态（`forms.rs`）。
    pub(crate) control: Option<forms::Control>,
    pub background_color: [u8; 4],
    /// 多层背景（渐变层与 url 图片层，及各背景属性的列表值，见 background_layers.rs）；全为初始值时为 None。
    pub(crate) backgrounds: Option<Box<gradient::Backgrounds>>,
    /// object-fit / object-position / image-rendering / aspect-ratio 与 border-image。
    pub(crate) image: image_style::ImageStyle,
    pub(crate) decoration: decoration::Decoration,
    pub text_underline: bool,
    pub text_overline: bool,
    pub text_line_through: bool,
    pub width: LengthOrAuto,
    pub(crate) width_keyword: Option<IntrinsicSize>,
    pub height: LengthOrAuto,
    pub min_width: MinSize,
    pub max_width: MaxSize,
    pub min_height: MinSize,
    pub max_height: MaxSize,
    pub margin: [f64; 4],       // top, right, bottom, left
    pub margin_auto: [bool; 4], // top, right, bottom, left 是否为 auto
    pub padding: [f64; 4],      // top, right, bottom, left
    pub border_width: [f64; 4], // top, right, bottom, left（量化后的计算宽度）
    border_raw_width: [f64; 4], // 未受 border-style:none 归零前的声明宽度
    border_style_visible: [bool; 4],
    /// 各边 `border-style` 是否为 `hidden`（宽度同 `none` 归零，但 Blink `BorderEdge` 不把它算作
    /// 遮住背景边缘，渗色规避要区分）。
    border_hidden: [bool; 4],
    /// 各边 inset / outset 的明暗方向，绘制时由 border_colors() 改色。
    border_bevel: [Bevel; 4],
    /// 各边的线型（含 groove / ridge / inset / outset），由帧按 Blink BoxBorderPainter 展开。
    border_line: [BorderLine; 4],
    /// 兼容旧调用方，取首条可见边的颜色。绘制多色边框请用 border_colors()。
    pub border_color: [u8; 4],
    border_paint: [CascadedColor; 4],
    background_paint: CascadedColor,
    text_fill: CascadedColor,
    /// `color` 的全精度计算值，连同它量化出的 8 位值。Blink 的 `ComputedStyle::Color()` 保存
    /// `blink::Color`（单精度分量与颜色空间），`currentColor` 参与 `color-mix()` / 相对颜色 /
    /// `contrast-color()` 时用的是它，而不是 8 位值。只有 `color` 声明写入；其它地方直接改
    /// 8 位 `color`（呈现提示、UA 链接色等，本来就是 8 位精确值）时标签不再相符，
    /// [`ComputedStyle::current_color`] 退回 8 位值。
    color_exact: Option<(color_space::Color, [u8; 4])>,
    /// `accent-color`（CSS UI 4，继承）：`None` 为 `auto`。
    accent_color: Option<CascadedColor>,
    pub gap: f64,
    pub row_gap: f64,
    pub(crate) grid: grid_style::Grid,
    pub(crate) columns: columns::Columns,
    /// CSS Multi-column Layout 1 `column-span: all`（含 `-webkit-column-span`，不继承）。
    pub(crate) column_span_all: bool,
    /// CSS Shapes 1：浮动的 `shape-outside` / `shape-margin` / `shape-image-threshold`（不继承）。
    pub(crate) shape: shape_style::ShapeStyle,
    pub(crate) orphans: u32,
    pub(crate) widows: u32,
    pub hyphens: Hyphens,
    /// `hyphenate-character`、`hyphenate-limit-chars`、`hyphenate-limit-lines` 与
    /// `hyphenate-limit-last`（继承）。
    pub(crate) hyphenate: hyphenate_style::Hyphenate,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: AlignItems,
    pub flex_grow: f64,
    pub flex_shrink: f64,
    pub flex_basis: LengthOrAuto,
    pub order: i32,
    /// 弹性布局扩展计算值（wrap-reverse、align-content、last baseline、flex-basis: content 等）。
    pub(crate) flex_ext: flex_style::FlexExt,
    pub opacity: f64,
    pub(crate) shadows: Vec<shadow::Shadow>,
    /// 继承属性 `text-shadow` 的计算值。
    pub(crate) text_shadows: Vec<text_shadow::TextShadow>,
    /// 非继承属性 `clip-path`；`None` 即 none。
    pub(crate) clip_path: Option<Box<clip_path::ClipPath>>,
    pub(crate) color_filters: Vec<svg_color::Matrix>,
    /// 非继承属性 `filter` / `backdrop-filter` / `mix-blend-mode` / `isolation`。
    pub(crate) fx: fx_style::Effects,
    /// SVG 绘制属性（fill / stroke / marker 等）的计算值，见 svg_style.rs。
    pub(crate) svg: svg_style::SvgStyle,
    pub border_radius: [[LengthPercentage; 2]; 4],
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    /// 用于 flex 自动最小尺寸。绘制裁剪请分别查询 overflow_x 和 overflow_y。
    pub overflow_scroll_or_clip: bool,
    pub container_inline_size: bool,
    /// `container-type` / `container-name`（不继承，见 container_query.rs）。
    pub(crate) container: container_query::Container,
    pub transform_origin: [LengthPercentage; 2],
    pub transforms: Vec<TransformOp>,
    pub(crate) rotated_surface: Option<Box<crate::rotated_surface::Sequence>>,
    /// CSS Transforms 1/2 的完整计算值（一般矩阵、独立属性与 3D 属性）。全部不继承。
    pub(crate) transform3d: Option<Box<transform_style::Transform3d>>,
    /// 其余会建立层叠上下文的属性（非继承）。
    pub(crate) stacking: stacking_style::Triggers,
    /// 溢出、包含与旧式弹性盒等不继承的计算值（见 `overflow_style`）。
    pub(crate) overflow_ext: overflow_style::Extras,
    pub custom_props: std::sync::Arc<BTreeMap<String, String>>,
}

impl ComputedStyle {
    fn root_default(base_font_size: f64, base_line_height: LineHeight) -> Self {
        Self {
            display: Display::Block,
            original_display_inline: false,
            float: FloatSide::None,
            clear: FloatSide::None,
            flow_root: false,
            position: Position::Static,
            z_index: None,
            inset: [const { None }; 4],
            table: TableStyle::default(),
            visibility: Visibility::Visible,
            user_select: UserSelect::Auto,
            pointer_events: true,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            marker_string: None,
            marker_ordinal: 1,
            marker_override: false,
            list_style_image: None,
            marker_counter: None,
            quotes: quotes::Quotes::Auto,
            white_space: WhiteSpace::Normal,
            text_wrap_style: TextWrapStyle::Auto,
            baseline_shift: 0.,
            align_middle: false,
            align_top: false,
            align_bottom: false,
            align_text_bottom: false,
            align_text_top: false,
            padding_pct: [const { None }; 4],
            margin_pct: [const { None }; 4],
            generated: Vec::new(),
            initial_letter: None,
            counters: Default::default(),
            counter_content: None,
            direction: Direction::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            sideways: false,
            text_orientation: crate::writing_modes::TextOrientation::Mixed,
            unicode_bidi: crate::writing_modes::UnicodeBidi::Normal,
            font_family: Vec::new(),
            font_size: base_font_size,
            font_weight: 400,
            font_skew: 0.,
            synthesize_style: true,
            font_variant: crate::font_features::FontVariantStyle::NORMAL,
            font_match: Default::default(),
            font_size_adjust: None,
            font_harmonize: false,
            font_monospace: false,
            font_size_origin: font_size::SizeOrigin::INITIAL,
            weight_axis: None,
            legacy_break_word: false,
            line_height: base_line_height,
            text_align: TextAlign::Start,
            text_align_last: None,
            text_transform: TextTransform::None,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreak::Auto,
            ruby_position: RubyPosition::Over,
            ruby_inter_character: None,
            ruby_align: RubyAlign::SpaceAround,
            ruby_overhang: RubyOverhang::Auto,
            text_combine_upright: TextCombineUpright::None,
            epub_combine_limit: None,
            text_spacing_trim: TextSpacingTrim::Normal,
            text_autospace: TextAutospace::Normal,
            text_justify: TextJustify::Auto,
            hanging_punctuation: HangingPunctuation::NONE,
            hanging_punctuation_specified: false,
            line_grid: LineGrid::MatchParent,
            line_snap: LineSnap::None,
            punctuation_style: PunctuationStyle::Normal,
            text_emphasis: None,
            emphasis_color: None,
            emphasis_under: false,
            emphasis_left: false,
            text_indent: LengthPercentage::ZERO,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            tab_size: TabSize::default(),
            color: [0, 0, 0, 255],
            dark_scheme: false,
            button: None,
            control: None,
            background_color: [0, 0, 0, 0],
            backgrounds: None,
            image: image_style::ImageStyle::default(),
            background_paint: CascadedColor::Absolute([0; 4]),
            text_fill: CascadedColor::Current,
            color_exact: None,
            accent_color: None,
            border_paint: [CascadedColor::Current; 4],
            decoration: decoration::Decoration::default(),
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            width_keyword: None,
            height: LengthOrAuto::Auto,
            min_width: MinSize::Auto,
            max_width: MaxSize::None,
            min_height: MinSize::Auto,
            max_height: MaxSize::None,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_raw_width: [3.0; 4],
            border_style_visible: [false; 4],
            border_hidden: [false; 4],
            border_bevel: [Bevel::Flat; 4],
            border_line: [BorderLine::Solid; 4],
            border_color: [0, 0, 0, 255],
            gap: 0.0,
            row_gap: 0.0,
            grid: grid_style::Grid::default(),
            columns: columns::Columns::default(),
            column_span_all: false,
            shape: shape_style::ShapeStyle::default(),
            orphans: 2,
            widows: 2,
            hyphens: Hyphens::Manual,
            hyphenate: hyphenate_style::Hyphenate::default(),
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Normal,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            order: 0,
            flex_ext: flex_style::FlexExt::default(),
            opacity: 1.0,
            shadows: Vec::new(),
            text_shadows: Vec::new(),
            clip_path: None,
            color_filters: Vec::new(),
            fx: fx_style::Effects::default(),
            svg: svg_style::SvgStyle::default(),
            border_radius: effects::SQUARE,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            container: Default::default(),
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
            rotated_surface: None,
            transform3d: None,
            stacking: stacking_style::Triggers::default(),
            overflow_ext: Default::default(),
            custom_props: std::sync::Arc::default(),
        }
    }

    /// 视口移动时，固定定位、粘性定位和交叉观察结果需要重新求值。
    pub(crate) fn follows_viewport_scroll(&self) -> bool {
        !matches!(self.position, Position::Fixed | Position::Sticky)
            && self.overflow_ext.content_visibility != overflow_style::ContentVisibility::Auto
            && self.transforms.is_empty()
            && self.transform3d.is_none()
            && self
                .generated
                .iter()
                .all(|(_, _, s)| s.follows_viewport_scroll())
    }

    /// 伪元素（::before / ::after / ::marker 等）各自的计算样式，供字体匹配逐个改写族栈。
    pub(crate) fn pseudo_styles_mut(&mut self) -> impl Iterator<Item = &mut ComputedStyle> {
        self.generated.iter_mut().map(|(_, _, style)| style)
    }

    pub(crate) fn anonymous_flow_block(&self) -> Self {
        let mut s = Self::inherit_from(self);
        s.display = Display::Block;
        s.original_display_inline = false;
        s
    }

    fn inherit_from(parent: &ComputedStyle) -> Self {
        Self {
            display: Display::Inline,
            original_display_inline: true,
            float: FloatSide::None,
            clear: FloatSide::None,
            flow_root: false,
            position: Position::Static,
            z_index: None,
            inset: [const { None }; 4],
            table: parent.table.inherited(),
            visibility: parent.visibility,
            user_select: parent.user_select,
            pointer_events: parent.pointer_events,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: parent.list_style_type.clone(),
            list_style_position: parent.list_style_position,
            marker_string: parent.marker_string.clone(),
            marker_ordinal: 1,
            marker_override: false,
            list_style_image: parent.list_style_image.clone(),
            marker_counter: None,
            quotes: parent.quotes.clone(),
            white_space: parent.white_space,
            text_wrap_style: parent.text_wrap_style,
            baseline_shift: 0.,
            align_middle: false,
            align_top: false,
            align_bottom: false,
            align_text_bottom: false,
            align_text_top: false,
            padding_pct: [const { None }; 4],
            margin_pct: [const { None }; 4],
            generated: Vec::new(),
            initial_letter: None,
            counters: Default::default(),
            counter_content: None,
            direction: parent.direction,
            writing_mode: parent.writing_mode,
            sideways: parent.sideways,
            text_orientation: parent.text_orientation,
            unicode_bidi: crate::writing_modes::UnicodeBidi::Normal,
            font_family: parent.font_family.clone(),
            font_monospace: parent.font_monospace,
            font_size: parent.font_size,
            font_size_origin: parent.font_size_origin,
            font_weight: parent.font_weight,
            font_skew: parent.font_skew,
            synthesize_style: parent.synthesize_style,
            font_variant: parent.font_variant.clone(),
            font_match: parent.font_match.clone(),
            font_size_adjust: parent.font_size_adjust,
            font_harmonize: parent.font_harmonize,
            weight_axis: parent.weight_axis,
            legacy_break_word: parent.legacy_break_word,
            line_height: parent.line_height,
            text_align: parent.text_align,
            text_align_last: parent.text_align_last,
            text_transform: parent.text_transform,
            word_break: parent.word_break,
            overflow_wrap: parent.overflow_wrap,
            line_break: parent.line_break,
            ruby_position: parent.ruby_position,
            ruby_inter_character: parent.ruby_inter_character,
            ruby_align: parent.ruby_align,
            ruby_overhang: parent.ruby_overhang,
            text_combine_upright: parent.text_combine_upright,
            epub_combine_limit: None,
            text_spacing_trim: parent.text_spacing_trim,
            text_autospace: parent.text_autospace,
            text_justify: parent.text_justify,
            hanging_punctuation: parent.hanging_punctuation,
            hanging_punctuation_specified: parent.hanging_punctuation_specified,
            line_grid: LineGrid::MatchParent,
            line_snap: parent.line_snap,
            punctuation_style: parent.punctuation_style,
            text_emphasis: parent.text_emphasis.clone(),
            emphasis_color: parent.emphasis_color,
            emphasis_under: parent.emphasis_under,
            emphasis_left: parent.emphasis_left,
            text_indent: parent.text_indent.clone(),
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            tab_size: parent.tab_size,
            color: parent.color,
            dark_scheme: parent.dark_scheme,
            button: None,
            control: None,
            background_color: [0, 0, 0, 0],
            backgrounds: None,
            image: image_style::ImageStyle::inherit(&parent.image),
            background_paint: CascadedColor::Absolute([0; 4]),
            text_fill: parent.text_fill,
            color_exact: parent.color_exact,
            accent_color: parent.accent_color,
            border_paint: [CascadedColor::Current; 4],
            decoration: parent.decoration.inherited(),
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            width_keyword: None,
            height: LengthOrAuto::Auto,
            min_width: MinSize::Auto,
            max_width: MaxSize::None,
            min_height: MinSize::Auto,
            max_height: MaxSize::None,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_raw_width: [3.0; 4],
            border_style_visible: [false; 4],
            border_hidden: [false; 4],
            border_bevel: [Bevel::Flat; 4],
            border_line: [BorderLine::Solid; 4],
            border_color: parent.color,
            gap: 0.0,
            row_gap: 0.0,
            grid: grid_style::Grid::default(),
            columns: columns::Columns::default(),
            column_span_all: false,
            shape: shape_style::ShapeStyle::default(),
            orphans: parent.orphans,
            widows: parent.widows,
            hyphens: parent.hyphens,
            hyphenate: parent.hyphenate.clone(),
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Normal,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            order: 0,
            flex_ext: flex_style::FlexExt::default(),
            opacity: 1.0,
            shadows: Vec::new(),
            text_shadows: parent.text_shadows.clone(),
            clip_path: None,
            color_filters: Vec::new(),
            fx: fx_style::Effects::default(),
            svg: svg_style::SvgStyle::inherit_from(&parent.svg),
            border_radius: effects::SQUARE,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            container: Default::default(),
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
            rotated_surface: None,
            transform3d: None,
            stacking: stacking_style::Triggers::default(),
            overflow_ext: Default::default(),
            custom_props: parent.custom_props.clone(),
        }
    }
}

/// 样式来源层（从低到高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Ua = 0,
    Author = 1,
}

/// 未分层规则的层序（CSS Cascade 5：普通声明里未分层规则高于任何具名层）。
const UNLAYERED: u32 = u32::MAX;

// 级联来源段（CSS Cascade 5 §6.1「Cascade Sorting Order」的来源与重要性，升序即优先级升序）。
// 声明排序键 `(段, 层序, 作用域接近度, 特异性, 出现顺序, 声明序号)` 的第一位，只用这些常量，不写字面量。

/// UA 普通声明（html.css / quirks.css 与按元素状态注入的 UA 规则）。
const BAND_UA: u8 = 0;
/// 作者普通声明（样式表与呈现提示）。
const BAND_AUTHOR: u8 = 1;
/// 行内 `style` 普通声明：作者来源里高于样式表（CSS Style Attributes §3）。
const BAND_INLINE: u8 = 2;
/// 动画来源：作者普通声明之上、`!important` 之下（CSS Cascade 5 §6.1 的 Animation declarations）。
const BAND_ANIMATION: u8 = 3;
/// 作者 `!important`。
const BAND_AUTHOR_IMPORTANT: u8 = 4;
/// 行内 `style` 的 `!important`。
const BAND_INLINE_IMPORTANT: u8 = 5;
/// UA `!important`：高于所有作者声明。
const BAND_UA_IMPORTANT: u8 = 6;
/// 过渡来源：高于所有来源（CSS Cascade 5 §6.1 的 Transition declarations）。
const BAND_TRANSITION: u8 = 7;

/// 级联声明的排序键：`(来源段, 层序, 作用域接近度, 特异性, 出现顺序, 声明序号)`，升序即优先级升序。
/// 作用域接近度不在 `@scope` 里为 0（CSS Cascade 6 §6.5「Scope Proximity」）。
type DeclKey = (u8, u32, (u32, u32, u32), u32, usize, usize);

/// 呈现提示（SVG 呈现属性、HTML 表格与 `<img align>` 属性）的层序：作者来源里最低的层，
/// 与特异性 0、出现顺序 0 一起排在所有作者规则之前（CSS Cascade 5 §6.4.1「presentational hints」）。
const PRESENTATIONAL_HINT_LAYER: u32 = 0;

/// 作者明确写出的声明所在的段：作者 / 行内的普通与 `!important`。动画与过渡是独立来源
/// （CSS Cascade 5 §6.1），不算作者样式；控件据此判断原生外观是否让位（Blink 只看匹配结果里的
/// 作者声明，动画插值另行分析）。
fn is_author_band(band: u8) -> bool {
    matches!(
        band,
        BAND_AUTHOR | BAND_INLINE | BAND_AUTHOR_IMPORTANT | BAND_INLINE_IMPORTANT
    )
}

/// 样式表规则里一条声明的 `(段, 层序)`。普通声明里后声明的层优先、未分层最高；`!important`
/// 反过来，先声明的层优先、未分层最低（CSS Cascade 5 §6.4），所以层序取反。
fn rule_band(origin: Origin, important: bool, layer: u32) -> (u8, u32) {
    match (origin, important) {
        (Origin::Ua, false) => (BAND_UA, layer),
        (Origin::Author, false) => (BAND_AUTHOR, layer),
        (Origin::Author, true) => (BAND_AUTHOR_IMPORTANT, u32::MAX - layer),
        (Origin::Ua, true) => (BAND_UA_IMPORTANT, u32::MAX - layer),
    }
}

/// 单条 CSS 声明（含是否携带 `!important`）。
#[derive(Debug, Clone)]
struct Declaration {
    key: String,
    value: String,
    important: bool,
}

/// 一条 `@page` 规则（css-page-3 §2）：页面选择器列表、顶层声明与嵌套的页边距规则。
#[derive(Debug, Clone)]
struct PageRule {
    /// 外层条件编号（见 [`StyleEngine::conditions`]）。
    conds: Vec<usize>,
    selectors: Vec<page_style::PageSelector>,
    origin: Origin,
    layer: u32,
    order: usize,
    decls: Vec<Declaration>,
    margins: Vec<(crate::page_margins::MarginSlot, Vec<Declaration>)>,
}

#[derive(Debug, Clone)]
/// 单条样式规则。
struct StyleRule {
    /// 外层条件规则（`@media`、`@container`）在 [`StyleEngine::conditions`] 里的编号，全部成立才生效。
    conds: Vec<usize>,
    /// 所在 `@scope`（[`StyleEngine::scopes`] 下标）。
    scope: Option<usize>,
    origin: Origin,
    /// 级联层 id（[`cascade_layers::LayerTree`]；未分层为 [`UNLAYERED`]），级联时换成层序。
    layer: u32,
    order: usize,
    /// 共用解析器给出的复杂选择器（含伪元素与特异性）。
    selector: Complex,
    decls: Vec<Declaration>,
}

/// 一次级联计算里整棵树共用的输入（文档与求值 `vw` / `vh` 用的视口尺寸）。
#[derive(Clone, Copy)]
struct CascadeTree<'a> {
    dom: &'a DomTree,
    viewport_w: f64,
    viewport_h: f64,
    /// 页面配色（`<meta name="color-scheme">`），`color-scheme: normal` 取它。
    page_scheme: color_scheme::Flags,
    /// 脚本快照带来的动画状态与元素序号。
    anim: &'a animation::TreeState,
    /// 每个条件编号的媒体查询结果（容器条件恒为真，逐元素另判）。
    media_ok: &'a [bool],
    /// 层 id → 层序。
    layer_ranks: &'a [u32],
    /// 容器查询的祖先栈与上一轮排版测得的容器尺寸。
    containers: &'a container_query::CascadeContainers<'a>,
    /// 是否处在 `::first-line` 派生样式的重算里，以及本节点能否位于首个格式化行上。
    first_line: FirstLinePass,
}

/// `::first-line` 派生样式重算（`compute_line_pseudos`）的范围。
///
/// 首个格式化行只含行内后代与首个流内块子盒链（CSS Pseudo 4 §2.2，排版侧见
/// `inline_lines::first_line_for`），重算只走这部分，也不再处理后代自己的行伪元素；
/// 否则每层带 `::first-line` 的嵌套块都把整棵子树重算一遍，层数一深即指数级。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FirstLinePass {
    /// 普通级联。
    Off,
    /// 重算中，本节点之前没有流内兄弟：是块时仍可承载首行。
    Open,
    /// 重算中，本节点之前已有流内兄弟：是块时不在首行上，只算自身不下行。
    Closed,
}

impl FirstLinePass {
    /// 在本模式下，样式为 `style` 的元素是否继续重算其子树。
    fn descends(self, style: &ComputedStyle) -> bool {
        match self {
            FirstLinePass::Off => true,
            _ if matches!(
                style.display,
                Display::Inline | Display::Contents | Display::Ruby | Display::RubyText
            ) =>
            {
                true
            }
            FirstLinePass::Open => first_line_in_flow(style),
            FirstLinePass::Closed => false,
        }
    }
}

/// 参与正常流（可成为首个流内子盒）的元素：显示、不浮动、不脱流。
fn first_line_in_flow(style: &ComputedStyle) -> bool {
    style.display != Display::None
        && style.float == FloatSide::None
        && !style.position.out_of_flow()
}

/// 按主体复合选择器（`#id` / `.class` / `tag` / 通用）分桶的规则下标索引（对齐 Blink `RuleSet`）。
/// 所有键按 ASCII 小写存放，兼容 quirks 模式下 `#id` / `.class` 的大小写不敏感匹配。
#[derive(Debug, Clone, Default)]
struct RuleBucket {
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
    count: usize,
}

#[inline]
fn lookup_lower_bucket<'a>(map: &'a HashMap<String, Vec<usize>>, raw: &str) -> Option<&'a [usize]> {
    if !raw.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(raw).map(Vec::as_slice);
    }
    if raw.len() <= 128 && raw.is_ascii() {
        let mut buf = [0_u8; 128];
        for (dst, &src) in buf.iter_mut().zip(raw.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        if let Ok(key) = std::str::from_utf8(&buf[..raw.len()]) {
            return map.get(key).map(Vec::as_slice);
        }
    }
    map.get(&raw.to_ascii_lowercase()).map(Vec::as_slice)
}

impl RuleBucket {
    fn add(&mut self, rule_idx: usize, selector: &Complex) {
        self.count += 1;
        let Some((_, subject)) = selector.parts.last() else {
            self.universal.push(rule_idx);
            return;
        };
        if let Some(id) = subject.ids.first() {
            self.by_id
                .entry(id.to_ascii_lowercase())
                .or_default()
                .push(rule_idx);
        } else if let Some(class) = subject.classes.first() {
            self.by_class
                .entry(class.to_ascii_lowercase())
                .or_default()
                .push(rule_idx);
        } else if let Some(tag) = subject.tag.as_deref() {
            self.by_tag
                .entry(tag.to_owned())
                .or_default()
                .push(rule_idx);
        } else {
            self.universal.push(rule_idx);
        }
    }

    fn visit_candidates(&self, dom: &DomTree, id: NodeId, mut f: impl FnMut(usize) -> bool) {
        if self.count == 0 {
            return;
        }
        if !self.by_id.is_empty() {
            if let Some(elem_id) = dom.attr(id, "id") {
                if let Some(list) = lookup_lower_bucket(&self.by_id, elem_id) {
                    for &idx in list {
                        if !f(idx) {
                            return;
                        }
                    }
                }
            }
        }
        if !self.by_class.is_empty() {
            if let Some(class_attr) = dom.attr(id, "class") {
                let mut offset = 0usize;
                for tok in class_attr.split([' ', '\t', '\n', '\x0C', '\r']) {
                    let tok_start = offset;
                    offset += tok.len() + 1;
                    if tok.is_empty() {
                        continue;
                    }
                    // 跳过元素 `class` 属性中的重复类名，保证同一条规则不会入流两次。
                    let dup = class_attr[..tok_start]
                        .split([' ', '\t', '\n', '\x0C', '\r'])
                        .any(|prev| prev.eq_ignore_ascii_case(tok));
                    if dup {
                        continue;
                    }
                    if let Some(list) = lookup_lower_bucket(&self.by_class, tok) {
                        for &idx in list {
                            if !f(idx) {
                                return;
                            }
                        }
                    }
                }
            }
        }
        if !self.by_tag.is_empty() {
            if let Some(tag) = dom.tag_name(id) {
                if let Some(list) = lookup_lower_bucket(&self.by_tag, tag) {
                    for &idx in list {
                        if !f(idx) {
                            return;
                        }
                    }
                }
            }
        }
        for &idx in &self.universal {
            if !f(idx) {
                return;
            }
        }
    }
}

/// 按伪元素类别分槽的规则索引（0 = 普通元素，1..=8 = 各伪元素）。
#[derive(Debug, Clone, Default)]
struct RuleIndex {
    slots: [RuleBucket; 9],
}

impl RuleIndex {
    #[inline]
    fn slot(pseudo: Option<Pseudo>) -> Option<usize> {
        Some(match pseudo {
            None => 0,
            Some(Pseudo::Before) => 1,
            Some(Pseudo::After) => 2,
            Some(Pseudo::Marker) => 3,
            Some(Pseudo::FileSelectorButton) => 4,
            Some(Pseudo::FirstLine) => 5,
            Some(Pseudo::FirstLetter) => 6,
            Some(Pseudo::Placeholder) => 7,
            Some(Pseudo::Selection) => 8,
            Some(Pseudo::FirstLineInherited) => return None,
        })
    }

    fn add(&mut self, pseudo: Option<Pseudo>, rule_idx: usize, selector: &Complex) {
        if let Some(s) = Self::slot(pseudo) {
            self.slots[s].add(rule_idx, selector);
        }
    }

    #[inline]
    fn bucket(&self, pseudo: Option<Pseudo>) -> Option<&RuleBucket> {
        Self::slot(pseudo).map(|s| &self.slots[s])
    }
}

/// 进程内仅解析一次 `UA_STYLESHEET`，避免每次渲染重跑 CSS 语法与选择器解析。
fn ua_rules_template() -> &'static (Vec<StyleRule>, RuleIndex) {
    static UA: std::sync::OnceLock<(Vec<StyleRule>, RuleIndex)> = std::sync::OnceLock::new();
    UA.get_or_init(|| {
        let mut engine = StyleEngine {
            resource_root: crate::local_resource::ResourceRoot::new(Path::new("")),
            image_urls: Vec::new(),
            imports_left: 0,
            sheet_cache: HashMap::new(),
            verified_dirs: std::collections::HashSet::new(),
            quirks: false,
            scripting: true,
            rules: Vec::new(),
            rule_index: RuleIndex::default(),
            page_rules: Vec::new(),
            keyframes: Vec::new(),
            fonts: FontRegistry::new(),
            next_order: 0,
            counter_styles: Vec::new(),
            layers: cascade_layers::LayerTree::default(),
            conditions: Vec::new(),
            scopes: Vec::new(),
            registry: custom_props::PropertyRegistry::default(),
            container_dependent: std::cell::Cell::new(false),
            device_pixel_ratio: 1.0,
            pointers: Pointers::NONE,
        };
        let mut fonts = FontRegistry::new();
        engine.parse_stylesheet(
            UA_STYLESHEET,
            Origin::Ua,
            UNLAYERED,
            Path::new(""),
            &mut fonts,
        );
        (engine.rules, engine.rule_index)
    })
}

/// 已解析的样式表集合（含收集到的 `@font-face` 与规则列表）。
pub struct StyleEngine {
    pub(crate) quirks: bool,
    /// 文档是否启用脚本：启用时 `<noscript>` 不生成盒（Blink `HTMLNoScriptElement::LayoutObjectIsNeeded`，
    /// html.css 里没有 noscript 规则、由元素自己处理），禁用时与普通元素一样按层叠结果生成盒。
    pub(crate) scripting: bool,
    rules: Vec<StyleRule>,
    rule_index: RuleIndex,
    /// `@page` 规则（css-page-3）。只在原生分页时用来求页盒尺寸与页边距。
    page_rules: Vec<PageRule>,
    /// `@keyframes` 规则（文档顺序；同名取最后一条媒体条件成立的）。
    keyframes: Vec<animation::keyframes::KeyframesRule>,
    fonts: FontRegistry,
    next_order: usize,
    /// `@counter-style` 规则：(外层条件编号, 层 id, 规则)，按出现顺序。
    counter_styles: Vec<(Vec<usize>, u32, crate::counter_style::CounterStyleRule)>,
    /// 级联层树（含点号子层、嵌套层与匿名层）。
    layers: cascade_layers::LayerTree,
    /// 规则引用的条件（`@media`、`@container`、`@import` 媒体列表、`<style media>`）。
    conditions: Vec<stylesheet::RuleCondition>,
    /// 全部 `@scope` 规则。
    scopes: Vec<css_scope::ScopeRule>,
    /// `@property` 注册表。
    registry: custom_props::PropertyRegistry,
    /// 最近一次级联是否用到了容器查询或容器单位（排版后需要再算一轮）。
    container_dependent: std::cell::Cell<bool>,
    /// 媒体查询求值用的设备像素比（`resolution`），由调用方按渲染参数设置。
    pub(crate) device_pixel_ratio: f64,
    pub(crate) pointers: Pointers,
    /// 本地资源根：`<link>`、`@import` 与 `@font-face` 本地文件都经它解析（[`crate::local_resource`]）。
    pub(crate) resource_root: crate::local_resource::ResourceRoot,
    image_urls: Vec<(PathBuf, String)>,
    /// 本文档还能处理的 `@import` 规则数（全部样式表、全部嵌套层合计，见 [`stylesheet::MAX_IMPORTS`]）。
    pub(crate) imports_left: usize,
    /// 按规范路径缓存的外部样式表文本：同一文件被多处导入只读一次（Blink 按 URL 共享
    /// `StyleSheetContents`）。读取失败也缓存（`None`）。
    pub(crate) sheet_cache: HashMap<PathBuf, Option<std::rc::Rc<str>>>,
    /// 同一次样式加载期间已确认位于 `resource_root` 下且非重解析点的中间目录缓存。
    pub(crate) verified_dirs: std::collections::HashSet<PathBuf>,
}

/// CSS Display 3 §2.8、附录 B。无盒化只适用于可以把内容交给父盒排版的元素。
/// 外层 SVG 由 HTML 排版上下文作为替换元素处理，内部图形仍由 SVG 布局。
fn contents_display(dom: &DomTree, id: NodeId, is_root: bool) -> Display {
    let tag = dom.tag_name(id);
    if matches!(
        tag,
        Some(
            "br" | "wbr"
                | "meter"
                | "progress"
                | "canvas"
                | "embed"
                | "object"
                | "audio"
                | "iframe"
                | "img"
                | "video"
                | "frame"
                | "frameset"
                | "input"
                | "textarea"
                | "select"
        )
    ) || tag == Some("svg") && (is_root || !in_svg_tree(dom, id))
    {
        Display::None
    } else if is_root {
        Display::Block
    } else {
        Display::Contents
    }
}

fn in_svg_tree(dom: &DomTree, id: NodeId) -> bool {
    let mut current = dom.node(id).parent;
    while let Some(parent) = current {
        match dom.tag_name(parent) {
            Some("svg") => return true,
            Some("foreignobject" | "foreignObject" | "desc" | "title") => return false,
            _ => current = dom.node(parent).parent,
        }
    }
    false
}

/// 按文档顺序解析 `<link>` 与 `<style>`，加载 `@font-face` 锁定字体并返回样式引擎。
///
/// `adopted` 对应 `document.adoptedStyleSheets`：作者来源，出现顺序排在全部文档样式表之后；
/// 它的 [`AdoptedSheet::predeclared_layer`] 在文档样式表之前登记为最早的层
/// （由 [`MatrixInjection::adopted_sheet`] 给出，见 `docs/matrix-injection.md`）。
///
/// 本地资源根取 `base_dir`（见 [`crate::RenderOptions::resource_root`]）；要另给资源根用
/// [`load_document_styles_in`]。
pub fn load_document_styles(
    dom: &DomTree,
    base_dir: &Path,
    adopted: Option<&AdoptedSheet>,
    fonts: &mut FontRegistry,
) -> Result<StyleEngine, String> {
    let root = crate::local_resource::ResourceRoot::new(base_dir);
    load_document_styles_in(dom, base_dir, &root, adopted, fonts)
}

/// 同 [`load_document_styles`]，本地资源限定在 `root` 之下。
pub fn load_document_styles_in(
    dom: &DomTree,
    base_dir: &Path,
    root: &crate::local_resource::ResourceRoot,
    adopted: Option<&AdoptedSheet>,
    fonts: &mut FontRegistry,
) -> Result<StyleEngine, String> {
    let (ua_rules, ua_index) = ua_rules_template();
    let mut engine = StyleEngine {
        resource_root: root.clone(),
        image_urls: Vec::new(),
        imports_left: stylesheet::MAX_IMPORTS,
        sheet_cache: HashMap::new(),
        verified_dirs: std::collections::HashSet::new(),
        quirks: false,
        scripting: true,
        rules: ua_rules.clone(),
        rule_index: ua_index.clone(),
        page_rules: Vec::new(),
        keyframes: Vec::new(),
        fonts: FontRegistry::new(),
        next_order: ua_rules.len(),
        counter_styles: Vec::new(),
        layers: cascade_layers::LayerTree::default(),
        conditions: Vec::new(),
        scopes: Vec::new(),
        registry: custom_props::PropertyRegistry::default(),
        container_dependent: std::cell::Cell::new(false),
        device_pixel_ratio: 1.0,
        pointers: Pointers::NONE,
    };

    // docs/matrix-injection.md §1：参考端在 <head> 首位声明的注入层，先于作者全部层登记。
    if let Some(layer) = adopted.and_then(|a| a.predeclared_layer) {
        engine.layer_index(layer);
    }

    // 2. 文档样式表，严格按文档顺序（含 style-element 方式插入到 <head> 最前的 <style>）。
    for (owner, source) in dom.stylesheet_owners() {
        let (css_text, css_dir, canonical) = match source {
            // RFC 2397 + HTML Living Standard §4.2.4：data: 样式表需 text/css；远程地址按离线
            // 确定性视为加载失败跳过。
            StyleSource::Link(href) => match engine.fetch_stylesheet(&href, base_dir) {
                Some((text, dir, canonical)) => (text.to_string(), dir, canonical),
                None => continue,
            },
            StyleSource::Inline(css_text) => (css_text, base_dir.to_path_buf(), None),
        };
        let mut ctx = stylesheet::SheetCtx::new(Origin::Author, UNLAYERED, &css_dir);
        // 链接的样式表本身也在导入链上：它导入自己（含只差 `?query` 的地址）判为环（Blink
        // `StyleRuleImport::RequestStyleSheet` 沿父链比较）。
        ctx.import_chain.extend(canonical);
        // 无前导 `@scope` 的作用域根：所属元素的父元素。
        ctx.implicit_scope_root = dom.parent_element(owner);
        // HTML §4.2.4 / §4.2.6：`media` 属性是整张样式表的媒体查询列表。
        if let Some(media) = dom.attr(owner, "media") {
            let list = media::MediaQueryList::parse(media);
            ctx.conds
                .push(engine.add_condition(stylesheet::RuleCondition::Media(list)));
        }
        engine.parse_sheet(&css_text, &ctx, fonts);
    }

    // 3. adoptedStyleSheets（排在文档样式表之后）。
    if let Some(sheet) = adopted {
        engine.parse_stylesheet(&sheet.css, Origin::Author, UNLAYERED, base_dir, fonts);
    }

    // 字体数据由 Arc 共享。保留同一组面以求值 ex/ch 和 font-size-adjust。
    engine.fonts = fonts.clone();
    Ok(engine)
}

impl StyleEngine {
    /// 取（必要时登记）顶层具名级联层的 id（名字可带点号）。
    fn layer_index(&mut self, name: &str) -> u32 {
        self.layers.declare(UNLAYERED, name).unwrap_or(UNLAYERED)
    }

    /// 以给定来源与层解析一张样式表（结构解析见 stylesheet.rs）。
    fn parse_stylesheet(
        &mut self,
        css: &str,
        origin: Origin,
        layer: u32,
        css_dir: &Path,
        fonts: &mut FontRegistry,
    ) {
        let ctx = stylesheet::SheetCtx::new(origin, layer, css_dir);
        self.parse_sheet(css, &ctx, fonts);
    }

    /// 登记一条样式规则：选择器列表逐项成规则，继承上下文的来源、层、条件与作用域。
    fn push_style_rule(
        &mut self,
        list: Vec<Complex>,
        mut decls: Vec<Declaration>,
        ctx: &stylesheet::SheetCtx<'_>,
    ) {
        if decls.is_empty() {
            return;
        }
        if ctx.origin == Origin::Author && self.resource_root.host_images() {
            self.record_image_urls(&mut decls, ctx.css_dir);
        }
        for sel in list {
            let pseudo = match &sel.pseudo_element {
                None => None,
                Some(pe) => match Pseudo::from_element(pe) {
                    Some(p) => Some(p),
                    // 合法但本引擎不生成盒的伪元素：规则保留语义上的合法性，但无处可用。
                    None => continue,
                },
            };
            let order = self.next_order;
            self.next_order += 1;
            let rule_idx = self.rules.len();
            self.rule_index.add(pseudo, rule_idx, &sel);
            self.rules.push(StyleRule {
                conds: ctx.conds.clone(),
                scope: ctx.scope,
                origin: ctx.origin,
                layer: ctx.layer,
                order,
                selector: sel,
                decls: decls.clone(),
            });
        }
    }

    /// 沿 [`RuleIndex`] 遍历当前元素在 `pseudo` 槽下可能命中的候选规则；回调返回 `false` 时提前终止。
    fn visit_candidate_rules<'s>(
        &'s self,
        dom: &DomTree,
        id: NodeId,
        pseudo: Option<Pseudo>,
        mut f: impl FnMut(&'s StyleRule) -> bool,
    ) {
        let Some(bucket) = self.rule_index.bucket(pseudo) else {
            return;
        };
        bucket.visit_candidates(dom, id, |idx| f(&self.rules[idx]));
    }

    /// 规则是否作用于元素（伪元素规则由调用方按 `pseudo` 分流）。命中时返回作用域接近度键：
    /// 不在 `@scope` 里为 0，在 `@scope` 里为 `u32::MAX - 到作用域根的代数`（越近越大、越优先）。
    /// `parent_props` 是父元素（伪元素为宿主）的自定义属性，供样式容器查询使用。
    fn rule_applies(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        rule: &StyleRule,
        parent_props: &BTreeMap<String, String>,
    ) -> Option<u32> {
        if rule.conds.iter().any(|&c| !tree.media_ok[c]) {
            return None;
        }
        let proximity = match rule.scope {
            None => {
                let env = MatchEnv {
                    scope: None,
                    quirks: self.quirks,
                };
                matches_selector(tree.dom, id, &rule.selector, &env).then_some(0)?
            }
            Some(sid) => {
                let hops = css_scope::match_scoped(
                    tree.dom,
                    &self.scopes,
                    sid,
                    id,
                    &rule.selector,
                    self.quirks,
                )?;
                u32::MAX - hops.min(u32::MAX - 1)
            }
        };
        // 容器条件最后判定：只有选择器命中时才查容器（也只在这时记下「用到了容器」）。
        for &c in &rule.conds {
            if let stylesheet::RuleCondition::Container(q) = &self.conditions[c] {
                if !tree.containers.matches(q, parent_props) {
                    return None;
                }
            }
        }
        Some(proximity)
    }

    /// 最近一次 [`Self::compute_tree_with_env`] 是否用到了容器查询或容器单位。
    pub fn container_dependent(&self) -> bool {
        self.container_dependent.get()
    }

    /// 为整棵 DOM 树计算所有元素节点的 `ComputedStyle`（传入视口尺寸以求值 `vw` / `vh` / `clamp()`）。
    ///
    /// 根元素从 CSS 初始值出发（`font-size: medium` = 16px、`line-height: normal`）；
    /// 矩阵基准值只经由注入的样式表参与层叠。
    pub fn compute_tree_with_viewport(
        &self,
        dom: &DomTree,
        viewport_w: f64,
        viewport_h: f64,
    ) -> BTreeMap<NodeId, ComputedStyle> {
        self.compute_tree_with_env(
            dom,
            &self.media_env(viewport_w, viewport_h),
            &ContainerSizes::new(),
        )
    }

    /// 同 [`Self::compute_tree_with_viewport`]，但媒体查询按完整的 [`MediaEnv`] 求值，容器查询与
    /// 容器单位按上一轮排版测得的 `containers` 求值（首轮传空表）。调用后用
    /// [`Self::container_dependent`] 判断是否需要排版后再算一轮。
    pub fn compute_tree_with_env(
        &self,
        dom: &DomTree,
        env: &MediaEnv,
        containers: &ContainerSizes,
    ) -> BTreeMap<NodeId, ComputedStyle> {
        let (viewport_w, viewport_h) = (env.width, env.height);
        let media_ok = self.media_results(env);
        let layer_ranks = self.layers.ranks();
        let cq = container_query::CascadeContainers::new(containers, viewport_w, viewport_h);
        let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        if let Some(root) = dom.document_element() {
            let mut root_style =
                ComputedStyle::root_default(INITIAL_FONT_SIZE_PX, LineHeight::Normal);
            // 初始样式的使用配色取页面配色（Blink `InitialStyleBuilderForElement`），
            // 根元素未写 color-scheme 时由此继承。
            let page_scheme = color_scheme::page_flags(dom);
            root_style.dark_scheme = page_scheme.used_dark();
            let anim = animation::TreeState::from_dom(dom);
            let tree = CascadeTree {
                dom,
                viewport_w,
                viewport_h,
                page_scheme,
                anim: &anim,
                media_ok: &media_ok,
                layer_ranks: &layer_ranks,
                containers: &cq,
                first_line: FirstLinePass::Off,
            };
            self.compute_branch(&tree, root, &root_style, INITIAL_FONT_SIZE_PX, &mut styles);
            if self.scripting {
                // 启用脚本的文档里 noscript 不生成盒（内容是原始文本），等同于计算值 display: none。
                for node in &dom.nodes {
                    if dom.tag_name(node.id) == Some("noscript") {
                        if let Some(style) = styles.get_mut(&node.id) {
                            style.display = Display::None;
                        }
                    }
                }
            }
            list_ordinal::number_items(dom, &mut styles);
            let map = self.counter_style_map(&media_ok, &layer_ranks);
            if styles.values().any(|s| {
                s.generated
                    .iter()
                    .any(|(_, _, v)| v.counter_content.is_some())
            }) {
                counters::resolve(dom, root, &mut styles, &map);
            }
            // 计数器标记文字：列表项序号按其 list-style-type 的计数器样式生成。
            for style in styles.values_mut() {
                if style.display != Display::ListItem {
                    continue;
                }
                if let ListStyleType::Counter(name) = &style.list_style_type {
                    style.marker_counter = Some(map.marker_text(name, style.marker_ordinal));
                }
            }
        }
        self.container_dependent.set(cq.used.get());
        styles
    }

    /// 当前视口下生效的 `@counter-style` 规则组成的样式表。同名规则按
    /// (层, 出现顺序) 取胜者：未分层规则排在全部具名层之后（CSS Cascade 5 §6.4）。
    fn counter_style_map(
        &self,
        media_ok: &[bool],
        layer_ranks: &[u32],
    ) -> crate::counter_style::CounterStyleMap {
        let mut active: Vec<(u32, usize, &crate::counter_style::CounterStyleRule)> = self
            .counter_styles
            .iter()
            .enumerate()
            .filter(|(_, (conds, _, _))| conds.iter().all(|&c| media_ok[c]))
            .map(|(order, (_, layer, rule))| {
                (
                    cascade_layers::LayerTree::rank_of(layer_ranks, *layer),
                    order,
                    rule,
                )
            })
            .collect();
        active.sort_by_key(|&(layer, order, _)| (layer, order));
        crate::counter_style::CounterStyleMap::with_rules(active.into_iter().map(|(_, _, r)| r))
    }

    /// 参考端环境下的媒体查询环境（见 [`MediaEnv::reference`]）。
    pub(crate) fn media_env(&self, viewport_w: f64, viewport_h: f64) -> MediaEnv {
        Self::document_media_env(viewport_w, viewport_h, self.device_pixel_ratio)
            .with_pointers(self.pointers)
    }

    /// 文档的媒体查询环境：样式级联（[`Self::media_env`]）与脚本的 `matchMedia`
    /// （`script_layout.rs` 的 `LayoutProvider::match_media`）共用这一个构造，视口、DPR 与各项偏好同源。
    pub(crate) fn document_media_env(
        viewport_w: f64,
        viewport_h: f64,
        device_pixel_ratio: f64,
    ) -> MediaEnv {
        MediaEnv::reference(viewport_w, viewport_h, device_pixel_ratio)
    }

    /// 每个条件编号在 `env` 下的媒体查询结果。媒体查询只在这里求值（`@media`、`@import` 与
    /// `<style media>` 的媒体列表；`@page`、`@keyframes`、`@counter-style` 同样经条件编号引用）；
    /// 容器条件恒为真，逐元素另判。
    fn media_results(&self, env: &MediaEnv) -> Vec<bool> {
        self.conditions
            .iter()
            .map(|c| match c {
                stylesheet::RuleCondition::Media(list) => list.matches(env),
                stylesheet::RuleCondition::Container(_) => true,
            })
            .collect()
    }

    /// 依次级联 `id` 的元素子节点。处在首行重算里时，按文档顺序记下是否已有流内兄弟：
    /// 其后的块子盒不在首个格式化行上（见 [`FirstLinePass`]）。
    fn compute_children(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        style: &ComputedStyle,
        root_font_size: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
    ) {
        let dom = tree.dom;
        let mut child_tree = *tree;
        for &child in &dom.node(id).children {
            if !matches!(dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            self.compute_branch(&child_tree, child, style, root_font_size, out);
            if child_tree.first_line == FirstLinePass::Open
                && out.get(&child).is_some_and(first_line_in_flow)
            {
                child_tree.first_line = FirstLinePass::Closed;
            }
        }
    }

    /// DOM 深度不应乘上单个元素级联的栈帧大小。保存父样式与下一子节点，
    /// 维持进入时压查询容器、退出时算伪元素与实际字号的深度优先顺序。
    fn compute_branch(
        &self,
        tree: &CascadeTree<'_>,
        root: NodeId,
        parent: &ComputedStyle,
        root_fs: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
    ) {
        struct Pending {
            id: NodeId,
            style: ComputedStyle,
            units: Option<FontUnits>,
            root_fs: f64,
            pushed: bool,
            pass: FirstLinePass,
            next: usize,
        }
        let enter =
            |id: NodeId, parent: &ComputedStyle, root_fs: f64, pass: FirstLinePass| -> Pending {
                let mut units = None;
                let (_, style) = self
                    .cascade_one(tree, id, parent, root_fs, &mut units, None)
                    .expect("普通元素总有计算样式");
                let is_root = tree.dom.document_element() == Some(id);
                let root_fs = if is_root { style.font_size } else { root_fs };
                let pushed = tree.containers.push(id, &style, is_root);
                let next = if pass.descends(&style) {
                    0
                } else {
                    tree.dom.node(id).children.len()
                };
                Pending {
                    id,
                    style,
                    units,
                    root_fs,
                    pushed,
                    pass,
                    next,
                }
            };
        let mut stack = vec![enter(root, parent, root_fs, tree.first_line)];
        while let Some(top) = stack.last_mut() {
            let children = &tree.dom.node(top.id).children;
            if let Some(&child) = children.get(top.next) {
                top.next += 1;
                if tree.dom.tag_name(child).is_some() {
                    let item = enter(child, &top.style, top.root_fs, top.pass);
                    stack.push(item);
                }
                continue;
            }
            let Pending {
                id,
                mut style,
                units,
                root_fs: cur_root_fs,
                pushed,
                ..
            } = stack.pop().expect("当前元素已入栈");
            // 伪元素以宿主为继承来源，独立级联，不复制宿主的行内声明。
            if style.display != Display::None
                && !matches!(
                    tree.dom.tag_name(id),
                    Some("img" | "br" | "input" | "iframe" | "video")
                )
            {
                // ::marker 样式和内容均在排版时解析，不向文档树添加节点。
                for kind in [Pseudo::Before, Pseudo::After, Pseudo::Marker] {
                    if kind == Pseudo::Marker && style.display != Display::ListItem {
                        continue;
                    }
                    if self.has_pseudo_rule(tree, id, kind, &style.custom_props) {
                        if let Some((text, computed)) =
                            self.compute_pseudo(tree, id, &style, cur_root_fs, kind)
                        {
                            style.generated.push((kind, text, computed));
                        }
                    }
                }
            }
            if style.display != Display::None
                && forms::Kind::of(tree.dom, id) == Some(forms::Kind::File)
            {
                if let Some((text, computed)) =
                    self.compute_pseudo(tree, id, &style, cur_root_fs, Pseudo::FileSelectorButton)
                {
                    style
                        .generated
                        .push((Pseudo::FileSelectorButton, text, computed));
                }
            }
            // ::placeholder、::first-line（含首行派生样式）与 ::first-letter。
            // 首行派生样式的重算里不再处理后代自己的行伪元素（见 `FirstLinePass`）。
            if tree.first_line == FirstLinePass::Off {
                self.compute_line_pseudos(tree, id, &mut style, cur_root_fs, out);
            }

            if pushed {
                tree.containers.pop();
            }
            self.apply_used_values(&mut style, units);
            if let Some(parent) = stack.last_mut() {
                if parent.pass == FirstLinePass::Open && first_line_in_flow(&style) {
                    parent.pass = FirstLinePass::Closed;
                }
            }
            out.insert(id, style);
        }
    }

    fn apply_used_values(&self, style: &mut ComputedStyle, units: Option<FontUnits>) {
        // 实际字号与计算值分离，不能把校正后的尺寸再应用给后代或 em。
        if style.font_size_adjust.is_some() {
            style.font_size = units
                .unwrap_or_else(|| FontUnits::new(style, &self.fonts))
                .used_size;
        }
        if let Some(weight) = style.weight_axis {
            style.font_weight = weight;
        }
        if style.legacy_break_word {
            style.overflow_wrap = OverflowWrap::Anywhere;
        }
    }

    fn compute_pseudo(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        parent: &ComputedStyle,
        root_fs: f64,
        kind: Pseudo,
    ) -> Option<(generated::Text, ComputedStyle)> {
        self.cascade_one(tree, id, parent, root_fs, &mut None, Some(kind))
    }

    fn cascade_one(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        parent_style: &ComputedStyle,
        root_font_size: f64,
        deferred_units: &mut Option<FontUnits>,
        pseudo: Option<Pseudo>,
    ) -> Option<(generated::Text, ComputedStyle)> {
        let CascadeTree {
            dom,
            viewport_w,
            viewport_h,
            page_scheme,
            anim,
            ..
        } = *tree;
        let is_root = pseudo.is_none() && dom.document_element() == Some(id);
        let mut style = if is_root {
            parent_style.clone()
        } else {
            ComputedStyle::inherit_from(parent_style)
        };

        // 正文层按有效语言启用句读悬挂，元素自身的级联声明在后面覆盖。
        if pseudo.is_none()
            && !style.hanging_punctuation_specified
            && matches!(dom.tag_name(id), Some("p" | "li" | "blockquote" | "dd"))
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            style.hanging_punctuation.allow_end = dom.effective_lang(id).is_some_and(|lang| {
                let primary = lang.split(['-', '_']).next().unwrap_or_default();
                ["zh", "ja", "ko"]
                    .iter()
                    .any(|tag| primary.eq_ignore_ascii_case(tag))
            });
        }

        // HTML 旧式 font 呈现提示优先级低于作者样式。字号按 UA 中号计算，
        // 与根元素或祖先的 CSS 字号无关。伪元素只通过继承获得宿主的最终值。
        // 字号提示是关键字（size=3 即 medium），按层叠后的族查表，见下方字号求值。
        let mut declared_keyword = false;
        if pseudo.is_none() && dom.tag_name(id) == Some("font") {
            if let Some(keyword) = dom.attr(id, "size").and_then(legacy_font_size) {
                style.font_size_origin = font_size::SizeOrigin::keyword(keyword);
                declared_keyword = true;
            }
            if let Some(color) = dom.attr(id, "color").and_then(parse_color) {
                style.color = color;
            }
        }

        // HTML §15.4.3：img / iframe 的 width、height 属性映射为 CSS 尺寸提示；
        // canvas 的同名属性是位图固有尺寸，在 images.rs 里读取。最外层 svg 的同名属性是
        // SVG 呈现属性（可带单位与 em），随下面的呈现属性声明进入层叠，见 svg_style.rs。
        if matches!(dom.tag_name(id), Some("img" | "iframe" | "video")) {
            for (name, dimension) in [("width", &mut style.width), ("height", &mut style.height)] {
                if let Some(value) = dom.attr(id, name).and_then(crate::images::hint) {
                    *dimension = value;
                }
            }
        }

        // 处理 HTML `dir="rtl" | "ltr"` 呈现属性（优先级等同低层作者提示，会被 CSS direction 覆盖）。
        if let Some(dir) = dom.attr(id, "dir").filter(|_| pseudo.is_none()) {
            if dir.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if dir.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }
        // `dir=auto` 与不带 dir 的 `<bdi>` 按 HTML「方向性」算法取内容首个强字符，
        // 再按 Chromium html.css 设置 `unicode-bidi` 的 UA 初值（会被作者样式覆盖）。
        if pseudo.is_none() {
            crate::writing_modes::apply_html_bidi_defaults(dom, id, &mut style);
        }

        // CSS Cascade 5/6 §6：每条声明独立按
        // (priority_band, layer_rank, specificity, scope_proximity, order, decl_idx) 排序。
        // CSS Cascade 6 §6.1：作用域接近度排在特异性之后、出现顺序之前（Blink
        // `CascadePriority` 同序）。不在 @scope 里为 0，否则离作用域根越近越大（见 rule_applies）。
        // priority_band 见 BAND_* 常量：UA 普通 < 作者普通 < 行内普通 < 动画 < 作者 !important
        // < 行内 !important < UA !important < 过渡。
        // SVG 呈现属性：作者层、最低层级、特异性 0，排在所有作者规则之前（CSS Cascade 5 §6.4.1）。
        // 先于样式表规则入流，稳定排序保证与同键规则相等时仍在前面。
        let svg_hints = if pseudo.is_none() {
            svg_style::presentation(dom, id)
        } else {
            Vec::new()
        };
        let mut decl_stream: Vec<(DeclKey, &str, &str)> = Vec::new();
        for (di, (key, value)) in svg_hints.iter().enumerate() {
            decl_stream.push((
                (BAND_AUTHOR, PRESENTATIONAL_HINT_LAYER, (0, 0, 0), 0, 0, di),
                key,
                value.as_str(),
            ));
        }
        self.visit_candidate_rules(dom, id, pseudo, |rule| {
            if let Some(proximity) = self.rule_applies(tree, id, rule, &parent_style.custom_props) {
                let sp = rule.selector.specificity;
                let rank = cascade_layers::LayerTree::rank_of(tree.layer_ranks, rule.layer);
                for (di, d) in rule.decls.iter().enumerate() {
                    let (band, layer_rank) = rule_band(rule.origin, d.important, rank);
                    decl_stream.push((
                        (
                            band,
                            layer_rank,
                            (sp.0, sp.1, sp.2),
                            proximity,
                            rule.order,
                            di,
                        ),
                        d.key.as_str(),
                        d.value.as_str(),
                    ));
                }
            }
            true
        });
        let inline_decls = dom
            .attr(id, "style")
            .filter(|_| pseudo.is_none())
            .map(parse_declarations)
            .unwrap_or_default();
        for (di, d) in inline_decls.iter().enumerate() {
            let band = if d.important {
                BAND_INLINE_IMPORTANT
            } else {
                BAND_INLINE
            };
            decl_stream.push((
                (band, UNLAYERED, (0, 0, 0), 0, usize::MAX, di),
                d.key.as_str(),
                d.value.as_str(),
            ));
        }
        // HTML §15.3.8 表格与 `<img align>` 的呈现提示：作者来源、特异性零、排在所有作者声明之前。
        let table_hints = if pseudo.is_none() {
            table_hints::hints(dom, id)
        } else {
            Vec::new()
        };
        for (di, (key, value)) in table_hints.iter().enumerate() {
            decl_stream.push((
                (BAND_AUTHOR, PRESENTATIONAL_HINT_LAYER, (0, 0, 0), 0, 0, di),
                *key,
                value.as_str(),
            ));
        }
        if self.quirks && pseudo.is_none() {
            let (start, end) = quirks::margins(dom, id);
            // 排在 UA 普通声明末尾，优先级低于所有作者层，包括同值的显式 1em。
            let key: DeclKey = (BAND_UA, UNLAYERED, (0, 0, 2), 0, usize::MAX, 0);
            if start {
                decl_stream.push((key, "margin-block-start", "0"));
            }
            if end {
                decl_stream.push((key, "margin-block-end", "0"));
            }
            // quirks.css 追加在 html.css 之后：UA 普通声明，顺序在全部 html.css 规则之后。
            for (di, (specificity, rule, k, v)) in
                quirks_sheet::declarations(dom, id).into_iter().enumerate()
            {
                decl_stream.push((
                    (
                        BAND_UA,
                        UNLAYERED,
                        specificity,
                        0,
                        usize::MAX / 2 + rule,
                        di,
                    ),
                    k,
                    v,
                ));
            }
        }
        unsupported::matched(&decl_stream);
        decl_stream.sort_by_key(|&(key, _, _)| key);
        // Blink `ValidPropertyFilter`：::first-line / ::first-letter / ::marker / ::selection
        // 规则只保留各自可用的属性子集（pseudo_style.rs）。
        if let Some(kind) = pseudo {
            decl_stream.retain(|&(_, key, _)| pseudo_style::allows(kind, key));
        }

        // 第一遍：自定义属性 `--*` 的级联（关键字、回滚、`@property` 注册、成环与计算期无效，
        // 见 custom_props.rs）。
        let custom_decls: Vec<custom_props::CustomDecl<'_>> = decl_stream
            .iter()
            .filter(|(_, k, _)| k.starts_with("--"))
            .map(|&((band, layer_rank, ..), k, v)| (band, layer_rank, k, v))
            .collect();
        let registered_lengths = custom_props::cascade(
            &custom_decls,
            &parent_style.custom_props,
            &self.registry,
            &mut style.custom_props,
        );
        // 普通属性的 `var()` 在计算期替换；`revert` / `revert-layer` 与计算期无效（按 unset）
        // 在这里回滚（cascade_fixup.rs）。后续各遍拿到的都是替换后的值。
        let mut substituted: Vec<String> = Vec::new();
        let mut decl_stream = cascade_fixup::finalize(
            &decl_stream,
            &style.custom_props,
            &self.registry,
            &mut substituted,
            |k: &DeclKey| (k.0, k.1),
        );

        // CSS Fonts 4 §2.8：含 `var()` 的 `font` 简写是 pending-substitution 值，解析期没有展开
        // （font_shorthand.rs）；自定义属性已就绪，这里代入后再展开成长属性，沿用简写的层叠位置。
        let font_expanded: Vec<(DeclKey, &'static str, String)> = decl_stream
            .iter()
            .filter(|&&(_, k, _)| k == "font")
            .filter_map(|&(key, _, raw)| {
                font_shorthand::expand(&resolve_vars(raw, &style.custom_props)).map(|l| (key, l))
            })
            .flat_map(|(key, l)| l.into_iter().map(move |(k, v)| (key, k, v)))
            .collect();
        if decl_stream.iter().any(|&(_, k, _)| k == "font") {
            decl_stream.retain(|&(_, k, _)| k != "font");
            decl_stream.extend(
                font_expanded
                    .iter()
                    .map(|(key, k, v)| (*key, *k, v.as_str())),
            );
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }

        // CSS Animations / Transitions / Web Animations：取样结果作为动画来源与过渡来源的声明插回级联。
        let animated = self.animated_declarations(
            AnimationTarget {
                anim,
                media_ok: tree.media_ok,
                id,
                pseudo,
            },
            &decl_stream,
            &style,
            parent_style,
        );
        for (i, (band, k, v)) in animated.iter().enumerate() {
            if k.starts_with("--") {
                std::sync::Arc::make_mut(&mut style.custom_props).insert(k.clone(), v.clone());
            } else {
                decl_stream.push((
                    (*band, UNLAYERED, (0, 0, 0), 0, usize::MAX, i),
                    k.as_str(),
                    v.as_str(),
                ));
            }
        }
        if !animated.is_empty() {
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }

        // 第二遍：先应用 `font-size`、`writing-mode`、`direction`，使后续 `em` 与逻辑属性基于最终值计算。
        // 主题属性先于 UA 控件颜色求值，普通作者色仍按原有级联顺序处理。
        for &(_, key, raw) in &decl_stream {
            if key == "color-scheme" {
                if let Some(dark) = color_scheme::used_dark(
                    &resolve_vars(raw, &style.custom_props),
                    parent_style.dark_scheme,
                    page_scheme,
                ) {
                    style.dark_scheme = dark;
                }
            }
        }
        // light-dark() 与系统颜色按本元素的使用配色解析（Blink `UsedColorScheme()`）。
        color_parse::set_dark_scheme(style.dark_scheme);
        // 根元素的 color 初值随配色变化（Blink `DocumentElementUserAgentDeclarations` 的
        // `CSSInitialColorValue`，`InitialColorForColorScheme`），优先级低于一切样式表。
        if is_root {
            style.color = initial_color(style.dark_scheme);
            style.color_exact = None;
        }
        // HTML 链接默认颜色跟随元素的 color-scheme，作者显式颜色仍按后续正常级联覆盖。
        if pseudo.is_none() && is_hyperlink(dom, id) {
            style.color = if style.dark_scheme {
                [158, 158, 255, 255]
            } else {
                [0, 0, 238, 255]
            };
        }
        // 表单控件：按类型与状态注入 UA 声明（html.css / linux.css 中带属性选择器的规则），
        // 排在 UA 标签规则之后、作者声明之前，再记录外观是否被作者样式接手。
        let control = if pseudo.is_none() {
            forms::Kind::of(dom, id)
        } else {
            None
        };
        if let Some(kind) = control {
            let disabled = button::disabled(dom, id);
            for (i, (important, key, value)) in
                forms::ua_declarations(kind, style.dark_scheme, disabled)
                    .into_iter()
                    .enumerate()
            {
                let band = if important {
                    BAND_UA_IMPORTANT
                } else {
                    BAND_UA
                };
                decl_stream.push((
                    (band, UNLAYERED, (0, 1, 1), 0, usize::MAX - 1, i),
                    key,
                    value,
                ));
            }
            decl_stream.sort_by_key(|&(key, _, _)| key);
            forms::init(
                &mut style,
                dom,
                id,
                kind,
                decl_stream.iter().filter_map(|&((band, ..), key, val)| {
                    is_author_band(band).then_some((key, val))
                }),
            );
        }
        // 列表框里的 option / optgroup / hr：按配色、禁用与选中状态注入 UA 声明
        // （html.css `select:-internal-list-box ...` 一组规则）。
        if pseudo.is_none() && matches!(dom.tag_name(id), Some("option" | "optgroup" | "hr")) {
            let items = forms::listbox_item_declarations(dom, id, style.dark_scheme);
            if !items.is_empty() {
                for (i, (important, key, value)) in items.into_iter().enumerate() {
                    let band = if important {
                        BAND_UA_IMPORTANT
                    } else {
                        BAND_UA
                    };
                    decl_stream.push((
                        (band, UNLAYERED, (0, 2, 2), 0, usize::MAX - 1, i),
                        key,
                        value,
                    ));
                }
                decl_stream.sort_by_key(|&(key, _, _)| key);
            }
        }
        // file 输入的上传按钮是 UA 影子里的 `<input type=button>`：先注入它的 UA 声明
        // （html.css 的 input[type=button] 一组与 `::-webkit-file-upload-button`），再和按钮一样
        // 按作者声明决定原生主题是否让位。作者规则经 `::file-selector-button` /
        // `::-webkit-file-upload-button` 命中（rule.pseudo 与本次级联的 pseudo 相同）。
        let file_button = pseudo == Some(Pseudo::FileSelectorButton);
        if file_button {
            let disabled = button::disabled(dom, id);
            for (i, (key, value)) in forms::file_button_declarations(style.dark_scheme, disabled)
                .into_iter()
                .enumerate()
            {
                decl_stream.push((
                    (BAND_UA, UNLAYERED, (0, 1, 1), 0, usize::MAX - 1, i),
                    key,
                    value,
                ));
            }
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }
        if file_button
            || pseudo.is_none()
                && (dom.tag_name(id) == Some("button")
                    || matches!(control, Some(forms::Kind::InputButton | forms::Kind::Color)))
        {
            // color 输入是 kSquareButton 外观：与按钮共用 NativeThemeBase::PaintButton 与 ButtonFace 配色。
            button::Button::init(
                &mut style,
                dom,
                id,
                decl_stream.iter().filter_map(|&((band, ..), key, val)| {
                    is_author_band(band).then_some((key, val))
                }),
            );
        }
        let parent_fs = parent_style.font_size;
        let early_ctx = LengthContext {
            em: parent_fs,
            root_fs: root_font_size,
            viewport_w,
            viewport_h,
            percent_base: None,
        };
        for &(_, k, raw_v) in &decl_stream {
            match k {
                "font-size" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    let resolved: std::borrow::Cow<'_, str> = if has_metric_unit(&resolved) {
                        std::borrow::Cow::Owned(
                            FontUnits::new(parent_style, &self.fonts).resolve(&resolved),
                        )
                    } else {
                        resolved
                    };
                    let resolved = tree
                        .containers
                        .resolve_units(&resolved, !parent_style.writing_mode.is_vertical());
                    let t = resolved.trim();
                    if t.eq_ignore_ascii_case("inherit") || t.eq_ignore_ascii_case("unset") {
                        style.font_size = parent_fs;
                        style.font_size_origin = parent_style.font_size_origin;
                        declared_keyword = false;
                    } else if let Some(keyword) = font_size::Keyword::parse(t).or_else(|| {
                        t.eq_ignore_ascii_case("initial")
                            .then_some(font_size::Keyword::MEDIUM)
                    }) {
                        style.font_size_origin = font_size::SizeOrigin::keyword(keyword);
                        declared_keyword = true;
                    } else if let Some(px) = parse_font_size(t, parent_fs, early_ctx) {
                        // `Exact` 默认后端保留双精度计算字号；归档浏览器后端模拟 Blink 保存为单精度 float。
                        style.font_size = if crate::glyph_metrics::backend()
                            == crate::glyph_metrics::GlyphMetricsBackend::Exact
                        {
                            px.min(f64::from(crate::fonts::MAXIMUM_ALLOWED_FONT_SIZE))
                        } else {
                            f64::from((px as f32).min(crate::fonts::MAXIMUM_ALLOWED_FONT_SIZE))
                        };
                        // ch / ex 已换算成 px，「是否跟随父字号」按换算前的写法判断。
                        let source = resolve_vars(raw_v, &style.custom_props);
                        let relative = font_size::is_font_relative_length(&source)
                            || source.trim().ends_with('%')
                            || ["larger", "smaller"]
                                .iter()
                                .any(|k| source.trim().eq_ignore_ascii_case(k));
                        style.font_size_origin =
                            font_size::SizeOrigin::derived(parent_style.font_size_origin, relative);
                        declared_keyword = false;
                    }
                }
                "font-family"
                | "font-weight"
                | "font-size-adjust"
                | "font-variation-settings"
                | "color" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    apply_declaration(&mut style, parent_style, k, &resolved, early_ctx);
                }
                "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    let trimmed = resolved.trim();
                    if let Some((wm, sideways)) = crate::writing_modes::parse_writing_mode(trimmed)
                    {
                        style.writing_mode = wm;
                        style.sideways = sideways;
                    } else if trimmed.eq_ignore_ascii_case("initial") {
                        style.writing_mode = WritingMode::HorizontalTb;
                        style.sideways = false;
                    } else if trimmed.eq_ignore_ascii_case("inherit")
                        || trimmed.eq_ignore_ascii_case("unset")
                    {
                        style.writing_mode = parent_style.writing_mode;
                        style.sideways = parent_style.sideways;
                    }
                }
                "direction" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    let val = resolved.trim();
                    if val.eq_ignore_ascii_case("rtl") {
                        style.direction = Direction::Rtl;
                    } else if val.eq_ignore_ascii_case("ltr") {
                        style.direction = Direction::Ltr;
                    } else if val.eq_ignore_ascii_case("inherit") {
                        style.direction = parent_style.direction;
                    }
                }
                _ => {}
            }
        }

        style.font_size = if crate::glyph_metrics::backend()
            == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            font_size::resolve_f64(
                style.font_size,
                style.font_size_origin,
                declared_keyword,
                style.font_monospace,
                parent_style.font_monospace,
                self.quirks,
            )
        } else {
            f64::from(font_size::resolve(
                style.font_size as f32,
                style.font_size_origin,
                declared_keyword,
                style.font_monospace,
                parent_style.font_monospace,
                self.quirks,
            ))
        };

        let cur_root_fs = if is_root {
            style.font_size
        } else {
            root_font_size
        };
        let len_ctx = LengthContext {
            em: style.font_size,
            root_fs: cur_root_fs,
            viewport_w,
            viewport_h,
            percent_base: None,
        };
        // 注册为长度类语法的自定义属性：字号确定后把相对长度换成 px 计算值，再向下继承。
        if !registered_lengths.is_empty() {
            custom_props::absolutize(
                std::sync::Arc::make_mut(&mut style.custom_props),
                &registered_lengths,
                &self.registry,
                len_ctx,
            );
        }

        // 第三遍：先用字体度量换算 ch/ex，再求值边距、宽度和数学表达式。
        let mut units = None;
        for &((band, ..), k, raw_v) in &decl_stream {
            if !matches!(
                k,
                "font-size"
                    | "writing-mode"
                    | "-epub-writing-mode"
                    | "-webkit-writing-mode"
                    | "direction"
                    | "font-family"
                    | "font-weight"
                    | "font-variation-settings"
                    | "font-size-adjust"
                    | "color"
            ) && !k.starts_with("--")
            {
                let mut resolved = resolve_vars(raw_v, &style.custom_props);
                if has_metric_unit(&resolved) {
                    let metrics = units.get_or_insert_with(|| FontUnits::new(&style, &self.fonts));
                    resolved = std::borrow::Cow::Owned(metrics.resolve(&resolved));
                }
                // 容器查询单位按最近的合格容器换成 px（container_query.rs）。
                let resolved = tree
                    .containers
                    .resolve_units(&resolved, !style.writing_mode.is_vertical());
                apply_declaration(&mut style, parent_style, k, &resolved, len_ctx);
                if band == BAND_UA && k == "border" {
                    if let Some(button) = style.button {
                        button.border(&mut style);
                    }
                }
            }
        }

        if style.display == Display::Contents && pseudo.is_none() {
            style.display = contents_display(dom, id, is_root);
        }
        style.finish_box_values(parent_style);
        // LayoutTheme::AdjustStyle：控件的显示类型、内边距 / 边框重置与行高锁定。
        forms::adjust(&mut style);
        style.resolve_box_colors();
        // CSS Display §2.7：绝对/固定定位会把行内外部显示类型块化。这里在级联
        // 结束后统一处理，伪元素和普通元素的 transform 判定才与实际定位盒一致。
        style.original_display_inline = matches!(
            style.display,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::Ruby
        );
        if style.position.out_of_flow() {
            style.display = match style.display {
                Display::Inline | Display::InlineBlock => Display::Block,
                Display::InlineFlex => Display::Flex,
                other => other,
            };
        }
        let parent_blockifies =
            (matches!(parent_style.display, Display::Flex | Display::InlineFlex)
                && !parent_style.overflow_ext.legacy_flex)
                || parent_style.grid.active;
        style.table.blockified = !matches!(style.table.role, TableRole::Other | TableRole::Table)
            && (style.float != FloatSide::None
                || style.position.out_of_flow()
                || is_root
                || parent_blockifies);
        if let LengthOrAuto::Px(ref mut v) = style.width {
            *v = quantize(*v);
        }
        if let LengthOrAuto::Px(ref mut v) = style.height {
            *v = quantize(*v);
        }
        if let LengthOrAuto::Px(ref mut v) = style.flex_basis {
            *v = quantize(*v);
        }
        if let MinSize::Px(ref mut v) = style.min_width {
            *v = quantize(*v);
        }
        if let MinSize::Px(ref mut v) = style.min_height {
            *v = quantize(*v);
        }
        if let MaxSize::Px(ref mut v) = style.max_width {
            *v = quantize(*v);
        }
        if let MaxSize::Px(ref mut v) = style.max_height {
            *v = quantize(*v);
        }
        style.gap = quantize(style.gap);
        style.row_gap = quantize(style.row_gap);

        // 子元素继承计算值，实际字号等校正推迟到该元素出栈时。
        if pseudo.is_none() {
            *deferred_units = units;
            return Some((generated::Text::default(), style));
        }
        self.apply_used_values(&mut style, units);
        if pseudo == Some(Pseudo::FileSelectorButton) {
            // 影子按钮没有生成内容，文字由 forms 影子展开写入。
            return Some((generated::Text::default(), style));
        }
        let value = decl_stream
            .iter()
            .rev()
            .find(|(_, k, _)| *k == "content")
            .map(|(_, _, v)| *v);
        let raw = resolve_vars(value.unwrap_or("normal"), &style.custom_props);
        if pseudo == Some(Pseudo::FirstLetter) {
            if let Some(value) = decl_stream
                .iter()
                .rev()
                .find(|(_, k, _)| *k == "initial-letter")
                .and_then(|(_, _, v)| {
                    pseudo_style::parse_initial_letter(&resolve_vars(v, &style.custom_props))
                })
            {
                style.initial_letter = value;
            }
        }
        let text = if !matches!(
            pseudo,
            Some(Pseudo::Before | Pseudo::After | Pseudo::Marker)
        ) {
            // 只有 ::before / ::after / ::marker 带内容；其余伪元素的 content 不适用。
            generated::Text::default()
        } else if pseudo == Some(Pseudo::Marker) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "normal" | "initial" | "unset" => generated::Text::default(),
                "none" => {
                    style.marker_override = true;
                    generated::Text::default()
                }
                _ => {
                    let content = generated::text(&raw, dom, id, &mut generated::Pending)?;
                    style.marker_override = true;
                    content
                }
            }
        } else {
            generated::text(&raw, dom, id, &mut generated::Pending)?
        };
        if generated::needs_resolution(&raw) {
            style.counter_content = Some(raw.into_owned());
        }
        Some((text, style))
    }
}

/// 动画取样的对象：哪棵树（脚本侧动画状态与媒体条件）里的哪个元素 / 伪元素。
struct AnimationTarget<'a> {
    anim: &'a animation::TreeState,
    media_ok: &'a [bool],
    id: NodeId,
    pseudo: Option<Pseudo>,
}

impl StyleEngine {
    /// 元素（或伪元素）上 CSS 动画、脚本动画与脚本触发过渡的取样结果：`(来源段, 属性, 值)`。
    fn animated_declarations(
        &self,
        target: AnimationTarget<'_>,
        decl_stream: &[(DeclKey, &str, &str)],
        style: &ComputedStyle,
        parent: &ComputedStyle,
    ) -> Vec<(u8, String, String)> {
        let AnimationTarget {
            anim,
            media_ok,
            id,
            pseudo,
        } = target;
        let pseudo_name = match pseudo {
            None => "",
            Some(Pseudo::Before) => "::before",
            Some(Pseudo::After) => "::after",
            Some(Pseudo::Marker) => "::marker",
            Some(Pseudo::FileSelectorButton) => "::file-selector-button",
            // 其余伪元素（首行、首字母、占位文字、选区）不运行动画：Blink 只为生成盒的伪元素
            // 建立 `PseudoElement` 并挂动画（`PseudoElement::IsWebExposed` 之外的不暴露）。
            Some(
                Pseudo::FirstLine
                | Pseudo::FirstLetter
                | Pseudo::Placeholder
                | Pseudo::Selection
                | Pseudo::FirstLineInherited,
            ) => return Vec::new(),
        };
        let has_css = decl_stream
            .iter()
            .any(|(_, k, _)| k.starts_with("animation") || k.starts_with("-webkit-animation"));
        if !has_css && !anim.has_script_animations(id) {
            return Vec::new();
        }
        let cascaded: Vec<(u8, &str, String)> = decl_stream
            .iter()
            .map(|&((band, ..), k, v)| (band, k, resolve_vars(v, &style.custom_props).into_owned()))
            .collect();
        let el = animation::Element {
            node: id,
            pseudo: pseudo_name,
            cascaded: &cascaded,
            normal_max: BAND_INLINE,
            current_color: style.color,
            parent_color: parent.color,
            parent_font_size: parent.font_size,
        };
        let media_ok = |conds: &[usize]| conds.iter().all(|&c| media_ok[c]);
        let out = animation::compute(&self.keyframes, &media_ok, anim, &el);
        out.animation
            .into_iter()
            .map(|(k, v)| (BAND_ANIMATION, k, v))
            .chain(
                out.transition
                    .into_iter()
                    .map(|(k, v)| (BAND_TRANSITION, k, v)),
            )
            .collect()
    }
}

/// CSS Fonts 4 §4.5：单点、闭区间与尾部通配符。任一项非法时整条描述符无效。
fn parse_unicode_ranges(value: &str) -> Option<Vec<(u32, u32)>> {
    fn scalar(text: &str) -> Option<u32> {
        if !(1..=6).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(text, 16)
            .ok()
            .filter(|&n| n <= 0x10ffff)
    }
    value
        .split(',')
        .map(|entry| {
            let text = entry.trim();
            let digits = text
                .strip_prefix("U+")
                .or_else(|| text.strip_prefix("u+"))?;
            let (lo, hi) = if let Some((lo, hi)) = digits.split_once('-') {
                (scalar(lo)?, scalar(hi)?)
            } else if digits.ends_with('?') {
                let prefix = digits.trim_end_matches('?');
                let wild = digits.len() - prefix.len();
                if digits.len() > 6 || wild > 5 {
                    return None;
                }
                let start = if prefix.is_empty() {
                    0
                } else {
                    scalar(prefix)?
                };
                let size = 1u32 << (wild * 4);
                (start * size, (start + 1) * size - 1)
            } else {
                let cp = scalar(digits)?;
                (cp, cp)
            };
            (lo <= hi && hi <= 0x10ffff).then_some((lo, hi))
        })
        .collect()
}

/// 按 CSS Fonts 4 §4.3 / §4.5 解析单个 `@font-face` 规则：
/// 依次尝试 `src` 列表中的各个 `url(...)` 候选源，遇到远程 URL、文件缺失或不支持格式时跳过
/// 并尝试下一个源；全部失败时视为该 face 不可用（不注册、不覆盖已有面、不中断文档渲染）。
fn load_font_face_rule(
    body: &str,
    css_dir: &Path,
    root: &crate::local_resource::ResourceRoot,
    verified_dirs: &mut std::collections::HashSet<PathBuf>,
    fonts: &mut FontRegistry,
) {
    let decls = parse_declarations(body);
    let mut family: Option<String> = None;
    let mut src_val: Option<String> = None;
    let mut ranges = Vec::new();
    let mut descriptors: [Option<String>; 3] = [None, None, None];
    for d in decls {
        if let Some(slot) = ["font-weight", "font-stretch", "font-style"]
            .iter()
            .position(|k| d.key == *k)
        {
            descriptors[slot] = Some(d.value);
        } else if d.key == "font-family" {
            let unq = unquote(&d.value);
            if !unq.is_empty() {
                family = Some(unq.to_owned());
            }
        } else if d.key == "src" {
            src_val = Some(d.value);
        } else if d.key == "unicode-range" {
            if let Some(parsed) = parse_unicode_ranges(&d.value) {
                ranges = parsed;
            }
        }
    }
    let (Some(fam), Some(src)) = (family, src_val) else {
        return;
    };
    let [weight, stretch, font_style] = &descriptors;
    let caps = crate::fonts::font_match::FontCapabilities::from_descriptors(
        weight.as_deref(),
        stretch.as_deref(),
        font_style.as_deref(),
    );
    for url in extract_src_urls(&src) {
        if is_data_url(&url) {
            if let Ok(data) = parse_data_url(&url) {
                if fonts
                    .load_bytes_with_capabilities(&fam, data.bytes, &ranges, caps)
                    .is_ok()
                {
                    return;
                }
            }
            unsupported::resource_error();
            continue;
        }
        if is_remote_or_unsupported_scheme(&url) {
            unsupported::denied();
            continue;
        }
        // 本地字体同样限定在资源根之下（UNC、设备路径、根外的文件按加载失败跳过）。
        if root.is_package() {
            let path = resolve_local_path(css_dir, &url);
            if let Some(bytes) = root.bytes(
                crate::local_resource::ResourceKind::Font,
                &path,
                crate::local_resource::MAX_FONT_BYTES,
            ) {
                if fonts
                    .load_bytes_with_capabilities(&fam, bytes, &ranges, caps)
                    .is_ok()
                {
                    return;
                }
                unsupported::resource_error();
            }
            continue;
        }
        let Some((font_path, len, modified)) = root.resolve_with_meta_cached(
            css_dir,
            &url,
            crate::local_resource::MAX_FONT_BYTES,
            verified_dirs,
        ) else {
            continue;
        };
        if fonts
            .load_canonical_file_with_capabilities(&fam, font_path, len, modified, &ranges, caps)
            .is_ok()
        {
            return;
        }
        unsupported::resource_error();
    }
}

/// 纵中横的宽度受当前生效的上、下划线限制。装饰线沿盒树传播，子元素的
/// `none` 不会取消祖先画的线，但行内原子盒只向内部传播它自身的装饰线。
pub(crate) fn has_text_combine_decoration(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
) -> bool {
    let mut current = Some(id);
    while let Some(elem) = current {
        let Some(style) = styles.get(&elem) else {
            break;
        };
        if style.text_underline || style.text_overline {
            return true;
        }
        if style.display == Display::InlineBlock {
            break;
        }
        current = dom.node(elem).parent;
    }
    false
}

/// CSS `font-size` 初始值 `medium`（Chromium 默认 16px）。
const INITIAL_FONT_SIZE_PX: f64 = 16.0;

/// UA 默认样式表核心子集。
///
/// 以 HTML Living Standard §15 Rendering（<https://html.spec.whatwg.org/multipage/rendering.html>）
/// 给出的建议样式为底；该规范 © WHATWG（Apple、Google、Mozilla、Microsoft），许可为 CC-BY-4.0
/// （规范文本）；并入源代码的部分按 WHATWG 声明改用 BSD-3-Clause，见仓库根目录 THIRD_PARTY_NOTICES。
/// 规范没有、或 Chrome 158 取值与规范不同的声明单列为「实测值」规则，取值来自 Chrome for Testing
/// 158 的 `getComputedStyle` 与参考端排版结果。
const UA_STYLESHEET: &str = r#"
head, title, meta, link, style, script, template, rp { display: none; }
/* HTML hidden 状态不生成盒。until-found 需要保留盒，不能按普通 hidden 折叠。 */
[hidden]:not([hidden="until-found" i]) { display: none; }
html, body, div, p, form, ul, ol, h1, h2, h3, h4, h5, h6, section, article, main, header, footer, blockquote, pre, details, summary, hr, figure, figcaption, dl, dt, dd, nav, aside { display: block; }
ul, ol, menu, dir { display: block; margin-block-start: 1em; margin-block-end: 1em; padding-inline-start: 40px; }
ul, menu, dir { list-style-type: disc; }
ol { list-style-type: decimal; }
/* HTML §15.3.7 Lists：嵌套列表去掉块向外边距，无序列表的标记随嵌套层数换成 circle、square。 */
:is(dir, dl, menu, ol, ul) :is(dir, dl, menu, ol, ul) { margin-block-start: 0; margin-block-end: 0; }
:is(dir, menu, ol, ul) :is(dir, menu, ul) { list-style-type: circle; }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul) :is(dir, menu, ul) { list-style-type: square; }
li { display: list-item; }
q::before { content: open-quote; }
q::after { content: close-quote; }
/* HTML §15.3.8 Tables，按属性分组：先是各表格元素的 display，再是盒模型、单元格、对齐与边框色。
   表格自身不设边框色，取 currentcolor（与规范及 Chrome for Testing 158 实测一致）。 */
table { display: table; }
caption { display: table-caption; }
colgroup { display: table-column-group; }
col { display: table-column; }
thead { display: table-header-group; }
tbody { display: table-row-group; }
tfoot { display: table-footer-group; }
tr { display: table-row; }
td, th { display: table-cell; }
table { box-sizing: border-box; border-spacing: 2px; }
td, th { padding: 1px; }
th { font-weight: 700; }
caption { text-align: center; }
thead, tbody, tfoot { vertical-align: middle; }
tr, td, th { vertical-align: inherit; }
thead, tbody, tfoot, tr { border-color: inherit; }
/* 实测值（Chrome for Testing 158）：表头单元格水平居中。 */
th { text-align: center; }
details > summary:first-of-type { display: list-item; list-style-type: disclosure-closed; list-style-position: inside; }
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
/* HTML §15.3.10 Form controls 与 Chromium html.css：表单控件把 letter-spacing / word-spacing /
   text-transform / text-indent 重置为初始值，不从祖先继承。 */
input, select, textarea { display: inline-block; margin: 0; font-size: 13.333333px; font-weight: 400; font-style: normal; line-height: normal; letter-spacing: normal; word-spacing: normal; text-transform: none; text-indent: 0; text-align: start; }
/* button 的内边距、边框与字号为实测值（Chrome for Testing 158：padding 1px 6px、2px outset、13.3333px）。 */
button { display: inline-block; box-sizing: border-box; padding: 1px 6px; border: 2px outset; text-align: center; text-indent: 0; letter-spacing: normal; word-spacing: normal; text-transform: none; font-size: 13.333333px; font-weight: 400; line-height: normal; }
/* Chromium html.css 的 fieldset / legend；ThreeDFace 在浅色配色下为 #efefef（LayoutTheme::DefaultSystemColor）。 */
fieldset { display: block; margin-inline-start: 2px; margin-inline-end: 2px; border: 2px groove #efefef; padding-block-start: 0.35em; padding-block-end: 0.625em; padding-inline-start: 0.75em; padding-inline-end: 0.75em; min-inline-size: min-content; }
legend { display: block; padding-inline-start: 2px; padding-inline-end: 2px; }
/* HTML §15.5.16 The select element：option、optgroup 为块盒，optgroup 加粗，其中的 option 恢复常规字重。 */
option { display: block; }
optgroup { display: block; font-weight: bolder; }
select optgroup option { font-weight: normal; }
/* 实测值（Chrome for Testing 158，列表框 select 内的计算样式）：选项不折行、常规字重、
   最小块向尺寸 1.2em，内边距行内 2px、块末 1px；optgroup 内的选项行内起始缩进 20px。 */
option { white-space: nowrap; font-weight: normal; min-block-size: 1.2em; padding-inline: 2px; padding-block-start: 0; padding-block-end: 1px; }
select optgroup option { padding-inline-start: 20px; }
/* 实测排版（Chrome for Testing 158）：optgroup 里嵌套的 optgroup 不产生盒。 */
select optgroup optgroup { display: none; }
body { margin: 8px; }
p { margin-block-start: 1em; margin-block-end: 1em; }
h1 { font-size: 2em; font-weight: 700; margin-block-start: 0.67em; margin-block-end: 0.67em; }
h2 { font-size: 1.5em; font-weight: 700; margin-block-start: 0.83em; margin-block-end: 0.83em; }
h3 { font-size: 1.17em; font-weight: 700; margin-block-start: 1em; margin-block-end: 1em; }
h4 { font-weight: 700; margin-block-start: 1.33em; margin-block-end: 1.33em; }
h5 { font-size: 0.83em; font-weight: 700; margin-block-start: 1.67em; margin-block-end: 1.67em; }
h6 { font-size: 0.67em; font-weight: 700; margin-block-start: 2.33em; margin-block-end: 2.33em; }
b, strong { font-weight: 700; }
i, em, address, cite, dfn, var { font-style: italic; }
button { font-style: normal; }
small { font-size: smaller; }
sup { font-size: smaller; vertical-align: super; }
sub { font-size: smaller; vertical-align: sub; }
pre { white-space: pre; }
/* Chromium html.css：`pre, xmp, plaintext, listing { margin: 1__qem 0 }`（标准模式下即 1em）。 */
pre, xmp, plaintext, listing { margin-top: 1em; margin-bottom: 1em; }
/* Chromium html.css：这些元素取 monospace 通用族，字号随之按 13/16 重缩放（见 font_size.rs）。 */
pre, xmp, plaintext, listing, tt, code, kbd, samp { font-family: monospace; }
a:any-link, u { text-decoration: underline; }
s, del { text-decoration: line-through; }
ruby, table { text-indent: 0; }
ruby { display: ruby; }
/* CSS Ruby 1：ruby 内的 rt 与 rtc 注音容器默认字号为基文的一半；rtc 内嵌套的 rt 不重复缩小。 */
ruby > rt, ruby > rtc { display: ruby-text; font-size: 50%; }
ruby > rtc > rt { display: inline; font-size: 100%; }
iframe { border: 2px inset; }
video { object-fit: contain; }
/* 实测值（Chrome for Testing 158）：标记用等宽数字，不随列表项做大小写变换。 */
::marker { font-variant-numeric: tabular-nums; text-transform: none; }
/* 实测值（Chrome for Testing 158 的 getComputedStyle(…, '::placeholder')）：占位文字灰色 #757575，
   书写方向与书写模式跟随控件且作者样式不能改；单行输入框里的占位文字不折行、行高 normal、
   溢出裁剪并沿用控件的 text-overflow。 */
::placeholder { color: #757575; writing-mode: inherit !important; direction: inherit !important; }
input::placeholder { white-space: pre; overflow-wrap: normal; line-height: normal !important; overflow: hidden; text-overflow: inherit; }
"#;

fn block_start_idx(wm: WritingMode) -> usize {
    match wm {
        WritingMode::HorizontalTb => 0,
        WritingMode::VerticalRl => 1,
        WritingMode::VerticalLr => 3,
    }
}

fn block_end_idx(wm: WritingMode) -> usize {
    match wm {
        WritingMode::HorizontalTb => 2,
        WritingMode::VerticalRl => 3,
        WritingMode::VerticalLr => 1,
    }
}

fn inline_start_idx(wm: WritingMode, dir: Direction) -> usize {
    match wm {
        WritingMode::HorizontalTb => {
            if dir == Direction::Rtl {
                1
            } else {
                3
            }
        }
        // 竖排行内轴自上而下：rtl 的起点在底边（`sideways-lr` 已由调用方折算成反向）。
        WritingMode::VerticalRl | WritingMode::VerticalLr => {
            if dir == Direction::Rtl {
                2
            } else {
                0
            }
        }
    }
}

fn inline_end_idx(wm: WritingMode, dir: Direction) -> usize {
    match wm {
        WritingMode::HorizontalTb => {
            if dir == Direction::Rtl {
                3
            } else {
                1
            }
        }
        WritingMode::VerticalRl | WritingMode::VerticalLr => {
            if dir == Direction::Rtl {
                0
            } else {
                2
            }
        }
    }
}

/// 元素自身的行内起点物理边（`sideways-lr` 的行内轴自下而上，见 [`crate::writing_modes::inline_axis_direction`]）。
fn inline_start_of(style: &ComputedStyle) -> usize {
    inline_start_idx(
        style.writing_mode,
        crate::writing_modes::inline_axis_direction(style),
    )
}

/// 元素自身的行内终点物理边。
fn inline_end_of(style: &ComputedStyle) -> usize {
    inline_end_idx(
        style.writing_mode,
        crate::writing_modes::inline_axis_direction(style),
    )
}

/// 把一条已解析 `var()` 的声明应用到计算样式上：按属性类别分派给下面的 `apply_*_declaration`，
/// 返回引擎是否支持该属性（不支持的属性直接忽略）。
fn apply_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    let val = value.trim();
    // 图片属性先于 display 类：object-fit 的完整取值在这里解析。
    image_style::apply(style, parent, key, val, ctx)
        || table_style::apply(style, parent, key, val, ctx)
        || visibility::apply(style, parent, key, val)
        || apply_display_declaration(style, parent, key, val)
        || crate::font_features::apply(&mut style.font_variant, &parent.font_variant, key, val)
        || apply_writing_and_font_declaration(style, parent, key, val, ctx)
        || apply_text_declaration(style, parent, key, val, ctx)
        || gradient::apply(style, parent, key, val, ctx)
        || apply_color_declaration(style, parent, key, val)
        || position_style::apply(style, parent, key, val, ctx)
        || stacking_style::apply(style, parent, key, val)
        || overflow_style::apply(style, parent, key, val, ctx)
        || apply_sizing_declaration(style, key, val, ctx)
        || apply_margin_padding_declaration(style, parent, key, val, ctx)
        || apply_border_declaration(style, parent, key, val, ctx)
        || counters::apply(style, key, val)
        || quotes::apply(style, parent, key, val)
        || grid_style::apply(style, parent, key, val, ctx)
        || columns::apply(style, parent, key, val, ctx)
        || hyphenate_style::apply(style, parent, key, val)
        || flex_style::apply(style, parent, key, val, ctx)
        || shape_style::apply(style, parent, key, val, ctx)
        || apply_flex_declaration(style, key, val, ctx)
        || effects::apply(style, parent, key, val, ctx)
        || svg_style::apply(style, parent, key, val, ctx)
        || fx_style::apply(style, parent, key, val, ctx)
        || shadow::apply(style, parent, key, val, ctx)
        || text_shadow::apply(style, parent, key, val, ctx)
        || clip_path::apply(style, parent, key, val, ctx)
        || transform_style::apply(style, parent, key, val, ctx)
        || apply_transform_declaration(style, key, val, ctx)
}

/// `display`、`box-sizing` 与列表标记（CSS Display 3、CSS Box Sizing 3、CSS Lists 3）。返回 `key` 是否属于本类。
fn apply_display_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    match key {
        "float" | "clear" => {
            let side = match val.to_ascii_lowercase().as_str() {
                "left" => FloatSide::Left,
                "right" => FloatSide::Right,
                "inline-start" => {
                    if style.direction == Direction::Ltr {
                        FloatSide::Left
                    } else {
                        FloatSide::Right
                    }
                }
                "inline-end" => {
                    if style.direction == Direction::Ltr {
                        FloatSide::Right
                    } else {
                        FloatSide::Left
                    }
                }
                "none" | "initial" | "unset" => FloatSide::None,
                "both" if key == "clear" => FloatSide::Both,
                "inherit" if key == "clear" => parent.clear,
                "inherit" => parent.float,
                _ => return true,
            };
            if key == "clear" {
                style.clear = side;
            } else {
                style.float = side;
            }
        }
        "display" => {
            style.flow_root = val.eq_ignore_ascii_case("flow-root");
            style.overflow_ext.webkit_box = val.eq_ignore_ascii_case("-webkit-box")
                || val.eq_ignore_ascii_case("-webkit-inline-box");
            style.display = match val.to_ascii_lowercase().as_str() {
                "none" => Display::None,
                "block" | "flow-root" => Display::Block,
                "list-item" => Display::ListItem,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "flex" => Display::Flex,
                "inline-flex" => Display::InlineFlex,
                // 旧式弹性盒：级联结束后再按 -webkit-box-orient / -webkit-line-clamp 调整。
                "-webkit-box" => Display::Flex,
                "-webkit-inline-box" => Display::InlineFlex,
                "grid" | "block grid" => Display::Block,
                "inline-grid" | "inline grid" => Display::InlineBlock,
                "contents" => Display::Contents,
                "ruby" => Display::Ruby,
                "ruby-text" => Display::RubyText,
                _ => return true,
            };
            style.grid.active = matches!(
                val.to_ascii_lowercase().as_str(),
                "grid" | "inline-grid" | "block grid" | "inline grid"
            );
        }
        "box-sizing" => {
            style.box_sizing = match val.to_ascii_lowercase().as_str() {
                "border-box" => BoxSizing::BorderBox,
                "content-box" => BoxSizing::ContentBox,
                _ => style.box_sizing,
            };
        }
        "column-span" | "-webkit-column-span" => {
            style.column_span_all = match val.to_ascii_lowercase().as_str() {
                "none" | "initial" | "unset" => false,
                "all" => true,
                "inherit" => parent.column_span_all,
                _ => return true,
            };
        }
        "list-style" | "list-style-type" => {
            if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.list_style_type = parent.list_style_type.clone();
                style.marker_string.clone_from(&parent.marker_string);
                if key == "list-style" {
                    style.list_style_position = parent.list_style_position;
                    style.list_style_image.clone_from(&parent.list_style_image);
                }
            } else {
                if key == "list-style" {
                    // 简写把未出现的子属性重置为初始值（disc / outside / none）。
                    style.list_style_type = ListStyleType::Disc;
                    style.marker_string = None;
                    style.list_style_position = ListStylePosition::Outside;
                    style.list_style_image = None;
                }
                for token in split_top_level_ws(val) {
                    if key == "list-style" {
                        if let Some(p) = parse_list_style_position(token) {
                            style.list_style_position = p;
                            continue;
                        }
                        if !token.eq_ignore_ascii_case("none") {
                            if let Some(url) = parse_list_style_image(token) {
                                style.list_style_image = url;
                                continue;
                            }
                        }
                    }
                    if let Some(t) = parse_list_style_type(token) {
                        style.list_style_type = t;
                        style.marker_string = None;
                    } else if token.starts_with(['\'', '"']) {
                        if let Some(text) = generated::literal(token) {
                            style.marker_string = Some(text);
                            style.list_style_type = ListStyleType::None;
                        }
                    }
                }
            }
        }
        "list-style-image" => {
            if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.list_style_image.clone_from(&parent.list_style_image);
            } else if val.eq_ignore_ascii_case("initial") {
                style.list_style_image = None;
            } else if let Some(url) = parse_list_style_image(val) {
                style.list_style_image = url;
            }
        }
        "list-style-position" => {
            if let Some(p) = parse_list_style_position(val) {
                style.list_style_position = p;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.list_style_position = parent.list_style_position;
            }
        }
        _ => return false,
    }
    true
}

/// 书写模式、方向与字体（CSS Writing Modes 4、CSS Fonts 4、CSS Inline 3 `line-height`）。返回 `key` 是否属于本类。
fn parse_font_skew(value: &str, inherited: f64) -> Option<f64> {
    let lower = value.to_ascii_lowercase();
    let mut words = lower.split_ascii_whitespace();
    let result = match (words.next()?, words.next()) {
        ("normal" | "initial", None) => 0.,
        ("inherit" | "unset", None) => inherited,
        // Blink 对缺少斜体面的字体使用四分之一 em 的合成倾斜。
        ("italic" | "oblique", None) => 0.25,
        ("oblique", Some(raw)) => {
            let degrees = if raw == "0" {
                0.
            } else {
                let (number, factor) = [
                    ("deg", 1.),
                    ("grad", 0.9),
                    ("rad", 180. / std::f64::consts::PI),
                    ("turn", 360.),
                ]
                .into_iter()
                .find_map(|(unit, k)| raw.strip_suffix(unit).map(|v| (v, k)))?;
                number.parse::<f64>().ok()? * factor
            };
            if !(-90.0..=90.0).contains(&degrees) {
                return None;
            }
            libm::tan(degrees.clamp(-89., 89.).to_radians())
        }
        _ => return None,
    };
    words.next().is_none().then_some(result)
}

fn apply_writing_and_font_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if crate::fonts::font_match::apply_declaration(
        &mut style.font_match,
        &parent.font_match,
        key,
        val,
    ) {
        return true;
    }
    match key {
        "direction" => {
            if val.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if val.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }
        "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => {
            let trimmed = val.trim();
            if let Some((wm, sideways)) = crate::writing_modes::parse_writing_mode(trimmed) {
                style.writing_mode = wm;
                style.sideways = sideways;
            } else if trimmed.eq_ignore_ascii_case("initial") {
                style.writing_mode = WritingMode::HorizontalTb;
                style.sideways = false;
            } else if trimmed.eq_ignore_ascii_case("inherit")
                || trimmed.eq_ignore_ascii_case("unset")
            {
                style.writing_mode = parent.writing_mode;
                style.sideways = parent.sideways;
            }
        }
        "text-orientation" | "-epub-text-orientation" | "-webkit-text-orientation" => {
            if let Some(v) =
                crate::writing_modes::parse_text_orientation(key, val, parent.text_orientation)
            {
                style.text_orientation = v;
            }
        }
        "unicode-bidi" => {
            if let Some(v) = crate::writing_modes::parse_unicode_bidi(val, parent.unicode_bidi) {
                style.unicode_bidi = v;
            }
        }
        "font-family" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.font_family = parent.font_family.clone();
                style.font_monospace = parent.font_monospace;
                return true;
            }
            let tokens = split_top_level(val, b',');
            let stack: Vec<String> = tokens
                .iter()
                .map(|s| unquote(s).to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !stack.is_empty() {
                style.font_family = stack;
                style.font_monospace = font_size::is_monospace(&tokens);
            }
        }
        "font-style" => {
            if let Some(skew) = parse_font_skew(val, parent.font_skew) {
                style.font_skew = skew;
            }
        }
        "font-synthesis-style" => {
            style.synthesize_style = match val.to_ascii_lowercase().as_str() {
                "none" => false,
                "auto" | "initial" => true,
                "inherit" | "unset" => parent.synthesize_style,
                _ => return true,
            };
        }
        "font-synthesis" => {
            let lower = val.to_ascii_lowercase();
            let parts: Vec<_> = lower.split_ascii_whitespace().collect();
            // font-synthesis 简写同时设置 font-synthesis-small-caps。
            let (synth_style, small_caps) = match &parts[..] {
                ["none"] => (false, false),
                ["inherit" | "unset"] => (
                    parent.synthesize_style,
                    parent.font_variant.synthesis_small_caps,
                ),
                ["initial"] => (true, true),
                keys if !keys.is_empty()
                    && keys.iter().enumerate().all(|(i, k)| {
                        matches!(*k, "style" | "weight" | "small-caps" | "position")
                            && !keys[..i].contains(k)
                    }) =>
                {
                    (keys.contains(&"style"), keys.contains(&"small-caps"))
                }
                _ => return true,
            };
            style.synthesize_style = synth_style;
            style.font_variant.synthesis_small_caps = small_caps;
        }
        "font-weight" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.font_weight = parent.font_weight;
                style.font_match.weight = parent.font_match.weight;
            } else if let Some(weight) =
                crate::fonts::font_match::computed_weight(val, parent.font_match.weight)
            {
                // bolder / lighter 相对父元素的计算值（不含 'wght' 覆盖）。
                style.font_match.weight = weight;
                style.font_weight = (weight.round() as u16).clamp(1, 1000);
            }
        }
        "font-variation-settings" => {
            if matches!(val.to_ascii_lowercase().as_str(), "inherit" | "unset") {
                style.weight_axis = parent.weight_axis;
            } else if let Some(axis) = font_units::weight_axis(val) {
                style.weight_axis = axis;
            }
        }
        "font-size-adjust" => {
            let lower = val.trim().to_ascii_lowercase();
            match lower.as_str() {
                "inherit" | "unset" => style.font_size_adjust = parent.font_size_adjust,
                "initial" => style.font_size_adjust = None,
                _ => {
                    if let Some(parsed) = FontSizeAdjust::parse(val) {
                        style.font_size_adjust = parsed;
                    }
                }
            }
        }
        "-fl-font-harmonize" => {
            style.font_harmonize = match val.trim().to_ascii_lowercase().as_str() {
                "none" | "initial" => false,
                "auto" => true,
                "inherit" | "unset" => parent.font_harmonize,
                _ => style.font_harmonize,
            };
        }
        "line-height" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.line_height = parent.line_height;
            } else if let Some(lh) = parse_line_height(val, ctx) {
                style.line_height = lh;
            }
        }
        _ => return false,
    }
    true
}

/// 文本排版（CSS Text 3/4、CSS Text Decoration 3、CSS Ruby 1）。返回 `key` 是否属于本类。
fn apply_text_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "white-space" => {
            style.white_space = match val.to_ascii_lowercase().as_str() {
                "normal" => WhiteSpace::Normal,
                "nowrap" => WhiteSpace::Nowrap,
                "pre" => WhiteSpace::Pre,
                "pre-line" => WhiteSpace::PreLine,
                "pre-wrap" => WhiteSpace::PreWrap,
                "break-spaces" => WhiteSpace::BreakSpaces,
                "inherit" => parent.white_space,
                _ => style.white_space,
            };
        }
        "vertical-align" => {
            style.align_bottom = val.eq_ignore_ascii_case("bottom")
                || val.eq_ignore_ascii_case("inherit") && parent.align_bottom;
            style.align_top = val.eq_ignore_ascii_case("top")
                || val.eq_ignore_ascii_case("inherit") && parent.align_top;
            style.align_text_bottom = val.eq_ignore_ascii_case("text-bottom")
                || val.eq_ignore_ascii_case("inherit") && parent.align_text_bottom;
            style.align_middle = val.eq_ignore_ascii_case("middle")
                || val.eq_ignore_ascii_case("inherit") && parent.align_middle;
            style.align_text_top = val.eq_ignore_ascii_case("text-top")
                || val.eq_ignore_ascii_case("inherit") && parent.align_text_top;
            // 上下标随父字号缩放，正偏移表示基线上移。行盒会容纳偏移后的上下边。
            let shift = match val.to_ascii_lowercase().as_str() {
                "top" | "bottom" | "text-top" | "text-bottom" | "middle" | "baseline"
                | "initial" | "unset" => 0.,
                "super" => parent.font_size / 3. + 1.,
                "sub" => -parent.font_size / 5. - 1.,
                "inherit" => parent.baseline_shift,
                _ => eval_length_px(val, ctx).unwrap_or(style.baseline_shift),
            };
            style.baseline_shift = (shift * 64.).trunc() / 64.;
        }
        "text-wrap-mode" => {
            if val.eq_ignore_ascii_case("nowrap") {
                style.white_space = WhiteSpace::Nowrap;
            } else if val.eq_ignore_ascii_case("wrap") {
                style.white_space = WhiteSpace::Normal;
            }
        }
        "text-wrap-style" => {
            let lower = val.to_ascii_lowercase();
            style.text_wrap_style = match lower.as_str() {
                "inherit" | "unset" => parent.text_wrap_style,
                "initial" => TextWrapStyle::Auto,
                s => parse_text_wrap_style(s).unwrap_or(style.text_wrap_style),
            };
        }
        // CSS Text 4 简写 `text-wrap = <'text-wrap-mode'> || <'text-wrap-style'>`：省略的
        // 分量取初始值（`wrap` / `auto`）。非法值整条声明作废。
        "text-wrap" => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "inherit" | "unset" => {
                    style.white_space = parent.white_space;
                    style.text_wrap_style = parent.text_wrap_style;
                }
                "initial" => {
                    style.white_space = WhiteSpace::Normal;
                    style.text_wrap_style = TextWrapStyle::Auto;
                }
                s => {
                    let mut mode: Option<bool> = None;
                    let mut wrap_style: Option<TextWrapStyle> = None;
                    let mut valid = true;
                    for token in s.split_ascii_whitespace() {
                        match (token, parse_text_wrap_style(token)) {
                            ("wrap", _) if mode.is_none() => mode = Some(true),
                            ("nowrap", _) if mode.is_none() => mode = Some(false),
                            (_, Some(v)) if wrap_style.is_none() => wrap_style = Some(v),
                            _ => valid = false,
                        }
                    }
                    if valid && (mode.is_some() || wrap_style.is_some()) {
                        // 与 `text-wrap-mode` 同一映射：nowrap 禁止软换行，wrap 恢复默认。
                        style.white_space = if mode == Some(false) {
                            WhiteSpace::Nowrap
                        } else {
                            WhiteSpace::Normal
                        };
                        style.text_wrap_style = wrap_style.unwrap_or(TextWrapStyle::Auto);
                    }
                }
            }
        }
        "text-align" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.text_align = parent.text_align;
            } else if let Some(a) = parse_text_align(val) {
                style.text_align = a;
            }
        }
        "text-align-last" | "-epub-text-align-last" | "-webkit-text-align-last" => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "auto" | "initial" => style.text_align_last = None,
                "inherit" | "unset" => style.text_align_last = parent.text_align_last,
                _ => {
                    if let Some(a) = parse_text_align(val) {
                        style.text_align_last = Some(a);
                    }
                }
            }
        }
        "text-transform" => {
            style.text_transform = match val.to_ascii_lowercase().as_str() {
                "none" | "initial" => TextTransform::None,
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                "full-width" | "-epub-fullwidth" => TextTransform::FullWidth,
                "full-size-kana" => TextTransform::FullSizeKana,
                "inherit" | "unset" => parent.text_transform,
                _ => style.text_transform,
            };
        }
        "word-break" | "-epub-word-break" | "-webkit-word-break" => {
            // CSS Text §5：旧 break-word 强制 anywhere，但不会改写 overflow-wrap 的继承值。
            let (mode, legacy) = match val.to_ascii_lowercase().as_str() {
                "normal" | "initial" => (WordBreak::Normal, false),
                "break-word" => (WordBreak::Normal, true),
                "keep-all" => (WordBreak::KeepAll, false),
                "break-all" => (WordBreak::BreakAll, false),
                "inherit" | "unset" => (parent.word_break, parent.legacy_break_word),
                _ => return true,
            };
            style.word_break = mode;
            style.legacy_break_word = legacy;
        }
        "overflow-wrap" | "word-wrap" => {
            style.overflow_wrap = match val.to_ascii_lowercase().as_str() {
                "normal" => OverflowWrap::Normal,
                "break-word" => OverflowWrap::BreakWord,
                "anywhere" => OverflowWrap::Anywhere,
                _ => style.overflow_wrap,
            };
        }
        "ruby-align" => {
            style.ruby_align = match val.to_ascii_lowercase().as_str() {
                "start" => RubyAlign::Start,
                "center" => RubyAlign::Center,
                "space-between" => RubyAlign::SpaceBetween,
                "space-around" | "initial" => RubyAlign::SpaceAround,
                "inherit" | "unset" => parent.ruby_align,
                _ => style.ruby_align,
            };
        }
        "ruby-overhang" => {
            style.ruby_overhang = match val.trim().to_ascii_lowercase().as_str() {
                "auto" | "initial" => RubyOverhang::Auto,
                "spaces" => RubyOverhang::Spaces,
                "none" => RubyOverhang::None,
                "inherit" | "unset" => parent.ruby_overhang,
                _ => style.ruby_overhang,
            };
        }
        "ruby-position" | "-epub-ruby-position" | "-webkit-ruby-position" => {
            let trimmed = val.trim();
            if trimmed.eq_ignore_ascii_case("initial") {
                style.ruby_position = RubyPosition::Over;
                style.ruby_inter_character = Some(false);
            } else if trimmed.eq_ignore_ascii_case("inherit")
                || trimmed.eq_ignore_ascii_case("unset")
            {
                style.ruby_position = parent.ruby_position;
                style.ruby_inter_character = parent.ruby_inter_character;
            } else if let Some(pos) = parse_ruby_position(trimmed) {
                style.ruby_position = pos;
                style.ruby_inter_character = Some(trimmed.eq_ignore_ascii_case("inter-character"));
            }
        }
        "line-break" | "-epub-line-break" | "-webkit-line-break" => {
            style.line_break = match val.to_ascii_lowercase().as_str() {
                "auto" | "initial" => LineBreak::Auto,
                "loose" => LineBreak::Loose,
                "normal" => LineBreak::Normal,
                "strict" => LineBreak::Strict,
                "anywhere" => LineBreak::Anywhere,
                "inherit" | "unset" => parent.line_break,
                _ => style.line_break,
            };
        }
        "text-combine-upright"
        | "-epub-text-combine-horizontal"
        | "-webkit-text-combine-upright"
        | "-epub-text-combine"
        | "-webkit-text-combine" => apply_combine(style, parent, key, val),
        "text-spacing" => {
            let lower = val.trim().to_ascii_lowercase();
            match lower.as_str() {
                "initial" => {
                    style.text_spacing_trim = TextSpacingTrim::Normal;
                    style.text_autospace = TextAutospace::Normal;
                }
                "inherit" | "unset" => {
                    style.text_spacing_trim = parent.text_spacing_trim;
                    style.text_autospace = parent.text_autospace;
                }
                _ => {
                    if let Some((trim, autospace)) = parse_text_spacing_shorthand(&lower) {
                        style.text_spacing_trim = trim;
                        style.text_autospace = autospace;
                    }
                }
            }
        }
        "text-spacing-trim" => {
            style.text_spacing_trim = match val.to_ascii_lowercase().as_str() {
                "normal" => TextSpacingTrim::Normal,
                "space-all" => TextSpacingTrim::SpaceAll,
                "space-first" => TextSpacingTrim::SpaceFirst,
                "trim-start" => TextSpacingTrim::TrimStart,
                _ => style.text_spacing_trim,
            };
        }
        "text-autospace" => {
            style.text_autospace = match val.to_ascii_lowercase().as_str() {
                "normal" => TextAutospace::Normal,
                "no-autospace" => TextAutospace::NoAutospace,
                _ => style.text_autospace,
            };
        }
        "text-justify" => {
            style.text_justify = match val.to_ascii_lowercase().as_str() {
                "auto" | "inter-ideograph" | "initial" => TextJustify::Auto,
                "none" => TextJustify::None,
                "inter-word" => TextJustify::InterWord,
                "inter-character" | "distribute" => TextJustify::InterCharacter,
                "kashida" => TextJustify::Kashida,
                "inherit" | "unset" => parent.text_justify,
                _ => style.text_justify,
            };
        }
        "hanging-punctuation" => {
            let lower = val.to_ascii_lowercase();
            let value = match lower.as_str() {
                "initial" => Some(HangingPunctuation::NONE),
                "inherit" | "unset" => Some(parent.hanging_punctuation),
                _ => HangingPunctuation::parse(val),
            };
            if let Some(value) = value {
                style.hanging_punctuation = value;
                style.hanging_punctuation_specified = true;
            }
        }
        "line-grid" => {
            // 非继承属性：`unset` 回退为初始值 `match-parent`。
            let lower = val.trim().to_ascii_lowercase();
            match lower.as_str() {
                "initial" | "unset" => style.line_grid = LineGrid::MatchParent,
                "inherit" => style.line_grid = parent.line_grid,
                _ => {
                    if let Some(lg) = LineGrid::parse(val) {
                        style.line_grid = lg;
                    }
                }
            }
        }
        "line-snap" => {
            // 继承属性：`unset` 等同 `inherit`。
            style.line_snap = match val.to_ascii_lowercase().as_str() {
                "none" | "initial" => LineSnap::None,
                "baseline" => LineSnap::Baseline,
                "contain" => LineSnap::Contain,
                "inherit" | "unset" => parent.line_snap,
                _ => style.line_snap,
            };
        }
        "-fl-punctuation-style" => {
            // 继承属性：`unset` 等同 `inherit`。
            style.punctuation_style = match val.trim().to_ascii_lowercase().as_str() {
                "normal" | "initial" => PunctuationStyle::Normal,
                "kaiming" => PunctuationStyle::Kaiming,
                "fullwidth" => PunctuationStyle::Fullwidth,
                "inherit" | "unset" => parent.punctuation_style,
                _ => style.punctuation_style,
            };
        }
        "text-emphasis"
        | "text-emphasis-style"
        | "text-emphasis-color"
        | "text-emphasis-position"
        | "-epub-text-emphasis"
        | "-epub-text-emphasis-style"
        | "-epub-text-emphasis-color"
        | "-epub-text-emphasis-position"
        | "-webkit-text-emphasis"
        | "-webkit-text-emphasis-style"
        | "-webkit-text-emphasis-color"
        | "-webkit-text-emphasis-position" => {
            let canonical = key
                .strip_prefix("-epub-")
                .or_else(|| key.strip_prefix("-webkit-"))
                .unwrap_or(key);
            emphasis_style::apply(style, parent, canonical, val);
        }
        "text-indent" => {
            if val.eq_ignore_ascii_case("initial") {
                style.text_indent = LengthPercentage::ZERO;
            } else if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.text_indent = parent.text_indent.clone();
            } else if let Some(indent) = parse_length_percentage(val, ctx) {
                style.text_indent = indent;
            }
        }
        "tab-size" => {
            let lower = val.trim().to_ascii_lowercase();
            match lower.as_str() {
                "initial" => style.tab_size = TabSize::default(),
                "inherit" | "unset" => style.tab_size = parent.tab_size,
                v => {
                    // 非负 `<number>` 为空格宽度的倍数，否则为非负 `<length>`；负值整条作废。
                    if let Ok(n) = v.parse::<f64>() {
                        if n >= 0.0 {
                            style.tab_size = TabSize {
                                value: n,
                                spaces: true,
                            };
                        }
                    } else if let Some(px) = eval_length_px(v, ctx).filter(|px| *px >= 0.0) {
                        style.tab_size = TabSize {
                            value: px,
                            spaces: false,
                        };
                    }
                }
            }
        }
        "letter-spacing" => {
            if val.eq_ignore_ascii_case("normal") || val.eq_ignore_ascii_case("initial") {
                style.letter_spacing = 0.0;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.letter_spacing = parent.letter_spacing;
            } else if let Some(px) = eval_length_px(val, ctx) {
                style.letter_spacing = px;
            }
        }
        "word-spacing" => {
            if val.eq_ignore_ascii_case("normal") || val.eq_ignore_ascii_case("initial") {
                style.word_spacing = 0.0;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.word_spacing = parent.word_spacing;
            } else if let Some(px) = eval_length_px(val, ctx) {
                style.word_spacing = px;
            }
        }
        "text-decoration"
        | "text-decoration-line"
        | "text-decoration-color"
        | "text-decoration-style"
        | "text-decoration-thickness"
        | "text-underline-position"
        | "-epub-text-underline-position"
        | "-webkit-text-underline-position"
        | "text-underline-offset"
        | "text-decoration-skip-ink"
        | "-webkit-text-stroke"
        | "-webkit-text-stroke-width"
        | "-webkit-text-stroke-color" => {
            let canonical = match key {
                "-epub-text-underline-position" | "-webkit-text-underline-position" => {
                    "text-underline-position"
                }
                other => other,
            };
            decoration::apply(style, parent, canonical, val, ctx);
        }
        "hyphens" | "-webkit-hyphens" | "-epub-hyphens" => {
            style.hyphens = match val.to_ascii_lowercase().as_str() {
                "none" => Hyphens::None,
                "manual" | "initial" => Hyphens::Manual,
                "auto" => Hyphens::Auto,
                "inherit" | "unset" => parent.hyphens,
                _ => style.hyphens,
            };
        }
        _ => return false,
    }
    true
}

/// CSS Color 4：currentColor 在使用值阶段才解析。显式继承时把关键字传给子元素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CascadedColor {
    Current,
    Absolute([u8; 4]),
    /// 含 currentColor 的颜色函数（`color-mix()`、相对颜色等），使用值阶段按 color 求值。
    Deferred(color_parse::DeferredId),
    /// 已求值的 CSS Color 4 / 5 颜色，保留全精度（量化只在取 8 位值时发生）。
    Exact(color_space::Color),
}

impl CascadedColor {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("currentcolor") {
            Some(Self::Current)
        } else if let Some(c) = css_colors::named_color(token) {
            // 只有命名颜色与十六进制颜色本身就是 8 位值；颜色函数交给 color_parse 保留全精度
            // （`parse_color` 会把它们量化成 8 位，使 `Exact` 分支永远走不到）。
            Some(Self::Absolute(c))
        } else {
            match color_parse::parse(token)? {
                color_parse::Parsed::Color(c) => Some(Self::Exact(c)),
                color_parse::Parsed::Current => Some(Self::Current),
                color_parse::Parsed::Deferred(id) => Some(Self::Deferred(id)),
            }
        }
    }
    /// 只知道 8 位 currentColor 时的使用值（装饰线、阴影等尚未接入全精度 color 的调用方）。
    fn resolve(self, current: [u8; 4]) -> [u8; 4] {
        match self {
            Self::Current => current,
            Self::Absolute(c) => c,
            _ => self
                .resolve_exact(color_space::Color::from_rgba8(current))
                .to_rgba8(),
        }
    }

    /// 以全精度 currentColor 求值。
    fn resolve_exact(self, current: color_space::Color) -> color_space::Color {
        match self {
            Self::Current => current,
            Self::Absolute(c) => color_space::Color::from_rgba8(c),
            Self::Deferred(id) => color_parse::resolve_deferred(id, current),
            Self::Exact(c) => c,
        }
    }
}

/// `color` 的初值：深色配色为白色，否则黑色（Blink `InitialColorForColorScheme`）。
fn initial_color(dark: bool) -> [u8; 4] {
    if dark {
        [255, 255, 255, 255]
    } else {
        [0, 0, 0, 255]
    }
}

impl ComputedStyle {
    /// 作为表格单元格参与表格布局的盒：表格角色为单元格，且不是浮动或绝对 / 固定定位
    /// （那两种情形按 CSS Display 3 §2.7 块级化，不再是单元格）。
    pub(crate) fn is_in_flow_table_cell(&self) -> bool {
        self.table.role == TableRole::Cell
            && self.float == FloatSide::None
            && !self.position.out_of_flow()
    }

    /// `color` 的全精度值（`currentColor`）。8 位 `color` 被别处改写过时退回 8 位值。
    pub(crate) fn current_color(&self) -> color_space::Color {
        match self.color_exact {
            Some((exact, quantized)) if quantized == self.color => exact,
            _ => color_space::Color::from_rgba8(self.color),
        }
    }

    /// 以全精度 currentColor 求一个颜色属性的使用值（全精度）。
    fn used_exact(&self, c: CascadedColor) -> color_space::Color {
        c.resolve_exact(self.current_color())
    }

    /// 以全精度 currentColor 求一个颜色属性的使用值，量化为直通 RGBA8。
    /// 级联末尾的盒值收尾：溢出计算值，以及外边距 / 内边距 / 边框宽度的计算值。
    /// CSS Backgrounds 3 §3.3：border-style 为 none/hidden 时 border-width 计算值为 0；
    /// 对齐 Blink `LayoutUnit(float)`：盒模型确定长度按 1/64 CSS px 截断量化。
    /// 元素级联与表单控件 UA 影子元素的合成样式（forms_widgets.rs）共用这一处。
    pub(crate) fn finish_box_values(&mut self, parent: &ComputedStyle) {
        self.compute_overflow();
        self.finish_overflow_extras(parent);
        for edge in &mut self.margin {
            *edge = quantize(*edge);
        }
        for edge in &mut self.padding {
            *edge = quantize(*edge);
        }
        for i in 0..4 {
            let w = if self.border_style_visible[i] {
                clamp_line_width(self.border_raw_width[i])
            } else {
                0.0
            };
            self.border_width[i] = quantize(w);
        }
    }

    /// 按包含块行内尺寸解析第 `side` 条物理边的外边距（`auto` 返回 `0.0`；非百分比直接返回 `self.margin[side]`）。
    pub(crate) fn resolved_margin(&self, side: usize, containing_inline: f64) -> f64 {
        if self.margin_auto[side] {
            return 0.0;
        }
        if containing_inline.is_finite() {
            if let Some(ref lp) = self.margin_pct[side] {
                return quantize(lp.resolve(Some(containing_inline.max(0.0))));
            }
        }
        self.margin[side]
    }

    /// 按包含块行内尺寸解析第 `side` 条物理边的内边距（非百分比直接返回 `self.padding[side]`）。
    pub(crate) fn resolved_padding(&self, side: usize, containing_inline: f64) -> f64 {
        if containing_inline.is_finite() {
            if let Some(ref lp) = self.padding_pct[side] {
                return crate::text::floor_layout_unit(
                    lp.resolve(Some(containing_inline.max(0.0))).max(0.0),
                );
            }
        }
        self.padding[side]
    }

    /// 布局阶段按包含块行内尺寸解析四边百分比 `padding` 与 `margin`（CSS Box Model 3 §4/§5）。
    pub(crate) fn resolve_box_percentages(&mut self, containing_inline: f64) {
        if !containing_inline.is_finite() {
            return;
        }
        for i in 0..4 {
            if self.padding_pct[i].is_some() {
                self.padding[i] = self.resolved_padding(i, containing_inline);
            }
            if !self.margin_auto[i] && self.margin_pct[i].is_some() {
                self.margin[i] = self.resolved_margin(i, containing_inline);
            }
        }
    }

    /// 边框色（首条非零宽边框的颜色）与背景色的使用值。
    pub(crate) fn resolve_box_colors(&mut self) {
        let first = self.border_width.iter().position(|w| *w > 0.).unwrap_or(0);
        self.border_color = self.used(self.border_paint[first]);
        self.background_color = self.used(self.background_paint);
    }

    fn used(&self, c: CascadedColor) -> [u8; 4] {
        match c {
            CascadedColor::Absolute(rgba) => rgba,
            CascadedColor::Current => self.color,
            _ => self.used_exact(c).to_rgba8(),
        }
    }

    /// 文字填色独立于 color；透明字形仍参与排版，后代和伪元素的 currentColor 也不变。
    pub(crate) fn glyph_color(&self) -> [u8; 4] {
        self.used(self.text_fill)
    }

    /// 文字填色的绘制源（见 [`paint_color`]）。
    pub(crate) fn glyph_paint(&self) -> paint_color::PaintColor {
        paint_color::PaintColor::from_color(self.used_exact(self.text_fill))
    }

    /// 背景色的绘制源（见 [`paint_color`]）。
    pub(crate) fn background_paint_color(&self) -> paint_color::PaintColor {
        paint_color::PaintColor::from_color(self.used_exact(self.background_paint))
    }

    /// 文字装饰线的颜色（量化值与光栅流水线源色），currentColor 取全精度。
    pub(crate) fn decoration_paint(&self) -> ([u8; 4], Option<[f32; 4]>) {
        let c = self.decoration.cascaded_color();
        (
            self.used(c),
            paint_color::PaintColor::from_color(self.used_exact(c)).source,
        )
    }

    /// `-webkit-text-stroke` 的宽度、颜色与光栅流水线源色；宽度不为正时为 `None`。
    pub(crate) fn text_stroke_paint(&self) -> Option<(f64, [u8; 4], Option<[f32; 4]>)> {
        let (width, c) = self.decoration.stroke.cascaded()?;
        Some((
            width,
            self.used(c),
            paint_color::PaintColor::from_color(self.used_exact(c)).source,
        ))
    }

    /// 各边边框颜色的「量化色 → 光栅流水线源色」表，供 [`crate::frame::Scene::fill_paint_sources`]
    /// 给边框展开出的盒与描边补源色。
    ///
    /// - 立体线型（inset / outset / groove / ridge）的明暗按 Blink `Color::Dark` / `Light` 在 8 位
    ///   分量上计算，结果总在色域内，不进表。
    /// - 各可见边同色时，Blink `BoxBorderPainter` 的快速路径以该色（含透明度）直接
    ///   `FillDRRect`，进表。
    /// - 各边不同色时，Blink 走 `PaintOpacityGroup`：半透明的边在透明图层里用不透明的颜色画，
    ///   图层再乘透明度，引擎的分色带与之在旧式绘制器下结果相同，只有不透明的颜色进表
    ///   （不透明时光栅流水线与旧式绘制器的量化相同）。
    pub(crate) fn border_source_table(&self) -> Vec<([u8; 4], [f32; 4])> {
        let visible: Vec<usize> = (0..4)
            .filter(|&i| self.border_width[i] > 0. && self.border_style_visible[i])
            .collect();
        let uniform = visible
            .iter()
            .all(|&i| self.border_paint[i] == self.border_paint[visible[0]]);
        visible
            .into_iter()
            .filter(|&i| !self.border_line[i].three_d())
            .filter_map(|i| {
                let c = self.border_paint[i];
                let source = paint_color::PaintColor::from_color(self.used_exact(c)).source?;
                (uniform || source[3] >= 1.).then(|| (self.used(c), source))
            })
            .collect()
    }

    /// 元素的使用配色是否为深色（`color-scheme`）。
    pub(crate) fn dark_color_scheme(&self) -> bool {
        self.dark_scheme
    }

    /// 立体线型（inset / outset / groove / ridge）一条边的基色，明暗之前。Blink
    /// `ComputedStyleUtils::BorderSideColor`：颜色含 currentColor 时，表格类盒（`display:
    /// table` / `inline-table` 与各内部表格盒、标题）按 color 属性求值；其余盒以
    /// rgb(238, 238, 238) 代替 currentColor。非 currentColor 的颜色两者相同。被块化的内部表格盒
    /// （`TableStyle::blockified`）不再算表格类盒。
    fn bevel_base(&self, side: usize) -> [u8; 4] {
        let paint = self.border_paint[side];
        if self.table.role == TableRole::Other || self.table.blockified {
            paint.resolve(BEVEL_CURRENT_COLOR)
        } else {
            self.used(paint)
        }
    }

    /// 每条边最终用于绘制的颜色，依次为上、右、下、左。inset / outset 按 Blink
    /// `CalculateInsetOutsetColor` 改色：inset 的上、左边与 outset 的右、下边取暗色，其余取亮色；
    /// 基色见 [`Self::bevel_base`]。
    pub fn border_colors(&self) -> [[u8; 4]; 4] {
        std::array::from_fn(|i| {
            let top_left = i == 0 || i == 3;
            let bevel = |shadow: bool| button::shade(self.bevel_base(i), shadow);
            match self.border_bevel[i] {
                Bevel::Flat => self.used(self.border_paint[i]),
                Bevel::Inset => bevel(top_left),
                Bevel::Outset => bevel(!top_left),
            }
        })
    }

    /// 每条边交给帧的绘制参数，依次为上、右、下、左：未计明暗的颜色、线型，以及该边在局部
    /// 坐标里是否为上边或左边。明暗由帧按 Blink `CalculateBorderStyleColor` 逐段计算，因为
    /// groove / ridge 的一条边内外两半分别取暗色和亮色。立体线型的基色见 [`Self::bevel_base`]。
    pub fn border_edges(&self) -> [BorderEdge; 4] {
        std::array::from_fn(|i| {
            let line = self.border_line[i];
            // 非立体线型的 currentColor 取全精度（与背景、文字一致）；立体线型按 `bevel_base`。
            let color = if line.three_d() {
                self.bevel_base(i)
            } else {
                self.used(self.border_paint[i])
            };
            BorderEdge {
                color,
                line,
                top_left: i == 0 || i == 3,
            }
        })
    }

    /// 各边 `border-*-style` 的计算值关键字（CSSOM 序列化用），由绘制用的同一份状态
    /// （`border_style_visible` / `border_hidden` / `border_line`）派生，不另存一份。
    pub fn border_style_keyword(&self, side: usize) -> BorderLineStyle {
        if self.border_style_visible[side] {
            BorderLineStyle::from(self.border_line[side])
        } else if self.border_hidden[side] {
            BorderLineStyle::Hidden
        } else {
            BorderLineStyle::None
        }
    }

    /// `font-style` 的计算值（CSSOM 序列化用），由字体匹配用的同一份状态（`font_match` 的
    /// 斜度与 `italic` 关键字）派生。
    pub fn font_style_keyword(&self) -> FontStyleKeyword {
        if self.font_match.italic_keyword {
            FontStyleKeyword::Italic
        } else if self.font_match.slope == 0. {
            FontStyleKeyword::Normal
        } else {
            FontStyleKeyword::Oblique(f64::from(self.font_match.slope))
        }
    }

    /// Blink `BorderEdge` 的线型（渗色规避用）：`none`、`hidden` 或可见线型。
    pub(crate) fn bleed_edge_styles(&self) -> [crate::paint_hints::EdgeStyle; 4] {
        use crate::paint_hints::EdgeStyle;
        std::array::from_fn(|i| {
            if self.border_style_visible[i] {
                EdgeStyle::Line(self.border_line[i])
            } else if self.border_hidden[i] {
                EdgeStyle::Hidden
            } else {
                EdgeStyle::None
            }
        })
    }

    /// 不计 inset / outset 明暗的边框颜色。合并边框模型里 inset / outset 按 ridge / groove
    /// 绘制（CSS 2.2 §17.6.2.1），合并边框尚未接入这两种线型，仍按指定颜色画实线。
    pub(crate) fn border_flat_colors(&self) -> [[u8; 4]; 4] {
        self.border_paint.map(|color| self.used(color))
    }
}

/// 颜色与背景色（CSS Color 4、CSS Backgrounds 3）。返回 `key` 是否属于本类。
fn apply_color_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    match key {
        "color" => {
            if matches!(
                val.to_ascii_lowercase().as_str(),
                "inherit" | "currentcolor" | "unset"
            ) {
                style.color = parent.color;
                style.color_exact = parent.color_exact;
            } else if val.eq_ignore_ascii_case("initial") {
                style.color = initial_color(style.dark_scheme);
                style.color_exact = None;
            } else if let Some(c) = CascadedColor::parse(val) {
                // color 里的 currentColor（含颜色函数内的）指父元素的 color，计算值阶段即可求出，
                // 并且用父元素的全精度值。系统颜色（如 LinkText）与 light-dark() 已在解析时按
                // 本元素配色代入。
                let exact = c.resolve_exact(parent.current_color());
                style.color = exact.to_rgba8();
                style.color_exact = Some((exact, style.color));
            }
        }
        "accent-color" => match val.to_ascii_lowercase().as_str() {
            "auto" | "initial" => style.accent_color = None,
            "inherit" | "unset" => style.accent_color = parent.accent_color,
            _ => {
                if let Some(c) = CascadedColor::parse(val) {
                    style.accent_color = Some(c);
                }
            }
        },
        // 参考端不在强制颜色模式下，forced-color-adjust 没有可见效果。
        "forced-color-adjust" => {}
        "-webkit-text-fill-color" => {
            let value = match val.to_ascii_lowercase().as_str() {
                "initial" => Some(CascadedColor::Current),
                "inherit" | "unset" => Some(parent.text_fill),
                _ => CascadedColor::parse(val),
            };
            if let Some(color) = value {
                style.text_fill = color;
            }
        }
        "background" | "background-color" => {
            let color = match val.to_ascii_lowercase().as_str() {
                "inherit" => Some(parent.background_paint),
                "initial" | "unset" => Some(CascadedColor::Absolute([0; 4])),
                "none" if key == "background" => Some(CascadedColor::Absolute([0; 4])),
                _ if key == "background" => {
                    // 颜色只能出现在末层，不能把 url 或渐变参数里的颜色当成底色。
                    let layers = split_top_level(val, b',');
                    layers.last().and_then(|layer| {
                        split_top_level_ws(layer)
                            .into_iter()
                            .find_map(CascadedColor::parse)
                    })
                }
                _ => CascadedColor::parse(val),
            };
            if let Some(c) = color {
                style.background_paint = c;
            }
        }
        _ => return false,
    }
    true
}

/// 尺寸与最小 / 最大尺寸，含逻辑属性（CSS Sizing 3、CSS Logical 1）。返回 `key` 是否属于本类。
fn apply_sizing_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "width" => {
            if let Some(kw) = IntrinsicSize::parse(val) {
                style.width = LengthOrAuto::Auto;
                style.width_keyword = Some(kw);
            } else if let Some(l) = parse_length_or_auto(val, ctx) {
                style.width_keyword = None;
                style.width = l;
            }
        }
        "height" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                style.height = l;
            }
        }
        "inline-size" => {
            if style.writing_mode == WritingMode::HorizontalTb {
                if let Some(kw) = IntrinsicSize::parse(val) {
                    style.width = LengthOrAuto::Auto;
                    style.width_keyword = Some(kw);
                } else if let Some(l) = parse_length_or_auto(val, ctx) {
                    style.width_keyword = None;
                    style.width = l;
                }
            } else if let Some(l) = parse_length_or_auto(val, ctx) {
                style.height = l;
            }
        }
        "block-size" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.height = l;
                } else {
                    style.width_keyword = None;
                    style.width = l;
                }
            }
        }
        "min-width" => {
            if let Some(l) = parse_min_size(val, ctx) {
                style.min_width = l;
            }
        }
        "max-width" => {
            if let Some(l) = parse_max_size(val, ctx) {
                style.max_width = l;
            }
        }
        "min-height" => {
            if let Some(l) = parse_min_size(val, ctx) {
                style.min_height = l;
            }
        }
        "max-height" => {
            if let Some(l) = parse_max_size(val, ctx) {
                style.max_height = l;
            }
        }
        "min-inline-size" => {
            if let Some(l) = parse_min_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.min_width = l;
                } else {
                    style.min_height = l;
                }
            }
        }
        "max-inline-size" => {
            if let Some(l) = parse_max_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.max_width = l;
                } else {
                    style.max_height = l;
                }
            }
        }
        "min-block-size" => {
            if let Some(l) = parse_min_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.min_height = l;
                } else {
                    style.min_width = l;
                }
            }
        }
        "max-block-size" => {
            if let Some(l) = parse_max_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.max_height = l;
                } else {
                    style.max_width = l;
                }
            }
        }
        _ => return false,
    }
    true
}

/// 外边距与内边距，含逻辑属性（CSS Box 3、CSS Logical 1）。返回 `key` 是否属于本类。
fn apply_margin_padding_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "margin" => {
            if val.eq_ignore_ascii_case("initial") || val.eq_ignore_ascii_case("unset") {
                style.margin = [0.0; 4];
                style.margin_auto = [false; 4];
                style.margin_pct = [const { None }; 4];
            } else if val.eq_ignore_ascii_case("inherit") {
                style.margin = parent.margin;
                style.margin_auto = parent.margin_auto;
                style.margin_pct = parent.margin_pct.clone();
            } else if let Some(edges) = parse_margin_edges(val, ctx) {
                for (side, edge) in edges.into_iter().enumerate() {
                    set_margin_side(style, side, edge);
                }
            }
        }
        "margin-top" => apply_margin_side(style, parent, 0, val, ctx),
        "margin-right" => apply_margin_side(style, parent, 1, val, ctx),
        "margin-bottom" => apply_margin_side(style, parent, 2, val, ctx),
        "margin-left" => apply_margin_side(style, parent, 3, val, ctx),
        "margin-block" => {
            let s = block_start_idx(style.writing_mode);
            let e = block_end_idx(style.writing_mode);
            apply_margin_pair(style, parent, s, e, val, ctx);
        }
        "margin-inline" => {
            let s = inline_start_of(style);
            let e = inline_end_of(style);
            apply_margin_pair(style, parent, s, e, val, ctx);
        }
        "margin-block-start" => {
            let idx = block_start_idx(style.writing_mode);
            apply_margin_side(style, parent, idx, val, ctx);
        }
        "margin-block-end" => {
            let idx = block_end_idx(style.writing_mode);
            apply_margin_side(style, parent, idx, val, ctx);
        }
        "margin-inline-start" => {
            let idx = inline_start_of(style);
            apply_margin_side(style, parent, idx, val, ctx);
        }
        "margin-inline-end" => {
            let idx = inline_end_of(style);
            apply_margin_side(style, parent, idx, val, ctx);
        }
        "padding" => {
            if val.eq_ignore_ascii_case("initial") || val.eq_ignore_ascii_case("unset") {
                style.padding = [0.0; 4];
                style.padding_pct = [const { None }; 4];
            } else if val.eq_ignore_ascii_case("inherit") {
                style.padding = parent.padding;
                style.padding_pct = parent.padding_pct.clone();
            } else if let Some(edges) = parse_box_edges(val, ctx) {
                for (side, edge) in edges.into_iter().enumerate() {
                    set_padding_side(style, side, edge);
                }
            }
        }
        "padding-top" => apply_padding_side(style, parent, 0, val, ctx),
        "padding-right" => apply_padding_side(style, parent, 1, val, ctx),
        "padding-bottom" => apply_padding_side(style, parent, 2, val, ctx),
        "padding-left" => apply_padding_side(style, parent, 3, val, ctx),
        "padding-block" => {
            let s = block_start_idx(style.writing_mode);
            let e = block_end_idx(style.writing_mode);
            apply_padding_pair(style, parent, s, e, val, ctx);
        }
        "padding-inline" => {
            let s = inline_start_of(style);
            let e = inline_end_of(style);
            apply_padding_pair(style, parent, s, e, val, ctx);
        }
        "padding-block-start" => {
            let idx = block_start_idx(style.writing_mode);
            apply_padding_side(style, parent, idx, val, ctx);
        }
        "padding-block-end" => {
            let idx = block_end_idx(style.writing_mode);
            apply_padding_side(style, parent, idx, val, ctx);
        }
        "padding-inline-start" => {
            let idx = inline_start_of(style);
            apply_padding_side(style, parent, idx, val, ctx);
        }
        "padding-inline-end" => {
            let idx = inline_end_of(style);
            apply_padding_side(style, parent, idx, val, ctx);
        }
        _ => return false,
    }
    true
}

/// 将物理与逻辑边名按声明指定的顺序映射到上、右、下、左。
fn border_sides(name: &str, style: &ComputedStyle) -> Option<([usize; 4], usize)> {
    let wm = style.writing_mode;
    let bs = block_start_idx(wm);
    let be = block_end_idx(wm);
    let (is, ie) = match wm {
        WritingMode::HorizontalTb => (
            inline_start_idx(wm, style.direction),
            inline_end_idx(wm, style.direction),
        ),
        _ if crate::writing_modes::inline_axis_direction(style) == Direction::Rtl => (2, 0),
        _ => (0, 2),
    };
    let side = match name {
        "border" => return Some(([0, 1, 2, 3], 4)),
        "border-block" => return Some(([bs, be, 0, 0], 2)),
        "border-inline" => return Some(([is, ie, 0, 0], 2)),
        "border-top" => 0,
        "border-right" => 1,
        "border-bottom" => 2,
        "border-left" => 3,
        "border-block-start" => bs,
        "border-block-end" => be,
        "border-inline-start" => is,
        "border-inline-end" => ie,
        _ => return None,
    };
    Some(([side; 4], 1))
}

#[derive(Clone, Copy, Default)]
struct Border {
    width: Option<f64>,
    /// (可见, 明暗, 线型, 是否 hidden)。
    visible: Option<(bool, Bevel, BorderLine, bool)>,
    color: Option<CascadedColor>,
}

impl Border {
    fn parse(value: &str, ctx: LengthContext) -> Option<Self> {
        let mut edge = Self::default();
        let tokens = split_top_level_ws(value);
        if tokens.is_empty() {
            return None;
        }
        for tok in tokens {
            if let Some(visible) = parse_border_style(tok) {
                edge.visible.replace(visible).is_none().then_some(())?;
            } else if let Some(width) = parse_border_width_token(tok, ctx) {
                edge.width.replace(width).is_none().then_some(())?;
            } else {
                // 既不是线型也不是线宽的记号必须是颜色，否则整条简写无效。
                let c = CascadedColor::parse(tok)?;
                edge.color.replace(c).is_none().then_some(())?;
            }
        }
        // 简写必须把未出现的子属性重置为初始值。
        edge.width.get_or_insert(3.);
        edge.visible
            .get_or_insert((false, Bevel::Flat, BorderLine::Solid, false));
        edge.color.get_or_insert(CascadedColor::Current);
        Some(edge)
    }
}

/// 先校验完整值列表，再提交到各边。后出现的无效简写不能覆盖已有的有效长写。
fn apply_border_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !key.starts_with("border") {
        return false;
    }
    let (name, kind) = match key.rsplit_once('-') {
        Some((name, kind @ ("style" | "width" | "color"))) => (name, kind),
        _ => (key, "all"),
    };
    let Some((sides, count)) = border_sides(name, style) else {
        return false;
    };
    let sides = &sides[..count];
    if matches!(
        val.to_ascii_lowercase().as_str(),
        "initial" | "unset" | "inherit"
    ) {
        let inherit = val.eq_ignore_ascii_case("inherit");
        for &side in sides {
            if kind == "width" || kind == "all" {
                style.border_raw_width[side] = if inherit {
                    parent.border_width[side]
                } else {
                    3.
                };
            }
            if kind == "style" || kind == "all" {
                style.border_style_visible[side] = inherit && parent.border_style_visible[side];
                style.border_hidden[side] = inherit && parent.border_hidden[side];
                style.border_bevel[side] = if inherit {
                    parent.border_bevel[side]
                } else {
                    Bevel::Flat
                };
                style.border_line[side] = if inherit {
                    parent.border_line[side]
                } else {
                    BorderLine::Solid
                };
            }
            if kind == "color" || kind == "all" {
                style.border_paint[side] = if inherit {
                    parent.border_paint[side]
                } else {
                    CascadedColor::Current
                };
            }
        }
        return true;
    }
    let mut values = [Border::default(); 4];
    let n = if kind == "all" {
        let Some(edge) = Border::parse(val, ctx) else {
            return true;
        };
        values[0] = edge;
        1
    } else {
        let parts = split_top_level_ws(val);
        if parts.is_empty() || parts.len() > count {
            return true;
        }
        for (edge, tok) in values.iter_mut().zip(&parts) {
            match kind {
                "width" => {
                    let Some(w) = parse_border_width_token(tok, ctx) else {
                        return true;
                    };
                    edge.width = Some(w);
                }
                "style" => {
                    let Some(vis) = parse_border_style(tok) else {
                        return true;
                    };
                    edge.visible = Some(vis);
                }
                _ => {
                    let Some(color) = CascadedColor::parse(tok) else {
                        return true;
                    };
                    edge.color = Some(color);
                }
            }
        }
        parts.len()
    };
    let order = match n {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        _ => [0, 1, 2, 3],
    };
    for (&i, idx) in sides.iter().zip(order) {
        let edge = values[idx];
        if let Some(w) = edge.width {
            style.border_raw_width[i] = w;
        }
        if let Some((v, bevel, line, hidden)) = edge.visible {
            style.border_style_visible[i] = v;
            style.border_hidden[i] = hidden;
            style.border_bevel[i] = bevel;
            style.border_line[i] = line;
        }
        if let Some(c) = edge.color {
            style.border_paint[i] = c;
        }
    }
    true
}

/// Flex 布局与间距（CSS Flexbox 1、CSS Box Alignment 3）。返回 `key` 是否属于本类。
fn apply_flex_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "row-gap" => {
            if let Some(g) = flex_style::parse_row_gap(val, ctx) {
                style.row_gap = g.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                style.flex_ext.row_gap = g;
            }
        }
        "flex-direction" => {
            style.flex_direction = match val.to_ascii_lowercase().as_str() {
                "row" => FlexDirection::Row,
                "row-reverse" => FlexDirection::RowReverse,
                "column" => FlexDirection::Column,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => style.flex_direction,
            };
        }
        "flex-grow" => {
            if let Ok(n) = val.parse::<f64>() {
                if n.is_finite() && n >= 0.0 {
                    style.flex_grow = n;
                }
            }
        }
        "flex-shrink" => {
            if let Ok(n) = val.parse::<f64>() {
                if n.is_finite() && n >= 0.0 {
                    style.flex_shrink = n;
                }
            }
        }
        "order" => {
            if let Ok(n) = val.parse::<i32>() {
                style.order = n;
            }
        }
        _ => return false,
    }
    true
}

/// 容器类型与变换（CSS Conditional 5、CSS Transforms 1）。返回 `key` 是否属于本类。
fn apply_transform_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "container-type" | "container-name" | "container" => {
            container_query::apply(style, key, val);
        }
        "transform" => {
            apply_transform(style, val, ctx);
            transform_style::apply_transform_list(style, val, ctx);
        }
        "transform-origin" => {
            apply_transform_origin(style, val, ctx);
            transform_style::apply_origin_z(style, val, ctx);
        }
        _ => return false,
    }
    true
}

/// 外边距单个边解析结果：`auto` 或 `<length-percentage>`（允许负值）。
#[derive(Clone)]
enum MarginValue {
    Auto,
    Length(LengthPercentage),
}

fn parse_margin_token(raw: &str, ctx: LengthContext) -> Option<MarginValue> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("auto") {
        Some(MarginValue::Auto)
    } else {
        parse_length_percentage(t, ctx).map(MarginValue::Length)
    }
}

fn set_margin_side(style: &mut ComputedStyle, side: usize, val: MarginValue) {
    match val {
        MarginValue::Auto => {
            style.margin[side] = 0.0;
            style.margin_auto[side] = true;
            style.margin_pct[side] = None;
        }
        MarginValue::Length(LengthPercentage::Px(px)) => {
            style.margin[side] = px;
            style.margin_auto[side] = false;
            style.margin_pct[side] = None;
        }
        MarginValue::Length(lp) => {
            style.margin[side] = lp.resolve(None);
            style.margin_auto[side] = false;
            style.margin_pct[side] = Some(lp);
        }
    }
}

fn apply_margin_side(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    side: usize,
    raw: &str,
    ctx: LengthContext,
) {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("initial") || t.eq_ignore_ascii_case("unset") {
        style.margin[side] = 0.0;
        style.margin_auto[side] = false;
        style.margin_pct[side] = None;
    } else if t.eq_ignore_ascii_case("inherit") {
        style.margin[side] = parent.margin[side];
        style.margin_auto[side] = parent.margin_auto[side];
        style.margin_pct[side] = parent.margin_pct[side].clone();
    } else if let Some(val) = parse_margin_token(t, ctx) {
        set_margin_side(style, side, val);
    }
}

fn apply_margin_pair(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    s: usize,
    e: usize,
    raw: &str,
    ctx: LengthContext,
) {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("initial") || t.eq_ignore_ascii_case("unset") {
        for side in [s, e] {
            style.margin[side] = 0.0;
            style.margin_auto[side] = false;
            style.margin_pct[side] = None;
        }
        return;
    }
    if t.eq_ignore_ascii_case("inherit") {
        for side in [s, e] {
            style.margin[side] = parent.margin[side];
            style.margin_auto[side] = parent.margin_auto[side];
            style.margin_pct[side] = parent.margin_pct[side].clone();
        }
        return;
    }
    let toks = split_top_level_ws(t);
    let parsed = match toks.as_slice() {
        [a] => parse_margin_token(a, ctx).map(|v| [v.clone(), v]),
        [a, b] => {
            parse_margin_token(a, ctx).and_then(|va| parse_margin_token(b, ctx).map(|vb| [va, vb]))
        }
        _ => None,
    };
    if let Some([first, second]) = parsed {
        set_margin_side(style, s, first);
        set_margin_side(style, e, second);
    }
}

fn set_padding_side(style: &mut ComputedStyle, side: usize, lp: LengthPercentage) {
    match lp {
        LengthPercentage::Px(px) => {
            style.padding[side] = px.max(0.0);
            style.padding_pct[side] = None;
        }
        lp => {
            style.padding[side] = lp.resolve(None).max(0.0);
            style.padding_pct[side] = Some(lp);
        }
    }
}

fn apply_padding_side(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    side: usize,
    raw: &str,
    ctx: LengthContext,
) {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("initial") || t.eq_ignore_ascii_case("unset") {
        style.padding[side] = 0.0;
        style.padding_pct[side] = None;
    } else if t.eq_ignore_ascii_case("inherit") {
        style.padding[side] = parent.padding[side];
        style.padding_pct[side] = parent.padding_pct[side].clone();
    } else if let Some(lp) = parse_non_neg_length_percentage(t, ctx) {
        set_padding_side(style, side, lp);
    }
}

fn apply_padding_pair(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    s: usize,
    e: usize,
    raw: &str,
    ctx: LengthContext,
) {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("initial") || t.eq_ignore_ascii_case("unset") {
        for side in [s, e] {
            style.padding[side] = 0.0;
            style.padding_pct[side] = None;
        }
        return;
    }
    if t.eq_ignore_ascii_case("inherit") {
        for side in [s, e] {
            style.padding[side] = parent.padding[side];
            style.padding_pct[side] = parent.padding_pct[side].clone();
        }
        return;
    }
    let toks = split_top_level_ws(t);
    let parsed = match toks.as_slice() {
        [a] => parse_non_neg_length_percentage(a, ctx).map(|v| [v.clone(), v]),
        [a, b] => parse_non_neg_length_percentage(a, ctx)
            .and_then(|va| parse_non_neg_length_percentage(b, ctx).map(|vb| [va, vb])),
        _ => None,
    };
    if let Some([first, second]) = parsed {
        set_padding_side(style, s, first);
        set_padding_side(style, e, second);
    }
}

/// 边框线宽的计算值，对齐 Blink `StyleBuilderConverter::ClampLineWidth`：
/// 大于 0 且小于 1px 的取 1px，其余向下取整到整数 CSS px。`ch` 等字体相对单位
/// 解析出的小数宽度（如 Linux 上 Ahem 20px 的 `1ch` = 19.984375px）同样取整。
/// 对齐 Blink `LayoutUnit(float)`：确定长度按 1/64 CSS px 向零截断量化。
fn quantize(v: f64) -> f64 {
    if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
        && v != 0.0
    {
        // `Exact` 双精度模式下吸收十进制小数（如 `1.15em * 17em`）的 IEEE 754 尾数 1-2 ULP 负偏差，
        // 避免精确落在 1/64 px 网格点上的几何值被向零截断平白跌落 1/64 px。
        ((v + v.signum() * 1e-11) * 64.0).trunc() / 64.0
    } else {
        (v * 64.0).trunc() / 64.0
    }
}

fn clamp_line_width(width: f64) -> f64 {
    if width > 0.0 && width < 1.0 {
        1.0
    } else {
        width.max(0.0).floor()
    }
}

fn parse_border_width_token(tok: &str, ctx: LengthContext) -> Option<f64> {
    match tok.to_ascii_lowercase().as_str() {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => eval_length_px(tok, ctx)
            .filter(|v| *v >= 0. || tok.contains('('))
            .map(|v| v.max(0.0)),
    }
}

/// 线型记号：是否绘制、inset / outset 的明暗方向（供 border_colors 的其他调用方），以及线型。
fn parse_border_style(tok: &str) -> Option<(bool, Bevel, BorderLine, bool)> {
    let flat = |line| Some((true, Bevel::Flat, line, false));
    match tok.to_ascii_lowercase().as_str() {
        "none" => Some((false, Bevel::Flat, BorderLine::Solid, false)),
        "hidden" => Some((false, Bevel::Flat, BorderLine::Solid, true)),
        "solid" => flat(BorderLine::Solid),
        "groove" => flat(BorderLine::Groove),
        "ridge" => flat(BorderLine::Ridge),
        "dotted" => flat(BorderLine::Dotted),
        "dashed" => flat(BorderLine::Dashed),
        "double" => flat(BorderLine::Double),
        "inset" => Some((true, Bevel::Inset, BorderLine::Inset, false)),
        "outset" => Some((true, Bevel::Outset, BorderLine::Outset, false)),
        _ => None,
    }
}

/// 非表格类盒的立体边框颜色为 currentColor 时的基色（Blink `BorderSideColor`，见 `bevel_base`）。
const BEVEL_CURRENT_COLOR: [u8; 4] = [238, 238, 238, 255];

/// Blink `CalculateBorderStyleColor` 的取色：`dark` 为暗面（inset 的上、左边，outset 的右、下边），
/// 否则为亮面。供帧在绘制 inset / outset / groove / ridge 的每一段时调用。
pub(crate) fn border_shade(color: [u8; 4], dark: bool) -> [u8; 4] {
    button::shade(color, dark)
}

/// CSS Backgrounds 3 §4.2 的 inset / outset：一侧取暗色、另一侧取亮色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bevel {
    Flat,
    Inset,
    Outset,
}

/// 解析非负 `<length-percentage>`（供 `padding` 系列使用）：负字面长度或负百分比判无效返回 `None`，
/// 数学函数（`calc()` / `min()` / `max()` / `clamp()`）在语法合法时保留并在计算/使用阶段钳制到 `0.0`。
fn parse_non_neg_length_percentage(raw: &str, ctx: LengthContext) -> Option<LengthPercentage> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if let Some(pct) = val.strip_suffix('%') {
        let n = pct.parse::<f64>().ok()?;
        return (n.is_finite() && n >= 0.0).then_some(LengthPercentage::Percent(n.max(0.0)));
    }
    if let Some(px) = eval_length_px(val, ctx) {
        if px < 0.0 && !val.contains('(') {
            return None;
        }
        return Some(LengthPercentage::Px(px.max(0.0)));
    }
    // 含 `%` 的数学表达式（如 `calc(50% - 10px)`）：先校验语法合法性，再延后到布局阶段按参照尺寸求值并钳制到 0。
    let probe_ctx = LengthContext {
        percent_base: Some(100.0),
        ..ctx
    };
    eval_length_px(val, probe_ctx)?;
    Some(LengthPercentage::Expr(Box::new(LengthExpr {
        raw: val.to_owned(),
        ctx,
    })))
}

fn parse_length_percentage(raw: &str, ctx: LengthContext) -> Option<LengthPercentage> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if let Some(pct) = val.strip_suffix('%') {
        let n = pct.trim().parse::<f64>().ok()?;
        if n.is_finite() {
            return Some(LengthPercentage::Percent(n));
        }
        return None;
    }
    if let Some(px) = eval_length_px(val, ctx) {
        return Some(LengthPercentage::Px(px));
    }
    // 含 `%` 的数学表达式（如 `calc(50% - 10px)`）：先校验语法合法性，再延后到布局阶段按参照尺寸求值。
    let probe_ctx = LengthContext {
        percent_base: Some(100.0),
        ..ctx
    };
    eval_length_px(val, probe_ctx)?;
    Some(LengthPercentage::Expr(Box::new(LengthExpr {
        raw: val.to_owned(),
        ctx,
    })))
}

fn parse_scale_factor(raw: &str) -> Option<f64> {
    let val = raw.trim();
    if let Some(pct) = val.strip_suffix('%') {
        let n = pct.trim().parse::<f64>().ok()?;
        return n.is_finite().then_some(n / 100.0);
    }
    let n = val.parse::<f64>().ok()?;
    n.is_finite().then_some(n)
}

fn apply_transform(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("initial") {
        style.transforms.clear();
        style.rotated_surface = None;
        return;
    }
    use crate::rotated_surface::Planar;
    let mut ops: Vec<TransformOp> = Vec::new();
    let mut planar: Vec<(usize, Planar)> = Vec::new();
    for tok in split_top_level_ws(trimmed) {
        let Some(open) = tok.find('(') else {
            return;
        };
        if !tok.ends_with(')') {
            return;
        }
        let name = tok[..open].trim().to_ascii_lowercase();
        let inner = &tok[open + 1..tok.len() - 1];
        match name.as_str() {
            "rotate" | "rotatez" => {
                let Some(angle) = crate::rotated_surface::angle(inner) else {
                    return;
                };
                planar.push((ops.len(), Planar::Rotate(angle)));
            }
            // CSS Transforms 1 §9.1：skew(ax[, ay])、skewX(a)、skewY(a) 即 matrix(1, tan(ay), tan(ax), 1, 0, 0)。
            "skew" | "skewx" | "skewy" => {
                let Some(angles) = split_top_level(inner, b',')
                    .into_iter()
                    .map(crate::rotated_surface::angle)
                    .collect::<Option<Vec<f64>>>()
                else {
                    return;
                };
                let (ax, ay) = match (name.as_str(), angles.as_slice()) {
                    ("skew" | "skewx", [x]) => (*x, 0.),
                    ("skew", [x, y]) => (*x, *y),
                    ("skewy", [y]) => (0., *y),
                    _ => return,
                };
                let (tx, ty) = (libm::tan(ax), libm::tan(ay));
                if !(tx.is_finite() && ty.is_finite()) {
                    return;
                }
                push_planar(&mut ops, &mut planar, [1., ty, tx, 1., 0., 0.]);
            }
            // matrix(a, b, c, d, e, f)：六个逗号分隔的 <number>，平移分量为 px。
            "matrix" => {
                let Some(values) = split_top_level(inner, b',')
                    .into_iter()
                    .map(|a| a.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
                    .collect::<Option<Vec<f64>>>()
                else {
                    return;
                };
                let Ok(m) = <[f64; 6]>::try_from(values) else {
                    return;
                };
                push_planar(&mut ops, &mut planar, m);
            }
            "translatex" => {
                let Some(x) = parse_length_percentage(inner, ctx) else {
                    return;
                };
                ops.push(TransformOp::Translate(x, LengthPercentage::ZERO));
            }
            "translatey" => {
                let Some(y) = parse_length_percentage(inner, ctx) else {
                    return;
                };
                ops.push(TransformOp::Translate(LengthPercentage::ZERO, y));
            }
            "translate" => {
                let args = split_top_level(inner, b',');
                if args.is_empty() || args.len() > 2 {
                    return;
                }
                let Some(x) = parse_length_percentage(args[0], ctx) else {
                    return;
                };
                let y = match args.get(1) {
                    Some(a) => {
                        let Some(v) = parse_length_percentage(a, ctx) else {
                            return;
                        };
                        v
                    }
                    None => LengthPercentage::ZERO,
                };
                ops.push(TransformOp::Translate(x, y));
            }
            "scale" => {
                let args = split_top_level(inner, b',');
                if args.is_empty() || args.len() > 2 {
                    return;
                }
                let Some(sx) = parse_scale_factor(args[0]) else {
                    return;
                };
                let sy = match args.get(1) {
                    Some(a) => {
                        let Some(v) = parse_scale_factor(a) else {
                            return;
                        };
                        v
                    }
                    None => sx,
                };
                ops.push(TransformOp::Scale(sx, sy));
            }
            "scalex" => {
                let Some(sx) = parse_scale_factor(inner) else {
                    return;
                };
                ops.push(TransformOp::Scale(sx, 1.0));
            }
            "scaley" => {
                let Some(sy) = parse_scale_factor(inner) else {
                    return;
                };
                ops.push(TransformOp::Scale(1.0, sy));
            }
            _ => return,
        }
    }
    if !planar.is_empty() {
        // 旋转、斜切等只在支持的独立表面上接管完整变换序列。其余盒沿用整个声明无效
        // 时的上一条合法声明，不能只应用列表中的平移和缩放。
        style.rotated_surface = Some(Box::new(crate::rotated_surface::Sequence::new(ops, planar)));
    } else if !ops.is_empty() {
        style.rotated_surface = None;
        style.transforms = ops;
    }
}

/// `matrix()` / `skew()` 的结果：轴对齐（`b = c = 0`）的按 `translate(e, f) scale(a, d)` 交给平移与
/// 缩放路径，整棵子树照常变换；其余交给独立表面（见 [`crate::rotated_surface`]）。
fn push_planar(
    ops: &mut Vec<TransformOp>,
    planar: &mut Vec<(usize, crate::rotated_surface::Planar)>,
    m: [f64; 6],
) {
    let [a, b, c, d, e, f] = m;
    if b == 0. && c == 0. {
        ops.push(TransformOp::Translate(
            LengthPercentage::Px(e),
            LengthPercentage::Px(f),
        ));
        if a != 1. || d != 1. {
            ops.push(TransformOp::Scale(a, d));
        }
    } else {
        planar.push((ops.len(), crate::rotated_surface::Planar::Matrix(m)));
    }
}

fn apply_transform_origin(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("initial") {
        style.transform_origin = [
            LengthPercentage::Percent(50.0),
            LengthPercentage::Percent(50.0),
        ];
        return;
    }
    let toks = split_top_level_ws(trimmed);
    if toks.is_empty() || toks.len() > 3 {
        return;
    }
    let parse_horiz = |t: &str| -> Option<LengthPercentage> {
        match t.to_ascii_lowercase().as_str() {
            "left" => Some(LengthPercentage::Percent(0.0)),
            "center" => Some(LengthPercentage::Percent(50.0)),
            "right" => Some(LengthPercentage::Percent(100.0)),
            _ => parse_length_percentage(t, ctx),
        }
    };
    let parse_vert = |t: &str| -> Option<LengthPercentage> {
        match t.to_ascii_lowercase().as_str() {
            "top" => Some(LengthPercentage::Percent(0.0)),
            "center" => Some(LengthPercentage::Percent(50.0)),
            "bottom" => Some(LengthPercentage::Percent(100.0)),
            _ => parse_length_percentage(t, ctx),
        }
    };
    let (ox, oy) = match toks.len() {
        1 => match toks[0].to_ascii_lowercase().as_str() {
            "top" => (
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(0.0),
            ),
            "bottom" => (
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(100.0),
            ),
            _ => {
                let Some(x) = parse_horiz(toks[0]) else {
                    return;
                };
                (x, LengthPercentage::Percent(50.0))
            }
        },
        _ => {
            let t0 = toks[0].to_ascii_lowercase();
            let t1 = toks[1].to_ascii_lowercase();
            let swapped =
                matches!(t0.as_str(), "top" | "bottom") || matches!(t1.as_str(), "left" | "right");
            if swapped {
                let (Some(y), Some(x)) = (parse_vert(toks[0]), parse_horiz(toks[1])) else {
                    return;
                };
                (x, y)
            } else {
                let (Some(x), Some(y)) = (parse_horiz(toks[0]), parse_vert(toks[1])) else {
                    return;
                };
                (x, y)
            }
        }
    };
    style.transform_origin = [ox, oy];
}

fn parse_list_style_type(val: &str) -> Option<ListStyleType> {
    let val = val.trim();
    match val.to_ascii_lowercase().as_str() {
        "none" => Some(ListStyleType::None),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        "disclosure-closed" => Some(ListStyleType::DisclosureClosed),
        "disclosure-open" => Some(ListStyleType::DisclosureOpen),
        "initial" => Some(ListStyleType::Disc),
        // `symbols()` 匿名样式与任意 `<counter-style-name>`；未定义的名字在生成时按 decimal。
        lower if lower.starts_with("symbols(") => {
            crate::counter_style::anonymous(val).map(|_| ListStyleType::Counter(val.to_owned()))
        }
        _ if crate::counter_style::is_custom_ident(val) => Some(ListStyleType::Counter(
            crate::counter_style::normalize_name(val).into_owned(),
        )),
        _ => None,
    }
}

/// `list-style-image`：`none` 或 `url()`。返回 `Some(None)` 表示 none。
fn parse_list_style_image(val: &str) -> Option<Option<std::sync::Arc<str>>> {
    let val = val.trim();
    if val.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let inner = strip_prefix_ci(val, "url(")?.strip_suffix(')')?.trim();
    let url = unquote(inner);
    (!url.is_empty()).then(|| Some(std::sync::Arc::from(url)))
}

fn parse_list_style_position(val: &str) -> Option<ListStylePosition> {
    match val.trim().to_ascii_lowercase().as_str() {
        "outside" => Some(ListStylePosition::Outside),
        "inside" => Some(ListStylePosition::Inside),
        _ => None,
    }
}

/// 解析 `text-wrap-style` 关键字（Blink `css_properties.json5`：auto / balance / pretty / stable）。
fn parse_text_wrap_style(val: &str) -> Option<TextWrapStyle> {
    match val {
        "auto" => Some(TextWrapStyle::Auto),
        "balance" => Some(TextWrapStyle::Balance),
        "pretty" => Some(TextWrapStyle::Pretty),
        "stable" => Some(TextWrapStyle::Stable),
        _ => None,
    }
}

fn parse_text_align(val: &str) -> Option<TextAlign> {
    match val.to_ascii_lowercase().as_str() {
        "start" => Some(TextAlign::Start),
        "end" => Some(TextAlign::End),
        "left" => Some(TextAlign::Left),
        "right" => Some(TextAlign::Right),
        "center" => Some(TextAlign::Center),
        "justify" => Some(TextAlign::Justify),
        _ => None,
    }
}

fn parse_line_height(raw: &str, ctx: LengthContext) -> Option<LineHeight> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("normal") {
        return Some(LineHeight::Normal);
    }
    if let Ok(n) = val.parse::<f64>() {
        if n.is_finite() && n >= 0.0 {
            return Some(LineHeight::Number(n));
        }
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            return Some(LineHeight::LengthPx(ctx.em * n / 100.0));
        }
    }
    eval_length_px(val, ctx).map(LineHeight::LengthPx)
}

fn has_metric_unit(value: &str) -> bool {
    value.as_bytes().windows(3).any(|s| {
        s[0].is_ascii_digit()
            && (s[1..].eq_ignore_ascii_case(b"ch") || s[1..].eq_ignore_ascii_case(b"ex"))
    })
}

fn legacy_font_size(raw: &str) -> Option<font_size::Keyword> {
    let value = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut chars = digits.bytes().take_while(u8::is_ascii_digit).peekable();
    chars.peek()?;
    let size = chars.fold(0i32, |n, c| (n * 10 + i32::from(c - b'0')).min(7));
    let index = match value.as_bytes().first()? {
        b'+' => 3 + size,
        b'-' => 3 - size,
        _ => size,
    }
    .clamp(1, 7);
    Some(font_size::Keyword::from_legacy(index as u8))
}

fn parse_font_size(raw: &str, parent_fs: f64, ctx: LengthContext) -> Option<f64> {
    // 绝对尺寸关键字由调用方按族查表（见 [`font_size`]），这里只处理相对父字号与长度。
    let val = raw.trim();
    if val.eq_ignore_ascii_case("smaller") {
        return Some(parent_fs / 1.2);
    }
    if val.eq_ignore_ascii_case("larger") {
        return Some(parent_fs * 1.2);
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(parent_fs * n / 100.0);
            }
        }
    }
    eval_length_px(val, ctx).filter(|&px| px >= 0.0)
}

fn parse_length_or_auto(raw: &str, ctx: LengthContext) -> Option<LengthOrAuto> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("auto") {
        return Some(LengthOrAuto::Auto);
    }
    if let Some(cqw) = parse_cqw(val) {
        return Some(LengthOrAuto::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() {
                return Some(LengthOrAuto::Percent(n));
            }
        }
    }
    if let Some(px) = eval_length_px(val, ctx) {
        return Some(LengthOrAuto::Px(px));
    }
    if val.contains('%') {
        let lower = val.to_ascii_lowercase();
        if !lower.contains("min(") && !lower.contains("max(") && !lower.contains("clamp(") {
            let eval_at = |base: f64| {
                eval_length_px(
                    val,
                    LengthContext {
                        percent_base: Some(base),
                        ..ctx
                    },
                )
            };
            if let (Some(v0), Some(v100), Some(v10000)) =
                (eval_at(0.0), eval_at(100.0), eval_at(10_000.0))
            {
                let pct = v100 - v0;
                if v0.is_finite() && pct.is_finite() && (v10000 - (v0 + pct * 100.0)).abs() <= 1e-3
                {
                    return Some(LengthOrAuto::Calc {
                        percent: pct,
                        px: v0,
                    });
                }
            }
        }
    }
    None
}

fn parse_min_size(raw: &str, ctx: LengthContext) -> Option<MinSize> {
    let val = raw.trim();
    let lower = val.to_ascii_lowercase();
    match lower.as_str() {
        "auto" => return Some(MinSize::Auto),
        "min-content" => return Some(MinSize::MinContent),
        "max-content" => return Some(MinSize::MaxContent),
        _ => {}
    }
    if let Some(cqw) = parse_cqw(val) {
        return Some(MinSize::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(MinSize::Percent(n));
            }
        }
    }
    eval_length_px(val, ctx).map(|px| MinSize::Px(px.max(0.0)))
}

fn parse_max_size(raw: &str, ctx: LengthContext) -> Option<MaxSize> {
    let val = raw.trim();
    let lower = val.to_ascii_lowercase();
    match lower.as_str() {
        "none" => return Some(MaxSize::None),
        "min-content" => return Some(MaxSize::MinContent),
        "max-content" => return Some(MaxSize::MaxContent),
        "fit-content" => return Some(MaxSize::FitContent),
        _ => {}
    }
    if let Some(cqw) = parse_cqw(val) {
        return (cqw.is_finite() && cqw >= 0.0).then_some(MaxSize::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(MaxSize::Percent(n));
            }
        }
    }
    // 负的字面长度是无效声明，不可清除前一个有效上限。数学函数合法但
    // 结果越界时则在计算值阶段限到零。
    eval_length_px(val, ctx)
        .filter(|px| px.is_finite() && (*px >= 0.0 || !val.starts_with('-')))
        .map(|px| MaxSize::Px(px.max(0.0)))
}

fn parse_box_edges(raw: &str, ctx: LengthContext) -> Option<[LengthPercentage; 4]> {
    let toks = split_top_level_ws(raw);
    let mut parts: Vec<LengthPercentage> = Vec::with_capacity(toks.len());
    for t in toks {
        parts.push(parse_non_neg_length_percentage(t, ctx)?);
    }
    match parts.as_slice() {
        [a] => Some([a.clone(), a.clone(), a.clone(), a.clone()]),
        [v, h] => Some([v.clone(), h.clone(), v.clone(), h.clone()]),
        [t, h, b] => Some([t.clone(), h.clone(), b.clone(), h.clone()]),
        [t, r, b, l] => Some([t.clone(), r.clone(), b.clone(), l.clone()]),
        _ => None,
    }
}

fn parse_margin_edges(raw: &str, ctx: LengthContext) -> Option<[MarginValue; 4]> {
    let toks = split_top_level_ws(raw);
    let mut parts: Vec<MarginValue> = Vec::with_capacity(toks.len());
    for t in toks {
        parts.push(parse_margin_token(t, ctx)?);
    }
    match parts.as_slice() {
        [a] => Some([a.clone(), a.clone(), a.clone(), a.clone()]),
        [v, h] => Some([v.clone(), h.clone(), v.clone(), h.clone()]),
        [t, h, b] => Some([t.clone(), h.clone(), b.clone(), h.clone()]),
        [t, r, b, l] => Some([t.clone(), r.clone(), b.clone(), l.clone()]),
        _ => None,
    }
}

/// 按配对的括号展开 `var(--name, fallback)`（支持任意嵌套如 `var(--a, var(--b, 12px))`）。
/// 无 `var(` 时零堆分配直接借用原串。
fn resolve_vars<'a>(
    value: &'a str,
    custom_props: &BTreeMap<String, String>,
) -> std::borrow::Cow<'a, str> {
    if first_var(value).is_none() {
        return std::borrow::Cow::Borrowed(value);
    }
    let mut cur = value.to_owned();
    for _depth in 0..16 {
        let Some((start, open, close)) = first_var(&cur) else {
            break;
        };
        let inside = &cur[open..close];
        let (name, fallback) = split_var_args(inside);
        let replacement = custom_props
            .get(name)
            .map(String::as_str)
            .or(fallback)
            .unwrap_or("");
        cur = format!("{}{replacement}{}", &cur[..start], &cur[close + 1..]);
    }
    std::borrow::Cow::Owned(cur)
}

/// 找到第一个独立 var() 的函数名、参数起点和闭括号。先决定是否需要回退，
/// 避免展开无效的备用分支，也不替换 CSS 字符串或其他函数名的一部分。
fn first_var(s: &str) -> Option<(usize, usize, usize)> {
    if !s.contains('(') {
        return None;
    }
    let mut chars = s.char_indices();
    let mut quote = None;
    while let Some((i, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if matches!(ch, 'v' | 'V')
            && strip_prefix_ci(&s[i..], "var(").is_some()
            && !s[..i].ends_with(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
            })
        {
            let open = i + 4;
            let close = open + find_matching_paren(&s[open..])?;
            return Some((i, open, close));
        }
    }
    None
}

fn split_var_args(inside: &str) -> (&str, Option<&str>) {
    match find_top_level_byte(inside, b',') {
        Some(pos) => (inside[..pos].trim(), Some(inside[pos + 1..].trim())),
        None => (inside.trim(), None),
    }
}

/// 解析声明块：尊重引号与括号内的分号（例如 `url("data:font/woff;base64,...")`），
/// 跳过嵌套规则块（CSS Nesting），同时提取并剥离声明末尾的 `!important`（CSS Cascade 5 §6.1）。
/// 自定义属性允许空值（`--x:;`）。
fn parse_declarations(body: &str) -> Vec<Declaration> {
    stylesheet::declarations(body)
}

fn is_hyperlink(dom: &DomTree, id: NodeId) -> bool {
    // 离线布局没有浏览历史；仅判断 HTML 元素和属性，不请求链接目标。
    fl_selectors::tree::is_link(dom, id)
}

/// 将相对路径或 `file://` URL 解析为本地文件路径（去除 `?query` / `#fragment` 并解码 `%HH`）。
pub(crate) fn resolve_local_path(base_dir: &Path, href: &str) -> PathBuf {
    let trimmed = href.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();
    if let Some(rest) = strip_prefix_ci(without_query, "file:///") {
        let decoded = percent_decode_str(rest);
        // Windows 盘符路径（如 `D:/foo`）保持无前导斜杠；Unix 绝对路径保留前导 `/`。
        let bytes = decoded.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(decoded);
        }
        return PathBuf::from(format!("/{decoded}"));
    }
    let decoded = percent_decode_str(without_query);
    base_dir.join(decoded)
}

#[path = "css_comments.rs"]
mod css_comments;
use css_comments::strip_css_comments;

/// 在引号、圆括号、方括号外部按 `sep` 字节拆分字符串。
fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let mut start: usize = 0;
    let mut i: usize = 0;
    let mut paren: usize = 0;
    let mut bracket: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if paren == 0 && bracket == 0 && b == sep {
            out.push(&s[start..i]);
            start = i + 1;
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// 在引号与括号外部按 ASCII 空白拆分（保留 `clamp(1px, 2vw, 3px)` 为单个 token）。
fn split_top_level_ws(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let mut i: usize = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut paren: usize = 0;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if paren == 0 && b.is_ascii_whitespace() {
                break;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
        out.push(&s[start..i]);
    }
    out
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth: usize = 1;
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        // CSS 转义在引号外也有效，例如回退值中的 a\)b。
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 从 `@font-face` 的 `src` 描述符中按顺序提取全部候选 `url(...)`：跳过 `local(...)`，并按
/// CSS Fonts 4 §4.3.1 丢弃 `format()` 提示不受支持的条目（字体数据本身解不开时由调用方回退到下一个条目）。
fn extract_src_urls(v: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for item in split_top_level(v, b',') {
        let trimmed = item.trim();
        if let Some(fmt) = extract_top_level_func_arg(trimmed, b"format(") {
            if !is_supported_font_format(fmt) {
                continue;
            }
        }
        if let Some(raw_u) = extract_top_level_func_arg(trimmed, b"url(") {
            let unq = unquote(raw_u);
            if !unq.is_empty() {
                urls.push(unq.to_owned());
            }
        }
    }
    urls
}

fn is_supported_font_format(fmt: &str) -> bool {
    matches!(
        unquote(fmt).to_ascii_lowercase().as_str(),
        "truetype"
            | "opentype"
            | "woff"
            | "woff2"
            | "collection"
            | "truetype-variations"
            | "opentype-variations"
            | "woff-variations"
            | "woff2-variations"
    )
}

fn extract_top_level_func_arg<'a>(s: &'a str, func_prefix: &[u8]) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let plen = func_prefix.len();
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    let mut paren: usize = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if paren == 0
            && i + plen <= bytes.len()
            && bytes[i..i + plen].eq_ignore_ascii_case(func_prefix)
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'-')
        {
            let open = i + plen;
            if let Some(rel_close) = find_matching_paren(&s[open..]) {
                return Some(&s[open..open + rel_close]);
            }
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(t)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_combine_uses_effective_decorations_up_to_atomic_boxes() {
        let dom = DomTree::parse(
            r#"<!doctype html><body>
            <u><span><i id="nested" style="text-decoration:none">123</i></span></u>
            <u><span style="display:inline-block"><i id="isolated">123</i></span></u>
            <span style="display:inline-block;text-decoration:overline red"><i id="inner">123</i></span>
            <i id="both" style="text-decoration-line:overline line-through">123</i>
            <i id="strike" style="text-decoration:underline;text-decoration-line:line-through">123</i>
            </body>"#,
        );
        let styles = load_document_styles(&dom, Path::new("."), None, &mut FontRegistry::new())
            .unwrap()
            .compute_tree_with_viewport(&dom, 800.0, 600.0);
        let by_id = |id: &str| {
            styles
                .keys()
                .copied()
                .find(|&n| dom.attr(n, "id") == Some(id))
                .unwrap()
        };
        // 传播不改变元素自身的计算值。
        assert!(!styles[&by_id("nested")].text_underline);
        assert!(styles[&by_id("strike")].text_line_through);
        for (id, expected) in [
            ("nested", true),
            ("isolated", false),
            ("inner", true),
            ("both", true),
            ("strike", false),
        ] {
            assert_eq!(
                has_text_combine_decoration(&dom, &styles, by_id(id)),
                expected,
                "{id}"
            );
        }
    }

    #[test]
    fn logical_borders_follow_the_block_axis() {
        for (mode, expected, end) in [
            ("horizontal-tb", [2.0, 0.0, 3.0, 0.0], 2),
            ("vertical-rl", [0.0, 2.0, 0.0, 3.0], 3),
            ("vertical-lr", [0.0, 3.0, 0.0, 2.0], 1),
        ] {
            let dom = DomTree::parse(&format!(
                r#"<!doctype html><html style="direction:rtl; border-block-start:2px solid; border-block-end:3px solid #123456; writing-mode:{mode}">"#
            ));
            let mut fonts = FontRegistry::new();
            let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
            let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
            let style = &styles[&dom.document_element().unwrap()];
            assert_eq!(style.border_width, expected);
            assert_eq!(style.border_colors()[end], [0x12, 0x34, 0x56, 255]);
        }
    }

    #[test]
    fn inset_and_outset_borders_shade_each_side() {
        let dom = DomTree::parse(
            r#"<!doctype html><body><iframe id="ua"></iframe><div id="tinted" style="border:2px inset #c1121f;color:#123456"></div><div id="out" style="border:3px outset;border-left-style:solid"></div><table id="t" style="border:2px inset"></table></body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        // UA 的 iframe 边框：currentColor 以 rgb(238, 238, 238) 为基色，上、左边取暗色。
        let ua = &styles[&by_id("ua")];
        assert_eq!(ua.border_width, [2.; 4]);
        let (dark, light) = ([154, 154, 154, 255], [238, 238, 238, 255]);
        assert_eq!(ua.border_colors(), [dark, light, light, dark]);
        let tinted = styles[&by_id("tinted")].border_colors();
        assert_eq!(tinted[1], tinted[2]);
        assert_ne!(tinted[0], tinted[1]);
        let out = styles[&by_id("out")].border_colors();
        assert_eq!(out, [light, dark, dark, [0, 0, 0, 255]]);
        // 合并边框模型不在这里改色。
        assert_eq!(
            styles[&by_id("t")].border_flat_colors(),
            [[0, 0, 0, 255]; 4]
        );
    }

    /// 表格类盒的立体边框以 color 属性为 currentColor 的基色，其余盒用 rgb(238, 238, 238)
    /// （Blink `BorderSideColor`）。基色 #111111 很暗，暗面取 Light()、亮面取 Light().Light()；
    /// #eaeaea 不够亮，暗面取 Dark()、亮面取 Light()（CfT 158 参考像素一致）。
    #[test]
    fn table_boxes_shade_bevel_borders_from_current_color() {
        let dom = DomTree::parse(
            r#"<!doctype html><body style="color:#111111"><table id="t" border="1"><tr><td id="c">x</td></tr></table><div id="d" style="border:1px outset"></div><div id="g" style="display:table-cell;border:1px inset;color:#eaeaea"></div></body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        let (dark, light) = ([101, 101, 101, 255], [185, 185, 185, 255]);
        // outset：上、左亮；inset：上、左暗。
        assert_eq!(
            styles[&by_id("t")].border_colors(),
            [light, dark, dark, light]
        );
        assert_eq!(
            styles[&by_id("c")].border_colors(),
            [dark, light, light, dark]
        );
        let (d238, l238) = ([154, 154, 154, 255], [238, 238, 238, 255]);
        assert_eq!(
            styles[&by_id("d")].border_colors(),
            [l238, d238, d238, l238]
        );
        let (dark, light) = ([150, 150, 150, 255], [255, 255, 255, 255]);
        assert_eq!(
            styles[&by_id("g")].border_colors(),
            [dark, light, light, dark]
        );
    }

    /// 浮动、绝对定位、弹性 / 网格项目与根元素的内部表格盒被块化后不再是表格类盒，立体边框的
    /// currentColor 回到 rgb(238, 238, 238)；表格与行内表格块化后仍按 color（CfT 158 实测）。
    #[test]
    fn blockified_internal_table_boxes_use_default_bevel_base() {
        let dom = DomTree::parse(
            r#"<!doctype html><body style="color:#b03a2e"><div id="cell" style="display:table-cell;border:2px inset"></div><div id="table" style="display:table;float:left;border:2px inset"></div><div id="itable" style="display:inline-table;position:absolute;border:2px inset"></div><div id="fcell" style="display:table-cell;float:left;border:2px inset"></div><div id="arow" style="display:table-row;position:absolute;border:2px inset"></div><div style="display:flex"><div id="flex" style="display:table-cell;border:2px inset"></div></div><div style="display:grid"><div id="grid" style="display:table-caption;border:2px inset"></div></div><div style="display:-webkit-box"><div id="wbox" style="display:table-cell;border:2px inset"></div></div></body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        let inset = |base: [u8; 4]| {
            let (dark, light) = (button::shade(base, true), button::shade(base, false));
            [dark, light, light, dark]
        };
        let current = inset([0xb0, 0x3a, 0x2e, 255]);
        let default = inset(BEVEL_CURRENT_COLOR);
        for id in ["cell", "table", "itable", "wbox"] {
            assert_eq!(styles[&by_id(id)].border_colors(), current, "{id}");
        }
        for id in ["fcell", "arow", "flex", "grid"] {
            assert_eq!(styles[&by_id(id)].border_colors(), default, "{id}");
        }
        // 块化不改变表格布局所用的角色。
        assert_eq!(styles[&by_id("fcell")].table.role, TableRole::Cell);
    }

    #[test]
    fn var_preserves_nested_functions_and_siblings() {
        let props = BTreeMap::from([("--尺寸".to_owned(), "8px".to_owned())]);
        assert_eq!(
            resolve_vars(
                "var(--a, calc(100vw - min(1vh, var(--尺寸)))) var(--尺寸, rgb(1, 2, 3))",
                &props,
            ),
            "calc(100vw - min(1vh, 8px)) 8px"
        );
        let incomplete = "var(--尺寸, calc(100vh - 1px)";
        assert_eq!(resolve_vars(incomplete, &props), incomplete);
    }

    #[test]
    fn var_ignores_literals_and_escaped_parentheses() {
        let props = BTreeMap::from([("--x".to_owned(), "ok".to_owned())]);
        assert_eq!(
            resolve_vars(
                r#""var(--x)" var(--x, 'a)b') var(--x, a\)b) my-var(--x)"#,
                &props
            ),
            r#""var(--x)" ok ok my-var(--x)"#
        );
    }

    #[test]
    fn text_emphasis_position_parses_horizontal_and_vertical_axes() {
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        let set = |style: &mut ComputedStyle, val: &str| {
            emphasis_style::apply(style, &parent, "text-emphasis-position", val);
        };
        // (横排在 under 侧, 竖排在 left 侧)
        let pos = |style: &ComputedStyle| (style.emphasis_under, style.emphasis_left);
        assert_eq!(pos(&style), (false, false));

        set(&mut style, "under left");
        assert_eq!(pos(&style), (true, true));

        set(&mut style, "under");
        assert_eq!(pos(&style), (true, false));

        set(&mut style, "over left");
        assert_eq!(pos(&style), (false, true));

        // 不合语法的整条作废，保留原值（Chrome 160 实测）；initial 回到 over right。
        for invalid in [
            "left",
            "right",
            "over under",
            "left right",
            "over foo",
            "foo",
            "",
        ] {
            set(&mut style, "under left");
            set(&mut style, invalid);
            assert_eq!(pos(&style), (true, true), "{invalid:?}");
        }
        set(&mut style, "LEFT OVER");
        assert_eq!(pos(&style), (false, true));
        set(&mut style, "initial");
        assert_eq!(pos(&style), (false, false));
    }

    #[test]
    fn emphasis_auto_shape_resolves_per_writing_mode_at_use_time() {
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        emphasis_style::apply(&mut style, &parent, "text-emphasis", "open");
        // Blink 158：横排排版模式下 auto 形状为 dot，竖排为 sesame。
        assert_eq!(style.emphasis_mark().as_deref(), Some("\u{25E6}"));
        let mut child = style.clone();
        child.writing_mode = WritingMode::VerticalRl;
        assert_eq!(child.emphasis_mark().as_deref(), Some("\u{FE46}"));
        emphasis_style::apply(&mut style, &parent, "text-emphasis-style", "'\u{203B}x'");
        assert_eq!(style.emphasis_mark().as_deref(), Some("\u{203B}"));
        assert!(!emphasis_style::can_receive_emphasis(' '));
        assert!(!emphasis_style::can_receive_emphasis('\u{200D}'));
        assert!(emphasis_style::can_receive_emphasis('\u{3002}'));
    }

    #[test]
    fn text_stroke_keywords_scale_with_the_font() {
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        let ctx = LengthContext {
            em: 48.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        };
        decoration::apply(&mut style, &parent, "-webkit-text-stroke", "thick red", ctx);
        assert_eq!(
            style.decoration.stroke.resolve([0; 4]),
            Some((5., [255, 0, 0, 255]))
        );
        decoration::apply(&mut style, &parent, "-webkit-text-stroke-width", "10%", ctx);
        assert_eq!(
            style.decoration.stroke.resolve([0; 4]),
            Some((5., [255, 0, 0, 255]))
        );
        decoration::apply(&mut style, &parent, "-webkit-text-stroke", "initial", ctx);
        assert_eq!(style.decoration.stroke.resolve([0; 4]), None);
    }

    #[test]
    fn hanging_punctuation_grammar_and_exclusivity() {
        assert!(HangingPunctuation::NONE.is_none());
        assert_eq!(
            HangingPunctuation::parse("none"),
            Some(HangingPunctuation::NONE)
        );
        assert_eq!(
            HangingPunctuation::parse("  FIRST  allow-end  LAST "),
            Some(HangingPunctuation {
                first: true,
                last: true,
                allow_end: true,
                force_end: false,
            })
        );
        assert_eq!(
            HangingPunctuation::parse("last force-end"),
            Some(HangingPunctuation {
                first: false,
                last: true,
                allow_end: false,
                force_end: true,
            })
        );
        assert!(!HangingPunctuation::parse("first").unwrap().is_none());
        // 互斥项、重复项、none 与其他词混用、未知词或空串均判无效。
        for invalid in [
            "",
            "   ",
            "allow-end force-end",
            "force-end allow-end",
            "first allow-end force-end",
            "first first",
            "last last",
            "none first",
            "first none",
            "bogus",
        ] {
            assert_eq!(HangingPunctuation::parse(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn typography_text4_and_line_grid_inheritance_and_keywords() {
        let dom = DomTree::parse(
            r#"<!doctype html><style>
                #p {
                    hanging-punctuation: first allow-end;
                    line-grid: create;
                    line-snap: baseline;
                    text-justify: kashida;
                    hyphenate-limit-lines: 2;
                    hyphenate-limit-last: page;
                }
                #c1 {
                    line-grid: invalid-val;
                    hanging-punctuation: allow-end force-end;
                }
                #c2 {
                    hanging-punctuation: initial;
                    line-grid: inherit;
                    line-snap: contain;
                    text-justify: inter-word;
                }
                #c3 {
                    line-grid: create;
                    line-grid: unset;
                    line-snap: unset;
                    hanging-punctuation: unset;
                }
            </style><body>
                <div id="p">
                    <div id="c1"></div>
                    <div id="c2"></div>
                    <div id="c3"></div>
                </div>
            </body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 480.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };

        let p = &styles[&by_id("p")];
        let expected_hp = HangingPunctuation {
            first: true,
            last: false,
            allow_end: true,
            force_end: false,
        };
        assert_eq!(p.hanging_punctuation, expected_hp);
        assert_eq!(p.line_grid, LineGrid::Create);
        assert_eq!(p.line_snap, LineSnap::Baseline);
        assert_eq!(p.text_justify, TextJustify::Kashida);
        assert_eq!(p.hyphenate.limit_lines, Some(2));
        assert_eq!(p.hyphenate.limit_last, HyphenateLimitLast::Page);

        // c1：line-grid 非继承回到 MatchParent；其余继承属性沿用父值，无效声明被忽略。
        let c1 = &styles[&by_id("c1")];
        assert_eq!(c1.hanging_punctuation, expected_hp);
        assert_eq!(c1.line_grid, LineGrid::MatchParent);
        assert_eq!(c1.line_snap, LineSnap::Baseline);
        assert_eq!(c1.text_justify, TextJustify::Kashida);
        assert_eq!(c1.hyphenate.limit_lines, Some(2));
        assert_eq!(c1.hyphenate.limit_last, HyphenateLimitLast::Page);

        // c2：显式覆盖与 inherit / initial。
        let c2 = &styles[&by_id("c2")];
        assert_eq!(c2.hanging_punctuation, HangingPunctuation::NONE);
        assert_eq!(c2.line_grid, LineGrid::Create);
        assert_eq!(c2.line_snap, LineSnap::Contain);
        assert_eq!(c2.text_justify, TextJustify::InterWord);

        // c3：非继承属性 line-grid 的 unset 回到 MatchParent；继承属性 unset 继承父值。
        let c3 = &styles[&by_id("c3")];
        assert_eq!(c3.line_grid, LineGrid::MatchParent);
        assert_eq!(c3.line_snap, LineSnap::Baseline);
        assert_eq!(c3.hanging_punctuation, expected_hp);
    }

    #[test]
    fn kihon_hanmen_font_adjust_harmonize_and_punctuation_style_parsing() {
        let dom = DomTree::parse(
            r#"<!doctype html><style>
                #root {
                    line-grid: create kihon-hanmen;
                    -fl-font-harmonize: auto;
                    -fl-punctuation-style: kaiming;
                    font-size-adjust: ic-width from-font;
                }
                #c1 {
                    line-grid: kihon-hanmen;
                    font-size-adjust: ex-height 0.52;
                }
                #c2 {
                    line-grid: kihon-hanmen create;
                    -fl-font-harmonize: none;
                    -fl-punctuation-style: fullwidth;
                    font-size-adjust: from-font;
                }
                #c3 {
                    line-grid: create kihon-hanmen extra;
                    -fl-font-harmonize: bogus;
                    -fl-punctuation-style: bogus;
                    font-size-adjust: ic-width 0.95;
                }
                #c4 {
                    -fl-font-harmonize: initial;
                    -fl-punctuation-style: initial;
                    font-size-adjust: none;
                }
            </style><body>
                <div id="root">
                    <div id="c1"></div>
                    <div id="c2"></div>
                    <div id="c3"></div>
                    <div id="c4"></div>
                </div>
            </body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 480.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };

        let root = &styles[&by_id("root")];
        assert_eq!(root.line_grid, LineGrid::CreateKihonHanmen);
        assert!(root.font_harmonize);
        assert_eq!(root.punctuation_style, PunctuationStyle::Kaiming);
        assert_eq!(root.font_size_adjust, Some(FontSizeAdjust::IcFromFont));

        let c1 = &styles[&by_id("c1")];
        assert_eq!(c1.line_grid, LineGrid::CreateKihonHanmen);
        assert!(c1.font_harmonize);
        assert_eq!(c1.punctuation_style, PunctuationStyle::Kaiming);
        assert_eq!(c1.font_size_adjust, Some(FontSizeAdjust::ExHeight(0.52)));

        let c2 = &styles[&by_id("c2")];
        assert_eq!(c2.line_grid, LineGrid::CreateKihonHanmen);
        assert!(!c2.font_harmonize);
        assert_eq!(c2.punctuation_style, PunctuationStyle::Fullwidth);
        assert_eq!(c2.font_size_adjust, Some(FontSizeAdjust::ExFromFont));

        let c3 = &styles[&by_id("c3")];
        assert_eq!(c3.line_grid, LineGrid::MatchParent);
        assert!(c3.font_harmonize);
        assert_eq!(c3.punctuation_style, PunctuationStyle::Kaiming);
        assert_eq!(c3.font_size_adjust, Some(FontSizeAdjust::IcWidth(0.95)));

        let c4 = &styles[&by_id("c4")];
        assert!(!c4.font_harmonize);
        assert_eq!(c4.punctuation_style, PunctuationStyle::Normal);
        assert_eq!(c4.font_size_adjust, None);
    }

    #[test]
    fn text_combine_upright_digits_parse_and_cascade() {
        assert_eq!(
            parse_text_combine_upright("none"),
            Some(TextCombineUpright::None)
        );
        assert_eq!(
            parse_text_combine_upright("  ALL  "),
            Some(TextCombineUpright::All)
        );
        assert_eq!(
            parse_text_combine_upright("digits"),
            Some(TextCombineUpright::Digits(2))
        );
        assert_eq!(
            parse_text_combine_upright("Digits 2"),
            Some(TextCombineUpright::Digits(2))
        );
        assert_eq!(
            parse_text_combine_upright("digits\t+3"),
            Some(TextCombineUpright::Digits(3))
        );
        assert_eq!(
            parse_text_combine_upright("digits 4"),
            Some(TextCombineUpright::Digits(4))
        );
        for bad in [
            "",
            "digits 0",
            "digits 1",
            "digits 5",
            "digits -2",
            "digits +",
            "digits 2.0",
            "digits 2 3",
            "all 2",
            "none 2",
            "bogus",
        ] {
            assert_eq!(parse_text_combine_upright(bad), None, "{bad:?}");
        }

        let dom = DomTree::parse(
            r#"<!doctype html><style>
                #p { text-combine-upright: digits 3; }
                #c1 { text-combine-upright: digits 5; }
                #c2 { text-combine-upright: initial; }
                #c3 { text-combine-upright: digits; }
                #c4 { text-combine-upright: inherit; }
            </style><body><div id="p"><span id="c1"></span><span id="c2"></span><span id="c3"></span><span id="c4"></span></div></body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 480.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        assert_eq!(
            styles[&by_id("p")].text_combine_upright,
            TextCombineUpright::Digits(3)
        );
        assert_eq!(
            styles[&by_id("c1")].text_combine_upright,
            TextCombineUpright::Digits(3)
        );
        assert_eq!(
            styles[&by_id("c2")].text_combine_upright,
            TextCombineUpright::None
        );
        assert_eq!(
            styles[&by_id("c3")].text_combine_upright,
            TextCombineUpright::Digits(2)
        );
        assert_eq!(
            styles[&by_id("c4")].text_combine_upright,
            TextCombineUpright::Digits(3)
        );
    }

    #[test]
    fn epub3_and_webkit_prefixed_properties_cascade_correctly() {
        let dom = DomTree::parse(
            r#"<!doctype html><style>
                body {
                    -epub-writing-mode: vertical-rl;
                    -epub-text-orientation: upright;
                    -epub-line-break: strict;
                    -epub-word-break: keep-all;
                    -epub-hyphens: auto;
                    -epub-text-align-last: center;
                    -epub-text-underline-position: under left;
                    -epub-text-combine-horizontal: digits 3;
                    -epub-text-emphasis: filled sesame #112233;
                    -epub-text-emphasis-position: under left;
                    -epub-ruby-position: after;
                    text-justify: inter-ideograph;
                    text-transform: -epub-fullwidth;
                }
                #w {
                    -webkit-writing-mode: vertical-lr;
                    -webkit-text-orientation: sideways;
                    -webkit-line-break: loose;
                    -webkit-word-break: break-all;
                    -webkit-hyphens: none;
                    -webkit-text-align-last: right;
                    -webkit-text-underline-position: right;
                    -webkit-text-combine: horizontal;
                    -webkit-text-emphasis-style: open dot;
                    -webkit-text-emphasis-color: #445566;
                    -webkit-text-emphasis-position: over right;
                    -webkit-ruby-position: before;
                    -webkit-column-span: all;
                    text-transform: full-size-kana;
                }
                #comb {
                    -epub-text-combine: horizontal;
                }
                #comb-none {
                    -epub-text-combine: none;
                }
                #comb-bad {
                    -epub-text-combine: digits 2;
                }
                #cspan {
                    column-span: all;
                }
                #cspan-child {
                    /* column-span 不继承 */
                }
                #ruby-alt {
                    ruby-position: alternate under;
                }
                #ruby-ic {
                    ruby-position: inter-character;
                }
                #ruby-bad {
                    ruby-position: over under;
                }
            </style><body>
                <div id="w"></div>
                <div id="comb"><span id="comb-bad"></span><span id="comb-none"></span></div>
                <div id="cspan"><span id="cspan-child"></span></div>
                <div id="ruby-alt"><span id="ruby-bad"></span></div>
                <div id="ruby-ic"></div>
            </body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 480.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        let body_id = dom
            .nodes
            .iter()
            .find(|n| dom.tag_name(n.id) == Some("body"))
            .unwrap()
            .id;

        let body = &styles[&body_id];
        assert_eq!(body.writing_mode, WritingMode::VerticalRl);
        assert_eq!(
            body.text_orientation,
            crate::writing_modes::TextOrientation::Upright
        );
        assert_eq!(body.line_break, LineBreak::Strict);
        assert_eq!(body.word_break, WordBreak::KeepAll);
        assert_eq!(body.hyphens, Hyphens::Auto);
        assert_eq!(body.text_align_last, Some(TextAlign::Center));
        assert_eq!(body.decoration.position(), decoration::Position::Under);
        assert_eq!(body.decoration.side(), decoration::Side::Left);
        assert_eq!(body.text_combine_upright, TextCombineUpright::Digits(3));
        assert_eq!(body.emphasis_mark().as_deref(), Some("\u{FE45}"));
        assert_eq!(body.emphasis_color, Some([0x11, 0x22, 0x33, 255]));
        assert!(body.emphasis_under);
        assert!(body.emphasis_left);
        assert_eq!(body.ruby_position, RubyPosition::Under);
        assert_eq!(body.text_justify, TextJustify::Auto);
        assert_eq!(body.text_transform, TextTransform::FullWidth);
        assert!(!body.column_span_all);

        let w = &styles[&by_id("w")];
        assert_eq!(w.writing_mode, WritingMode::VerticalLr);
        assert_eq!(
            w.text_orientation,
            crate::writing_modes::TextOrientation::Sideways
        );
        assert_eq!(w.line_break, LineBreak::Loose);
        assert_eq!(w.word_break, WordBreak::BreakAll);
        assert_eq!(w.hyphens, Hyphens::None);
        assert_eq!(w.text_align_last, Some(TextAlign::Right));
        assert_eq!(w.decoration.position(), decoration::Position::Auto);
        assert_eq!(w.decoration.side(), decoration::Side::Right);
        assert_eq!(w.text_combine_upright, TextCombineUpright::All);
        assert_eq!(w.emphasis_mark().as_deref(), Some("\u{25E6}"));
        assert_eq!(w.emphasis_color, Some([0x44, 0x55, 0x66, 255]));
        assert!(!w.emphasis_under);
        assert!(!w.emphasis_left);
        assert_eq!(w.ruby_position, RubyPosition::Over);
        assert!(w.column_span_all);
        assert_eq!(w.text_transform, TextTransform::FullSizeKana);

        assert_eq!(
            styles[&by_id("comb")].text_combine_upright,
            TextCombineUpright::All
        );
        assert_eq!(
            styles[&by_id("comb-bad")].text_combine_upright,
            TextCombineUpright::All
        );
        assert_eq!(
            styles[&by_id("comb-none")].text_combine_upright,
            TextCombineUpright::None
        );

        assert!(styles[&by_id("cspan")].column_span_all);
        assert!(!styles[&by_id("cspan-child")].column_span_all);

        assert_eq!(
            styles[&by_id("ruby-alt")].ruby_position,
            RubyPosition::Under
        );
        assert_eq!(
            styles[&by_id("ruby-bad")].ruby_position,
            RubyPosition::Under
        );
        assert_eq!(styles[&by_id("ruby-ic")].ruby_position, RubyPosition::Over);
    }

    #[test]
    fn four_side_percentage_margin_and_padding_resolution_and_validation() {
        let dom = DomTree::parse(
            r#"<!doctype html><style>
                #a {
                    margin: 10% auto;
                    padding: 5%;
                }
                #b {
                    margin: 40% -2em auto;
                    padding: 12% 0 12% 0;
                }
                #neg-pad {
                    padding: 8px;
                    padding: -5%;
                    padding-top: -4px;
                    padding-left: -1%;
                }
                #calc-pad {
                    padding-top: calc(-10px);
                    padding-right: calc(10% - 50px);
                    margin-left: calc(10% - 4px);
                }
                #override {
                    padding: 10%;
                    padding-left: 6px;
                    margin: 5%;
                    margin-right: auto;
                }
            </style><body style="font-size:16px">
                <div id="a"></div>
                <div id="b"></div>
                <div id="neg-pad"></div>
                <div id="calc-pad"></div>
                <div id="override"></div>
            </body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 400.0, 600.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };

        let mut a = styles[&by_id("a")].clone();
        assert_eq!(a.margin_auto, [false, true, false, true]);
        assert!(a.margin_pct[0].is_some() && a.margin_pct[2].is_some());
        assert!(a.margin_pct[1].is_none() && a.margin_pct[3].is_none());
        assert!(a.padding_pct.iter().all(Option::is_some));
        assert_eq!(a.resolved_margin(0, 200.0), 20.0);
        assert_eq!(a.resolved_margin(1, 200.0), 0.0);
        a.resolve_box_percentages(200.0);
        assert_eq!(a.margin, [20.0, 0.0, 20.0, 0.0]);
        assert_eq!(a.padding, [10.0, 10.0, 10.0, 10.0]);

        let mut b = styles[&by_id("b")].clone();
        b.resolve_box_percentages(200.0);
        assert_eq!(b.margin, [80.0, -32.0, 0.0, -32.0]);
        assert_eq!(b.margin_auto, [false, false, true, false]);
        assert_eq!(b.padding, [24.0, 0.0, 24.0, 0.0]);

        // 负字面值 padding 整条作废，保留原 8px。
        let neg_pad = &styles[&by_id("neg-pad")];
        assert_eq!(neg_pad.padding, [8.0, 8.0, 8.0, 8.0]);
        assert!(neg_pad.padding_pct.iter().all(Option::is_none));

        // calc() 负结果钳制到 0，含百分比的 calc 延后按包含块解析。
        let mut calc_pad = styles[&by_id("calc-pad")].clone();
        assert_eq!(calc_pad.padding[0], 0.0);
        calc_pad.resolve_box_percentages(200.0);
        assert_eq!(calc_pad.padding[1], 0.0);
        assert_eq!(calc_pad.margin[3], 16.0);
        let mut calc_wide = styles[&by_id("calc-pad")].clone();
        calc_wide.resolve_box_percentages(1000.0);
        assert_eq!(calc_wide.padding[1], 50.0);
        assert_eq!(calc_wide.margin[3], 96.0);

        // 确定长度或 auto 覆盖先前百分比声明时必须清除对应的 *_pct。
        let mut ov = styles[&by_id("override")].clone();
        assert!(ov.padding_pct[3].is_none());
        assert!(ov.margin_pct[1].is_none());
        assert!(ov.margin_auto[1]);
        ov.resolve_box_percentages(200.0);
        assert_eq!(ov.padding, [20.0, 20.0, 20.0, 6.0]);
        assert_eq!(ov.margin, [10.0, 0.0, 10.0, 10.0]);
    }
}

#[cfg(test)]
mod traversal_tests {
    use super::*;
    /// 实际弹窗的嵌套结构会让递归级联保留数十个大型调试栈帧。
    #[test]
    fn deep_cascade_preserves_inheritance_and_sibling_boundaries() {
        let html = format!(
            r#"<!doctype html><style>body{{font-size:17px}}section{{font-size:23px}}b::before{{content:"ok"}}</style><section>{}<b id="deep"></b>{}</section><b id="sibling"></b>"#,
            "<div>".repeat(128),
            "</div>".repeat(128)
        );
        let dom = DomTree::parse(&html);
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 480., 480.);
        for (id, size) in [("deep", 23.), ("sibling", 17.)] {
            let node = dom
                .nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap();
            let style = &styles[&node.id];
            assert_eq!(style.font_size, size);
            assert_eq!(style.generated.len(), 1);
            assert_eq!(style.generated[0].2.font_size, size);
        }
    }
}
