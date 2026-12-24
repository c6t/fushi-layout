//! CSS Scroll Snap 1 §4.2、§5.1。滚动边距只改变目标及最优阅读区，不占布局空间。
#[path = "scroll_length.rs"]
mod scroll_length;
use super::{
    block_end_idx, block_start_idx, inline_end_of, inline_start_of, parse_length_percentage,
    split_top_level_ws, ComputedStyle, LengthContext, LengthPercentage,
};

#[derive(Debug, Default, Clone)]
pub(crate) struct Insets {
    pub margin: [f64; 4],
    pub padding: [Option<LengthPercentage>; 4],
}

impl Insets {
    pub fn used_padding(&self, size: [f64; 2]) -> [f64; 4] {
        std::array::from_fn(|i| {
            let basis = size[1 - i % 2];
            self.padding[i]
                .as_ref()
                .map_or(0., |v| v.resolve(Some(basis)).max(0.))
        })
    }
}

fn sides(style: &ComputedStyle, suffix: &str) -> Option<([usize; 4], usize)> {
    let wm = style.writing_mode;
    let (a, b) = (block_start_idx(wm), block_end_idx(wm));
    let (c, d) = (inline_start_of(style), inline_end_of(style));
    let side = match suffix {
        "" => return Some(([0, 1, 2, 3], 4)),
        "-block" => return Some(([a, b, 0, 0], 2)),
        "-inline" => return Some(([c, d, 0, 0], 2)),
        "-top" => 0,
        "-right" => 1,
        "-bottom" => 2,
        "-left" => 3,
        "-block-start" => a,
        "-block-end" => b,
        "-inline-start" => c,
        "-inline-end" => d,
        _ => return None,
    };
    Some(([side; 4], 1))
}

fn value(text: &str, padding: bool, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if padding && text.eq_ignore_ascii_case("auto") {
        return Some(None);
    }
    if !padding && text.contains('%') {
        return None;
    }
    let mut length = parse_length_percentage(
        text,
        LengthContext {
            percent_base: None,
            ..ctx
        },
    )?;
    if padding {
        match &mut length {
            LengthPercentage::Px(n) | LengthPercentage::Percent(n) if *n < 0. => {
                if !text.contains('(') {
                    return None;
                }
                *n = 0.;
            }
            _ => {}
        }
    }
    Some(Some(length))
}

fn changed(
    style: &ComputedStyle,
    parent: &ComputedStyle,
    suffix: &str,
    text: &str,
    padding: bool,
    ctx: LengthContext,
) -> Option<Insets> {
    let (sides, count) = sides(style, suffix)?;
    let mut next = style
        .overflow_ext
        .scroll_insets
        .as_deref()
        .cloned()
        .unwrap_or_default();
    let wide = matches!(
        text.to_ascii_lowercase().as_str(),
        "initial" | "unset" | "inherit"
    );
    let values = if wide {
        Vec::new()
    } else {
        let parts = split_top_level_ws(text);
        if parts.is_empty() || parts.len() > count {
            return None;
        }
        parts
            .iter()
            .map(|s| value(s, padding, ctx))
            .collect::<Option<Vec<_>>>()?
    };
    let inherited = parent
        .overflow_ext
        .scroll_insets
        .as_deref()
        .filter(|_| text.eq_ignore_ascii_case("inherit"));
    for (k, &side) in sides[..count].iter().enumerate() {
        let v = if values.is_empty() {
            None
        } else {
            // 第三个值默认沿用上边，第四个值默认沿用右边。
            values
                .get(k)
                .or_else(|| values.get(k % 2))
                .unwrap_or(&values[0])
                .clone()
        };
        if padding {
            next.padding[side] = inherited.map_or(v, |prev| prev.padding[side].clone());
        } else {
            next.margin[side] = inherited.map_or_else(
                || v.map_or(0., |n| n.resolve(None)),
                |prev| prev.margin[side],
            );
        }
    }
    Some(next)
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    text: &str,
    ctx: LengthContext,
) -> bool {
    if key == "scroll-behavior" {
        style.overflow_ext.scroll_smooth = match text.to_ascii_lowercase().as_str() {
            "inherit" => parent.overflow_ext.scroll_smooth,
            "initial" | "unset" | "auto" => false,
            "smooth" => true,
            _ => return false,
        };
        return true;
    }
    let (padding, suffix) = if let Some(suffix) = key.strip_prefix("scroll-padding") {
        (true, suffix)
    } else if let Some(suffix) = key.strip_prefix("scroll-margin") {
        (false, suffix)
    } else {
        return false;
    };
    let Some(next) = changed(style, parent, suffix, text, padding, ctx) else {
        return false;
    };
    style.overflow_ext.scroll_insets = Some(Box::new(next));
    true
}

pub(crate) fn write_cssom(s: &ComputedStyle, mut put: impl FnMut(&str, String)) {
    s.write_boundary(&mut put);
    if s.overflow_ext.scroll_smooth {
        put("scroll-behavior", "smooth".into());
    }
    let Some(insets) = s.overflow_ext.scroll_insets.as_deref() else {
        return;
    };
    let wm = s.writing_mode;
    let edges = [
        ("top", 0),
        ("right", 1),
        ("bottom", 2),
        ("left", 3),
        ("block-start", block_start_idx(wm)),
        ("block-end", block_end_idx(wm)),
        ("inline-start", inline_start_of(s)),
        ("inline-end", inline_end_of(s)),
    ];
    for (key, i) in edges {
        let padding = match &insets.padding[i] {
            None => "auto".into(),
            Some(n) => scroll_length::computed(n),
        };
        put(&format!("scroll-padding-{key}"), padding);
        put(
            &format!("scroll-margin-{key}"),
            format!("{}px", insets.margin[i]),
        );
    }
}
