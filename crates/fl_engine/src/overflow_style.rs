//! 定位、溢出与包含（containment）相关的计算值：`text-overflow`、`-webkit-line-clamp`、
//! `display: -webkit-box` 的旧式弹性盒映射、`contain` / `content-visibility`、
//! `contain-intrinsic-*`、`scrollbar-gutter` / `scrollbar-width`、`overflow-clip-margin`，
//! 以及只影响「是否为定位后代建立包含块」的属性（`filter`、`backdrop-filter`、
//! `perspective`、独立变换属性、`will-change`、`transform-style`）。
//!
//! 全部字段都不继承，集中放在 [`Extras`] 里，避免并行改动 `ComputedStyle` 的构造函数。
//! 对照目标 Blink（Chromium 分支 8127）：
//! - `CSSLineClamp` 运行时特性为 experimental，稳定版不解析不带前缀的 `line-clamp`，
//!   因此这里也不支持它（声明被忽略）；`-webkit-line-clamp` 只在
//!   `display: -webkit-box` + `-webkit-box-orient: vertical` 时生效
//!   （`StyleAdjuster`：此时 display 变为 `flow-root` / `inline-block`）。
//! - `TextOverflowString` 为 stable，`text-overflow: "<string>"` 生效。
use super::{
    split_top_level_ws, AlignItems, ComputedStyle, Display, FlexDirection, JustifyContent,
    LengthContext, WritingMode,
};
use crate::css_math::eval_length_px;

/// `text-overflow` 计算值。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
    /// 作者给出的字符串（Blink `TextOverflowString`）。
    Text(String),
}

/// `content-visibility` 计算值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ContentVisibility {
    #[default]
    Visible,
    Auto,
    Hidden,
}

/// `scrollbar-width` 计算值（Blink `EScrollbarWidth`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ScrollbarWidth {
    #[default]
    Auto,
    Thin,
    None,
}

/// Blink `ScrollbarThemeAura` 读取的原生轨道宽度（`NativeThemeBase::scrollbar_width_`）。
const CLASSIC_THICKNESS: f64 = 15.;

impl ScrollbarWidth {
    /// 经典（非覆盖式）主题的滚动条厚度，全仓唯一定义：`ScrollbarThemeAura::ScrollbarThickness`
    /// 把轨道宽度乘比例后截断为整数——auto 15、thin 10（`kScrollbarThinScale` 2/3）、none 0。
    /// `scrollbar-gutter` 稳定槽、真实滚动条与 textarea 默认宽度里的滚动条都取这里。
    pub(crate) fn classic_thickness(self) -> f64 {
        match self {
            Self::None => 0.,
            Self::Thin => (CLASSIC_THICKNESS * 2. / 3.).trunc(),
            Self::Auto => CLASSIC_THICKNESS,
        }
    }
}

/// `overflow-clip-margin` 的参照盒（Blink `StyleOverflowClipMargin::ReferenceBox`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipBox {
    Content,
    Padding,
    Border,
}

/// `contain-intrinsic-*` 单轴的计算值。`auto <length>` 在快照中没有「上次渲染尺寸」可记，
/// 与 Blink 首帧一致地退回到长度本身。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum IntrinsicLength {
    #[default]
    None,
    Px(f64),
}

impl IntrinsicLength {
    pub(crate) fn px(self) -> f64 {
        match self {
            Self::None => 0.,
            Self::Px(v) => v,
        }
    }
}

/// `contain` 关键字位。
pub(crate) const CONTAIN_SIZE: u8 = 1;
pub(crate) const CONTAIN_INLINE_SIZE: u8 = 2;
pub(crate) const CONTAIN_LAYOUT: u8 = 4;
pub(crate) const CONTAIN_PAINT: u8 = 8;
pub(crate) const CONTAIN_STYLE: u8 = 16;

