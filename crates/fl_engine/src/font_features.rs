//! OpenType 特性相关属性（CSS Fonts 4 §6–§7、SVG `text-rendering`）。
//!
//! - 计算值：`font-kerning`、`font-feature-settings`、`font-variant-*`（ligatures / caps /
//!   numeric / east-asian / position / alternates 及简写）、`font-language-override`、
//!   `text-rendering`、`font-synthesis-small-caps`，全部为继承属性，存在
//!   [`FontVariantStyle`] 里随 `ComputedStyle` 继承。
//! - 整形特性列表：按 Blink `FontFeatureRange::FromFontDescription`
//!   （`platform/fonts/shaping/font_features.cc`）的顺序与默认值生成；
//!   `HarfBuzzShaper::ShapeSegment` 再把大小写特性前插（`CapsFeatureSettingsScopedOverlay`），
//!   `ShapeRange` 把 `font-variant-alternates` 解析出的特性插到最前。
//! - 小型大写：按 Blink `OpenTypeCapsSupport` 判断字体是否支持 `smcp`/`c2sc`/`pcap`/`c2pc`/
//!   `unic`/`titl`，不支持时按 `SmallCapsIterator` 切分大小写段，用 0.7 倍字号
//!   （`kSmallCapsFontSizeMultiplier`，`lroundf` 取整）合成。
//! - `@font-feature-values`：按字族登记命名值，供 `font-variant-alternates` 的函数值解析
//!   （Blink `FontVariantAlternates::Resolve`）。
//!
//! 竖排时直立段使用 vkrn，侧转段横向整形，使用 kern。精确度量按段应用 CSS Fonts 4 §6.3。
//! 浏览器归档保留 Blink 按书写模式关闭字偶距的规则，chws / vchw 的选择也沿用书写模式。

use std::collections::BTreeMap;
use std::ops::Range;
use std::str::FromStr;

use rustybuzz::ttf_parser::{self, Tag};
use rustybuzz::{Feature, Language, Script};
use unicode_ccc::{get_canonical_combining_class, CanonicalCombiningClass};

use crate::fonts::LoadedFont;

/// `font-kerning`（Blink `FontDescription::Kerning`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kerning {
    #[default]
    Auto,
    Normal,
    None,
}

/// 单类连字的状态（Blink `FontDescription::LigaturesState`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LigState {
    #[default]
    Normal,
    Enabled,
    Disabled,
}

/// `font-variant-ligatures` 的四个分量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ligatures {
    pub common: LigState,
    pub discretionary: LigState,
    pub historical: LigState,
    pub contextual: LigState,
}

impl Ligatures {
    const NORMAL: Self = Self {
        common: LigState::Normal,
        discretionary: LigState::Normal,
        historical: LigState::Normal,
        contextual: LigState::Normal,
    };
    const NONE: Self = Self {
        common: LigState::Disabled,
        discretionary: LigState::Disabled,
        historical: LigState::Disabled,
        contextual: LigState::Disabled,
    };
}

/// `font-variant-caps`（Blink `FontDescription::FontVariantCaps`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Caps {
    #[default]
    Normal,
    SmallCaps,
    AllSmallCaps,
    PetiteCaps,
    AllPetiteCaps,
    Unicase,
    TitlingCaps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NumericFigure {
    #[default]
    Normal,
    Lining,
    Oldstyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NumericSpacing {
    #[default]
    Normal,
    Proportional,
    Tabular,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NumericFraction {
    #[default]
    Normal,
    Diagonal,
    Stacked,
}

/// `font-variant-numeric`（Blink `FontVariantNumeric`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Numeric {
    pub figure: NumericFigure,
    pub spacing: NumericSpacing,
    pub fraction: NumericFraction,
    pub ordinal: bool,
    pub slashed_zero: bool,
}

impl Numeric {
    const NORMAL: Self = Self {
        figure: NumericFigure::Normal,
        spacing: NumericSpacing::Normal,
        fraction: NumericFraction::Normal,
        ordinal: false,
        slashed_zero: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EastAsianForm {
    #[default]
    Normal,
    Jis78,
    Jis83,
    Jis90,
    Jis04,
    Simplified,
    Traditional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EastAsianWidth {
    #[default]
    Normal,
    Full,
    Proportional,
}

/// `font-variant-east-asian`（Blink `FontVariantEastAsian`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EastAsian {
    pub form: EastAsianForm,
    pub width: EastAsianWidth,
    pub ruby: bool,
}

impl EastAsian {
    const NORMAL: Self = Self {
        form: EastAsianForm::Normal,
        width: EastAsianWidth::Normal,
        ruby: false,
    };
}

/// `font-variant-position`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VariantPosition {
    #[default]
    Normal,
    Sub,
    Super,
}

/// `font-variant-alternates` 的计算值（函数值保留命名，整形时按字族解析）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Alternates {
    pub historical_forms: bool,
    pub stylistic: Option<String>,
    pub swash: Option<String>,
    pub ornaments: Option<String>,
    pub annotation: Option<String>,
    pub styleset: Vec<String>,
    pub character_variant: Vec<String>,
}

impl Alternates {
    const NORMAL: Self = Self {
        historical_forms: false,
        stylistic: None,
        swash: None,
        ornaments: None,
        annotation: None,
        styleset: Vec::new(),
        character_variant: Vec::new(),
    };

    fn is_normal(&self) -> bool {
        *self == Self::NORMAL
    }

    /// 对齐 Blink `FontVariantAlternates::Resolve` 的输出顺序：
    /// swash（`swsh`+`cswh`）、ornaments、annotation、stylistic、styleset、character-variant、
    /// historical-forms。查不到的命名值不产生特性。
    pub(crate) fn resolve(&self, values: Option<&FeatureValues>) -> Vec<Feature> {
        let mut out = Vec::new();
        if self.is_normal() {
            return out;
        }
        let single = |map: Option<&BTreeMap<String, Vec<u32>>>, name: &Option<String>| {
            let name = name.as_ref()?;
            match map?.get(name)?.as_slice() {
                [value] => Some(*value),
                _ => None,
            }
        };
        if let Some(v) = single(values.map(|v| &v.swash), &self.swash) {
            out.push(global(*b"swsh", v));
            out.push(global(*b"cswh", v));
        }
        if let Some(v) = single(values.map(|v| &v.ornaments), &self.ornaments) {
            out.push(global(*b"ornm", v));
        }
        if let Some(v) = single(values.map(|v| &v.annotation), &self.annotation) {
            out.push(global(*b"nalt", v));
        }
        if let Some(v) = single(values.map(|v| &v.stylistic), &self.stylistic) {
            out.push(global(*b"salt", v));
        }
        if let Some(values) = values {
            for alias in &self.styleset {
                for &entry in values.styleset.get(alias).map_or(&[][..], Vec::as_slice) {
                    if entry <= MAX_NUMBERED_TAG {
                        out.push(global(numbered_tag(*b"ss\0\0", entry), 1));
                    }
                }
            }
            for alias in &self.character_variant {
                let Some(resolved) = values.character_variant.get(alias) else {
                    continue;
                };
                if resolved.is_empty() || resolved.len() > 2 {
                    continue;
                }
                let value = resolved.get(1).copied().unwrap_or(1);
                if resolved[0] <= MAX_NUMBERED_TAG {
                    out.push(global(numbered_tag(*b"cv\0\0", resolved[0]), value));
                }
            }
        }
        if self.historical_forms {
            out.push(global(*b"hist", 1));
        }
        out
    }
}

/// `text-rendering`。只有 `optimizeSpeed` 影响整形：可选连字与上下文替换默认关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextRendering {
    #[default]
    Auto,
    OptimizeSpeed,
    OptimizeLegibility,
    GeometricPrecision,
}

