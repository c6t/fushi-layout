//! `font-size` 的绝对尺寸关键字与通用族改变时的重缩放，行为与 Chrome 一致（下面的 Blink 名称只用来
//! 指明对应的行为，代码与数值表是按规范与实测独立写的）：
//!
//! - `FontDescription::Size{keyword, value, is_absolute}`：计算值除了像素，还记着它是否来自
//!   绝对尺寸关键字、是否「绝对」（与祖先字号无关）。两者随字号一起继承。
//! - `FontSizeFunctions::FontSizeForKeyword`：关键字按「中号」查表，中号取决于字体是否等宽
//!   （`Settings::DefaultFontSize` 16 / `DefaultFixedFontSize` 13）与文档是否 quirks 模式。
//! - `FontBuilder::CheckForGenericFamilyChange`：字号不是绝对的、而本元素与父元素在
//!   「是否恰为 `monospace` 通用族」上不同时，关键字字号按新族重新查表，其余字号乘或除以 13/16。
//!
//! 参考配置（CfT 158，未改默认字号设置）实测见提交说明。

/// Chromium `Settings::DefaultFontSize`。
const DEFAULT_FONT_SIZE: f32 = 16.0;
/// Chromium `Settings::DefaultFixedFontSize`（`font-family: monospace` 的中号）。
const DEFAULT_FIXED_FONT_SIZE: f32 = 13.0;

/// 绝对尺寸关键字的像素值，列依次为 xx-small … xxx-large，两行分别是中号 16（比例字体）与 13
/// （`monospace`）。CSS Fonts 4 §2.5 给出相对中号的建议比例 3/5、3/4、8/9、1、6/5、3/2、2/1、3/1，
/// 并允许按字号表取整；这里的数值是 Chrome 158 在默认字号设置下用 `getComputedStyle` 实测的结果
/// （标准模式与 quirks 模式各一张，quirks 模式下等宽的小号更小），属于观测到的事实值。
const STRICT_TABLE: [[f32; 8]; 2] = [
    [9., 10., 13., 16., 18., 24., 32., 48.],
    [9., 10., 12., 13., 16., 20., 26., 39.],
];
const QUIRKS_TABLE: [[f32; 8]; 2] = [
    [9., 10., 13., 16., 18., 24., 32., 48.],
    [9., 9., 10., 13., 16., 20., 26., 40.],
];

/// 绝对尺寸关键字（CSS Fonts 4 §2.5），0 = `xx-small` … 7 = `xxx-large`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Keyword(u8);

impl Keyword {
    pub(crate) const MEDIUM: Self = Self(3);

    const NAMES: [&'static str; 8] = [
        "xx-small",
        "x-small",
        "small",
        "medium",
        "large",
        "x-large",
        "xx-large",
        "xxx-large",
    ];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .position(|name| value.eq_ignore_ascii_case(name))
            .map(|i| Self(i as u8))
    }

    /// HTML `<font size>` 的 1–7（已按 ±相对值折算、钳制）映射到 `x-small` … `xxx-large`
    /// （Blink `HTMLFontElement::CssValueFromFontSizeNumber`）。
    pub(crate) fn from_legacy(size: u8) -> Self {
        Self(size.clamp(1, 7))
    }

    /// Blink `FontSizeFunctions::FontSizeForKeyword`。
    pub(crate) fn size(self, monospace: bool, quirks: bool) -> f32 {
        let table = if quirks { &QUIRKS_TABLE } else { &STRICT_TABLE };
        table[usize::from(monospace)][usize::from(self.0)]
    }
}

/// 计算字号的来历（Blink `FontDescription::Size` 除像素值以外的部分）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SizeOrigin {
    /// 来自绝对尺寸关键字（含继承来的）。
    pub(crate) keyword: Option<Keyword>,
    /// 与祖先字号无关：`px` 等绝对长度、`rem`、数学函数，或从绝对字号按 em / % 派生。
    pub(crate) absolute: bool,
}

impl SizeOrigin {
    /// 初始值 `medium`。
    pub(crate) const INITIAL: Self = Self {
        keyword: Some(Keyword::MEDIUM),
        absolute: false,
    };

    pub(crate) fn keyword(keyword: Keyword) -> Self {
        Self {
            keyword: Some(keyword),
            absolute: false,
        }
    }

    /// 非关键字的字号（Blink `StyleBuilderConverterBase::ConvertFontSize`）：相对父字号求出的
    /// （`%`、`larger` / `smaller`、单个字体相对单位）沿用父元素的「绝对」性，其余都是绝对的。
    pub(crate) fn derived(parent: Self, relative: bool) -> Self {
        Self {
            keyword: None,
            absolute: !relative || parent.absolute,
        }
    }
}

/// `font-family` 是否恰为单个 `monospace` 通用族（Blink `FontDescription::IsMonospace`：
/// 通用族为 monospace、族表只有一项且就是该通用族）。带引号的 `"monospace"` 是普通族名。
pub(crate) fn is_monospace(families: &[&str]) -> bool {
    matches!(families, [only] if only.trim().eq_ignore_ascii_case("monospace"))
}