/// 本模块负责的全部计算值（均不继承）。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Extras {
    pub(crate) text_overflow: TextOverflow,
    /// 指定值为 `-webkit-box` / `-webkit-inline-box`。
    pub(crate) webkit_box: bool,
    /// 级联完成后：本盒是 `-webkit-box` 旧式弹性容器（未被 line-clamp 转成块）。
    pub(crate) legacy_flex: bool,
    pub(crate) box_orient_vertical: bool,
    pub(crate) box_reverse: bool,
    pub(crate) box_flex: f64,
    pub(crate) box_pack: Option<JustifyContent>,
    pub(crate) box_align: Option<AlignItems>,
    /// `-webkit-line-clamp` 的整数值，0 表示 `none`。
    pub(crate) webkit_line_clamp: u32,
    /// 级联完成后：Blink `HasLineClamp()`（`IsSpecifiedDisplayWebkitBox && WebkitLineClamp`）。
    pub(crate) line_clamp: u32,
    /// `contain` 指定的关键字位。
    pub(crate) contain: u8,
    pub(crate) content_visibility: ContentVisibility,
    /// 物理宽、高。
    pub(crate) contain_intrinsic: [IntrinsicLength; 2],
    pub(crate) scrollbar_gutter_stable: bool,
    pub(crate) scrollbar_gutter_both: bool,
    pub(crate) scrollbar_width: ScrollbarWidth,
    pub(crate) scroll_smooth: bool,
    pub(crate) scroll_insets: Option<Box<super::scroll_style::Insets>>,
    pub(crate) clip_margin: Option<(ClipBox, f64)>,
    /// `filter` 取非初始值（含颜色矩阵以外的 blur / drop-shadow 等）。
    pub(crate) filter: bool,
    pub(crate) backdrop_filter: bool,
    /// Blink `HasTransformRelatedProperty` 中除 `transform` 外的部分：
    /// `translate` / `rotate` / `scale` / `perspective` / `offset-path` / `will-change: transform` 等。
    pub(crate) transform_related: bool,
    pub(crate) preserve_3d: bool,
    pub(crate) will_change_position: bool,
    pub(crate) will_change_contain: bool,
    /// `container-type` 隐含的包含（级联收尾时由 [`ComputedStyle::finish_overflow_extras`]
    /// 写入；不进 `contain` 的计算值）。
    pub(crate) container_contain: u8,
}

impl Extras {
    /// CSS Contain 2 / Blink `ComputedStyle::EffectiveContainment`：
    /// `content-visibility` 非 visible 时追加 style + layout + paint；
    /// 跳过内容时追加 size（由布局侧判断是否跳过）。
    pub(crate) fn effective_contain(&self) -> u8 {
        let mut c = self.contain | self.container_contain;
        if self.content_visibility != ContentVisibility::Visible {
            c |= CONTAIN_STYLE | CONTAIN_LAYOUT | CONTAIN_PAINT;
        }
        if self.content_visibility == ContentVisibility::Hidden {
            c |= CONTAIN_SIZE;
        }
        c
    }
}

impl ComputedStyle {
    /// CSS Containment 2。宿主定位时不可把作者明确隐藏的后代解释成空书签。
    pub fn hides_contents(&self) -> bool {
        self.eligible_for_size_containment()
            && self.overflow_ext.content_visibility == ContentVisibility::Hidden
    }

    /// Blink `IsEligibleForPaintOrLayoutContainment`：非原子行内盒、表格内部盒（单元格除外）
    /// 与 ruby 内部盒上的 layout / paint 包含无效。
    pub(crate) fn eligible_for_layout_containment(&self) -> bool {
        !matches!(
            self.display,
            Display::Inline | Display::Contents | Display::None | Display::Ruby | Display::RubyText
        ) && matches!(
            self.table.role,
            super::TableRole::Other
                | super::TableRole::Table
                | super::TableRole::Cell
                | super::TableRole::Caption
        )
    }

    /// Blink `IsEligibleForSizeContainment`：在上一条基础上再排除表格本身。
    pub(crate) fn eligible_for_size_containment(&self) -> bool {
        self.eligible_for_layout_containment() && self.table.role != super::TableRole::Table
    }