/// 与 OpenType 特性相关的全部继承属性的计算值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontVariantStyle {
    pub kerning: Kerning,
    pub ligatures: Ligatures,
    pub caps: Caps,
    pub numeric: Numeric,
    pub east_asian: EastAsian,
    pub position: VariantPosition,
    pub alternates: Alternates,
    /// `font-feature-settings`，按声明顺序保留（`normal` 为空）。
    pub feature_settings: Vec<([u8; 4], u32)>,
    /// `font-language-override` 字符串（`normal` 为 `None`）。
    pub language_override: Option<String>,
    pub text_rendering: TextRendering,
    /// `font-synthesis-small-caps: auto`。
    pub synthesis_small_caps: bool,
}

impl Default for FontVariantStyle {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// 横向整形可能位于竖排容器中，例如侧转的拉丁字母和横中横。
enum KerningSource<'a> {
    WritingMode,
    Run {
        font: &'a LoadedFont,
        vertical: bool,
    },
}

type FeatureSetting = ([u8; 4], u32);

/// CSS Fonts 4 §7.2。同一标签以最后一次声明为准，计算值仍保留原序。
/// 先消除被覆盖的标签，防止已关闭的比例字宽特性仍然阻止标点挤压。
fn effective_settings(settings: &[FeatureSetting]) -> std::borrow::Cow<'_, [FeatureSetting]> {
    if settings.len() < 2 {
        return std::borrow::Cow::Borrowed(settings);
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut unique = settings
        .iter()
        .rev()
        .copied()
        .filter(|&(tag, _)| seen.insert(tag))
        .collect::<Vec<_>>();
    unique.reverse();
    std::borrow::Cow::Owned(unique)
}

impl FontVariantStyle {
    /// CSS Fonts 4 §6.3.1、§6.3.2。auto 保留整形器的默认值。
    fn kerning_features(
        &self,
        horizontal: bool,
        source: KerningSource<'_>,
        settings: &[FeatureSetting],
    ) -> Vec<Feature> {
        let vertical = match source {
            KerningSource::WritingMode => !horizontal,
            KerningSource::Run { vertical, .. } => vertical,
        };
        let pair = if vertical { *b"vkrn" } else { *b"kern" };
        if self.kerning == Kerning::None {
            return vec![global(pair, 0)];
        }
        let (Kerning::Normal, KerningSource::Run { font, .. }) = (self.kerning, source) else {
            return Vec::new();
        };
        let supported = font.proportional_kerning(vertical);
        let width = if vertical { *b"vpal" } else { *b"palt" };
        let mut features = vec![global(pair, 1)];
        // §7.2，显式关闭比例字宽时也不能凭隐式比例特性禁用标点间距。
        if supported.widths && !settings.contains(&(width, 0)) {
            features.push(global(width, 1));
            if supported.pairs {
                features.push(global(if vertical { *b"vapk" } else { *b"apkn" }, 1));
            }
        }
        features
    }
}

impl FontVariantStyle {
    /// 全部属性取初始值。
    pub const NORMAL: Self = Self {
        kerning: Kerning::Auto,
        ligatures: Ligatures::NORMAL,
        caps: Caps::Normal,
        numeric: Numeric::NORMAL,
        east_asian: EastAsian::NORMAL,
        position: VariantPosition::Normal,
        alternates: Alternates::NORMAL,
        feature_settings: Vec::new(),
        language_override: None,
        text_rendering: TextRendering::Auto,
        synthesis_small_caps: true,
    };

    fn append_ligatures(&self, out: &mut Vec<Feature>, letter_spacing: f64) {
        let default_is_off = self.text_rendering == TextRendering::OptimizeSpeed;
        // CSS Text 3 §10.2：非零 letter-spacing 关闭可选连字。Blink 用精确比较。
        let spaced = letter_spacing != 0.0;
        let lig = self.ligatures;
        let off = |state: LigState| {
            state == LigState::Disabled || (state == LigState::Normal && default_is_off)
        };
        if spaced || off(lig.common) {
            out.push(global(*b"liga", 0));
            out.push(global(*b"clig", 0));
        }
        if !spaced && lig.discretionary == LigState::Enabled {
            out.push(global(*b"dlig", 1));
        }
        if !spaced && lig.historical == LigState::Enabled {
            out.push(global(*b"hlig", 1));
        }
        if spaced || off(lig.contextual) {
            out.push(global(*b"calt", 0));
        }
    }

    fn append_east_asian(&self, out: &mut Vec<Feature>) {
        let ea = self.east_asian;
        match ea.form {
            EastAsianForm::Normal => {}
            EastAsianForm::Jis78 => out.push(global(*b"jp78", 1)),
            EastAsianForm::Jis83 => out.push(global(*b"jp83", 1)),
            EastAsianForm::Jis90 => out.push(global(*b"jp90", 1)),
            EastAsianForm::Jis04 => out.push(global(*b"jp04", 1)),
            EastAsianForm::Simplified => out.push(global(*b"smpl", 1)),
            EastAsianForm::Traditional => out.push(global(*b"trad", 1)),
        }
        match ea.width {
            EastAsianWidth::Normal => {}
            EastAsianWidth::Full => out.push(global(*b"fwid", 1)),
            EastAsianWidth::Proportional => out.push(global(*b"pwid", 1)),
        }
        if ea.ruby {
            out.push(global(*b"ruby", 1));
        }
    }

    fn append_numeric(&self, out: &mut Vec<Feature>) {
        let num = self.numeric;
        match num.figure {
            NumericFigure::Lining => out.push(global(*b"lnum", 1)),
            NumericFigure::Oldstyle => out.push(global(*b"onum", 1)),
            NumericFigure::Normal => {}
        }
        match num.spacing {
            NumericSpacing::Proportional => out.push(global(*b"pnum", 1)),
            NumericSpacing::Tabular => out.push(global(*b"tnum", 1)),
            NumericSpacing::Normal => {}
        }
        match num.fraction {
            NumericFraction::Stacked => out.push(global(*b"afrc", 1)),
            NumericFraction::Diagonal => out.push(global(*b"frac", 1)),
            NumericFraction::Normal => {}
        }
        if num.ordinal {
            out.push(global(*b"ordn", 1));
        }
        if num.slashed_zero {
            out.push(global(*b"zero", 1));
        }
    }

    /// 保留 Blink 的全局特性顺序。字偶距遵从度量后端，chws / vchw 遵从书写模式。
    fn run_features(
        &self,
        letter_spacing: f64,
        horizontal: bool,
        trim_adjacent: bool,
        kerning: KerningSource<'_>,
    ) -> Vec<Feature> {
        let settings = match kerning {
            KerningSource::Run { .. } => effective_settings(&self.feature_settings),
            KerningSource::WritingMode => {
                std::borrow::Cow::Borrowed(self.feature_settings.as_slice())
            }
        };
        let mut out = self.kerning_features(horizontal, kerning, &settings);
        let mut default_chws = trim_adjacent && !out.iter().any(|f| is_han_exclusive(f.tag));

        self.append_ligatures(&mut out, letter_spacing);
        // WidthVariant（hwid/twid/qwid）只由 text-combine-upright 的压缩路径设置，这里恒为常规宽度。
        self.append_east_asian(&mut out);
        self.append_numeric(&mut out);

        let chws = if horizontal { *b"chws" } else { *b"vchw" };
        let halt = if horizontal { *b"halt" } else { *b"vhal" };
        let palt = if horizontal { *b"palt" } else { *b"vpal" };
        for &(tag, value) in settings.iter() {
            out.push(global(tag, value));
            // 已有其他字宽类 GPOS 特性时不再追加 chws。
            if default_chws && (tag == chws || (value != 0 && (tag == halt || tag == palt))) {
                default_chws = false;
            }
        }
        if default_chws {
            out.push(global(chws, 1));
        }

        match self.position {
            VariantPosition::Sub => out.push(global(*b"subs", 1)),
            VariantPosition::Super => out.push(global(*b"sups", 1)),
            VariantPosition::Normal => {}
        }
        out
    }

