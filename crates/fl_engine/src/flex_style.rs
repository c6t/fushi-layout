//! 弹性布局专用计算值（CSS Flexbox 1、CSS Box Alignment 3），以及弹性与网格共用的项目自身对齐
//! （`align-items / align-self` 写入 [`ComputedStyle`]，`justify-*` 由 grid_style 写入网格字段）。
//! 对齐属性的取值表在 [`box_align`]，与网格共用；这里只决定弹性布局的回退语义。
//!
//! 基础字段（`flex_direction`、`flex_grow` 等）仍在 [`ComputedStyle`] 上；这里补齐 Blink
//! `FlexLayoutAlgorithm` 读取、而旧字段表达不了的部分：
//! - `flex-wrap: wrap-reverse`（交叉轴起止互换，行序反转）；
//! - `align-content` 全部取值与 `safe` 溢出对齐；
//! - `justify-content` 的 `start / end / left / right` 与 `safe`；
//! - `align-items / align-self` 的 `last baseline`、`start / end / self-start / self-end` 与 `safe`；
//! - `flex-basis: content`；
//! - `row-gap` 的百分比（相对容器内容盒块尺寸，不确定时为 0）；
//! - `place-content / place-items / place-self` 简写。
use super::box_align::{self, ContentAxis, ContentValue, SelfProperty, SelfValue, Wide};
use super::{
    parse_length_or_auto, parse_length_percentage, split_top_level_ws, AlignItems, ComputedStyle,
    FlexDirection, JustifyContent, LengthContext, LengthOrAuto, LengthPercentage,
};

/// CSS Box Alignment 3 `align-content`（弹性容器子集）。`normal` 在弹性容器中按 `stretch` 处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignContent {
    #[default]
    Normal,
    Stretch,
    FlexStart,
    FlexEnd,
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// 弹性容器 / 项目的扩展计算值，均不继承。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct FlexExt {
    /// `flex-wrap: wrap-reverse`（此时 `ComputedStyle::flex_wrap` 也为 true）。
    pub(crate) wrap_reverse: bool,
    /// `flex-basis: content`（此时 `ComputedStyle::flex_basis` 为 `Auto`）。
    pub(crate) basis_content: bool,
    pub(crate) align_content: AlignContent,
    pub(crate) align_content_safe: bool,
    pub(crate) justify_safe: bool,
    pub(crate) align_items_safe: bool,
    pub(crate) align_self_safe: bool,
    /// `row-gap` 的声明值（`normal` 为 `None`）；百分比要到布局时按容器块尺寸求值。
    pub(crate) row_gap: Option<LengthPercentage>,
}

/// `justify-content` 的弹性语义：`normal` 与 `stretch` 都退化为 flex-start（Blink 的 kStretch
/// 分布回退）。返回（对齐，是否 safe）。
fn flex_justify(value: ContentValue) -> (JustifyContent, bool) {
    use box_align::{ContentDistribution as D, ContentPosition as P};
    match value {
        // 基线值不属于 justify-content；`place-content` 单个基线值时 justify 已取 start。
        ContentValue::Normal | ContentValue::Baseline | ContentValue::Distribution(D::Stretch) => {
            (JustifyContent::FlexStart, false)
        }
        ContentValue::Distribution(D::SpaceBetween) => (JustifyContent::SpaceBetween, false),
        ContentValue::Distribution(D::SpaceAround) => (JustifyContent::SpaceAround, false),
        ContentValue::Distribution(D::SpaceEvenly) => (JustifyContent::SpaceEvenly, false),
        ContentValue::Position { position, safe } => (
            match position {
                P::Start => JustifyContent::Start,
                P::End => JustifyContent::End,
                P::FlexStart => JustifyContent::FlexStart,
                P::FlexEnd => JustifyContent::FlexEnd,
                P::Center => JustifyContent::Center,
                P::Left => JustifyContent::Left,
                P::Right => JustifyContent::Right,
            },
            safe,
        ),
    }
}

/// `align-content` 的弹性语义：基线内容对齐回退为 start。返回（对齐，是否 safe）。
fn flex_align_content(value: ContentValue) -> (AlignContent, bool) {
    use box_align::{ContentDistribution as D, ContentPosition as P};
    match value {
        ContentValue::Normal => (AlignContent::Normal, false),
        ContentValue::Baseline => (AlignContent::Start, false),
        ContentValue::Distribution(D::Stretch) => (AlignContent::Stretch, false),
        ContentValue::Distribution(D::SpaceBetween) => (AlignContent::SpaceBetween, false),
        ContentValue::Distribution(D::SpaceAround) => (AlignContent::SpaceAround, false),
        ContentValue::Distribution(D::SpaceEvenly) => (AlignContent::SpaceEvenly, false),
        ContentValue::Position { position, safe } => (
            match position {
                // `left / right` 不属于 align-content，解析器不会产出。
                P::Start | P::Left => AlignContent::Start,
                P::End | P::Right => AlignContent::End,
                P::FlexStart => AlignContent::FlexStart,
                P::FlexEnd => AlignContent::FlexEnd,
                P::Center => AlignContent::Center,
            },
            safe,
        ),
    }
}