    pub(crate) fn contains_layout(&self) -> bool {
        self.overflow_ext.effective_contain() & CONTAIN_LAYOUT != 0
            && self.eligible_for_layout_containment()
    }

    pub(crate) fn contains_paint(&self) -> bool {
        self.overflow_ext.effective_contain() & CONTAIN_PAINT != 0
            && self.eligible_for_layout_containment()
    }

    /// 不考虑 `content-visibility: auto` 是否被跳过时的尺寸包含（`contain: size` 或 hidden）。
    pub(crate) fn contains_size(&self) -> bool {
        self.overflow_ext.effective_contain() & CONTAIN_SIZE != 0
            && self.eligible_for_size_containment()
    }

    pub(crate) fn contains_inline_size(&self) -> bool {
        self.overflow_ext.effective_contain() & CONTAIN_INLINE_SIZE != 0
            && self.eligible_for_size_containment()
    }

    /// Blink `LayoutObject::ComputeIsFixedContainer`（文档根元素另行排除）：
    /// filter / backdrop-filter、变换相关属性、`transform-style: preserve-3d`、
    /// layout / paint 包含与 `will-change: contain` 都为固定定位后代建立包含块。
    pub(crate) fn contains_fixed(&self) -> bool {
        self.contains_fixed_at(false)
    }

    /// 根元素的滤镜与背景滤镜不为固定定位后代建立包含块。
    pub(crate) fn contains_fixed_at(&self, root: bool) -> bool {
        let x = &self.overflow_ext;
        let boxed = !matches!(self.display, Display::Inline | Display::Contents);
        (!root && (x.filter || !self.color_filters.is_empty() || x.backdrop_filter))
            || ((!self.transforms.is_empty() || x.transform_related || x.preserve_3d) && boxed)
            || (self.eligible_for_layout_containment()
                && (self.contains_layout() || self.contains_paint() || x.will_change_contain))
    }

    /// Blink `ComputeIsAbsoluteContainer`：固定定位包含块，或非 static 定位，或 `will-change: position`。
    pub(crate) fn contains_absolute(&self) -> bool {
        self.contains_fixed()
            || self.position != super::Position::Static
            || self.overflow_ext.will_change_position
    }

    /// Blink `LayoutBox::HasNonVisibleOverflow`（不含替换元素特例）：任一轴不可见或 paint 包含。
    pub(crate) fn has_non_visible_overflow(&self) -> bool {
        self.overflow_x.clips() || self.overflow_y.clips() || self.contains_paint()
    }

    /// 级联结束后的调整（Blink `StyleAdjuster` 中与本模块有关的部分）。
    pub(super) fn finish_overflow_extras(&mut self, parent: &ComputedStyle) {
        let x = &mut self.overflow_ext;
        // `-webkit-box` + 竖向 + `-webkit-line-clamp`：display 变为 flow-root / inline-block。
        if x.webkit_box && x.box_orient_vertical && x.webkit_line_clamp > 0 {
            self.display = if self.display == Display::InlineFlex {
                Display::InlineBlock
            } else {
                Display::Block
            };
            self.flow_root = true;
            x.line_clamp = x.webkit_line_clamp;
        } else if x.webkit_box && matches!(self.display, Display::Flex | Display::InlineFlex) {
            // 旧式弹性盒：方向、对齐全部来自 -webkit-box-* 属性，不读标准弹性属性。
            x.legacy_flex = true;
            self.flex_direction = match (x.box_orient_vertical, x.box_reverse) {
                (false, false) => FlexDirection::Row,
                (false, true) => FlexDirection::RowReverse,
                (true, false) => FlexDirection::Column,
                (true, true) => FlexDirection::ColumnReverse,
            };
            self.flex_wrap = false;
            self.justify_content = x.box_pack.unwrap_or(JustifyContent::FlexStart);
            self.align_items = x.box_align.unwrap_or(AlignItems::Stretch);
        }
        // 旧式弹性盒的项目：伸缩只取 `-webkit-box-flex`（Blink FlexLayoutAlgorithm 的
        // IsDeprecatedWebkitBox 分支，grow 与 shrink 同值）。
        if parent.overflow_ext.legacy_flex {
            self.flex_grow = x.box_flex;
            self.flex_shrink = x.box_flex;
        }
        // 尺寸查询容器（Blink `ComputedStyle::EffectiveContainment`）：`size` / `inline-size`
        // 追加 style 包含与对应的尺寸包含，不含 layout 包含（不成为绝对定位的包含块）。
        let size_container = match self.container.kind {
            super::container_query::ContainerKind::Normal => 0,
            super::container_query::ContainerKind::Size => CONTAIN_STYLE | CONTAIN_SIZE,
            super::container_query::ContainerKind::InlineSize => {
                CONTAIN_STYLE | CONTAIN_INLINE_SIZE
            }
        };
        self.overflow_ext.container_contain = size_container;
        // 建立独立格式化上下文：layout / paint 包含（含 content-visibility 非 visible），以及
        // 尺寸查询容器（css-contain-3 §container-type：建立独立格式化上下文；Blink
        // `LayoutBlock::CreatesNewFormattingContext` 的 `IsContainerForSizeContainerQueries`）。
        if (self.contains_layout() || self.contains_paint() || size_container != 0)
            && matches!(
                self.display,
                Display::Block | Display::ListItem | Display::InlineBlock
            )
        {
            self.flow_root = true;
        }
    }
}