    /// `font-language-override` 换成 HarfBuzz 语言（Blink `GetLanguageFromFontDescription`：
    /// `hb_ot_tag_to_language(hb_tag_from_string(..))`）。`dflt` 与空串退回内容语言。
    ///
    /// rustybuzz 认得 `x-hbot<tag>` 私用子标签并原样取用该 OpenType 语言系统标签，
    /// 与 HarfBuzz 先查表再反查得到的标签一致（标签字母按 HarfBuzz 的 `-hbot` 规则转大写）。
    pub(crate) fn override_language(&self) -> Option<Language> {
        let raw = self.language_override.as_deref()?;
        let tag = hb_tag_from_string(raw)?;
        if &tag == b"dflt" {
            return None;
        }
        let letters: String = tag
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric())
            .map(|&b| char::from(b))
            .collect();
        if letters.is_empty() {
            return None;
        }
        Language::from_str(&format!("x-hbot{letters}")).ok()
    }
}

/// 整形时随 `ShapeOptions` 传入的字体特性上下文。
#[derive(Debug, Clone, Copy)]
pub struct FontContext<'a> {
    pub variant: &'a FontVariantStyle,
    /// 书写模式是否为竖排（`IsVerticalAnyUpright`）；`None` 时沿用段的整形方向。
    pub vertical_writing: Option<bool>,
    /// `ShouldTrimAdjacent(text-spacing-trim)`：除 `space-all` 外都为真。
    pub trim_adjacent: bool,
    /// 当前文档的 `@font-feature-values`。
    pub values: Option<&'a FeatureValuesMap>,
}

/// 初始值的静态副本，供 [`FontContext::normal`] 借用。
static NORMAL_VARIANT: FontVariantStyle = FontVariantStyle::NORMAL;

impl FontContext<'static> {
    /// 全部取初始值（用于没有元素样式的整形，如探测与测试）。
    pub fn normal() -> Self {
        Self {
            variant: &NORMAL_VARIANT,
            vertical_writing: None,
            trim_adjacent: true,
            values: None,
        }
    }
}

impl<'a> FontContext<'a> {
    /// 由元素计算样式构造整形上下文。
    pub(crate) fn new(
        style: &'a crate::style::ComputedStyle,
        fonts: &'a crate::fonts::FontRegistry,
    ) -> Self {
        Self {
            variant: &style.font_variant,
            vertical_writing: Some(style.writing_mode != crate::style::WritingMode::HorizontalTb),
            trim_adjacent: style.text_spacing_trim != crate::style::TextSpacingTrim::SpaceAll,
            values: Some(fonts.feature_values()),
        }
    }

    /// 默认特性的零分配静态切片快速路径（`variant == NORMAL`、`caps == Normal`、`letter_spacing == 0`）。
    pub(crate) fn fast_default_features(
        &self,
        caps: Caps,
        letter_spacing: f64,
        shaping_vertical: bool,
    ) -> Option<&'static [Feature]> {
        if *self.variant != FontVariantStyle::NORMAL
            || caps != Caps::Normal
            || letter_spacing != 0.0
        {
            return None;
        }
        static CHWS: std::sync::OnceLock<[Feature; 1]> = std::sync::OnceLock::new();
        static VCHW: std::sync::OnceLock<[Feature; 1]> = std::sync::OnceLock::new();
        if !self.trim_adjacent {
            return Some(&[]);
        }
        let horizontal = !self.vertical_writing.unwrap_or(shaping_vertical);
        Some(if horizontal {
            CHWS.get_or_init(|| [global(*b"chws", 1)]).as_slice()
        } else {
            VCHW.get_or_init(|| [global(*b"vchw", 1)]).as_slice()
        })
    }

    /// 生成 `ShapeRange` 实际传给 HarfBuzz 的前段：alternates、大小写叠加、FromFontDescription。
    /// 返回值第二项表示是否允许 HanKerning（Blink：已有非零的互斥字宽特性时不再追加 halt）。
    pub(crate) fn features(
        &self,
        font: &LoadedFont,
        caps: Caps,
        letter_spacing: f64,
        shaping_vertical: bool,
    ) -> (Vec<Feature>, bool) {
        let horizontal = !self.vertical_writing.unwrap_or(shaping_vertical);
        let values = self
            .values
            .filter(|map| !map.is_empty())
            .and_then(|map| map.get(&crate::fonts::source_family_key(&font.family)));
        let mut out = self.variant.alternates.resolve(values);
        let skip = out.len();
        out.extend(caps_overlay(caps));
        let kerning = match crate::glyph_metrics::backend() {
            crate::glyph_metrics::GlyphMetricsBackend::Exact => KerningSource::Run {
                font,
                vertical: shaping_vertical,
            },
            _ => KerningSource::WritingMode,
        };
        out.extend(self.variant.run_features(
            letter_spacing,
            horizontal,
            self.trim_adjacent,
            kerning,
        ));
        let han_allowed = !out[skip..]
            .iter()
            .any(|f| f.value != 0 && is_han_exclusive(f.tag));
        (out, han_allowed)
    }
}

/// Blink `CapsFeatureSettingsScopedOverlay`：逐个前插，所以 `c2sc` 位于 `smcp` 之前。
pub(crate) fn caps_overlay(caps: Caps) -> Vec<Feature> {
    match caps {
        Caps::Normal => Vec::new(),
        Caps::SmallCaps => vec![global(*b"smcp", 1)],
        Caps::AllSmallCaps => vec![global(*b"c2sc", 1), global(*b"smcp", 1)],
        Caps::PetiteCaps => vec![global(*b"pcap", 1)],
        Caps::AllPetiteCaps => vec![global(*b"c2pc", 1), global(*b"pcap", 1)],
        Caps::Unicase => vec![global(*b"unic", 1)],
        Caps::TitlingCaps => vec![global(*b"titl", 1)],
    }
}

/// Blink `HanKerning` 的互斥特性：这些字宽特性开启时不再计算标点挤压。
pub(crate) fn is_han_exclusive(tag: Tag) -> bool {
    [
        b"halt", b"hwid", b"palt", b"pwid", b"qwid", b"twid", b"valt", b"vhal", b"vpal",
    ]
    .iter()
    .any(|t| tag == Tag::from_bytes(t))
}

fn global(tag: [u8; 4], value: u32) -> Feature {
    Feature::new(Tag::from_bytes(&tag), value, ..)
}

const MAX_NUMBERED_TAG: u32 = 99;

/// Blink `NumberedTag`：超出 99 时保留未编号的基础标签。
fn numbered_tag(mut base: [u8; 4], number: u32) -> [u8; 4] {
    if number <= MAX_NUMBERED_TAG {
        base[2] = b'0' + (number / 10) as u8;
        base[3] = b'0' + (number % 10) as u8;
    }
    base
}

/// `hb_tag_from_string`：取前 4 个字节，不足用空格补齐；空串为 `None`。
fn hb_tag_from_string(s: &str) -> Option<[u8; 4]> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut tag = [b' '; 4];
    for (slot, &b) in tag.iter_mut().zip(bytes) {
        *slot = b;
    }
    Some(tag)
}

// ---------------------------------------------------------------------------
// @font-feature-values
// ---------------------------------------------------------------------------

/// 单个字族的 `@font-feature-values` 命名值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureValues {
    pub stylistic: BTreeMap<String, Vec<u32>>,
    pub styleset: BTreeMap<String, Vec<u32>>,
    pub character_variant: BTreeMap<String, Vec<u32>>,
    pub swash: BTreeMap<String, Vec<u32>>,
    pub ornaments: BTreeMap<String, Vec<u32>>,
    pub annotation: BTreeMap<String, Vec<u32>>,
}

/// 小写字族名 → 命名值。
pub type FeatureValuesMap = BTreeMap<String, FeatureValues>;