/// `align-items / align-self` 的值（`legacy` 只出现在 justify-items）。
fn flex_self(value: SelfValue) -> (AlignItems, bool) {
    match value {
        SelfValue::Item { align, safe } => (align, safe),
        SelfValue::Legacy(_) => (AlignItems::Normal, false),
    }
}

fn set_wrap(style: &mut ComputedStyle, tok: &str) -> bool {
    match tok {
        "nowrap" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (false, false),
        "wrap" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (true, false),
        "wrap-reverse" => (style.flex_wrap, style.flex_ext.wrap_reverse) = (true, true),
        _ => return false,
    }
    true
}

fn set_basis(style: &mut ComputedStyle, tok: &str, ctx: LengthContext) -> bool {
    if tok.eq_ignore_ascii_case("content") {
        style.flex_basis = LengthOrAuto::Auto;
        style.flex_ext.basis_content = true;
        return true;
    }
    match parse_length_or_auto(tok, ctx) {
        Some(l) => {
            style.flex_basis = l;
            style.flex_ext.basis_content = false;
            true
        }
        None => false,
    }
}

/// 解析 `row-gap` 声明值；`normal` 为 `Some(None)`，非法为 `None`。
pub(super) fn parse_row_gap(val: &str, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if val.trim().eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    match parse_length_percentage(val, ctx)? {
        LengthPercentage::Px(v) | LengthPercentage::Percent(v) if v < 0. => None,
        g => Some(Some(g)),
    }
}