fn integer(val: &str) -> Option<u32> {
    let n = val.trim().parse::<i64>().ok()?;
    (n >= 1).then(|| n.min(u32::MAX as i64) as u32)
}

fn non_negative(token: &str, ctx: LengthContext) -> Option<f64> {
    eval_length_px(token, ctx).filter(|v| v.is_finite() && *v >= 0.)
}

/// 解析带引号的 CSS 字符串（只处理基本转义）。
fn css_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let quote = raw.chars().next()?;
    if !matches!(quote, '"' | '\'') || raw.len() < 2 || !raw.ends_with(quote) {
        return None;
    }
    let body = &raw[1..raw.len() - 1];
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(|h| h.is_ascii_hexdigit()) {
            hex.extend(chars.next());
        }
        if hex.is_empty() {
            out.extend(chars.next());
        } else {
            if chars.peek().is_some_and(|w| w.is_ascii_whitespace()) {
                chars.next();
            }
            let cp = u32::from_str_radix(&hex, 16).ok()?;
            out.push(
                char::from_u32(cp)
                    .filter(|c| *c != '\0')
                    .unwrap_or('\u{FFFD}'),
            );
        }
    }
    Some(out)
}

fn intrinsic_length(val: &str, ctx: LengthContext) -> Option<IntrinsicLength> {
    let tokens = split_top_level_ws(val);
    match tokens.as_slice() {
        [t] if t.eq_ignore_ascii_case("none") => Some(IntrinsicLength::None),
        [t] => non_negative(t, ctx).map(IntrinsicLength::Px),
        [a, t] if a.eq_ignore_ascii_case("auto") => {
            if t.eq_ignore_ascii_case("none") {
                Some(IntrinsicLength::None)
            } else {
                non_negative(t, ctx).map(IntrinsicLength::Px)
            }
        }
        _ => None,
    }
}

/// `contain-intrinsic-size` 简写：1～2 个 `none | <length> | auto <length>` 片段。
fn intrinsic_pair(val: &str, ctx: LengthContext) -> Option<[IntrinsicLength; 2]> {
    let tokens = split_top_level_ws(val);
    let mut parts: Vec<IntrinsicLength> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let take = if tokens[i].eq_ignore_ascii_case("auto") {
            2
        } else {
            1
        };
        let piece = tokens.get(i..i + take)?.join(" ");
        parts.push(intrinsic_length(&piece, ctx)?);
        i += take;
    }
    match parts.as_slice() {
        [a] => Some([*a, *a]),
        [a, b] => Some([*a, *b]),
        _ => None,
    }
}

