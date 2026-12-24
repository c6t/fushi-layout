//! CSS Display 3 §4 `visibility`（继承，初始值 `visible`）。
//!
//! - `hidden`：盒照常排版，但自身的背景、边框、文字等不绘制；后代可以用 `visible` 重新显示。
//! - `collapse`：对表格的行、行组、列、列组按 CSS 2.2 §17.5.5 / CSS Tables 3 §5 折叠，
//!   排版见 table_collapse.rs；对其它盒与 `hidden` 相同。
//!
//! 对照 Blink：`ComputedStyle::Visibility()`；绘制端 `ComputedStyle::VisibleToHitTesting` 与
//! `BoxFragmentPainter` 在 `Visibility() != kVisible` 时跳过自身绘制，但仍绘制子树。

use super::ComputedStyle;

pub(crate) use resvg::usvg::PointerMode;

/// use 实例从引用处继承，定义中的显式声明可以覆盖引用处。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct PointerEvents {
    pub mode: PointerMode,
    pub declared: bool,
}
impl PointerEvents {
    pub(crate) fn inherited(self) -> Self {
        Self {
            declared: false,
            ..self
        }
    }
    fn specified(mode: PointerMode) -> Self {
        Self {
            mode,
            declared: true,
        }
    }
}

/// 选择策略与可见性、指针命中分开。沿用 Chromium 的继承行为。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UserSelect {
    #[default]
    Auto,
    Text,
    None,
    All,
}
impl UserSelect {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "none" => Some(Self::None),
            "text" => Some(Self::Text),
            "all" => Some(Self::All),
            _ => None,
        }
    }
    pub(crate) fn keyword(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Text => "text",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

impl Visibility {
    fn parse(val: &str) -> Option<Self> {
        Some(match val.to_ascii_lowercase().as_str() {
            "visible" => Self::Visible,
            "hidden" => Self::Hidden,
            "collapse" => Self::Collapse,
            _ => return None,
        })
    }

    /// 计算值的关键字（CSSOM 序列化，`getComputedStyle`）。
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
            Self::Collapse => "collapse",
        }
    }

    /// 自身内容是否绘制。
    pub fn paints(self) -> bool {
        self == Self::Visible
    }
}

/// 应用 `visibility` 声明。计算值只在这里求一次；声明同时交给 svg_style 原样记录关键字
/// （内联 SVG 序列化给 SVG 渲染器），所以返回 `false` 不截断解析链。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    if matches!(key, "user-select" | "-webkit-user-select") {
        let lower = val.trim().to_ascii_lowercase();
        match lower.as_str() {
            "inherit" | "unset" => style.user_select = parent.user_select,
            "initial" => style.user_select = UserSelect::Auto,
            value => {
                if let Some(parsed) = UserSelect::parse(value) {
                    style.user_select = parsed
                }
            }
        }
        return true;
    }
    if key == "pointer-events" {
        match val.trim().to_ascii_lowercase().as_str() {
            "inherit" | "unset" => style.pointer_events = parent.pointer_events.inherited(),
            "initial" => style.pointer_events = PointerEvents::specified(PointerMode::Auto),
            value => {
                if let Some(mode) = PointerMode::parse(value) {
                    style.pointer_events = PointerEvents::specified(mode);
                }
            }
        }
        return true;
    }
    if key != "visibility" {
        return false;
    }
    match val.trim().to_ascii_lowercase().as_str() {
        "inherit" | "unset" => style.visibility = parent.visibility,
        "initial" => style.visibility = Visibility::Visible,
        other => {
            if let Some(v) = Visibility::parse(other) {
                style.visibility = v;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_values_can_restore_interaction_after_inheritance() {
        let mut parent = ComputedStyle::root_default(16., super::super::LineHeight::Normal);
        parent.pointer_events = PointerEvents::specified(PointerMode::None);
        parent.user_select = UserSelect::None;
        let mut style = parent.clone();
        apply(&mut style, &parent, "pointer-events", "inherit");
        apply(&mut style, &parent, "user-select", "unset");
        assert_eq!(style.pointer_events.mode, PointerMode::None);
        assert_eq!(style.user_select, UserSelect::None);
        apply(&mut style, &parent, "pointer-events", "initial");
        apply(&mut style, &parent, "-webkit-user-select", "text");
        apply(&mut style, &parent, "user-select", "invalid");
        apply(&mut style, &parent, "pointer-events", "invalid");
        assert_eq!(style.pointer_events.mode, PointerMode::Auto);
        assert_eq!(style.user_select, UserSelect::Text);
    }

    #[test]
    fn parses_keywords() {
        assert_eq!(Visibility::parse("COLLAPSE"), Some(Visibility::Collapse));
        assert_eq!(Visibility::parse("hidden"), Some(Visibility::Hidden));
        assert_eq!(Visibility::parse("none"), None);
        assert!(!Visibility::Collapse.paints());
    }
}