/// 解析 `@font-feature-values <family-name>#{ ... }` 并合并进 `map`。
/// 同名值后出现者覆盖先出现者；值数量不符合各块要求的条目整条忽略。
pub(crate) fn parse_feature_values_rule(prelude: &str, body: &str, map: &mut FeatureValuesMap) {
    let families: Vec<String> = split_commas(prelude)
        .into_iter()
        .map(crate::fonts::normalize_family)
        .filter(|f| !f.is_empty())
        .collect();
    if families.is_empty() {
        return;
    }
    let mut parsed = FeatureValues::default();
    let mut rest = body;
    while let Some(at) = rest.find('@') {
        let after = &rest[at + 1..];
        let Some(open) = after.find('{') else { break };
        let name = after[..open].trim().to_ascii_lowercase();
        let Some(close) = after[open + 1..].find('}') else {
            break;
        };
        let block = &after[open + 1..open + 1 + close];
        rest = &after[open + 1 + close + 1..];
        let (target, min, max) = match name.as_str() {
            "stylistic" => (&mut parsed.stylistic, 1, 1),
            "styleset" => (&mut parsed.styleset, 1, usize::MAX),
            "character-variant" => (&mut parsed.character_variant, 1, 2),
            "swash" => (&mut parsed.swash, 1, 1),
            "ornaments" => (&mut parsed.ornaments, 1, 1),
            "annotation" => (&mut parsed.annotation, 1, 1),
            _ => continue,
        };
        for decl in block.split(';') {
            let Some((key, value)) = decl.split_once(':') else {
                continue;
            };
            let key = key.trim();
            if !is_ident(key) {
                continue;
            }
            let numbers: Option<Vec<u32>> = value
                .split_ascii_whitespace()
                .map(|n| n.parse::<u32>().ok())
                .collect();
            let Some(numbers) = numbers else { continue };
            // 规范对 styleset 的值不设上限，但单个值超过 99 时在解析期作废。
            if numbers.len() < min || numbers.len() > max {
                continue;
            }
            if name == "character-variant" && numbers[0] > MAX_NUMBERED_TAG {
                continue;
            }
            target.insert(key.to_owned(), numbers);
        }
    }
    for family in families {
        let entry = map.entry(family).or_default();
        for (dst, src) in [
            (&mut entry.stylistic, &parsed.stylistic),
            (&mut entry.styleset, &parsed.styleset),
            (&mut entry.character_variant, &parsed.character_variant),
            (&mut entry.swash, &parsed.swash),
            (&mut entry.ornaments, &parsed.ornaments),
            (&mut entry.annotation, &parsed.annotation),
        ] {
            dst.extend(src.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
}

// ---------------------------------------------------------------------------
// 小型大写：OpenTypeCapsSupport / SmallCapsIterator
// ---------------------------------------------------------------------------

/// Blink `SmallCapsIterator::SmallCapsBehavior`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaseRun {
    SameCase,
    UppercaseNeeded,
}

/// Blink `CaseMapIntend`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaseMapIntend {
    Keep,
    Upper,
    Lower,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontSupport {
    Full,
    Fallback,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapsSynthesis {
    None,
    LowerToSmallCaps,
    UpperToSmallCaps,
    BothToSmallCaps,
}

/// Blink `OpenTypeCapsSupport`：字体对请求的大小写变体的支持程度与合成策略。
#[derive(Debug, Clone, Copy)]
pub(crate) struct CapsSupport {
    requested: Caps,
    synthesis_allowed: bool,
    support: FontSupport,
    synthesis: CapsSynthesis,
}

impl CapsSupport {
    pub(crate) fn new(
        font: &LoadedFont,
        requested: Caps,
        synthesis_allowed: bool,
        script: Script,
    ) -> Self {
        let mut out = Self {
            requested,
            synthesis_allowed,
            support: FontSupport::Full,
            synthesis: CapsSynthesis::None,
        };
        if requested == Caps::Normal {
            return out;
        }
        let face = ttf_parser::Face::parse(&font.data, font.face_index).ok();
        let has = |tag: &[u8; 4]| {
            face.as_ref()
                .is_some_and(|f| supports_gsub_feature(f, script, Tag::from_bytes(tag)))
        };
        match requested {
            Caps::SmallCaps => {
                if !has(b"smcp") {
                    out.support = FontSupport::None;
                    out.synthesis = CapsSynthesis::LowerToSmallCaps;
                }
            }
            Caps::AllSmallCaps => {
                if !(has(b"smcp") && has(b"c2sc")) {
                    out.support = FontSupport::None;
                    out.synthesis = CapsSynthesis::BothToSmallCaps;
                }
            }
            Caps::PetiteCaps => {
                if !has(b"pcap") {
                    if has(b"smcp") {
                        out.support = FontSupport::Fallback;
                    } else {
                        out.support = FontSupport::None;
                        out.synthesis = CapsSynthesis::LowerToSmallCaps;
                    }
                }
            }
            Caps::AllPetiteCaps => {
                if !(has(b"pcap") && has(b"c2pc")) {
                    if has(b"smcp") && has(b"c2sc") {
                        out.support = FontSupport::Fallback;
                    } else {
                        out.support = FontSupport::None;
                        out.synthesis = CapsSynthesis::BothToSmallCaps;
                    }
                }
            }
            Caps::Unicase => {
                if !has(b"unic") {
                    out.synthesis = CapsSynthesis::UpperToSmallCaps;
                    out.support = if has(b"smcp") {
                        FontSupport::Fallback
                    } else {
                        FontSupport::None
                    };
                }
            }
            Caps::TitlingCaps => {
                if !has(b"titl") {
                    out.support = FontSupport::None;
                }
            }
            Caps::Normal => {}
        }
        out
    }

    /// Blink `FontFeatureToUse`。
    pub(crate) fn feature_to_use(&self, run: CaseRun) -> Caps {
        match self.support {
            FontSupport::Full => self.requested,
            FontSupport::Fallback => match self.requested {
                Caps::AllPetiteCaps => Caps::AllSmallCaps,
                Caps::PetiteCaps => Caps::SmallCaps,
                Caps::Unicase if run == CaseRun::SameCase => Caps::SmallCaps,
                _ => Caps::Normal,
            },
            FontSupport::None => Caps::Normal,
        }
    }

    /// Blink `NeedsRunCaseSplitting`：标题大写不合成。
    pub(crate) fn needs_run_case_splitting(&self) -> bool {
        self.support != FontSupport::Full
            && self.requested != Caps::TitlingCaps
            && self.synthesis_allowed
    }

    /// Blink `NeedsSyntheticFont`。
    pub(crate) fn needs_synthetic_font(&self, run: CaseRun) -> bool {
        if self.support != FontSupport::None
            || self.requested == Caps::TitlingCaps
            || !self.synthesis_allowed
        {
            return false;
        }
        match run {
            CaseRun::UppercaseNeeded => matches!(
                self.synthesis,
                CapsSynthesis::LowerToSmallCaps | CapsSynthesis::BothToSmallCaps
            ),
            CaseRun::SameCase => matches!(
                self.synthesis,
                CapsSynthesis::UpperToSmallCaps | CapsSynthesis::BothToSmallCaps
            ),
        }
    }

    /// Blink `NeedsCaseChange`。
    pub(crate) fn case_change(&self, run: CaseRun) -> CaseMapIntend {
        if self.support == FontSupport::Full || !self.synthesis_allowed {
            return CaseMapIntend::Keep;
        }
        match run {
            CaseRun::SameCase => {
                if self.support == FontSupport::Fallback
                    && matches!(
                        self.synthesis,
                        CapsSynthesis::BothToSmallCaps | CapsSynthesis::UpperToSmallCaps
                    )
                {
                    CaseMapIntend::Lower
                } else {
                    CaseMapIntend::Keep
                }
            }
            CaseRun::UppercaseNeeded => {
                if self.support != FontSupport::Fallback
                    && matches!(
                        self.synthesis,
                        CapsSynthesis::LowerToSmallCaps | CapsSynthesis::BothToSmallCaps
                    )
                {
                    CaseMapIntend::Upper
                } else {
                    CaseMapIntend::Keep
                }
            }
        }
    }
}

/// Blink `kSmallCapsFontSizeMultiplier` 与 `CreateScaledFontData`：`lroundf(size × 0.7)`。
pub(crate) fn synthetic_small_caps_size(computed: f64) -> f64 {
    let scaled = computed as f32 * 0.7_f32;
    f64::from(scaled.round())
}

/// Blink `SmallCapsIterator::Consume` 的逐段结果：按 `Changes_When_Uppercased` 切分，
/// 组合附标（ccc ≠ 0）沿用前一字符的类别。返回 UTF-8 字节范围。
pub(crate) fn small_caps_runs(text: &str) -> Vec<(Range<usize>, CaseRun)> {
    let upper = icu_properties::sets::changes_when_uppercased();
    let mut out = Vec::new();
    let mut start = 0;
    let mut current: Option<CaseRun> = None;
    for (index, ch) in text.char_indices() {
        let previous = current;
        if get_canonical_combining_class(ch) == CanonicalCombiningClass::NotReordered {
            current = Some(if upper.contains(ch) {
                CaseRun::UppercaseNeeded
            } else {
                CaseRun::SameCase
            });
        }
        if let (Some(prev), Some(cur)) = (previous, current) {
            if prev != cur {
                out.push((start..index, prev));
                start = index;
            }
        }
    }
    if start < text.len() || out.is_empty() {
        out.push((start..text.len(), current.unwrap_or(CaseRun::SameCase)));
    }
    out
}

/// 按大小写意图映射文本，并给出「映射后字节偏移 → 原文字节偏移」的对照表。
///
/// 对齐 Blink `CaseMappingHarfBuzzBufferFiller`：整段映射后 UTF-16 长度不变时逐单元对齐；
/// 否则逐字符映射，结果的全部字符都记在原字符的簇上。
pub(crate) fn case_map_with_clusters(
    text: &str,
    intend: CaseMapIntend,
    lang: Option<&str>,
) -> (String, Vec<(usize, usize)>) {
    use crate::style::TextTransform;
    let transform = match intend {
        CaseMapIntend::Keep => {
            let table = text.char_indices().map(|(i, _)| (i, i)).collect();
            return (text.to_owned(), table);
        }
        CaseMapIntend::Upper => TextTransform::Uppercase,
        CaseMapIntend::Lower => TextTransform::Lowercase,
    };
    let whole = crate::text::apply_text_transform(text, transform, lang);
    if whole.encode_utf16().count() == text.encode_utf16().count() {
        // 原文 UTF-16 下标 → 字节偏移。
        let mut orig_units: Vec<usize> = Vec::new();
        for (i, ch) in text.char_indices() {
            for _ in 0..ch.len_utf16() {
                orig_units.push(i);
            }
        }
        let mut table = Vec::new();
        let mut unit = 0;
        for (i, ch) in whole.char_indices() {
            table.push((i, orig_units.get(unit).copied().unwrap_or(text.len())));
            unit += ch.len_utf16();
        }
        return (whole, table);
    }
    let mut mapped = String::with_capacity(text.len());
    let mut table = Vec::new();
    let mut buf = [0u8; 4];
    for (i, ch) in text.char_indices() {
        let piece = crate::text::apply_text_transform(ch.encode_utf8(&mut buf), transform, lang);
        for c in piece.chars() {
            table.push((mapped.len(), i));
            mapped.push(c);
        }
    }
    (mapped, table)
}

/// 映射后字节偏移 → 原文字节偏移。
pub(crate) fn to_original(table: &[(usize, usize)], mapped: usize) -> usize {
    let idx = table.partition_point(|&(m, _)| m <= mapped);
    table.get(idx.wrapping_sub(1)).map_or(0, |&(_, o)| o)
}

/// 原文字节偏移 → 映射后字节偏移（取第一个原文偏移不小于 `orig` 的映射位置）。
pub(crate) fn to_mapped(table: &[(usize, usize)], orig: usize, mapped_len: usize) -> usize {
    table
        .iter()
        .find(|&&(_, o)| o >= orig)
        .map_or(mapped_len, |&(m, _)| m)
}

/// Blink `OpenTypeCapsSupport::SupportsOpenTypeFeature`：在为该文字选中的 GSUB 脚本的
/// 默认语言系统里查找特性。脚本按 HarfBuzz 的标签候选、`DFLT`、`dflt`、`latn` 依次选择。
fn supports_gsub_feature(face: &ttf_parser::Face<'_>, script: Script, tag: Tag) -> bool {
    let Some(gsub) = face.tables().gsub else {
        return false;
    };
    let mut candidates = ot_script_tags(script);
    candidates.extend([
        Tag::from_bytes(b"DFLT"),
        Tag::from_bytes(b"dflt"),
        Tag::from_bytes(b"latn"),
    ]);
    let Some(selected) = candidates.iter().find_map(|t| gsub.scripts.find(*t)) else {
        return false;
    };
    let Some(lang) = selected.default_language else {
        return false;
    };
    lang.feature_indices
        .into_iter()
        .filter_map(|i| gsub.features.get(i))
        .any(|f| f.tag == tag)
}

/// `hb_ot_tags_from_script_and_language` 的文字部分：先新式印度系标签，再旧式标签。
fn ot_script_tags(script: Script) -> Vec<Tag> {
    let iso = script.tag().to_bytes();
    let new_style: Option<&[u8; 4]> = match &iso {
        b"Beng" => Some(b"bng2"),
        b"Deva" => Some(b"dev2"),
        b"Gujr" => Some(b"gjr2"),
        b"Guru" => Some(b"gur2"),
        b"Knda" => Some(b"knd2"),
        b"Mlym" => Some(b"mlm2"),
        b"Orya" => Some(b"ory2"),
        b"Taml" => Some(b"tml2"),
        b"Telu" => Some(b"tel2"),
        b"Mymr" => Some(b"mym2"),
        _ => None,
    };
    let old = match &iso {
        b"Hira" | b"Kana" => Tag::from_bytes(b"kana"),
        b"Zyyy" | b"Zinh" | b"Zzzz" => return Vec::new(),
        _ => Tag::from_bytes(&iso.map(|b| b.to_ascii_lowercase())),
    };
    new_style
        .map(Tag::from_bytes)
        .into_iter()
        .chain([old])
        .collect()
}

/// 按字号把字形序列切成相邻的段；`sizes[i]` 为 `None` 时用 `base`。空输入返回空列表。
pub(crate) fn group_by_size<T>(
    glyphs: Vec<T>,
    sizes: &[Option<f64>],
    base: f64,
) -> Vec<(f64, Vec<T>)> {
    let mut out: Vec<(f64, Vec<T>)> = Vec::new();
    for (i, g) in glyphs.into_iter().enumerate() {
        let size = sizes.get(i).copied().flatten().unwrap_or(base);
        match out.last_mut() {
            Some((s, run)) if *s == size => run.push(g),
            _ => out.push((size, vec![g])),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 属性解析
// ---------------------------------------------------------------------------

/// 应用一条声明；返回 `key` 是否属于本模块。非法值整条忽略（仍返回 `true`）。
pub(crate) fn apply(
    style: &mut FontVariantStyle,
    parent: &FontVariantStyle,
    key: &str,
    val: &str,
) -> bool {
    if !matches!(
        key,
        "font-kerning"
            | "font-variant-ligatures"
            | "font-variant-caps"
            | "font-variant-numeric"
            | "font-variant-east-asian"
            | "font-variant-position"
            | "font-variant-alternates"
            | "font-variant-emoji"
            | "font-variant"
            | "font-feature-settings"
            | "font-language-override"
            | "text-rendering"
            | "font-synthesis-small-caps"
    ) {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    let wide = match lower.as_str() {
        "inherit" | "unset" | "revert" | "revert-layer" => Some(true),
        "initial" => Some(false),
        _ => None,
    };
    let init = &FontVariantStyle::NORMAL;
    let src = |inherit: bool| if inherit { parent } else { init };
    match key {
        "font-kerning" => match wide {
            Some(i) => style.kerning = src(i).kerning,
            None => {
                if let Some(v) = parse_kerning(&lower) {
                    style.kerning = v;
                }
            }
        },
        "font-variant-ligatures" => match wide {
            Some(i) => style.ligatures = src(i).ligatures,
            None => {
                if let Some(v) = parse_ligatures(&lower) {
                    style.ligatures = v;
                }
            }
        },
        "font-variant-caps" => match wide {
            Some(i) => style.caps = src(i).caps,
            None => {
                if let Some(v) = parse_caps(&lower) {
                    style.caps = v;
                }
            }
        },
        "font-variant-numeric" => match wide {
            Some(i) => style.numeric = src(i).numeric,
            None => {
                if let Some(v) = parse_numeric(&lower) {
                    style.numeric = v;
                }
            }
        },
        "font-variant-east-asian" => match wide {
            Some(i) => style.east_asian = src(i).east_asian,
            None => {
                if let Some(v) = parse_east_asian(&lower) {
                    style.east_asian = v;
                }
            }
        },
        "font-variant-position" => match wide {
            Some(i) => style.position = src(i).position,
            None => {
                if let Some(v) = parse_position(&lower) {
                    style.position = v;
                }
            }
        },
        "font-variant-alternates" => match wide {
            Some(i) => style.alternates = src(i).alternates.clone(),
            None => {
                if let Some(v) = parse_alternates(val.trim()) {
                    style.alternates = v;
                }
            }
        },
        // CSS Fonts 4 §6.11：`font-variant-emoji` 的关键字被接受（与 `font-variant` 简写一致），
        // 本引擎字形选择不区分此项。
        "font-variant-emoji" => {}
        "font-variant" => match wide {
            Some(i) => {
                let s = src(i);
                style.ligatures = s.ligatures;
                style.caps = s.caps;
                style.numeric = s.numeric;
                style.east_asian = s.east_asian;
                style.position = s.position;
                style.alternates = s.alternates.clone();
            }
            None => {
                if let Some(v) = parse_font_variant(val.trim()) {
                    style.ligatures = v.ligatures;
                    style.caps = v.caps;
                    style.numeric = v.numeric;
                    style.east_asian = v.east_asian;
                    style.position = v.position;
                    style.alternates = v.alternates;
                }
            }
        },
        "font-feature-settings" => match wide {
            Some(i) => style.feature_settings = src(i).feature_settings.clone(),
            None => {
                if let Some(v) = parse_feature_settings(val.trim()) {
                    style.feature_settings = v;
                }
            }
        },
        "font-language-override" => match wide {
            Some(i) => style.language_override = src(i).language_override.clone(),
            None => {
                if let Some(v) = parse_language_override(val.trim()) {
                    style.language_override = v;
                }
            }
        },
        "text-rendering" => match wide {
            Some(i) => style.text_rendering = src(i).text_rendering,
            None => {
                if let Some(v) = parse_text_rendering(&lower) {
                    style.text_rendering = v;
                }
            }
        },
        "font-synthesis-small-caps" => match wide {
            Some(i) => style.synthesis_small_caps = src(i).synthesis_small_caps,
            None => match lower.as_str() {
                "auto" => style.synthesis_small_caps = true,
                "none" => style.synthesis_small_caps = false,
                _ => {}
            },
        },
        _ => return false,
    }
    true
}

/// `@supports (prop: value)`：本模块的属性返回 `Some(是否合法)`，其他属性返回 `None`。
pub(crate) fn supports(key: &str, value: &str) -> Option<bool> {
    let lower = value.trim().to_ascii_lowercase();
    // 全局关键字只对本模块认领的属性成立；不认识的属性名交给调用方（返回 `None`）。
    let global = matches!(
        lower.as_str(),
        "inherit" | "unset" | "revert" | "revert-layer" | "initial"
    );
    let ok = match key {
        "font-kerning" => parse_kerning(&lower).is_some(),
        "font-variant-ligatures" => parse_ligatures(&lower).is_some(),
        "font-variant-caps" => parse_caps(&lower).is_some(),
        "font-variant-numeric" => parse_numeric(&lower).is_some(),
        "font-variant-east-asian" => parse_east_asian(&lower).is_some(),
        "font-variant-position" => parse_position(&lower).is_some(),
        "font-variant-alternates" => parse_alternates(value.trim()).is_some(),
        "font-variant-emoji" => matches!(lower.as_str(), "normal" | "text" | "emoji" | "unicode"),
        "font-variant" => parse_font_variant(value.trim()).is_some(),
        "font-feature-settings" => parse_feature_settings(value.trim()).is_some(),
        "font-language-override" => parse_language_override(value.trim()).is_some(),
        "text-rendering" => parse_text_rendering(&lower).is_some(),
        "font-synthesis-small-caps" => matches!(lower.as_str(), "auto" | "none"),
        _ => return None,
    };
    Some(global || ok)
}

fn parse_kerning(v: &str) -> Option<Kerning> {
    Some(match v {
        "auto" => Kerning::Auto,
        "normal" => Kerning::Normal,
        "none" => Kerning::None,
        _ => return None,
    })
}

fn parse_text_rendering(v: &str) -> Option<TextRendering> {
    Some(match v {
        "auto" => TextRendering::Auto,
        "optimizespeed" => TextRendering::OptimizeSpeed,
        "optimizelegibility" => TextRendering::OptimizeLegibility,
        "geometricprecision" => TextRendering::GeometricPrecision,
        _ => return None,
    })
}

fn parse_caps(v: &str) -> Option<Caps> {
    Some(match v {
        "normal" => Caps::Normal,
        "small-caps" => Caps::SmallCaps,
        "all-small-caps" => Caps::AllSmallCaps,
        "petite-caps" => Caps::PetiteCaps,
        "all-petite-caps" => Caps::AllPetiteCaps,
        "unicase" => Caps::Unicase,
        "titling-caps" => Caps::TitlingCaps,
        _ => return None,
    })
}

fn parse_position(v: &str) -> Option<VariantPosition> {
    Some(match v {
        "normal" => VariantPosition::Normal,
        "sub" => VariantPosition::Sub,
        "super" => VariantPosition::Super,
        _ => return None,
    })
}

fn ligature_keyword(t: &str) -> Option<(usize, LigState)> {
    Some(match t {
        "common-ligatures" => (0, LigState::Enabled),
        "no-common-ligatures" => (0, LigState::Disabled),
        "discretionary-ligatures" => (1, LigState::Enabled),
        "no-discretionary-ligatures" => (1, LigState::Disabled),
        "historical-ligatures" => (2, LigState::Enabled),
        "no-historical-ligatures" => (2, LigState::Disabled),
        "contextual" => (3, LigState::Enabled),
        "no-contextual" => (3, LigState::Disabled),
        _ => return None,
    })
}

fn parse_ligatures(v: &str) -> Option<Ligatures> {
    match v {
        "normal" => return Some(Ligatures::NORMAL),
        "none" => return Some(Ligatures::NONE),
        _ => {}
    }
    let mut out = Ligatures::NORMAL;
    let mut seen = [false; 4];
    let mut any = false;
    for t in v.split_ascii_whitespace() {
        let (slot, state) = ligature_keyword(t)?;
        if std::mem::replace(&mut seen[slot], true) {
            return None;
        }
        any = true;
        match slot {
            0 => out.common = state,
            1 => out.discretionary = state,
            2 => out.historical = state,
            _ => out.contextual = state,
        }
    }
    any.then_some(out)
}

fn numeric_keyword(t: &str, out: &mut Numeric, seen: &mut [bool; 5]) -> Option<()> {
    let slot = match t {
        "lining-nums" => {
            out.figure = NumericFigure::Lining;
            0
        }
        "oldstyle-nums" => {
            out.figure = NumericFigure::Oldstyle;
            0
        }
        "proportional-nums" => {
            out.spacing = NumericSpacing::Proportional;
            1
        }
        "tabular-nums" => {
            out.spacing = NumericSpacing::Tabular;
            1
        }
        "diagonal-fractions" => {
            out.fraction = NumericFraction::Diagonal;
            2
        }
        "stacked-fractions" => {
            out.fraction = NumericFraction::Stacked;
            2
        }
        "ordinal" => {
            out.ordinal = true;
            3
        }
        "slashed-zero" => {
            out.slashed_zero = true;
            4
        }
        _ => return None,
    };
    (!std::mem::replace(&mut seen[slot], true)).then_some(())
}

fn parse_numeric(v: &str) -> Option<Numeric> {
    if v == "normal" {
        return Some(Numeric::NORMAL);
    }
    let mut out = Numeric::NORMAL;
    let mut seen = [false; 5];
    let mut any = false;
    for t in v.split_ascii_whitespace() {
        numeric_keyword(t, &mut out, &mut seen)?;
        any = true;
    }
    any.then_some(out)
}

fn east_asian_keyword(t: &str, out: &mut EastAsian, seen: &mut [bool; 3]) -> Option<()> {
    let slot = match t {
        "jis78" | "jis83" | "jis90" | "jis04" | "simplified" | "traditional" => {
            out.form = match t {
                "jis78" => EastAsianForm::Jis78,
                "jis83" => EastAsianForm::Jis83,
                "jis90" => EastAsianForm::Jis90,
                "jis04" => EastAsianForm::Jis04,
                "simplified" => EastAsianForm::Simplified,
                _ => EastAsianForm::Traditional,
            };
            0
        }
        "full-width" => {
            out.width = EastAsianWidth::Full;
            1
        }
        "proportional-width" => {
            out.width = EastAsianWidth::Proportional;
            1
        }
        "ruby" => {
            out.ruby = true;
            2
        }
        _ => return None,
    };
    (!std::mem::replace(&mut seen[slot], true)).then_some(())
}

fn parse_east_asian(v: &str) -> Option<EastAsian> {
    if v == "normal" {
        return Some(EastAsian::NORMAL);
    }
    let mut out = EastAsian::NORMAL;
    let mut seen = [false; 3];
    let mut any = false;
    for t in v.split_ascii_whitespace() {
        east_asian_keyword(t, &mut out, &mut seen)?;
        any = true;
    }
    any.then_some(out)
}

/// 解析一个 alternates 组成部分；`seen` 记录各项是否已出现。
fn alternates_component(t: &str, out: &mut Alternates, seen: &mut [bool; 7]) -> Option<()> {
    if t.eq_ignore_ascii_case("historical-forms") {
        out.historical_forms = true;
        return (!std::mem::replace(&mut seen[0], true)).then_some(());
    }
    let open = t.find('(')?;
    let inner = t[open + 1..].strip_suffix(')')?;
    let name = t[..open].to_ascii_lowercase();
    let args: Vec<String> = inner.split(',').map(|a| a.trim().to_owned()).collect();
    if args.iter().any(|a| !is_ident(a)) {
        return None;
    }
    let one = || (args.len() == 1).then(|| args[0].clone());
    let slot = match name.as_str() {
        "stylistic" => {
            out.stylistic = Some(one()?);
            1
        }
        "swash" => {
            out.swash = Some(one()?);
            2
        }
        "ornaments" => {
            out.ornaments = Some(one()?);
            3
        }
        "annotation" => {
            out.annotation = Some(one()?);
            4
        }
        "styleset" => {
            out.styleset = args;
            5
        }
        "character-variant" => {
            out.character_variant = args;
            6
        }
        _ => return None,
    };
    (!std::mem::replace(&mut seen[slot], true)).then_some(())
}

fn parse_alternates(v: &str) -> Option<Alternates> {
    if v.eq_ignore_ascii_case("normal") {
        return Some(Alternates::NORMAL);
    }
    let mut out = Alternates::NORMAL;
    let mut seen = [false; 7];
    let tokens = split_ws_top_level(v)?;
    if tokens.is_empty() {
        return None;
    }
    for t in tokens {
        alternates_component(t, &mut out, &mut seen)?;
    }
    Some(out)
}

/// `font-variant` 简写（CSS Fonts 4 §6.11）：各分量关键字可任意顺序组合。
/// `font-variant-emoji` 的关键字被接受但本引擎不区分。
fn parse_font_variant(v: &str) -> Option<FontVariantStyle> {
    let mut out = FontVariantStyle::NORMAL;
    let lower = v.to_ascii_lowercase();
    match lower.as_str() {
        "normal" => return Some(out),
        "none" => {
            out.ligatures = Ligatures::NONE;
            return Some(out);
        }
        _ => {}
    }
    let tokens = split_ws_top_level(v)?;
    if tokens.is_empty() {
        return None;
    }
    let mut lig_seen = [false; 4];
    let mut num_seen = [false; 5];
    let mut ea_seen = [false; 3];
    let mut alt_seen = [false; 7];
    let mut caps_seen = false;
    let mut pos_seen = false;
    let mut emoji_seen = false;
    for t in tokens {
        let tl = t.to_ascii_lowercase();
        if let Some((slot, state)) = ligature_keyword(&tl) {
            if std::mem::replace(&mut lig_seen[slot], true) {
                return None;
            }
            match slot {
                0 => out.ligatures.common = state,
                1 => out.ligatures.discretionary = state,
                2 => out.ligatures.historical = state,
                _ => out.ligatures.contextual = state,
            }
        } else if let Some(caps) = parse_caps(&tl).filter(|c| *c != Caps::Normal) {
            if std::mem::replace(&mut caps_seen, true) {
                return None;
            }
            out.caps = caps;
        } else if let Some(pos) = parse_position(&tl).filter(|p| *p != VariantPosition::Normal) {
            if std::mem::replace(&mut pos_seen, true) {
                return None;
            }
            out.position = pos;
        } else if matches!(tl.as_str(), "text" | "emoji" | "unicode") {
            if std::mem::replace(&mut emoji_seen, true) {
                return None;
            }
        } else if numeric_keyword(&tl, &mut out.numeric, &mut num_seen).is_none()
            && east_asian_keyword(&tl, &mut out.east_asian, &mut ea_seen).is_none()
        {
            alternates_component(t, &mut out.alternates, &mut alt_seen)?;
        }
    }
    Some(out)
}

/// `font-feature-settings: normal | [<string> [<integer [0,∞]> | on | off]?]#`。
/// 标签须恰为 4 个 U+0020–U+007E 字符；按声明顺序保留，后出现者在 HarfBuzz 里覆盖前者。
fn parse_feature_settings(v: &str) -> Option<Vec<([u8; 4], u32)>> {
    if v.eq_ignore_ascii_case("normal") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for item in split_commas(v) {
        let item = item.trim();
        let (tag, rest) = take_string(item)?;
        let bytes = tag.as_bytes();
        if bytes.len() != 4 || !bytes.iter().all(|b| (0x20..=0x7e).contains(b)) {
            return None;
        }
        let rest = rest.trim();
        let value = match rest.to_ascii_lowercase().as_str() {
            "" | "on" => 1,
            "off" => 0,
            n => {
                let parsed = n.parse::<i64>().ok()?;
                if parsed < 0 {
                    return None;
                }
                parsed.min(i64::from(i32::MAX)) as u32
            }
        };
        out.push(([bytes[0], bytes[1], bytes[2], bytes[3]], value));
    }
    (!out.is_empty()).then_some(out)
}

/// `font-language-override: normal | <string>`；外层 `None` 表示非法。
fn parse_language_override(v: &str) -> Option<Option<String>> {
    if v.eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    let (s, rest) = take_string(v)?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(Some(s.to_owned()))
}

/// 读取开头的 CSS 字符串（单 / 双引号，不处理转义），返回内容与剩余部分。
fn take_string(s: &str) -> Option<(&str, &str)> {
    let quote = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &s[1..];
    let end = body.find(quote)?;
    Some((&body[..end], &body[end + 1..]))
}

/// 粗略的 CSS 标识符校验：非空，不以数字开头，只含字母数字、`-`、`_` 与非 ASCII。
fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii_digit() {
        return false;
    }
    if first == '-' && s[1..].starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
}

/// 顶层逗号切分（忽略括号与引号内的逗号）。
fn split_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 顶层空白切分；括号不配对时返回 `None`。
fn split_ws_top_level(s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                depth += 1;
                if start.is_none() {
                    start = Some(i);
                }
            }
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(features: &[Feature]) -> Vec<String> {
        features
            .iter()
            .map(|f| format!("{}={}", String::from_utf8_lossy(&f.tag.to_bytes()), f.value))
            .collect()
    }

    fn style(decls: &[(&str, &str)]) -> FontVariantStyle {
        let mut s = FontVariantStyle::NORMAL;
        let parent = FontVariantStyle::NORMAL;
        for (k, v) in decls {
            assert!(apply(&mut s, &parent, k, v), "{k} 应由本模块处理");
        }
        s
    }

    #[test]
    fn default_list_only_enables_chws() {
        let s = FontVariantStyle::NORMAL;
        assert_eq!(
            tags(&s.run_features(0., true, true, KerningSource::WritingMode)),
            ["chws=1"]
        );
        assert_eq!(
            tags(&s.run_features(0., false, true, KerningSource::WritingMode)),
            ["vchw=1"]
        );
        assert!(s
            .run_features(0., true, false, KerningSource::WritingMode)
            .is_empty());
    }

    #[test]
    fn letter_spacing_disables_optional_ligatures_like_blink() {
        let s = style(&[(
            "font-variant-ligatures",
            "discretionary-ligatures contextual",
        )]);
        assert_eq!(
            tags(&s.run_features(1., true, false, KerningSource::WritingMode)),
            ["liga=0", "clig=0", "calt=0"]
        );
        assert_eq!(
            tags(&s.run_features(0., true, false, KerningSource::WritingMode)),
            ["dlig=1"]
        );
    }

    #[test]
    fn feature_order_matches_from_font_description() {
        let s = style(&[
            ("font-kerning", "none"),
            ("text-rendering", "optimizeSpeed"),
            ("font-variant-east-asian", "jis83 full-width ruby"),
            (
                "font-variant-numeric",
                "oldstyle-nums tabular-nums diagonal-fractions ordinal slashed-zero",
            ),
            ("font-feature-settings", "\"palt\" 1, 'ss02' off"),
            ("font-variant-position", "super"),
        ]);
        assert_eq!(
            tags(&s.run_features(0., false, true, KerningSource::WritingMode)),
            [
                "vkrn=0", "liga=0", "clig=0", "calt=0", "jp83=1", "fwid=1", "ruby=1", "onum=1",
                "tnum=1", "frac=1", "ordn=1", "zero=1", "palt=1", "ss02=0", "vchw=1", "sups=1",
            ]
        );
    }

    #[test]
    fn vertical_palt_still_enables_vchw() {
        // 竖排时只看 vhal / vpal；横排标签 palt 不抑制 vchw。
        let s = style(&[("font-feature-settings", "\"palt\"")]);
        assert_eq!(
            tags(&s.run_features(0., false, true, KerningSource::WritingMode)),
            ["palt=1", "vchw=1"]
        );
    }

    #[test]
    fn font_variant_shorthand_resets_and_parses() {
        let s = style(&[
            ("font-variant-numeric", "lining-nums"),
            (
                "font-variant",
                "small-caps no-common-ligatures historical-forms sub",
            ),
        ]);
        assert_eq!(s.caps, Caps::SmallCaps);
        assert_eq!(s.ligatures.common, LigState::Disabled);
        assert_eq!(s.numeric, Numeric::NORMAL);
        assert!(s.alternates.historical_forms);
        assert_eq!(s.position, VariantPosition::Sub);
        let none = style(&[("font-variant", "none")]);
        assert_eq!(none.ligatures, Ligatures::NONE);
        // 重复分量使整条声明无效。
        let bad = style(&[("font-variant", "small-caps all-small-caps")]);
        assert_eq!(bad.caps, Caps::Normal);
    }

    #[test]
    fn only_final_values_can_suppress_punctuation_spacing() {
        let declared = [(*b"palt", 1), (*b"kern", 0), (*b"palt", 0), (*b"kern", 1)];
        assert_eq!(
            &*effective_settings(&declared),
            &[(*b"palt", 0), (*b"kern", 1)]
        );
    }

    #[test]
    fn feature_settings_validation() {
        assert_eq!(
            parse_feature_settings("\"liga\" 0, \"smcp\"")
                .unwrap()
                .len(),
            2
        );
        assert!(parse_feature_settings("\"lig\"").is_none());
        assert!(parse_feature_settings("\"liga\" -1").is_none());
        assert!(parse_feature_settings("liga").is_none());
    }

    #[test]
    fn alternates_resolve_with_feature_values() {
        let mut map = FeatureValuesMap::new();
        parse_feature_values_rule(
            "Fl Test, \"Other\"",
            "@styleset { fancy: 3 5; } @swash { flourish: 2; } @character-variant { alpha: 4 2; }",
            &mut map,
        );
        let s = style(&[(
            "font-variant-alternates",
            "styleset(fancy) swash(flourish) character-variant(alpha) historical-forms",
        )]);
        let values = map.get("fl test");
        assert_eq!(
            tags(&s.alternates.resolve(values)),
            ["swsh=2", "cswh=2", "ss03=1", "ss05=1", "cv04=2", "hist=1",]
        );
        assert_eq!(tags(&s.alternates.resolve(None)), ["hist=1"]);
    }

    #[test]
    fn small_caps_runs_follow_changes_when_uppercased() {
        let runs = small_caps_runs("Ab\u{301}c DE");
        let kinds: Vec<_> = runs.iter().map(|(r, k)| (r.clone(), *k)).collect();
        assert_eq!(
            kinds,
            [
                (0..1, CaseRun::SameCase),
                (1..5, CaseRun::UppercaseNeeded),
                (5..8, CaseRun::SameCase),
            ]
        );
    }

    #[test]
    fn synthetic_size_rounds_like_lroundf() {
        assert_eq!(synthetic_small_caps_size(20.), 14.);
        assert_eq!(synthetic_small_caps_size(16.), 11.);
        assert_eq!(synthetic_small_caps_size(15.), 11.);
    }

    #[test]
    fn case_map_keeps_original_clusters() {
        let (mapped, table) = case_map_with_clusters("aßb", CaseMapIntend::Upper, None);
        assert_eq!(mapped, "ASSB");
        assert_eq!(to_original(&table, 0), 0);
        assert_eq!(to_original(&table, 1), 1);
        assert_eq!(to_original(&table, 2), 1);
        assert_eq!(to_original(&table, 3), 3);
    }

    #[test]
    fn language_override_uses_private_hbot_tag() {
        let s = style(&[("font-language-override", "\"TRK\"")]);
        assert_eq!(
            s.override_language().map(|l| l.as_str().to_owned()),
            Some("x-hbottrk".to_owned())
        );
        let d = style(&[("font-language-override", "\"dflt\"")]);
        assert!(d.override_language().is_none());
    }
}