fn parse_contain(val: &str) -> Option<u8> {
    let mut bits = 0;
    let tokens = split_top_level_ws(val);
    for t in &tokens {
        let t = t.to_ascii_lowercase();
        let single = tokens.len() == 1;
        bits |= match t.as_str() {
            "none" if single => 0,
            "strict" if single => CONTAIN_SIZE | CONTAIN_LAYOUT | CONTAIN_PAINT | CONTAIN_STYLE,
            "content" if single => CONTAIN_LAYOUT | CONTAIN_PAINT | CONTAIN_STYLE,
            "size" if bits & (CONTAIN_SIZE | CONTAIN_INLINE_SIZE) == 0 => CONTAIN_SIZE,
            "inline-size" if bits & (CONTAIN_SIZE | CONTAIN_INLINE_SIZE) == 0 => {
                CONTAIN_INLINE_SIZE
            }
            "layout" if bits & CONTAIN_LAYOUT == 0 => CONTAIN_LAYOUT,
            "paint" if bits & CONTAIN_PAINT == 0 => CONTAIN_PAINT,
            "style" if bits & CONTAIN_STYLE == 0 => CONTAIN_STYLE,
            _ => return None,
        };
    }
    (!tokens.is_empty()).then_some(bits)
}

fn parse_clip_margin(val: &str, ctx: LengthContext) -> Option<Option<(ClipBox, f64)>> {
    let mut reference = None;
    let mut length = None;
    for t in split_top_level_ws(val) {
        let lower = t.to_ascii_lowercase();
        let b = match lower.as_str() {
            "content-box" => Some(ClipBox::Content),
            "padding-box" => Some(ClipBox::Padding),
            "border-box" => Some(ClipBox::Border),
            _ => None,
        };
        if let Some(b) = b {
            if reference.replace(b).is_some() {
                return None;
            }
        } else if length.replace(non_negative(t, ctx)?).is_some() {
            return None;
        }
    }
    if reference.is_none() && length.is_none() {
        return None;
    }
    let reference = reference.unwrap_or(ClipBox::Padding);
    let length = length.unwrap_or(0.);
    // 初始值（padding-box 0）等价于未设置：Blink `OverflowClipMarginHasAnEffect`。
    Some((reference != ClipBox::Padding || length != 0.).then_some((reference, length)))
}