/// 处理本模块接管的声明，返回 `key` 是否属于本类。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "flex-wrap"
            | "flex-flow"
            | "justify-content"
            | "align-content"
            | "place-content"
            | "align-items"
            | "align-self"
            | "place-items"
            | "place-self"
            | "flex-basis"
            | "flex"
    ) {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    // 对齐属性都不继承：inherit 取父值，其余全局关键字取初始值（见 `box_align::wide`）。
    let wide = box_align::wide(&lower);
    match key {
        "flex-wrap" => {
            set_wrap(style, &lower);
        }
        "flex-flow" => {
            for tok in split_top_level_ws(&lower) {
                match tok {
                    "row" => style.flex_direction = FlexDirection::Row,
                    "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
                    "column" => style.flex_direction = FlexDirection::Column,
                    "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
                    other => {
                        set_wrap(style, other);
                    }
                }
            }
        }
        "justify-content" => {
            let parsed = match wide {
                Some(Wide::Inherit) => Some((parent.justify_content, parent.flex_ext.justify_safe)),
                Some(Wide::Initial) => Some((JustifyContent::FlexStart, false)),
                None => box_align::parse_content(&lower, ContentAxis::Justify).map(flex_justify),
            };
            if let Some((j, safe)) = parsed {
                style.justify_content = j;
                style.flex_ext.justify_safe = safe;
            }
        }
        "align-content" => {
            let parsed = match wide {
                Some(Wide::Inherit) => Some((
                    parent.flex_ext.align_content,
                    parent.flex_ext.align_content_safe,
                )),
                Some(Wide::Initial) => Some((AlignContent::Normal, false)),
                None => {
                    box_align::parse_content(&lower, ContentAxis::Align).map(flex_align_content)
                }
            };
            if let Some((a, safe)) = parsed {
                style.flex_ext.align_content = a;
                style.flex_ext.align_content_safe = safe;
            }
        }
        "place-content" => {
            let parsed = match wide {
                Some(Wide::Inherit) => Some((
                    (
                        parent.flex_ext.align_content,
                        parent.flex_ext.align_content_safe,
                    ),
                    (parent.justify_content, parent.flex_ext.justify_safe),
                )),
                Some(Wide::Initial) => Some((
                    (AlignContent::Normal, false),
                    (JustifyContent::FlexStart, false),
                )),
                None => box_align::parse_place_content(&lower)
                    .map(|(a, j)| (flex_align_content(a), flex_justify(j))),
            };
            if let Some(((a, a_safe), (j, j_safe))) = parsed {
                style.flex_ext.align_content = a;
                style.flex_ext.align_content_safe = a_safe;
                style.justify_content = j;
                style.flex_ext.justify_safe = j_safe;
            }
        }
        "align-items" | "align-self" | "place-items" | "place-self" => {
            // `place-*` 的行内轴分量（justify-*）对弹性项目无效，由 grid_style 写入网格字段；
            // 这里取块 / 交叉轴分量，但整个简写都要合法。
            let items = matches!(key, "align-items" | "place-items");
            let parsed = match wide {
                Some(Wide::Inherit) => Some(if items {
                    (parent.align_items, parent.flex_ext.align_items_safe)
                } else {
                    (parent.align_self, parent.flex_ext.align_self_safe)
                }),
                Some(Wide::Initial) => Some(if items {
                    (AlignItems::Normal, false)
                } else {
                    (AlignItems::Auto, false)
                }),
                None => match key {
                    "align-items" => box_align::parse_self(&lower, SelfProperty::AlignItems),
                    "align-self" => box_align::parse_self(&lower, SelfProperty::AlignSelf),
                    _ => box_align::parse_place_self(&lower, items).map(|(a, _)| a),
                }
                .map(flex_self),
            };
            if let Some((a, safe)) = parsed {
                if items {
                    style.align_items = a;
                    style.flex_ext.align_items_safe = safe;
                } else {
                    style.align_self = a;
                    style.flex_ext.align_self_safe = safe;
                }
            }
        }
        "flex-basis" => {
            set_basis(style, &lower, ctx);
        }
        "flex" => {
            // CSS Flexbox §7.1.1：`none` = 0 0 auto，`auto` = 1 1 auto，
            // 单个数字 = <n> 1 0%，其余按 <grow> <shrink>? <basis>? 解析；basis 可为 `content`。
            match lower.as_str() {
                "none" => {
                    (style.flex_grow, style.flex_shrink) = (0.0, 0.0);
                    set_basis(style, "auto", ctx);
                }
                "auto" => {
                    (style.flex_grow, style.flex_shrink) = (1.0, 1.0);
                    set_basis(style, "auto", ctx);
                }
                "initial" => {
                    (style.flex_grow, style.flex_shrink) = (0.0, 1.0);
                    set_basis(style, "auto", ctx);
                }
                _ => {
                    let mut nums: Vec<f64> = Vec::new();
                    let mut basis: Option<&str> = None;
                    let mut valid = true;
                    for tok in split_top_level_ws(&lower) {
                        match tok.parse::<f64>() {
                            Ok(n) if nums.len() < 2 && n.is_finite() && n >= 0.0 => nums.push(n),
                            _ if basis.is_none()
                                && (tok == "content"
                                    || parse_length_or_auto(tok, ctx).is_some()) =>
                            {
                                basis = Some(tok)
                            }
                            _ => valid = false,
                        }
                    }
                    if !valid {
                        return true;
                    }
                    if let Some(&g) = nums.first() {
                        style.flex_grow = g;
                        style.flex_shrink = nums.get(1).copied().unwrap_or(1.0);
                        set_basis(style, basis.unwrap_or("0%"), ctx);
                    } else if let Some(b) = basis {
                        (style.flex_grow, style.flex_shrink) = (1.0, 1.0);
                        set_basis(style, b, ctx);
                    }
                }
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::LineHeight;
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

    fn style() -> ComputedStyle {
        ComputedStyle::root_default(16., LineHeight::Normal)
    }

    #[test]
    fn content_alignment_handles_wide_keywords() {
        let mut parent = style();
        apply(
            &mut parent,
            &style(),
            "justify-content",
            "safe center",
            ctx(),
        );
        apply(
            &mut parent,
            &style(),
            "align-content",
            "space-around",
            ctx(),
        );
        let mut child = style();
        apply(&mut child, &parent, "justify-content", "inherit", ctx());
        apply(&mut child, &parent, "align-content", "inherit", ctx());
        assert_eq!(child.justify_content, JustifyContent::Center);
        assert!(child.flex_ext.justify_safe);
        assert_eq!(child.flex_ext.align_content, AlignContent::SpaceAround);
        apply(&mut child, &parent, "place-content", "initial", ctx());
        assert_eq!(child.justify_content, JustifyContent::FlexStart);
        assert!(!child.flex_ext.justify_safe);
        assert_eq!(child.flex_ext.align_content, AlignContent::Normal);
    }

    #[test]
    fn invalid_values_leave_alignment_unchanged() {
        let mut s = style();
        apply(&mut s, &style(), "align-content", "center", ctx());
        // Blink 的内容对齐不接受 last baseline，也不接受修饰分布值的 safe。
        apply(&mut s, &style(), "align-content", "last baseline", ctx());
        apply(
            &mut s,
            &style(),
            "align-content",
            "safe space-between",
            ctx(),
        );
        assert_eq!(s.flex_ext.align_content, AlignContent::Center);
        apply(&mut s, &style(), "align-items", "center", ctx());
        // place-items 的第二个分量非法时整个声明无效。
        apply(&mut s, &style(), "place-items", "end bogus", ctx());
        assert_eq!(s.align_items, AlignItems::Center);
        apply(&mut s, &style(), "place-items", "end right", ctx());
        assert_eq!(s.align_items, AlignItems::End);
    }
}
