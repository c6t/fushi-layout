//! CSS Fonts 4。font-variant 的七个分量分别参与层叠。解析简写和 CSSOM
//! 共用分量的序列化，避免回滚时保留已经被简写覆盖的旧值。
use super::{
    parse_font_variant, Alternates, Caps, EastAsian, EastAsianForm, EastAsianWidth,
    FontVariantStyle, Kerning, LigState, Ligatures, Numeric, NumericFigure, NumericFraction,
    NumericSpacing, VariantPosition,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EmojiPreference {
    #[default]
    Normal,
    Text,
    Emoji,
    Unicode,
}
impl EmojiPreference {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "normal" => Self::Normal,
            "text" => Self::Text,
            "emoji" => Self::Emoji,
            "unicode" => Self::Unicode,
            _ => return None,
        })
    }
    fn keyword(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Text => "text",
            Self::Emoji => "emoji",
            Self::Unicode => "unicode",
        }
    }
}

fn words(values: &[&str]) -> String {
    let items = values
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    if items.is_empty() {
        "normal".to_owned()
    } else {
        items.join(" ")
    }
}

fn ligatures(v: Ligatures) -> String {
    if v == Ligatures::NONE {
        return "none".to_owned();
    }
    let mut list = Vec::new();
    for (state, on, off) in [
        (v.common, "common-ligatures", "no-common-ligatures"),
        (
            v.discretionary,
            "discretionary-ligatures",
            "no-discretionary-ligatures",
        ),
        (
            v.historical,
            "historical-ligatures",
            "no-historical-ligatures",
        ),
        (v.contextual, "contextual", "no-contextual"),
    ] {
        match state {
            LigState::Enabled => list.push(on),
            LigState::Disabled => list.push(off),
            LigState::Normal => {}
        }
    }
    words(&list)
}

fn caps(v: Caps) -> &'static str {
    match v {
        Caps::Normal => "normal",
        Caps::SmallCaps => "small-caps",
        Caps::AllSmallCaps => "all-small-caps",
        Caps::PetiteCaps => "petite-caps",
        Caps::AllPetiteCaps => "all-petite-caps",
        Caps::Unicase => "unicase",
        Caps::TitlingCaps => "titling-caps",
    }
}

fn numeric(v: Numeric) -> String {
    words(&[
        match v.figure {
            NumericFigure::Normal => "",
            NumericFigure::Lining => "lining-nums",
            NumericFigure::Oldstyle => "oldstyle-nums",
        },
        match v.spacing {
            NumericSpacing::Normal => "",
            NumericSpacing::Proportional => "proportional-nums",
            NumericSpacing::Tabular => "tabular-nums",
        },
        match v.fraction {
            NumericFraction::Normal => "",
            NumericFraction::Diagonal => "diagonal-fractions",
            NumericFraction::Stacked => "stacked-fractions",
        },
        if v.ordinal { "ordinal" } else { "" },
        if v.slashed_zero { "slashed-zero" } else { "" },
    ])
}

fn east_asian(v: EastAsian) -> String {
    words(&[
        match v.form {
            EastAsianForm::Normal => "",
            EastAsianForm::Jis78 => "jis78",
            EastAsianForm::Jis83 => "jis83",
            EastAsianForm::Jis90 => "jis90",
            EastAsianForm::Jis04 => "jis04",
            EastAsianForm::Simplified => "simplified",
            EastAsianForm::Traditional => "traditional",
        },
        match v.width {
            EastAsianWidth::Normal => "",
            EastAsianWidth::Full => "full-width",
            EastAsianWidth::Proportional => "proportional-width",
        },
        if v.ruby { "ruby" } else { "" },
    ])
}