/// 返回 `key` 是否属于本模块。`filter` 只记录「非初始值」后返回 false，
/// 让颜色矩阵解析（`svg_color`）继续处理同一声明。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "filter"
            | "backdrop-filter"
            | "-webkit-backdrop-filter"
            | "translate"
            | "rotate"
            | "scale"
            | "perspective"
            | "offset-path"
            | "transform-style"
            | "will-change"
            | "text-overflow"
            | "-webkit-line-clamp"
            | "line-clamp"
            | "-webkit-box-orient"
            | "box-orient"
            | "-webkit-box-direction"
            | "-webkit-box-flex"
            | "-webkit-box-pack"
            | "-webkit-box-align"
            | "contain"
            | "content-visibility"
            | "scrollbar-gutter"
            | "scrollbar-width"
            | "overflow-clip-margin"
    ) && !key.starts_with("contain-intrinsic-")
    {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    let reset = matches!(lower.as_str(), "initial" | "unset");
    let inherit = lower == "inherit";
    let p = &parent.overflow_ext;
    let x = &mut style.overflow_ext;
    let horizontal = style.writing_mode == WritingMode::HorizontalTb;
    match key {
        "filter" => {
            x.filter = if inherit {
                p.filter
            } else {
                !reset && lower != "none" && !lower.is_empty()
            };
            return false;
        }
        // 以下属性只旁路观察「为定位后代建立包含块」这一效果（返回 `false`），
        // 取值仍交给 fx_style / transform_style 等原解析器（与 stacking_style 的旁路观察相同）。
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            x.backdrop_filter = if inherit {
                p.backdrop_filter
            } else {
                !reset && lower != "none"
            };
            return false;
        }
        "translate" | "rotate" | "scale" | "perspective" | "offset-path" => {
            x.transform_related = if inherit {
                p.transform_related
            } else {
                !reset && lower != "none"
            };
            return false;
        }
        "transform-style" => {
            x.preserve_3d = if inherit {
                p.preserve_3d
            } else {
                lower == "preserve-3d"
            };
            return false;
        }
        "will-change" => {
            let props: Vec<&str> = lower.split(',').map(str::trim).collect();
            let has = |name: &str| props.contains(&name);
            x.will_change_position = has("position");
            x.will_change_contain = has("contain");
            if has("transform")
                || has("translate")
                || has("rotate")
                || has("scale")
                || has("perspective")
                || has("offset-path")
                || has("transform-style")
            {
                x.transform_related = true;
            }
            if has("filter") {
                x.filter = true;
            }
            if has("backdrop-filter") {
                x.backdrop_filter = true;
            }
        }
        "text-overflow" => {
            x.text_overflow = if inherit {
                p.text_overflow.clone()
            } else {
                match lower.as_str() {
                    "clip" | "initial" | "unset" => TextOverflow::Clip,
                    "ellipsis" => TextOverflow::Ellipsis,
                    _ => match css_string(val) {
                        Some(s) => TextOverflow::Text(s),
                        None => return true,
                    },
                }
            };
        }
        "-webkit-line-clamp" => {
            x.webkit_line_clamp = if inherit {
                p.webkit_line_clamp
            } else if reset || lower == "none" {
                0
            } else {
                match integer(&lower) {
                    Some(n) => n,
                    None => return true,
                }
            };
        }
        // Chromium 158 稳定版未启用 CSSLineClamp：不带前缀的 line-clamp 不被解析。
        "line-clamp" => {}
        "-webkit-box-orient" | "box-orient" => {
            x.box_orient_vertical = match lower.as_str() {
                "vertical" | "block-axis" => true,
                "horizontal" | "inline-axis" | "initial" | "unset" => false,
                "inherit" => p.box_orient_vertical,
                _ => x.box_orient_vertical,
            };
        }
        "-webkit-box-direction" => {
            x.box_reverse = match lower.as_str() {
                "reverse" => true,
                "normal" | "initial" | "unset" => false,
                "inherit" => p.box_reverse,
                _ => x.box_reverse,
            };
        }
        "-webkit-box-flex" => {
            if let Ok(v) = lower.parse::<f64>() {
                if v.is_finite() && v >= 0. {
                    x.box_flex = v;
                }
            } else if reset {
                x.box_flex = 0.;
            } else if inherit {
                x.box_flex = p.box_flex;
            }
        }
        "-webkit-box-pack" => {
            x.box_pack = match lower.as_str() {
                "start" | "initial" | "unset" => None,
                "end" => Some(JustifyContent::FlexEnd),
                "center" => Some(JustifyContent::Center),
                "justify" => Some(JustifyContent::SpaceBetween),
                "inherit" => p.box_pack,
                _ => x.box_pack,
            };
        }
        "-webkit-box-align" => {
            x.box_align = match lower.as_str() {
                "stretch" | "initial" | "unset" => None,
                "start" => Some(AlignItems::FlexStart),
                "end" => Some(AlignItems::FlexEnd),
                "center" => Some(AlignItems::Center),
                "baseline" => Some(AlignItems::Baseline),
                "inherit" => p.box_align,
                _ => x.box_align,
            };
        }
        "contain" => {
            if inherit {
                x.contain = p.contain;
            } else if reset {
                x.contain = 0;
            } else if let Some(bits) = parse_contain(&lower) {
                x.contain = bits;
            }
        }
        "content-visibility" => {
            x.content_visibility = match lower.as_str() {
                "visible" | "initial" | "unset" => ContentVisibility::Visible,
                "auto" => ContentVisibility::Auto,
                "hidden" => ContentVisibility::Hidden,
                "inherit" => p.content_visibility,
                _ => x.content_visibility,
            };
        }
        "contain-intrinsic-size" => {
            if inherit {
                x.contain_intrinsic = p.contain_intrinsic;
            } else if reset {
                x.contain_intrinsic = [IntrinsicLength::None; 2];
            } else if let Some(pair) = intrinsic_pair(val, ctx) {
                x.contain_intrinsic = pair;
            }
        }
        "contain-intrinsic-width"
        | "contain-intrinsic-height"
        | "contain-intrinsic-inline-size"
        | "contain-intrinsic-block-size" => {
            let axis = match key {
                "contain-intrinsic-width" => 0,
                "contain-intrinsic-height" => 1,
                "contain-intrinsic-inline-size" if horizontal => 0,
                "contain-intrinsic-inline-size" => 1,
                _ if horizontal => 1,
                _ => 0,
            };
            if inherit {
                x.contain_intrinsic[axis] = p.contain_intrinsic[axis];
            } else if reset {
                x.contain_intrinsic[axis] = IntrinsicLength::None;
            } else if let Some(v) = intrinsic_length(val, ctx) {
                x.contain_intrinsic[axis] = v;
            }
        }
        "scrollbar-gutter" => {
            let tokens: Vec<String> = split_top_level_ws(&lower)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let t: Vec<&str> = tokens.iter().map(String::as_str).collect();
            let parsed = match t.as_slice() {
                ["auto"] | ["initial"] | ["unset"] => Some((false, false)),
                ["inherit"] => Some((p.scrollbar_gutter_stable, p.scrollbar_gutter_both)),
                ["stable"] => Some((true, false)),
                ["stable", "both-edges"] | ["both-edges", "stable"] => Some((true, true)),
                _ => None,
            };
            if let Some((stable, both)) = parsed {
                x.scrollbar_gutter_stable = stable;
                x.scrollbar_gutter_both = both;
            }
        }
        "scrollbar-width" => {
            x.scrollbar_width = match lower.as_str() {
                "auto" | "initial" | "unset" => ScrollbarWidth::Auto,
                "thin" => ScrollbarWidth::Thin,
                "none" => ScrollbarWidth::None,
                "inherit" => p.scrollbar_width,
                _ => x.scrollbar_width,
            };
        }
        "overflow-clip-margin" => {
            if inherit {
                x.clip_margin = p.clip_margin;
            } else if reset {
                x.clip_margin = None;
            } else if let Some(m) = parse_clip_margin(val, ctx) {
                x.clip_margin = m;
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        }
    }

    #[test]
    fn contain_keywords_combine_and_reject_duplicates() {
        assert_eq!(
            parse_contain("content"),
            Some(CONTAIN_LAYOUT | CONTAIN_PAINT | CONTAIN_STYLE)
        );
        assert_eq!(
            parse_contain("layout paint"),
            Some(CONTAIN_LAYOUT | CONTAIN_PAINT)
        );
        assert_eq!(parse_contain("size inline-size"), None);
        assert_eq!(parse_contain("paint paint"), None);
        assert_eq!(parse_contain("strict paint"), None);
    }

    #[test]
    fn intrinsic_size_shorthand_accepts_auto_prefix() {
        assert_eq!(
            intrinsic_pair("auto 100px 50px", ctx()),
            Some([IntrinsicLength::Px(100.), IntrinsicLength::Px(50.)])
        );
        assert_eq!(
            intrinsic_pair("none", ctx()),
            Some([IntrinsicLength::None, IntrinsicLength::None])
        );
        assert_eq!(intrinsic_pair("-1px", ctx()), None);
    }

    #[test]
    fn clip_margin_initial_value_has_no_effect() {
        assert_eq!(parse_clip_margin("padding-box 0px", ctx()), Some(None));
        assert_eq!(
            parse_clip_margin("10px content-box", ctx()),
            Some(Some((ClipBox::Content, 10.)))
        );
        assert_eq!(parse_clip_margin("10px 20px", ctx()), None);
    }

    #[test]
    fn text_overflow_string_unescapes() {
        assert_eq!(css_string("\"\\2026 !\""), Some("\u{2026}!".to_owned()));
        assert_eq!(css_string("'ab'"), Some("ab".to_owned()));
        assert_eq!(css_string("ab"), None);
    }
}
