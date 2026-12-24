//! CSS Scrollbars 1 §2、§3 与 CSS Overflow 3 §4.2。
//! 颜色对作为一个声明继承，在最终使用位置才解析 currentColor。
use super::{overflow_style::ScrollbarWidth, split_top_level_ws, CascadedColor, ComputedStyle};
use std::sync::Arc;

pub(crate) type Colors = Arc<[CascadedColor; 2]>;

fn colors(value: &str) -> Option<[CascadedColor; 2]> {
    let parts = split_top_level_ws(value);
    let [thumb, track] = parts.as_slice() else {
        return None;
    };
    Some([CascadedColor::parse(thumb)?, CascadedColor::parse(track)?])
}

fn width(value: &str) -> Option<ScrollbarWidth> {
    Some(match value {
        "auto" => ScrollbarWidth::Auto,
        "thin" => ScrollbarWidth::Thin,
        "none" => ScrollbarWidth::None,
        _ => return None,
    })
}

fn gutter(value: &str) -> Option<(bool, bool)> {
    match split_top_level_ws(value).as_slice() {
        ["auto"] => Some((false, false)),
        ["stable"] => Some((true, false)),
        ["stable", "both-edges"] | ["both-edges", "stable"] => Some((true, true)),
        _ => None,
    }
}

fn gutter_text(stable: bool, both: bool) -> &'static str {
    if both {
        "stable both-edges"
    } else if stable {
        "stable"
    } else {
        "auto"
    }
}

pub(super) fn supports(name: &str, value: &str) -> bool {
    match name {
        "scrollbar-color" => value == "auto" || colors(value).is_some(),
        "scrollbar-gutter" => gutter(value).is_some(),
        "scrollbar-width" => width(value).is_some(),
        _ => false,
    }
}

/// 指定值的两个颜色仍可含 currentColor、系统颜色和依赖配色方案的函数。
pub(super) fn specified(key: &str, value: &str) -> String {
    if key == "scrollbar-gutter" {
        if let Some((stable, both)) = gutter(value) {
            return gutter_text(stable, both).to_owned();
        }
    }
    if key == "scrollbar-color" {
        let parts = split_top_level_ws(value);
        if let [a, b] = parts.as_slice() {
            let serialize = |part| fl_script::shorthand::specified_value("color", part);
            return format!("{} {}", serialize(a), serialize(b));
        }
    }
    value.to_owned()
}

pub(super) fn apply(s: &mut ComputedStyle, parent: &ComputedStyle, key: &str, value: &str) {
    let x = &mut s.overflow_ext;
    let p = &parent.overflow_ext;
    match key {
        "scrollbar-color" => match value {
            "unset" | "inherit" => s.scrollbar_colors = parent.scrollbar_colors.clone(),
            "initial" | "auto" => s.scrollbar_colors = None,
            _ => {
                if let Some(pair) = colors(value) {
                    s.scrollbar_colors = Some(Arc::new(pair));
                }
            }
        },
        "scrollbar-gutter" => {
            let parsed = match value {
                "initial" | "unset" => Some((false, false)),
                "inherit" => Some((p.scrollbar_gutter_stable, p.scrollbar_gutter_both)),
                _ => gutter(value),
            };
            if let Some((stable, both)) = parsed {
                x.scrollbar_gutter_stable = stable;
                x.scrollbar_gutter_both = both;
            }
        }
        "scrollbar-width" => {
            x.scrollbar_width = match value {
                "initial" | "unset" => ScrollbarWidth::Auto,
                "inherit" => p.scrollbar_width,
                _ => width(value).unwrap_or(x.scrollbar_width),
            };
        }
        _ => {}
    }
}

impl ComputedStyle {
    pub(crate) fn used_scrollbar_colors(&self) -> Option<[[u8; 4]; 2]> {
        self.scrollbar_colors
            .as_deref()
            .map(|pair| pair.map(|color| self.used_exact(color).to_rgba8()))
    }

    pub(crate) fn scrollbar_cssom(
        &self,
        color: fn([u8; 4]) -> String,
        mut put: impl FnMut(&str, String),
    ) {
        let x = &self.overflow_ext;
        let width = match x.scrollbar_width {
            ScrollbarWidth::Auto => "auto",
            ScrollbarWidth::Thin => "thin",
            ScrollbarWidth::None => "none",
        };
        let pair = self.used_scrollbar_colors().map_or_else(
            || "auto".to_owned(),
            |[thumb, track]| format!("{} {}", color(thumb), color(track)),
        );
        put("scrollbar-color", pair);
        put("scrollbar-width", width.to_owned());
        put(
            "scrollbar-gutter",
            gutter_text(x.scrollbar_gutter_stable, x.scrollbar_gutter_both).to_owned(),
        );
    }
}