/// 单个字体相对长度（不含 `rem`）。Blink 只把这类值视为「跟随父字号」；`rem`、视口单位、
/// 数学函数（即使里面只有 `em`）都按绝对处理。
pub(crate) fn is_font_relative_length(value: &str) -> bool {
    const UNITS: [&str; 11] = [
        "em", "ex", "ch", "ic", "cap", "lh", "rex", "rch", "ric", "rcap", "rlh",
    ];
    let v = value.trim();
    let body = v.strip_prefix(['+', '-']).unwrap_or(v);
    let number = body
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    if !body[..number].bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    UNITS.iter().any(|u| body[number..].eq_ignore_ascii_case(u))
}

/// 层叠完成后的字号（Blink `FontBuilder::UpdateSpecifiedSize` + `CheckForGenericFamilyChange`）。
/// `declared_keyword` 表示本元素自己的声明是关键字（此时按本元素的族查表）。
pub(crate) fn resolve(
    size: f32,
    origin: SizeOrigin,
    declared_keyword: bool,
    monospace: bool,
    parent_monospace: bool,
    quirks: bool,
) -> f32 {
    let size = match origin.keyword {
        Some(keyword) if declared_keyword => keyword.size(monospace, quirks),
        _ => size,
    };
    if origin.absolute || monospace == parent_monospace {
        return size;
    }
    if let Some(keyword) = origin.keyword {
        return keyword.size(monospace, quirks);
    }
    let fixed_scale = DEFAULT_FIXED_FONT_SIZE / DEFAULT_FONT_SIZE;
    if parent_monospace {
        size / fixed_scale
    } else {
        size * fixed_scale
    }
}

/// `Exact` 度量后端下的双精度字号解析（不经单精度 float 截断）。
pub(crate) fn resolve_f64(
    size: f64,
    origin: SizeOrigin,
    declared_keyword: bool,
    monospace: bool,
    parent_monospace: bool,
    quirks: bool,
) -> f64 {
    let size = match origin.keyword {
        Some(keyword) if declared_keyword => f64::from(keyword.size(monospace, quirks)),
        _ => size,
    };
    if origin.absolute || monospace == parent_monospace {
        return size;
    }
    if let Some(keyword) = origin.keyword {
        return f64::from(keyword.size(monospace, quirks));
    }
    let fixed_scale = f64::from(DEFAULT_FIXED_FONT_SIZE) / f64::from(DEFAULT_FONT_SIZE);
    if parent_monospace {
        size / fixed_scale
    } else {
        size * fixed_scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_table_matches_chrome_defaults() {
        // CfT 158 实测：标准模式与 quirks 模式、普通族与 monospace。
        let sizes = |mono, quirks| {
            Keyword::NAMES
                .iter()
                .map(|n| Keyword::parse(n).unwrap().size(mono, quirks))
                .collect::<Vec<_>>()
        };
        assert_eq!(sizes(false, false), [9., 10., 13., 16., 18., 24., 32., 48.]);
        assert_eq!(sizes(true, false), [9., 10., 12., 13., 16., 20., 26., 39.]);
        assert_eq!(sizes(false, true), [9., 10., 13., 16., 18., 24., 32., 48.]);
        assert_eq!(sizes(true, true), [9., 9., 10., 13., 16., 20., 26., 40.]);
    }

    #[test]
    fn monospace_is_exactly_the_single_generic() {
        assert!(is_monospace(&["monospace"]));
        assert!(is_monospace(&["MONOSPACE"]));
        assert!(!is_monospace(&["monospace", "serif"]));
        assert!(!is_monospace(&["monospace", "monospace"]));
        assert!(!is_monospace(&["Courier New", "monospace"]));
        assert!(!is_monospace(&[]));
    }

    #[test]
    fn font_relative_units() {
        for v in ["1em", "0.5em", ".5em", "2EX", "1ch", "1lh", "1rlh", "1rch"] {
            assert!(is_font_relative_length(v), "{v}");
        }
        for v in [
            "1rem",
            "12px",
            "1vw",
            "calc(2em)",
            "max(1em, 2px)",
            "em",
            "12pt",
        ] {
            assert!(!is_font_relative_length(v), "{v}");
        }
    }

    #[test]
    fn generic_family_change_rescales() {
        let medium = SizeOrigin::INITIAL;
        // body（medium）> pre：13px；pre > span{font-family:serif}：16px。
        assert_eq!(resolve(16., medium, false, true, false, false), 13.);
        assert_eq!(resolve(13., medium, false, false, true, false), 16.);
        // 非关键字、非绝对：div{font-size:small} > div{font-size:2em} > pre = 26 × 13/16。
        let derived = SizeOrigin::derived(SizeOrigin::keyword(Keyword(2)), true);
        assert_eq!(resolve(26., derived, false, true, false, false), 21.125);
        // 绝对字号不随族改变。
        let px = SizeOrigin::derived(medium, false);
        assert_eq!(resolve(20., px, false, true, false, false), 20.);
    }
}