/// CSSOM §2.1。展开简写后的标识符必须仍是同一个记号，包括开头的数字、逗号和括号。
fn identifier(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, c) in value.char_indices() {
        if c == '\0' {
            out.push(char::REPLACEMENT_CHARACTER);
        } else if c.is_ascii_control()
            || (c.is_ascii_digit() && (i == 0 || (i == 1 && value.starts_with('-'))))
        {
            write!(out, "\\{:x} ", u32::from(c)).expect("写入字符串");
        } else if !c.is_ascii()
            || c.is_ascii_alphanumeric()
            || c == '_'
            || (c == '-' && value != "-")
        {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out
}

fn alternates(v: &Alternates) -> String {
    let mut list = Vec::new();
    if let Some(word) = &v.stylistic {
        list.push(format!("stylistic({})", identifier(word)));
    }
    if v.historical_forms {
        list.push("historical-forms".to_owned());
    }
    for (name, arg) in [
        ("swash", &v.swash),
        ("ornaments", &v.ornaments),
        ("annotation", &v.annotation),
    ] {
        if let Some(word) = arg {
            list.push(format!("{name}({})", identifier(word)));
        }
    }
    for (name, args) in [
        ("styleset", &v.styleset),
        ("character-variant", &v.character_variant),
    ] {
        if !args.is_empty() {
            list.push(format!(
                "{name}({})",
                args.iter()
                    .map(|key| identifier(key))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if list.is_empty() {
        "normal".to_owned()
    } else {
        list.join(" ")
    }
}

pub(crate) fn components(
    v: &FontVariantStyle,
    emoji: EmojiPreference,
) -> [(&'static str, String); 7] {
    let position = match v.position {
        VariantPosition::Normal => "normal",
        VariantPosition::Sub => "sub",
        VariantPosition::Super => "super",
    };
    [
        ("font-variant-caps", caps(v.caps).to_owned()),
        ("font-variant-ligatures", ligatures(v.ligatures)),
        ("font-variant-numeric", numeric(v.numeric)),
        ("font-variant-east-asian", east_asian(v.east_asian)),
        ("font-variant-position", position.to_owned()),
        ("font-variant-alternates", alternates(&v.alternates)),
        ("font-variant-emoji", emoji.keyword().to_owned()),
    ]
}

pub(crate) fn expand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    ) {
        return Some(
            components(&FontVariantStyle::NORMAL, EmojiPreference::Normal)
                .map(|(key, _)| (key, lower.clone()))
                .into(),
        );
    }
    let (variant, emoji) = parse_font_variant(value.trim())?;
    Some(components(&variant, emoji).into())
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn settings<T>(values: &[([u8; 4], T)], format_value: impl Fn(&T) -> String) -> String {
    if values.is_empty() {
        return "normal".into();
    }
    values
        .iter()
        .map(|(tag, v)| {
            let tag = quoted(&String::from_utf8_lossy(tag));
            let value = format_value(v);
            if value.is_empty() {
                tag
            } else {
                format!("{tag} {value}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn resolved(
    style: &crate::style::ComputedStyle,
    number: fn(f64) -> String,
    put: &mut impl FnMut(&str, String),
) {
    use crate::style::FontSizeAdjust;
    let v = &style.font_variant;
    for (k, val) in components(v, style.font_emoji) {
        put(k, val);
    }
    let kerning = match v.kerning {
        Kerning::Normal => "normal",
        Kerning::Auto => "auto",
        Kerning::None => "none",
    };
    put("font-kerning", kerning.to_owned());
    put(
        "font-language-override",
        v.language_override
            .as_deref()
            .map_or_else(|| "normal".into(), quoted),
    );
    put(
        "font-feature-settings",
        settings(&v.feature_settings, |n| {
            if *n == 1 {
                String::new()
            } else {
                n.to_string()
            }
        }),
    );
    let fm = &style.font_match;
    put(
        "font-variation-settings",
        settings(&fm.variations, |n| number(f64::from(*n))),
    );
    put(
        "font-optical-sizing",
        if fm.optical_sizing { "auto" } else { "none" }.to_owned(),
    );
    let width = format!("{}%", number(f64::from(fm.width)));
    put("font-width", width.clone());
    put("font-stretch", width);
    put(
        "font-size-adjust",
        match style.font_size_adjust {
            None => "none".to_owned(),
            Some(FontSizeAdjust::ExHeight(n)) => number(n),
            Some(FontSizeAdjust::ExFromFont) => "from-font".to_owned(),
            Some(FontSizeAdjust::IcWidth(n)) => format!("ic-width {}", number(n)),
            Some(FontSizeAdjust::IcFromFont) => "ic-width from-font".to_owned(),
        },
    );
}
