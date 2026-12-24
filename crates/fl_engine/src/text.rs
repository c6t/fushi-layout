//! 文本切分（ICU4X）、双向重排（UAX #9）与 HarfBuzz 系整形（`rustybuzz`）。
//!
//! 严格对齐 `docs/architecture.md` 要求：
//! - 扩展字素簇切分使用 ICU4X `GraphemeClusterSegmenter`（UAX #29，根区域设置，与参考端 `'und'` 一致），
//!   并按 Unicode 17.0 的 GB9c 补齐连写（见 `grapheme` 模块）；
//! - 断行使用 ICU4X `LineSegmenter::new_dictionary()`（UAX #14 + ICU 泰/老挝/高棉/缅甸词典数据）；
//! - 双向文本使用 `unicode-bidi`（UAX #9）；
//! - OpenType 整形使用 `rustybuzz`（纯 Rust HarfBuzz 实现）。

mod burmese;
pub(crate) mod cjk_spacing;
mod dictbe;
mod khmer;
mod lao;
mod line_start;
mod thai;
pub(crate) use line_start::joins_initial_hyphen;

use std::collections::BTreeSet;
use std::str::FromStr;

use crate::grapheme::grapheme_boundaries;
use icu_properties::{
    maps, sets, EastAsianWidth, GeneralCategory, IndicSyllabicCategory, LineBreak as UaxLb,
};
use icu_segmenter::{
    LineBreakOptions, LineBreakStrictness, LineBreakWordOption, LineSegmenter, WordSegmenter,
};
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{script, Direction as HbDirection, Feature, Language, Script, UnicodeBuffer};
use unicode_bidi::{BidiInfo, Level};
use unicode_ccc::{get_canonical_combining_class, CanonicalCombiningClass};

use crate::fonts::{
    EmojiPresentation, FontRegistry, HanKerningFontData, HanPunctClass, LoadedFont,
};
use crate::style::{Direction, LineBreak, TextTransform, WhiteSpace, WordBreak};
use crate::vertical_orientation::{vertical_orientation, VerticalOrientation};

/// 一个原始 DOM 文本节点切分出的单个扩展字素簇（对应 `fl_tree::Cluster`）。
#[derive(Debug, Clone)]
pub struct GraphemeSlice {
    /// UTF-16 起始偏移（与 DOM Range 一致）。
    pub utf16_offset: u32,
    /// UTF-8 起始字节偏移。
    pub byte_start: usize,
    /// 原始文本片段。
    pub text: String,
}

/// 按 UAX #29 将 DOM 文本节点切分为扩展字素簇并计算 UTF-16 偏移。
pub fn segment_graphemes(text: &str) -> Vec<GraphemeSlice> {
    let boundaries = grapheme_boundaries(text);
    let mut out: Vec<GraphemeSlice> = Vec::with_capacity(boundaries.len().saturating_sub(1));
    let mut utf16_offset: u32 = 0;

    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let slice = &text[start..end];
        out.push(GraphemeSlice {
            utf16_offset,
            byte_start: start,
            text: slice.to_owned(),
        });
        utf16_offset += slice.encode_utf16().count() as u32;
    }
    out
}

/// Unicode SpecialCasing 的 Before_Dot / After_I 共用同一个匹配点。
/// 从 I 向后找第一个组合类为 0 或 230 的字符，只有它是 U+0307 时才消去该点。
fn turkic_lowercase(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices();
    let mut dot = None;
    while let Some((i, ch)) = chars.next() {
        if dot == Some(i) {
            dot = None;
            continue;
        }
        match ch {
            'I' => {
                dot = chars
                    .clone()
                    .find(|&(_, c)| {
                        matches!(
                            get_canonical_combining_class(c),
                            CanonicalCombiningClass::NotReordered | CanonicalCombiningClass::Above
                        )
                    })
                    .and_then(|(pos, c)| (c == '\u{0307}').then_some(pos));
                out.push(if dot.is_some() { 'i' } else { 'ı' });
            }
            'İ' => out.push('i'),
            _ => out.extend(ch.to_lowercase()),
        }
    }
    out
}

/// 判断语言标签的主子标签是否匹配目标代码（大小写不敏感，兼容 `-` 与 `_`）。
fn primary_lang_is(lang: Option<&str>, target: &str) -> bool {
    lang.and_then(|tag| tag.split(['-', '_']).next())
        .is_some_and(|primary| primary.eq_ignore_ascii_case(target))
}

/// 判断是否为立陶宛语（`lang` 主子标签为 `lt`）。
fn is_lithuanian_lang(lang: Option<&str>) -> bool {
    primary_lang_is(lang, "lt")
}

/// 判断 `rest` 开头是否满足 Unicode `SpecialCasing.txt` 的 `More_Above` 上下文：
/// 跳过非 0 且非 230 组合类的附标后，首个组合类 0 / 230 的字符为 230（Above）。
fn has_more_above(rest: &str) -> bool {
    for ch in rest.chars() {
        match get_canonical_combining_class(ch) {
            CanonicalCombiningClass::Above => return true,
            CanonicalCombiningClass::NotReordered => return false,
            _ => continue,
        }
    }
    false
}

/// 立陶宛语（`lang="lt"`）小写映射（Unicode `SpecialCasing.txt`）：
/// 预组合 `Ì`/`Í`/`Ĩ` 及后跟上方附标（`More_Above`）的 `I`/`J`/`Į` 保留显式组合上点 `U+0307`。
fn lithuanian_lowercase(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, ch) in text.char_indices() {
        let rest = &text[i + ch.len_utf8()..];
        match ch {
            '\u{00CC}' => out.push_str("i\u{0307}\u{0300}"),
            '\u{00CD}' => out.push_str("i\u{0307}\u{0301}"),
            '\u{0128}' => out.push_str("i\u{0307}\u{0303}"),
            'I' if has_more_above(rest) => out.push_str("i\u{0307}"),
            'J' if has_more_above(rest) => out.push_str("j\u{0307}"),
            '\u{012E}' if has_more_above(rest) => out.push_str("\u{012F}\u{0307}"),
            _ => out.extend(ch.to_lowercase()),
        }
    }
    out
}

/// 立陶宛语（`lang="lt"`）大写映射（Unicode `SpecialCasing.txt`）：
/// `Soft_Dotted` 字母（`i`/`j`/`į` 等）后紧跟显式 `U+0307`（无间隔 0 / 230 组合类）时消去该上点。
fn lithuanian_uppercase(text: &str) -> String {
    let soft_dotted = sets::soft_dotted();
    let mut out = String::with_capacity(text.len());
    let mut after_soft_dotted = false;
    for ch in text.chars() {
        if ch == '\u{0307}' && after_soft_dotted {
            after_soft_dotted = false;
            continue;
        }
        out.extend(ch.to_uppercase());
        if soft_dotted.contains(ch) {
            after_soft_dotted = true;
        } else if matches!(
            get_canonical_combining_class(ch),
            CanonicalCombiningClass::NotReordered | CanonicalCombiningClass::Above
        ) {
            after_soft_dotted = false;
        }
    }
    out
}

/// 半角片假名与标点 `U+FF61..=U+FF9F` 对应的全角字符表（CSS Text 3 §2.1）。
const HALFWIDTH_KATAKANA_TO_FULLWIDTH: [char; 63] = [
    '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー',
    'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ',
    'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ',
    'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '\u{3099}',
    '\u{309A}',
];

/// CSS Text 3 §2.1.1 / UAX #44，按 (窄端起点、窄端终点、宽端起点)
/// 列举连续段。正逆变换使用同一张表，不作 NFKC 等其他兼容分解。
const WIDTH_RANGES: &[(char, char, char)] = &[
    (' ', ' ', '\u{3000}'),
    ('!', '~', '\u{FF01}'),
    ('¢', '£', '\u{FFE0}'),
    ('¬', '¬', '\u{FFE2}'),
    ('¯', '¯', '\u{FFE3}'),
    ('¦', '¦', '\u{FFE4}'),
    ('¥', '¥', '\u{FFE5}'),
    ('₩', '₩', '\u{FFE6}'),
    ('\u{2985}', '\u{2986}', '\u{FF5F}'),
    ('\u{FFA0}', '\u{FFA0}', '\u{3164}'),
    ('\u{FFA1}', '\u{FFBE}', '\u{3131}'),
    ('\u{FFC2}', '\u{FFC7}', '\u{314F}'),
    ('\u{FFCA}', '\u{FFCF}', '\u{3155}'),
    ('\u{FFD2}', '\u{FFD7}', '\u{315B}'),
    ('\u{FFDA}', '\u{FFDC}', '\u{3161}'),
    ('\u{FFE8}', '\u{FFE8}', '│'),
    ('\u{FFE9}', '\u{FFEC}', '←'),
    ('\u{FFED}', '\u{FFED}', '■'),
    ('\u{FFEE}', '\u{FFEE}', '○'),
];

fn to_full_width_char(ch: char) -> char {
    if ('\u{FF61}'..='\u{FF9F}').contains(&ch) {
        return HALFWIDTH_KATAKANA_TO_FULLWIDTH[(ch as usize) - 0xFF61];
    }
    for &(start, end, wide) in WIDTH_RANGES {
        if (start..=end).contains(&ch) {
            return char::from_u32(wide as u32 + (ch as u32 - start as u32)).unwrap_or(ch);
        }
    }
    ch
}

pub(crate) fn to_non_full_width_char(ch: char) -> char {
    if ch.is_ascii() {
        return ch;
    }
    for &(start, end, wide) in WIDTH_RANGES {
        let offset = (ch as u32).wrapping_sub(wide as u32);
        if offset <= end as u32 - start as u32 {
            return char::from_u32(start as u32 + offset).unwrap_or(ch);
        }
    }
    HALFWIDTH_KATAKANA_TO_FULLWIDTH
        .iter()
        .position(|&c| c == ch)
        .and_then(|i| char::from_u32(0xFF61 + i as u32))
        .unwrap_or(ch)
}

/// 片假名语音扩展 `U+31F0..=U+31FF` 对应的大字片假名表（CSS Text 3 §2.1）。
const SMALL_KATAKANA_EXT_TO_FULL: [char; 16] = [
    'ク', 'シ', 'ス', 'ト', 'ヌ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'ム', 'ラ', 'リ', 'ル', 'レ', 'ロ',
];

/// CSS Text 3 §2.1 `text-transform: full-size-kana` 小书写假名到大字假名的映射。
fn to_full_size_kana_char(ch: char) -> char {
    match ch {
        // 小书写平假名
        'ぁ' => 'あ',
        'ぃ' => 'い',
        'ぅ' => 'う',
        'ぇ' => 'え',
        'ぉ' => 'お',
        'っ' => 'つ',
        'ゃ' => 'や',
        'ゅ' => 'ゆ',
        'ょ' => 'よ',
        'ゎ' => 'わ',
        'ゕ' => 'か',
        'ゖ' => 'け',
        // 小书写片假名
        'ァ' => 'ア',
        'ィ' => 'イ',
        'ゥ' => 'ウ',
        'ェ' => 'エ',
        'ォ' => 'オ',
        'ッ' => 'ツ',
        'ャ' => 'ヤ',
        'ュ' => 'ユ',
        'ョ' => 'ヨ',
        'ヮ' => 'ワ',
        'ヵ' => 'カ',
        'ヶ' => 'ケ',
        // 片假名语音扩展 U+31F0..=U+31FF
        '\u{31F0}'..='\u{31FF}' => SMALL_KATAKANA_EXT_TO_FULL[(ch as usize) - 0x31F0],
        // 半角小片假名 U+FF67..=U+FF6F
        'ｧ' => 'ｱ',
        'ｨ' => 'ｲ',
        'ｩ' => 'ｳ',
        'ｪ' => 'ｴ',
        'ｫ' => 'ｵ',
        'ｬ' => 'ﾔ',
        'ｭ' => 'ﾕ',
        'ｮ' => 'ﾖ',
        'ｯ' => 'ﾂ',
        // Unicode 12.0 小假名扩展
        '\u{1B132}' => 'こ',
        '\u{1B150}' => 'ゐ',
        '\u{1B151}' => 'ゑ',
        '\u{1B152}' => 'を',
        '\u{1B155}' => 'コ',
        '\u{1B164}' => 'ヰ',
        '\u{1B165}' => 'ヱ',
        '\u{1B166}' => 'ヲ',
        '\u{1B167}' => 'ン',
        _ => ch,
    }
}

/// 按 CSS `text-transform` 与语言转换单个字素簇，含土耳其语/阿塞拜疆语、立陶宛语及日文全角/大字假名映射。
pub fn apply_text_transform(text: &str, transform: TextTransform, lang: Option<&str>) -> String {
    let is_turkic = primary_lang_is(lang, "tr") || primary_lang_is(lang, "az");
    let is_lithuanian = is_lithuanian_lang(lang);
    match transform {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => {
            if is_turkic {
                let mut out = String::with_capacity(text.len());
                for ch in text.chars() {
                    if ch == 'i' {
                        out.push('İ');
                    } else {
                        out.extend(ch.to_uppercase());
                    }
                }
                out
            } else if is_lithuanian {
                lithuanian_uppercase(text)
            } else {
                text.to_uppercase()
            }
        }
        TextTransform::Lowercase => {
            if is_turkic {
                turkic_lowercase(text)
            } else if is_lithuanian {
                lithuanian_lowercase(text)
            } else {
                text.to_lowercase()
            }
        }
        TextTransform::Capitalize => text.to_owned(),
        TextTransform::FullWidth => text.chars().map(to_full_width_char).collect(),
        TextTransform::FullSizeKana => text.chars().map(to_full_size_kana_char).collect(),
    }
}

/// 按原文的 UTF-8 字节位置标记词界，避免大小写映射改变后续偏移。
/// 行内文本沿用前一字符作为分词上下文。例如 `l<span>'été</span>` 的撇号在词内，
/// 而 `l'<span>été</span>` 的后一个节点只看到前置引号，首字母会大写。
pub(crate) fn capitalize_boundaries(text: &str, previous: Option<char>) -> BTreeSet<usize> {
    let mut input = String::with_capacity(text.len() + 4);
    if let Some(ch) = previous {
        input.push(ch);
    }
    let prefix_len = input.len();
    // Chromium 的词界规则把句点类（`.` `．`）和冒号类（`:` `：` `﹕`）当作分隔符，
    // 区别于词内撇号、中点和小句点 U+FE52。分词副本里换成同字节长度的空白
    // （单字节换 U+0020，三字节换 U+3000），保留组合标记、软连字符及原文的字节偏移。
    input.extend(text.chars().map(|ch| match ch {
        '.' | ':' => ' ',
        '\u{FF0E}' | '\u{FF1A}' | '\u{FE55}' => '\u{3000}',
        _ => ch,
    }));
    WordSegmenter::new_dictionary()
        .segment_str(&input)
        .filter_map(|boundary| boundary.checked_sub(prefix_len))
        .collect()
}

/// 仅在词首转换字素簇中的首字符，其余字符保持原样（立陶宛语下同时按 `After_Soft_Dotted`
/// 消去紧跟在 `i`/`j`/`į` 等软点字母后的显式 `U+0307`）。
pub fn capitalize_cluster(text: &str, continues_word: bool, lang: Option<&str>) -> String {
    if continues_word {
        return text.to_owned();
    }
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = apply_text_transform(&first.to_string(), TextTransform::Uppercase, lang);
    let rest = chars.as_str();
    if is_lithuanian_lang(lang) && sets::soft_dotted().contains(first) {
        let mut after_soft_dotted = true;
        for ch in rest.chars() {
            if ch == '\u{0307}' && after_soft_dotted {
                after_soft_dotted = false;
                continue;
            }
            out.push(ch);
            if matches!(
                get_canonical_combining_class(ch),
                CanonicalCombiningClass::NotReordered | CanonicalCombiningClass::Above
            ) {
                after_soft_dotted = false;
            }
        }
    } else {
        out.push_str(rest);
    }
    out
}

/// 生效的断行规则配置档（对应 ICU4C 5 套 RBBI 规则表与 CSS Text 3 `anywhere`）。
///
/// 依据 CSS Text Module Level 3 §5.3、BCP 47 `-u-lb-*` 扩展以及 Chromium（Blink + ICU4C
/// `brkitr`）实测映射：
/// - `Strict`：`line.txt`（UAX #14 Unicode 15.1+ 默认，`CJ` 解析为 `NS`）；
/// - `Normal`：`line_normal.txt`（UAX #14 Unicode 15.1+，`CJ` 解析为 `ID`）；
/// - `NormalCj`：`line_normal_cj.txt`（`Normal` + CSS Text 3 CJ normal `U+301C`/`U+30A0`→`ID`，
///   以及 ICU4C `line_normal_cj.txt` 对 `U+201C`→非东亚宽 `OP`、`U+201D`→`CL` 的重分类）；
/// - `Loose`：`line_loose.txt`（`Normal` + CSS Text 3 非 CJ loose 规则：迭代符→`ID`、`IN ÷ IN`）；
/// - `LooseCj`：`line_loose_cj.txt`（`NormalCj` + `Loose` + CSS Text 3 CJ loose 居中标点、
///   `ID ÷ {U+2010, U+2013}`，以及 ICU4C `line_loose_cj.txt` 东亚宽 `PO`/`PR` 规则）；
/// - `Anywhere`：CSS Text 3 §5.3 `line-break: anywhere`（任意扩展字素簇边界可断，
///   可折叠空白与强制换行符前除外以保留行尾空格悬挂/折叠）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineBreakProfile {
    Strict,
    Normal,
    NormalCj,
    Loose,
    LooseCj,
    Anywhere,
}

impl LineBreakProfile {
    /// 是否启用 CJ normal/loose 重分类（ICU4C `line_normal_cj.txt` / `line_loose_cj.txt`）。
    #[inline]
    fn is_cj(self) -> bool {
        matches!(self, Self::NormalCj | Self::LooseCj)
    }

    /// 是否处于 `line-break: loose`（含 CJ 与非 CJ）。
    #[inline]
    fn is_loose(self) -> bool {
        matches!(self, Self::Loose | Self::LooseCj)
    }

    /// 是否启用 CJ loose 规则（ICU4C `line_loose_cj.txt`）。
    #[inline]
    fn is_loose_cj(self) -> bool {
        self == Self::LooseCj
    }
}

/// 将 CSS `line-break` 与生效 `lang` 映射为断行规则配置档（对齐 Blink `LayoutLocale` + ICU4C）。
fn resolve_line_break_profile(line_break: LineBreak, lang: Option<&str>) -> LineBreakProfile {
    let primary = lang
        .and_then(|l| l.split(['-', '_']).next())
        .map(str::to_ascii_lowercase);
    let primary = primary.as_deref().unwrap_or("");
    let is_zh = primary == "zh";
    let is_ja = primary == "ja";
    let is_ko = primary == "ko";
    let is_cjk = is_zh || is_ja || is_ko;

    match line_break {
        LineBreak::Anywhere => LineBreakProfile::Anywhere,
        // Blink 中中文（zh_Hans / zh_Hant）在 auto 与 normal 下均走 line_normal_cj；
        // 日/韩及其他语言在 auto 下走 line_normal（CJ→ID，引号走 UAX #14 LB19a）。
        LineBreak::Auto => {
            if is_zh {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        // Blink 中显式 normal 在 zh / ja / ko 下均映射到 line_normal_cj。
        LineBreak::Normal => {
            if is_cjk {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        // Blink（LayoutLocale / LazyLineBreakIterator）对韩语（ko）的 line-break: strict
        // 不启用日文小假名严格禁则，仍映射到 line_normal（这是 Blink 的语言映射策略，而非 ICU4C 默认）。
        LineBreak::Strict => {
            if is_ko {
                LineBreakProfile::Normal
            } else {
                LineBreakProfile::Strict
            }
        }
        LineBreak::Loose => {
            if is_cjk {
                LineBreakProfile::LooseCj
            } else {
                LineBreakProfile::Loose
            }
        }
    }
}

/// UAX #14 LB19a 的东亚宽字符判定：`East_Asian_Width ∈ {F, W, H}`（不含 `A` Ambiguous）。
#[inline]
fn is_east_asian_fwh(ea: EastAsianWidth) -> bool {
    matches!(
        ea,
        EastAsianWidth::Fullwidth | EastAsianWidth::Wide | EastAsianWidth::Halfwidth
    )
}

/// ICU4C `line_loose_cj.txt` / CSS Text 3 §5.3 loose 下前后缀（`PO` / `PR`）的东亚宽判定：
/// `East_Asian_Width ∈ {A, F, W}`。
#[inline]
fn is_east_asian_afw(ea: EastAsianWidth) -> bool {
    matches!(
        ea,
        EastAsianWidth::Ambiguous | EastAsianWidth::Fullwidth | EastAsianWidth::Wide
    )
}

/// Unicode 通用类别是否为字母或数字（CSS Text 3 §5.2 `word-break: keep-all` 词内字符判定）。
#[inline]
fn is_letter_or_number(gc: GeneralCategory) -> bool {
    matches!(
        gc,
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

/// 统一计算 CSS Text 3 §5.3 与 ICU4C CJ 规则对单字符行断类的无条件重分类。
///
/// 收拢 `compute_effective_lb`、`boundary_needs_rule_override` 与 `allow_break_at` 的共用判定，
/// 返回 `Some(新行断类)` 表示当前配置档对该字符进行了重分类：
/// - `NormalCj` / `LooseCj`：
///   - `U+301C`（〜）、`U+30A0`（゠）→ `ID`（CSS Text 3 §5.3 normal/loose CJ）；
///   - `U+201C`（“）→ `OP`、`U+201D`（”）→ `CL`（来自 ICU4C `line_normal_cj.txt`，适用于
///     `zh_Hans` / `zh_Hant` / `ja` 以及 Blink 在显式 `normal`/`loose` 下同样选用的 `ko`）；
/// - `Loose` / `LooseCj`：迭代符 `U+3005/303B/309D/309E/30FD/30FE` → `ID`（CSS Text 3 §5.3）；
/// - `LooseCj`：
///   - 居中标点 `U+30FB/FF1A/FF1B/FF65/203C/2047–2049/FF01/FF1F` → `ID`（CSS Text 3 §5.3）；
///   - 东亚宽前缀 `LB=PR ∧ EA∈{A,F,W}` 除 `±`（`U+00B1`）外 → `ID`（来自 ICU4C
///     `line_loose_cj.txt`，非 CSS Text 3 §5.3 原文）。
fn profile_override_lb(
    ch: char,
    raw_lb: UaxLb,
    ea: EastAsianWidth,
    profile: LineBreakProfile,
) -> Option<UaxLb> {
    if profile.is_cj() {
        match ch {
            '\u{301C}' | '\u{30A0}' => return Some(UaxLb::Ideographic),
            '\u{201C}' => return Some(UaxLb::OpenPunctuation),
            '\u{201D}' => return Some(UaxLb::ClosePunctuation),
            _ => {}
        }
    }
    if profile.is_loose()
        && matches!(
            ch,
            '\u{3005}' | '\u{303B}' | '\u{309D}' | '\u{309E}' | '\u{30FD}' | '\u{30FE}'
        )
    {
        return Some(UaxLb::Ideographic);
    }
    if profile.is_loose_cj() {
        if matches!(
            ch,
            '\u{30FB}' | '\u{FF1A}' | '\u{FF1B}' | '\u{FF65}' | '\u{203C}' | '\u{2047}'
                ..='\u{2049}' | '\u{FF01}' | '\u{FF1F}'
        ) {
            return Some(UaxLb::Ideographic);
        }
        if raw_lb == UaxLb::PrefixNumeric && is_east_asian_afw(ea) && ch != '\u{00B1}' {
            return Some(UaxLb::Ideographic);
        }
    }
    None
}

/// CSS Text 3 §5.3 loose：是否允许在 `ID` 后、连字符 `{U+2010, U+2013}` 前断行。
///
/// 在 `word-break: normal` / `keep-all` 下 Blink 走 ICU4C，仅 `line_loose_cj.txt`（`LooseCj`）
/// 放开 `ID ÷ {U+2010, U+2013}`；在 `word-break: break-all` 下 Blink 走自研迭代器，按 CSS Text 3
/// §5.3 对所有 `loose`（含非 CJ）放开该断点。
#[inline]
fn allows_loose_hyphen_break(
    left: LbUnit,
    right: LbUnit,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let enabled =
        profile.is_loose_cj() || (profile.is_loose() && word_break == WordBreak::BreakAll);
    enabled
        && left.eff_lb == UaxLb::Ideographic
        && matches!(right.base_char, '\u{2010}' | '\u{2013}')
}

/// CSS Text 3 §5.3 loose：是否允许在两个不可分字符之间断行（仅 `IN ÷ IN`，非 `IN` 后接 `IN` 仍禁断）。
#[inline]
fn allows_loose_inseparable_break(left: LbUnit, right: LbUnit, profile: LineBreakProfile) -> bool {
    profile.is_loose() && left.eff_lb == UaxLb::Inseparable && right.eff_lb == UaxLb::Inseparable
}

/// ICU4C `line_loose_cj.txt`：`LooseCj` 下东亚宽后缀 `LB=PO ∧ EA∈{A,F,W}` 是否允许在 `ID`/谚文前放开断行。
#[inline]
fn allows_loose_cj_po_break(right: LbUnit, profile: LineBreakProfile) -> bool {
    profile.is_loose_cj() && right.raw_lb == UaxLb::PostfixNumeric && is_east_asian_afw(right.ea)
}

/// ICU4C `line_loose_cj.txt`（非 CSS Text 3 原文）：`LooseCj` 下东亚宽 `PO` 除 `°`（`U+00B0`）外
/// 允许在数字（`NU`）后断行。
#[inline]
fn allows_loose_cj_po_after_nu(right: LbUnit, profile: LineBreakProfile) -> bool {
    allows_loose_cj_po_break(right, profile) && right.base_char != '\u{00B0}'
}

/// 按 UAX #14 LB9 折叠组合字符（`X (CM | ZWJ)*`）后的基础断行单元。
#[derive(Debug, Clone, Copy)]
struct LbUnit {
    byte_start: usize,
    base_char: char,
    raw_lb: UaxLb,
    /// 应用 LB1 与配置档重分类后、`word-break: break-all` 之前的行断类。
    base_lb: UaxLb,
    /// 最终生效行断类（在 `word-break: break-all` 下将 `AL/HL/NU` 与原始类 `SA` 映射为 `ID`）。
    eff_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    /// 该单元末尾是否为 `ZWJ`（用于 UAX #14 LB8a：`ZWJ ×`）。
    ends_with_zwj: bool,
    /// 是否命中 [`profile_override_lb`] 重分类。
    profile_reclassified: bool,
    /// 是否在 `word-break: break-all` 下由 `AL/HL/NU` 或原始类 `SA` 转为 `ID`。
    break_all_reclassified: bool,
}

impl LbUnit {
    fn is_sa_mark(&self) -> bool {
        self.raw_lb == UaxLb::ComplexContext
            && matches!(
                self.gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            )
    }

    #[inline]
    fn is_ea_fwh(self) -> bool {
        is_east_asian_fwh(self.ea)
    }

    /// UAX #14 Unicode 15.1+ `QU_Pi`（`LB=QU` 且 `GC=Pi`）。
    #[inline]
    fn is_qu_pi(self) -> bool {
        self.eff_lb == UaxLb::Quotation && self.gc == GeneralCategory::InitialPunctuation
    }

    /// UAX #14 Unicode 15.1+ `QU_Pf`（`LB=QU` 且 `GC=Pf`）。
    #[inline]
    fn is_qu_pf(self) -> bool {
        self.eff_lb == UaxLb::Quotation && self.gc == GeneralCategory::FinalPunctuation
    }
}

/// 按 UAX #14 LB1、当前配置档与 CSS Text 3 §5.2 `word-break: break-all` 计算字符的行断类。
///
/// 返回 `(base_lb, eff_lb, profile_reclassified, break_all_reclassified)`：
/// - `base_lb`：LB1 + [`profile_override_lb`] 后的类（`SA` 中 `Mn`/`Mc` 归为 `CM`，其余归为 `AL`）；
/// - `eff_lb`：`word-break: break-all` 时按 CSS Text 3 §5.2 将「解析为 `NU`、`AL` 或 `SA` 的字符」
///   视为 `ID`。规范这里点名的是 `SA` 类本身（LB1 之前的原始类），因此 `SA` 里的 `Mn`/`Mc`
///   组合标记同样转为 `ID`、不被 LB9 折叠；这与 Chrome 的行为一致：
///   break-all 按原始 `Line_Break` 取类（[`break_all_pair_breaks`]），`SA` 后接 `SA` 可断，只有原始类为 `CM` 的字符才
///   不更新左侧类（Chromium 实测 `word-break: break-all` 下 `ข|ี`、`ก|ั`、`ด|ี` 均可断）。
///   原始 `LB=CM` 的组合标记（如 U+0301、希伯来点）与 `ZWJ` 不受影响，仍由 LB9 折叠进基字符。
fn compute_effective_lb(
    ch: char,
    raw_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> (UaxLb, UaxLb, bool, bool) {
    // UAX #14 LB1：将 AI / SG / XX / SA / CJ 解析为默认类。
    let mut base_lb = match raw_lb {
        UaxLb::Ambiguous | UaxLb::Surrogate | UaxLb::Unknown => UaxLb::Alphabetic,
        UaxLb::ComplexContext => {
            if matches!(
                gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            ) {
                UaxLb::CombiningMark
            } else {
                UaxLb::Alphabetic
            }
        }
        UaxLb::ConditionalJapaneseStarter => {
            if profile == LineBreakProfile::Strict {
                UaxLb::Nonstarter
            } else {
                UaxLb::Ideographic
            }
        }
        other => other,
    };

    let profile_reclassified = if let Some(ov) = profile_override_lb(ch, raw_lb, ea, profile) {
        base_lb = ov;
        true
    } else {
        false
    };

    let break_all_reclassified = word_break == WordBreak::BreakAll
        && (raw_lb == UaxLb::ComplexContext
            || matches!(
                base_lb,
                UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
            ));
    let eff_lb = if break_all_reclassified {
        UaxLb::Ideographic
    } else {
        base_lb
    };

    (
        base_lb,
        eff_lb,
        profile_reclassified,
        break_all_reclassified,
    )
}

/// 将字符串按 UAX #14 LB9/LB10 折叠为基础断行单元列表。
fn collect_lb_units(text: &str, profile: LineBreakProfile, word_break: WordBreak) -> Vec<LbUnit> {
    let lb_map = maps::line_break();
    let gc_map = maps::general_category();
    let ea_map = maps::east_asian_width();

    let mut units: Vec<LbUnit> = Vec::with_capacity(text.chars().count());
    for (byte_start, ch) in text.char_indices() {
        let raw_lb = lb_map.get(ch);
        let gc = gc_map.get(ch);
        let ea = ea_map.get(ch);
        let (base_lb, eff_lb, profile_reclassified, break_all_reclassified) =
            compute_effective_lb(ch, raw_lb, gc, ea, profile, word_break);
        let is_cm_or_zwj = matches!(eff_lb, UaxLb::CombiningMark | UaxLb::ZWJ);

        if is_cm_or_zwj {
            // UAX #14 LB9：将 (CM | ZWJ) 附着到前一个非 {BK, CR, LF, NL, SP, ZW} 基字符。
            if let Some(prev) = units.last_mut() {
                if !matches!(
                    prev.eff_lb,
                    UaxLb::MandatoryBreak
                        | UaxLb::CarriageReturn
                        | UaxLb::LineFeed
                        | UaxLb::NextLine
                        | UaxLb::Space
                        | UaxLb::ZWSpace
                ) {
                    prev.ends_with_zwj = eff_lb == UaxLb::ZWJ;
                    continue;
                }
            }
            // UAX #14 LB10：孤立的 CM / ZWJ 视作 AL（break-all 下进一步视为 ID；ZWJ 保留 LB8a）。
            let isolated_eff = if word_break == WordBreak::BreakAll {
                UaxLb::Ideographic
            } else {
                UaxLb::Alphabetic
            };
            units.push(LbUnit {
                byte_start,
                base_char: ch,
                raw_lb,
                base_lb: UaxLb::Alphabetic,
                eff_lb: isolated_eff,
                gc,
                ea,
                ends_with_zwj: eff_lb == UaxLb::ZWJ,
                profile_reclassified: false,
                break_all_reclassified: word_break == WordBreak::BreakAll,
            });
            continue;
        }

        units.push(LbUnit {
            byte_start,
            base_char: ch,
            raw_lb,
            base_lb,
            eff_lb,
            gc,
            ea,
            ends_with_zwj: false,
            profile_reclassified,
            break_all_reclassified,
        });
    }
    units
}

/// 判断单元 `idx` 之前是否存在 `NU (SY | IS)*` 数字表达式前缀（UAX #14 LB25）。
fn preceded_by_numeric_expr(units: &[LbUnit], idx: usize) -> bool {
    let mut k = idx;
    while k > 0 {
        k -= 1;
        match units[k].eff_lb {
            UaxLb::BreakSymbols | UaxLb::InfixNumeric => continue,
            UaxLb::Numeric => return true,
            _ => return false,
        }
    }
    false
}

/// 判断边界 `i`（位于 `units[i - 1]` 与 `units[i]` 之间）是否属于需由规范修正层重算的边界。
///
/// 仅在以下七类边界接管 ICU4X 结果，其余边界（含强制换行、空格、东南亚词典段内部词界、谚文组合、
/// 印度语系连字、区域指示符配对、表情修饰符等）直接沿用底盘 ICU4X：
/// 1. 涉及引号 `QU`（Unicode 15.1+ LB19/LB19a 及 ICU4C `line_normal_cj.txt` `“`/`”`）；
/// 2. 任一侧命中 [`profile_override_lb`] 重分类；
/// 3. 命中上下文相关的 `loose` 例外（`IN ÷ IN`、`ID ÷ {U+2010, U+2013}`、东亚宽 `PO`）；
/// 4. `word-break: break-all` 下任一侧由 `AL/HL/NU` 或原始类 `SA` 转为 `ID` 的边界；
/// 5. `HL (HY | BA)` 之后的边界：ICU4X 1.5 按 Unicode 15.1 的 LB21a `HL (HY | BA) ×` 一律不断，
///    Unicode 16.0 起右侧限定为 `[^HL]`（见 [`blocked_by_hyphens_and_inseparables`]）；
/// 6. SA 段边缘（恰有一侧原始类为 `SA`，或两侧是不同文字的 `SA`）按规则判：ICU4C 的
///    `DictionaryBreakEngine` 不报告词典段末尾的边界，段边缘只由 LB1 把 `SA` 归为 `AL` / `CM`
///    之后的规则决定；
/// 7. LB25 中 ICU 78 正则式与 ICU4X 1.5 成对规则结论不同的类对（见 [`differs_from_pairwise_lb25`]）。
fn boundary_needs_rule_override(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // 强制换行、空格、零宽空格（LB4–LB8, LB18）保留 ICU4X 原有结果。
    if matches!(
        left.eff_lb,
        UaxLb::MandatoryBreak
            | UaxLb::CarriageReturn
            | UaxLb::LineFeed
            | UaxLb::NextLine
            | UaxLb::Space
            | UaxLb::ZWSpace
    ) {
        return false;
    }

    // SA 词典段的边缘：ICU4X 词典在段尾额外报告边界，而 ICU4C 的
    // `DictionaryBreakEngine` 丢弃段尾断点（dictbe.cpp「Don't return a break for the end of
    // the dictionary range」），段边缘只由规则决定（LB1 把 SA 归为 AL / CM）。每个词典引擎
    // 只处理本文字的字符（如 `[[:Thai:]&[:LineBreak=SA:]]`），所以两种 SA 文字相接处同样是
    // 段边缘。
    let sa_edge = match (
        left.raw_lb == UaxLb::ComplexContext,
        right.raw_lb == UaxLb::ComplexContext,
    ) {
        (true, true) => {
            let script = icu_properties::maps::script();
            script.get(left.base_char) != script.get(right.base_char)
        }
        (left_sa, right_sa) => left_sa != right_sa,
    };
    sa_edge
        || left.raw_lb == UaxLb::Quotation
        || right.raw_lb == UaxLb::Quotation
        || left.profile_reclassified
        || right.profile_reclassified
        || left.break_all_reclassified
        || right.break_all_reclassified
        || allows_loose_inseparable_break(left, right, profile)
        || allows_loose_hyphen_break(left, right, profile, word_break)
        || allows_loose_cj_po_break(right, profile)
        || follows_hebrew_hyphen(units, i)
        || differs_from_pairwise_lb25(left, right)
}

/// 边界 `i` 是否位于 `HL (HY | BA)` 之后（UAX #14 LB21a 的作用位置）。
#[inline]
fn follows_hebrew_hyphen(units: &[LbUnit], i: usize) -> bool {
    i >= 2
        && matches!(units[i - 1].eff_lb, UaxLb::Hyphen | UaxLb::BreakAfter)
        && units[i - 2].eff_lb == UaxLb::HebrewLetter
}

/// UAX #14 LB6、LB7、LB8a、LB11、LB12、LB12a：强制换行/空格/ZWJ/WJ/GL 禁断。
fn blocked_by_mandatory_and_glue(left: LbUnit, right: LbUnit) -> bool {
    // LB6: × (BK | CR | LF | NL)
    if matches!(
        right.eff_lb,
        UaxLb::MandatoryBreak | UaxLb::CarriageReturn | UaxLb::LineFeed | UaxLb::NextLine
    ) {
        return true;
    }
    // LB7: × (SP | ZW)
    if matches!(right.eff_lb, UaxLb::Space | UaxLb::ZWSpace) {
        return true;
    }
    // LB8a: ZWJ ×
    if left.ends_with_zwj {
        return true;
    }
    // LB11: × WJ, WJ ×
    if left.eff_lb == UaxLb::WordJoiner || right.eff_lb == UaxLb::WordJoiner {
        return true;
    }
    // LB12: GL ×；LB12a: [^SP BA HY] × GL
    left.eff_lb == UaxLb::Glue
        || (right.eff_lb == UaxLb::Glue
            && !matches!(
                left.eff_lb,
                UaxLb::Space | UaxLb::BreakAfter | UaxLb::Hyphen
            ))
}

/// LB13：闭合标点、感叹号、数字分隔符及斜杠等符号。
fn is_lb13_punctuation(class: UaxLb) -> bool {
    matches!(
        class,
        UaxLb::ClosePunctuation
            | UaxLb::CloseParenthesis
            | UaxLb::Exclamation
            | UaxLb::InfixNumeric
            | UaxLb::BreakSymbols
    )
}

/// UAX #14 LB13、LB14、LB16、LB17：闭合标点、开括号、闭括号后非首字与双连破折号禁断。
fn blocked_by_punctuation_and_brackets(left: LbUnit, right: LbUnit) -> bool {
    if is_lb13_punctuation(right.eff_lb) {
        return true;
    }
    // LB14: OP ×（含 NormalCj/LooseCj 中由 ICU4C line_normal_cj.txt 重分类为 OP 的 U+201C）
    if left.eff_lb == UaxLb::OpenPunctuation {
        return true;
    }
    // LB16: (CL | CP) × NS
    if matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation | UaxLb::CloseParenthesis
    ) && right.eff_lb == UaxLb::Nonstarter
    {
        return true;
    }
    // LB17: B2 × B2
    left.eff_lb == UaxLb::BreakBoth && right.eff_lb == UaxLb::BreakBoth
}

/// UAX #14 Unicode 15.1+ LB19 与 LB19a 引号禁断规则：
/// - LB19：`× [QU - \p{Pi}]`，`[QU - \p{Pf}] ×`
/// - LB19a：`[^$EastAsian] × QU`，`× QU ([^$EastAsian] | eot)`，
///   `QU × [^$EastAsian]`，`(sot | [^$EastAsian]) QU ×`
fn blocked_by_quotations(units: &[LbUnit], i: usize) -> bool {
    let left = units[i - 1];
    let right = units[i];
    if right.eff_lb == UaxLb::Quotation
        && (!right.is_qu_pi()
            || !left.is_ea_fwh()
            || units.get(i + 1).is_none_or(|next| !next.is_ea_fwh()))
    {
        return true;
    }
    left.eff_lb == UaxLb::Quotation
        && (!left.is_qu_pf() || !right.is_ea_fwh() || i < 2 || !units[i - 2].is_ea_fwh())
}

/// UAX #14 LB21、LB21a、LB21b、LB22 及 CSS Text 3 §5.3 loose 例外（`ID ÷ {‐,–}`、`IN ÷ IN`）。
fn blocked_by_hyphens_and_inseparables(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // LB21: × (BA | HY | NS), BB ×；loose 例外：ID ÷ {U+2010, U+2013}。
    // Blink 的 break-all 按类对表允许在字母、数字、SA（含其组合标记）与部分标点后的 HY 前换行；
    // 普通 CJK 表意字仍受 LB21 限制。
    let before_hyphen = word_break == WordBreak::BreakAll
        && right.raw_lb == UaxLb::Hyphen
        && break_all_table_breaks(left, right, profile);
    if !before_hyphen
        && !allows_loose_hyphen_break(left, right, profile, word_break)
        && matches!(
            right.eff_lb,
            UaxLb::BreakAfter | UaxLb::Hyphen | UaxLb::Nonstarter
        )
    {
        return true;
    }
    if left.eff_lb == UaxLb::BreakBefore {
        return true;
    }
    // LB21a（UAX #14 修订版 53 / Unicode 16.0）：HL (HY | [BA - $EastAsian]) × [^HL]，
    // `$EastAsian` 即 `ea ∈ {F, W, H}`。
    // Chromium 实测 `שלום-עולם` 在 normal / keep-all 下断成 `שלום-|עולם`（HY 后接 HL 可断），
    // break-all 下定宽复测同样可断；`width: 0` 时不断是行首上下文造成的排版层差异
    // （见 crates/fl_engine/scripts/line_break_probe.mjs 的定宽复测）。
    // break-all 下 HL 已按 CSS Text 3 §5.2 转为 ID，本规则不再适用（Blink break-all 表亦然）。
    if follows_hebrew_hyphen(units, i)
        && !(left.eff_lb == UaxLb::BreakAfter && left.is_ea_fwh())
        && right.eff_lb != UaxLb::HebrewLetter
    {
        return true;
    }
    // LB21b: SY × HL
    if left.eff_lb == UaxLb::BreakSymbols && right.eff_lb == UaxLb::HebrewLetter {
        return true;
    }
    // LB22: × IN；CSS Text 3 §5.3 loose 例外：IN ÷ IN。
    right.eff_lb == UaxLb::Inseparable && !allows_loose_inseparable_break(left, right, profile)
}

/// 判断行断类是否属于表意/表情/谚文音节（用于 LB23a 与 LB27）。
#[inline]
fn is_ideographic_or_hangul(lb: UaxLb) -> bool {
    matches!(
        lb,
        UaxLb::Ideographic
            | UaxLb::EBase
            | UaxLb::EModifier
            | UaxLb::H2
            | UaxLb::H3
            | UaxLb::JL
            | UaxLb::JV
            | UaxLb::JT
    )
}

/// UAX #14 LB23、LB23a、LB24、LB25、LB27、LB28、LB29：数字表达式、前后缀及字母/数字粘连。
fn blocked_by_numeric_and_alphanumeric(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // LB23a / LB27: PR × (ID | EB | EM | Hangul), (ID | EB | EM | Hangul) × PO
    // 注：LooseCj 下除 ± 外东亚宽 PR 已在 profile_override_lb 中重分类为 ID，不再触发 PR ×；
    // break-all 下数字 NU 映射为 ID 时，仍按原始类区分 ICU4C line_loose_cj.txt 对 `NU × °` 的禁断。
    if left.eff_lb == UaxLb::PrefixNumeric && is_ideographic_or_hangul(right.eff_lb) {
        return true;
    }
    let allow_loose_po = if left.base_lb == UaxLb::Numeric {
        allows_loose_cj_po_after_nu(right, profile)
    } else {
        allows_loose_cj_po_break(right, profile)
    };
    if is_ideographic_or_hangul(left.eff_lb)
        && right.eff_lb == UaxLb::PostfixNumeric
        && !allow_loose_po
    {
        return true;
    }
    // LB24: (PR | PO) × (AL | HL), (AL | HL) × (PR | PO)
    let is_pr_po = |lb| matches!(lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric);
    let is_al_hl = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter);
    if (is_pr_po(left.eff_lb) && is_al_hl(right.eff_lb))
        || (is_al_hl(left.eff_lb) && is_pr_po(right.eff_lb))
    {
        return true;
    }
    if blocked_by_lb25(units, i, profile) {
        return true;
    }
    // LB23 / LB28: (AL | HL | NU) × (AL | HL | NU)
    // 注：word-break: break-all 下 AL/HL/NU 已映射为 ID，此处自然放行词内断行。
    let is_al_hl_nu = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric);
    if is_al_hl_nu(left.eff_lb) && is_al_hl_nu(right.eff_lb) {
        return true;
    }
    // LB29: IS × (AL | HL)
    left.eff_lb == UaxLb::InfixNumeric && is_al_hl(right.eff_lb)
}

/// UAX #14 LB25（Unicode 15.1 起的正则形式），按 Chromium 158 锁定的 ICU 78.2 `line.txt` /
/// `line_normal.txt`：
///
/// ```text
/// (($PR | $PO) $CM*)? (($OP | $HY) $CM*)? ($IS $CM*)? $NU ($CM* ($NU | $SY | $IS))*
///     ($CM* ($CL | $CP))? ($CM* ($PR | $PO))?;
/// ```
///
/// 只有落在一次完整匹配内部的边界不断（`CM*` 已由 LB9 折叠进单元）。匹配失败时 ICU 退回上一个
/// 接受位置，所以 `PR`/`PO` 后的 `OP` 只有后面真接上数字才粘住（`°(` 可断、`°(1` 不断），
/// `CL`/`CP` 后的 `PR`/`PO` 只有 `CL`/`CP` 前是数字主体才粘住（`、+` 可断、`1)+` 不断），
/// `SY` 后的 `NU` 同理。底盘 ICU4X 1.5 仍用 Unicode 15.0 以前的成对规则（`PR × OP`、
/// `CL × PR`、`SY × NU` 等不看上下文），这些边界由 [`differs_from_pairwise_lb25`] 选出后在此重判。
///
/// `LooseCj`（`line_loose_cj.txt`）的后缀段不含 `$POX`，即 [`allows_loose_cj_po_after_nu`] 放开的
/// 东亚宽 `PO`。
fn blocked_by_lb25(units: &[LbUnit], i: usize, profile: LineBreakProfile) -> bool {
    let left = units[i - 1].eff_lb;
    let right = units[i].eff_lb;
    let class = |k: usize| units.get(k).map(|unit| unit.eff_lb);
    let is_pr_po = |lb: UaxLb| matches!(lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric);
    // 自单元 `k` 起是否为 `IS? NU`（数字主体的开头）。
    let starts_number = |k: usize| match class(k) {
        Some(UaxLb::Numeric) => true,
        Some(UaxLb::InfixNumeric) => class(k + 1) == Some(UaxLb::Numeric),
        _ => false,
    };
    // 前缀段：`(PR | PO) × (OP | HY)? IS? NU`、`(OP | HY) × IS? NU`、`IS × NU`。
    if is_pr_po(left)
        && (starts_number(i)
            || (matches!(right, UaxLb::OpenPunctuation | UaxLb::Hyphen) && starts_number(i + 1)))
    {
        return true;
    }
    if matches!(left, UaxLb::OpenPunctuation | UaxLb::Hyphen) && starts_number(i) {
        return true;
    }
    if left == UaxLb::InfixNumeric && right == UaxLb::Numeric {
        return true;
    }
    // 数字主体：`NU (NU | SY | IS)* × (NU | SY | IS | CL | CP)`。
    let after_body = preceded_by_numeric_expr(units, i);
    if after_body
        && matches!(
            right,
            UaxLb::Numeric
                | UaxLb::BreakSymbols
                | UaxLb::InfixNumeric
                | UaxLb::ClosePunctuation
                | UaxLb::CloseParenthesis
        )
    {
        return true;
    }
    // 后缀段：`NU (NU | SY | IS)* (CL | CP)? × (PR | PO)`。
    let after_body_close = matches!(left, UaxLb::ClosePunctuation | UaxLb::CloseParenthesis)
        && preceded_by_numeric_expr(units, i - 1);
    (after_body || after_body_close)
        && is_pr_po(right)
        && !allows_loose_cj_po_after_nu(units[i], profile)
}

/// 边界 `i` 是否属于 ICU 78 正则式 LB25（[`blocked_by_lb25`]）与 ICU4X 1.5 成对 LB25 结论不同的
/// 类对。ICU4X 1.5 的 `line.toml` 写的是 `(CL | CP | NU) × (PR | PO)`、`(PR | PO) × (OP | NU)`、
/// `(HY | IS | NU | SY) × NU`；与正则式相比，它不看上下文地粘住 `CL`/`CP` 与 `PR`/`PO`、
/// `PR`/`PO` 与 `OP`、`SY` 与 `NU`，又放开了数字主体内 `SY`/`IS` 之后的 `PR`/`PO`（`1.€`）。
/// 其余 LB25 类对两者一致（`× HY`、`× IS`、`× CL`、`OP ×` 另有 LB13 / LB14 / LB21 兜底）。
fn differs_from_pairwise_lb25(left: LbUnit, right: LbUnit) -> bool {
    let is_pr_po = |lb: UaxLb| matches!(lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric);
    (matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation
            | UaxLb::CloseParenthesis
            | UaxLb::BreakSymbols
            | UaxLb::InfixNumeric
    ) && is_pr_po(right.eff_lb))
        || (is_pr_po(left.eff_lb) && right.eff_lb == UaxLb::OpenPunctuation)
        || (left.eff_lb == UaxLb::BreakSymbols && right.eff_lb == UaxLb::Numeric)
}

/// UAX #14 LB30：非东亚括号与相邻字母或数字之间禁断。
fn blocked_by_lb30(left: LbUnit, right: LbUnit) -> bool {
    let is_al_hl_nu = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric);
    // LB30: (AL | HL | NU) × [OP - $EastAsian], [CP - $EastAsian] × (AL | HL | NU)
    // 注：对于原始类为 QU（如 ICU4C line_normal_cj.txt 转为 OP 的 U+201C），Blink 在 break-all
    // 下仍回退给 ICU4C，因此使用 break-all 之前的 `left.base_lb`；普通括号（如 `(` / `)`）则使用
    // 已按 CSS Text 3 §5.2 转为 ID 的 `eff_lb`，故 `a|(`、`) |c` 放开断行。
    let lb30_left = if right.raw_lb == UaxLb::Quotation {
        left.base_lb
    } else {
        left.eff_lb
    };
    let blocked_by_lb30_open =
        is_al_hl_nu(lb30_left) && right.eff_lb == UaxLb::OpenPunctuation && !right.is_ea_fwh();
    let blocked_by_lb30_close =
        left.eff_lb == UaxLb::CloseParenthesis && !left.is_ea_fwh() && is_al_hl_nu(right.eff_lb);
    blocked_by_lb30_open || blocked_by_lb30_close
}

/// `word-break: break-all` 下额外放开的行断类对（左类 `row`、右类 `col`，取值为 ICU `ULineBreak`，
/// 与 `icu_properties::LineBreak` 相同，HH 取 [`BREAK_ALL_HH`]）。返回 `false` 不是禁断，而是回落到
/// 普通 UAX #14 规则。
///
/// 依据：CSS Text 3 §5.2 规定 break-all 把字母、数字与 `SA` 视为 `ID`，于是 UAX #14 里只因两侧是
/// 字母数字才禁断的规则不再成立。下面按类组写出被放开的规则（括号内为 UAX #14 规则号）；组的边界
/// （哪些标点行、哪些列被放开）按 Chrome 158 在对照用例与逐类对探测中的行为确定，不是规范条文：
/// - 字母数字组 `AI` / `AL` / `HL` / `NU` / `SA`，以及在其后常见的 `BA`、`SY` 作左侧时：右侧为字母数字
///   （LB23 / LB28 / LB29 / LB30）、`BA` / `HY`（LB21）、`PR`（LB24 / LB25）或 `OP`（LB30）都可断；
/// - `CP` 作左侧：同上但 `OP` 不放开；`CL` 作左侧：再去掉 `SA`；
/// - `EX` / `PO` 作左侧：同 `CL`，另放开 `PO`；`IS` 作左侧：同 `CL` 再去掉 `PR`；
/// - `HY` 后接 `NU`（LB25）、`PR` 后接 `PO` 可断；其余类对一律回落。
fn break_all_pair_breaks(row: usize, col: usize) -> bool {
    let is = |v: usize, classes: &[UaxLb]| classes.iter().any(|c| usize::from(c.0) == v);
    let alnum = [
        UaxLb::Ambiguous,
        UaxLb::Alphabetic,
        UaxLb::HebrewLetter,
        UaxLb::Numeric,
        UaxLb::ComplexContext,
    ];
    // 字母数字之后可断的右侧：字母数字本身，以及 BA / HY / PR。
    let after_alnum = is(col, &alnum)
        || is(
            col,
            &[UaxLb::BreakAfter, UaxLb::Hyphen, UaxLb::PrefixNumeric],
        );
    let col_sa = is(col, &[UaxLb::ComplexContext]);
    if is(row, &alnum) || is(row, &[UaxLb::BreakAfter, UaxLb::BreakSymbols]) {
        after_alnum || is(col, &[UaxLb::OpenPunctuation])
    } else if is(row, &[UaxLb::CloseParenthesis]) {
        after_alnum
    } else if is(row, &[UaxLb::ClosePunctuation]) {
        after_alnum && !col_sa
    } else if is(row, &[UaxLb::Exclamation, UaxLb::PostfixNumeric]) {
        (after_alnum && !col_sa) || is(col, &[UaxLb::PostfixNumeric])
    } else if is(row, &[UaxLb::InfixNumeric]) {
        after_alnum && !col_sa && !is(col, &[UaxLb::PrefixNumeric])
    } else if is(row, &[UaxLb::Hyphen]) {
        is(col, &[UaxLb::Numeric])
    } else if is(row, &[UaxLb::PrefixNumeric]) {
        is(col, &[UaxLb::PostfixNumeric])
    } else {
        false
    }
}

/// ICU 78 `ULineBreak` 中 `U_LB_UNAMBIGUOUS_HYPHEN`（HH）的取值（`icu_properties` 1.5 尚无此常量）。
const BREAK_ALL_HH: usize = 48;

/// break-all 查类用的下标：`+` 按 Chrome 的行为视为 AL；Unicode 16.0 起属 HH 的字符（底盘 ICU4X 1.5
/// 的数据仍记为 BA）取 HH；其余取原始行断类。
fn break_all_class(unit: LbUnit) -> usize {
    if unit.base_char == '+' {
        usize::from(UaxLb::Alphabetic.0)
    } else if line_start::is_unambiguous_hyphen(unit.base_char) {
        BREAK_ALL_HH
    } else {
        usize::from(unit.raw_lb.0)
    }
}

/// break-all 额外断行：左侧取跳过 CM 后的类（行断单元已按 LB9 折叠），按 [`break_all_pair_breaks`]
/// 判定；右侧为 BA 时按 LB21 仍不断（`|` 与 loose 除外）。
fn break_all_table_breaks(left: LbUnit, right: LbUnit, profile: LineBreakProfile) -> bool {
    let set = break_all_pair_breaks(break_all_class(left), break_all_class(right));
    set && !(right.raw_lb == UaxLb::BreakAfter
        && right.base_char != '|'
        && !matches!(profile, LineBreakProfile::Loose | LineBreakProfile::LooseCj))
}

/// 对 [`boundary_needs_rule_override`] 选中的边界求值是否允许断行（UAX #14 + CSS Text 3 §5.2/§5.3）。
///
/// 本函数如实实现以下 UAX #14（Unicode 15.1+）规则（LB9/LB10 已在 [`collect_lb_units`] 折叠完成）：
/// - LB6、LB7、LB8a、LB11、LB12/12a（[`blocked_by_mandatory_and_glue`]）；
/// - LB13、LB14、LB16、LB17（[`blocked_by_punctuation_and_brackets`]）；
/// - LB19、LB19a（[`blocked_by_quotations`]）；
/// - LB21、LB21a、LB21b、LB22（[`blocked_by_hyphens_and_inseparables`]）；
/// - LB23、LB23a、LB24、LB25、LB27、LB28、LB29（[`blocked_by_numeric_and_alphanumeric`]）；
/// - LB30（[`blocked_by_lb30`]）与 LB31 默认放行。
///
/// 其余规则无需在此重复实现，原因如下：
/// - LB4、LB5、LB8、LB15a–d（空格相邻引号）与 LB18：以 `BK/CR/LF/NL/SP/ZW` 为左侧的边界直接沿用底盘
///   ICU4X 结果；
/// - LB20（`÷ CB` / `CB ÷`）：上方禁断规则均不匹配 `CB`，自然落到 LB31 放行；
/// - 行首连字符在排版时根据实际起点判断；LB26（谚文字母组合）、LB28a（印度语系连字）、LB30a（区域指示符配对）、
///   LB30b（表情修饰符）：涉及的边界不命中 `boundary_needs_rule_override`，由底盘 ICU4X 原样保留。
fn allow_break_at(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];
    !(blocked_by_mandatory_and_glue(left, right)
        || blocked_by_punctuation_and_brackets(left, right)
        || blocked_by_quotations(units, i)
        || blocked_by_hyphens_and_inseparables(units, i, profile, word_break)
        || blocked_by_numeric_and_alphanumeric(units, i, profile)
        || blocked_by_lb30(left, right))
}

/// 判断字符是否属于 UAX #14 LB4/LB5/LB6 强制换行类（`BK | CR | LF | NL`）。
#[inline]
fn is_uax14_mandatory_break(lb: UaxLb) -> bool {
    matches!(
        lb,
        UaxLb::MandatoryBreak | UaxLb::CarriageReturn | UaxLb::LineFeed | UaxLb::NextLine
    )
}

/// CSS Text 3 §4.1 的「空白」（document white space）中会进入行内的两种：
/// U+0020（UAX #14 唯一的 `SP` 类字符）与 U+0009 TAB（`LB=BA`）。分段符由
/// [`is_uax14_mandatory_break`] 的 `BK/CR/LF/NL` 处理。
#[inline]
fn is_css_white_space(ch: char, lb: UaxLb) -> bool {
    lb == UaxLb::Space || ch == '\t'
}

/// CSS Text 3 §4.1.3 第 4 步行尾悬挂的「其他空格分隔符」在 Chromium 中的实际范围。
///
/// 规范把 `Zs` 中除空白外的空格分隔符都算在内，但 Blink `IsOtherSpaceSeparator` 只认
/// U+3000 IDEOGRAPHIC SPACE；实测 U+2002、U+2009、U+205F、U+1680、U+2007、U+202F 在
/// `line-break: anywhere` 下都不悬挂、其前可断，这里按参考端取 U+3000。
const IDEOGRAPHIC_SPACE: char = '\u{3000}';

/// JLREQ 连数字包含全角、半角及混合形式。普通 UAX #14 会将全角数字按 ID 处理。
pub(crate) fn decimal_digit(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_digit()
    } else {
        maps::general_category().get(c) == GeneralCategory::DecimalNumber
    }
}

pub(crate) fn decimal_separator(c: char) -> bool {
    matches!(c, ',' | '.' | '，' | '．')
}

/// 只有两边都是数字的逗号、小数点才属于连数字。句末标点仍可按禁则定位。
pub(crate) fn numeric_boundary(
    mut before: impl Iterator<Item = char>,
    mut after: impl Iterator<Item = char>,
) -> bool {
    let (Some(left), Some(right)) = (before.next(), after.next()) else {
        return false;
    };
    if decimal_digit(left) {
        decimal_digit(right)
            || (decimal_separator(right) && after.next().is_some_and(decimal_digit))
    } else {
        decimal_separator(left) && decimal_digit(right) && before.next().is_some_and(decimal_digit)
    }
}

pub(crate) fn keep_japanese_digits(lang: Option<&str>, line: LineBreak, word: WordBreak) -> bool {
    line != LineBreak::Anywhere
        && word != WordBreak::BreakAll
        && lang.is_some_and(|l| {
            l.split(['-', '_'])
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("ja"))
        })
        && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
}

/// 普通软换行与溢出应急换行都必须尊重的文字边界。调用方已检查字节与音节边界。
pub(crate) fn protected_script_boundary(text: &str, pos: usize, loose: bool) -> bool {
    let (Some(left), Some(right)) = (text[..pos].chars().next_back(), text[pos..].chars().next())
    else {
        return false;
    };
    (!loose
        && ((left == right
            && cjk_spacing::jlreq_char_class(left)
                == cjk_spacing::JlreqCharClass::Cl08Inseparable)
            || matches!((left, right), ('〳' | '〴', '〵'))))
        || crate::akshara::mongolian_forbids_break_or_spacing(left, right)
        || ((matches!(left, '\u{0F00}'..='\u{0FFF}') || matches!(right, '\u{0F00}'..='\u{0FFF}'))
            && crate::akshara::tibetan_allows_line_break_at(text, pos) == Some(false))
}

/// `Exact` 度量后端下的多语种规范断行边界守卫（W3C ILREQ / SEALREQ / TLREQ / MLREQ）。
///
/// 仅对文本内部偏移 `0 < pos < text.len()` 生效，且始终保留 UAX #14 强制换行（`BK/CR/LF/NL`）：
/// 1. 保护正字法音节簇（Akshara）内部不被拆碎（婆罗米系连写、缅甸闭音节、高棉 `Coeng`、
///    泰老前置元音及 `ๆ`/`ฯ` 粘连）；
/// 2. 保护传统蒙古文 `NNBS` / `MVS` / `FVS1..4` 词格后缀粘连不断行；
/// 3. 邻接藏文区（`U+0F00..=U+0FFF`）时执行 TLREQ 断行禁则（`NB-tsek` 两侧、`shad` 前、
///    音节内部均禁断）。
fn filter_exact_script_line_breaks(text: &str, breaks: &mut BTreeSet<usize>, loose: bool) {
    if crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact
        || text.is_ascii()
        || breaks.is_empty()
    {
        return;
    }
    let akshara_bounds = crate::akshara::akshara_boundaries(text);
    let lb_map = maps::line_break();
    breaks.retain(|&pos| {
        if pos == 0 || pos >= text.len() {
            return true;
        }
        if !text.is_char_boundary(pos) {
            return false;
        }
        let prev_ch = text[..pos].chars().next_back().unwrap();
        is_uax14_mandatory_break(lb_map.get(prev_ch))
            || (akshara_bounds.binary_search(&pos).is_ok()
                && !protected_script_boundary(text, pos, loose))
    });
}

/// CSS Text 3 §5.3 `line-break: anywhere`：任意扩展字素簇边界都是软换行机会，
/// 但在行尾会悬挂 / 移除的字符前不断（断在它们前面等于把它们挤到下一行行首，与悬挂矛盾）。
///
/// 依据 UAX #14 LB4–LB6 与 CSS Text 3 §4.1.3（Phase II），按 `white-space` 区分（均经 Chromium
/// `width: 0` 实测，`white-space` 取 normal / pre-line / pre-wrap / break-spaces）：
/// - `BK/CR/LF/NL` 之后必断（LB4/LB5），之前不断（LB6）；
/// - `break-spaces`：保留的空白不悬挂（§4.1.3 第 4 步例外），其余边界都可断；
/// - `pre-wrap`：保留的空白与 U+3000 无条件悬挂，其前不断；
/// - `normal` / `pre-line`：可折叠空白在行尾被移除，其前不断。行尾的悬挂段从最后一个
///   非空白内容之后开始：若这段以 U+3000 开头，整段（含其中的可折叠空白与 U+3000）悬挂、
///   段内不断；若以可折叠空白开头，Blink 在这串可折叠空白之后断行（`kAfterSpaceRun`），
///   其后的 U+3000 落到下一行行首。实测 `a␠\u{3000}\u{3000}b` 断成 `a␠|\u{3000}\u{3000}|b`，
///   `a\u{3000}␠\u{3000}b` 断成 `a\u{3000}␠\u{3000}|b`。
fn anywhere_line_break_opportunities(text: &str, white_space: WhiteSpace) -> BTreeSet<usize> {
    let lb_map = maps::line_break();

    let mut breaks: BTreeSet<usize> = grapheme_boundaries(text)
        .into_iter()
        .filter(|&pos| {
            if pos == 0 || pos > text.len() {
                return false;
            }
            if pos == text.len() {
                return true;
            }
            let (Some(prev_ch), Some(next_ch)) =
                (text[..pos].chars().next_back(), text[pos..].chars().next())
            else {
                return false;
            };
            let prev_lb = lb_map.get(prev_ch);
            let next_lb = lb_map.get(next_ch);
            if is_uax14_mandatory_break(prev_lb) {
                return true;
            }
            if is_uax14_mandatory_break(next_lb) {
                return false;
            }
            let next_is_ws = is_css_white_space(next_ch, next_lb);
            match white_space {
                WhiteSpace::BreakSpaces => true,
                WhiteSpace::PreWrap => !(next_is_ws || next_ch == IDEOGRAPHIC_SPACE),
                WhiteSpace::Normal | WhiteSpace::PreLine => {
                    if next_is_ws {
                        return false;
                    }
                    if next_ch != IDEOGRAPHIC_SPACE {
                        return true;
                    }
                    // 向前跳过紧邻的可折叠空白；跳过了至少一个且之前不是 U+3000 才可断。
                    let mut run = text[..pos]
                        .chars()
                        .rev()
                        .skip_while(|&c| is_css_white_space(c, lb_map.get(c)));
                    is_css_white_space(prev_ch, prev_lb) && run.next() != Some(IDEOGRAPHIC_SPACE)
                }
                WhiteSpace::Nowrap | WhiteSpace::Pre => false,
            }
        })
        .collect();
    filter_exact_script_line_breaks(text, &mut breaks, false);
    breaks
}

/// 仅提取 UAX #14 强制换行类（`BK | CR | LF | NL`）之后的断点（用于 `white-space: pre`）。
fn mandatory_break_opportunities(text: &str) -> BTreeSet<usize> {
    let lb_map = maps::line_break();
    grapheme_boundaries(text)
        .into_iter()
        .filter(|&pos| {
            if pos == 0 || pos > text.len() {
                return false;
            }
            if pos == text.len() {
                return true;
            }
            text[..pos]
                .chars()
                .next_back()
                .is_some_and(|prev_ch| is_uax14_mandatory_break(lb_map.get(prev_ch)))
        })
        .collect()
}

/// 保留无语言参数的断行入口。
pub fn line_break_opportunities(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
) -> BTreeSet<usize> {
    line_break_opportunities_for_lang(text, line_break, word_break, None)
}

/// break-all 下字素簇内部的断行机会：相邻两个标量的原始行断类都是 `SA` 的位置。
///
/// Chrome 的 break-all 逐个 UTF-16 码元按原始 `Line_Break` 判定类对（见 [`break_all_pair_breaks`]），
/// `SA` 后接 `SA` 可断，所以泰、老挝、缅、高棉文的依附元音、
/// 声调与隐形叠加符（`Mn`/`Mc` 但 `LB=SA`）前后都是断行机会（`น|้|ำ`、`ក|្|ក`）。原始类为 `CM`
/// 的标记不更新左侧类、作右侧也不放开，回落 ICU 后由 LB9 粘住，不在此列。
///
/// 这些机会是否真的被取用由整形结果决定（见 [`apply_overflow_cluster_floor`] 与排版的
/// `overflow_break_floor`）：Blink 溢出时只在候选偏移之后找断点，候选偏移是与行首同一 x 位置的
/// 最后一个字符，HarfBuzz 字形簇内的字符共用簇首的 x，所以宽度为 0 时簇内只剩最后一个标量前可断。
pub(crate) fn complex_break_offsets(cluster: &str) -> Vec<usize> {
    let exact = crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
    let lb = maps::line_break();
    let mut out = Vec::new();
    let mut prev_sa: Option<bool> = None;
    for (offset, ch) in cluster.char_indices() {
        let sa = lb.get(ch) == UaxLb::ComplexContext;
        if prev_sa == Some(true)
            && sa
            && (!exact || !crate::akshara::is_inside_akshara(cluster, offset))
        {
            out.push(offset);
        }
        prev_sa = Some(sa);
    }
    out
}

/// 不依赖字体时对 HarfBuzz 字形簇的近似，返回各簇的结束字节偏移（递增，末项为 `text.len()`）。
///
/// HarfBuzz 在默认簇级别（`MONOTONE_GRAPHEMES`）下按「基字 + 续接字符」合并簇：通用类别为
/// `Mn`/`Mc`/`Me` 的标记一律算续接（`_hb_glyph_info_set_unicode_props`），不理会 UAX #29 对
/// 部分缅文 `Mc`（如 U+102B、U+102C、U+1038）不属 `SpacingMark` 的例外；缅、高棉等文字的整形器
/// 再把含隐形叠加符的音节重排合并（叠加符把后一个辅音接成下标）。据此在扩展字素簇的基础上：
/// - 以组合标记开头的字素簇并入前一簇；
/// - 以隐形叠加符（`Indic_Syllabic_Category = Invisible_Stacker`）结尾的簇与后一簇合并。
///
/// 字体内的连字、零宽字形等只有真实整形才知道，排版走 `overflow_break_floor` 用实际字形位置。
pub fn fallback_glyph_cluster_ends(text: &str) -> Vec<usize> {
    let gc = maps::general_category();
    let insc = maps::indic_syllabic_category();
    let mut ends: Vec<usize> = Vec::new();
    let mut start = 0;
    for end in grapheme_boundaries(text).into_iter().filter(|&b| b > 0) {
        let grapheme = &text[start..end];
        let starts_with_mark = grapheme.chars().next().is_some_and(|ch| {
            matches!(
                gc.get(ch),
                GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
            )
        });
        let joins_previous = ends.last().is_some_and(|&prev_end| {
            starts_with_mark
                || text[..prev_end]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| insc.get(ch) == IndicSyllabicCategory::InvisibleStacker)
        });
        if joins_previous {
            *ends.last_mut().expect("已检查非空") = end;
        } else {
            ends.push(end);
        }
        start = end;
    }
    ends
}

/// 模拟每一行都溢出（`width: 0`）时 Blink 实际取用的断点，字形簇按
/// [`fallback_glyph_cluster_ends`] 近似。
///
/// Blink `ShapingLineBreaker::ShapeLine`：候选断点 `candidate_break` 取
/// `ShapeResult::CachedOffsetForPosition(行首 x + 可用宽度)`，即 x 位置不超过该值的最后一个
/// 字符；`ComputePositionData` 让同一字形簇的字符共用簇首 x，于是可用宽度只有 1 个 LayoutUnit
/// 容差时，候选断点落在行首所在字形簇的最后一个字符。溢出后改用
/// `NextBreakOpportunity(max(candidate_break, start + 1))`，簇内更早的断行机会被跳过。行从簇中间
/// 开始时，行首 x 仍是簇首 x，候选断点仍是该簇最后一个字符。
///
/// `breaks` 是 [`line_break_opportunities_with_white_space`] 的整段断行机会，原地改为实际取用的断点。
pub fn apply_overflow_cluster_floor(text: &str, breaks: &mut BTreeSet<usize>) {
    let ends = fallback_glyph_cluster_ends(text);
    let mut kept = BTreeSet::new();
    let mut start = 0;
    while start < text.len() {
        let next_char = start + text[start..].chars().next().map_or(1, char::len_utf8);
        let cluster_end = ends[ends.partition_point(|&end| end <= start)];
        let last_char = text[..cluster_end]
            .char_indices()
            .next_back()
            .map_or(start, |(offset, _)| offset);
        let Some(&found) = breaks.range(next_char.max(last_char)..).next() else {
            break;
        };
        kept.insert(found);
        start = found;
    }
    *breaks = kept;
}

#[cfg(test)]
mod shape_context_tests {
    use super::*;

    #[test]
    fn shaping_context_keeps_only_what_harfbuzz_sees() {
        assert_eq!(context_tail("abcdefg"), "cdefg");
        assert_eq!(context_tail("ab"), "ab");
        assert_eq!(context_head("abcdefg"), "abcde");
        assert_eq!(context_head("αβγδεζη"), "αβγδε");
        // 拼接两段时只复制可见的末尾 / 开头，不拼整段。
        assert_eq!(context_before("0123456789", "ab"), "789ab");
        assert_eq!(context_before("0123", "abcdefgh"), "defgh");
        assert_eq!(context_before("", ""), "");
        assert_eq!(context_after("ab", "0123456789"), "ab012");
        assert_eq!(context_after("abcdefgh", "0123"), "abcde");
        assert_eq!(context_after("ا", "بتثجحخ"), "ابتثج");
    }

    #[test]
    fn open_ended_case_features_stay_open_ended() {
        let tag = rustybuzz::ttf_parser::Tag::from_bytes(b"halt");
        let all = Feature::new(tag, 1, ..);
        assert_eq!(all.end, u32::MAX);
        // 恒等映射表：(映射后偏移, 原偏移)。
        let table: Vec<(usize, usize)> = (0..=4).map(|i| (i, i)).collect();
        let f = map_case_feature(&all, 4..8, &table, 4).expect("与本段相交");
        assert_eq!((f.start, f.end), (0, u32::MAX));
        // 有限区间 [5, 6]（含端点）换到本段 [1, 2]。
        let part = Feature::new(tag, 1, 5..7);
        let f = map_case_feature(&part, 4..8, &table, 4).expect("与本段相交");
        assert_eq!((f.start, f.end), (1, 2));
        // 不相交。
        assert!(map_case_feature(&Feature::new(tag, 1, 0..2), 4..8, &table, 4).is_none());
    }

    #[test]
    fn strong_script_at_run_start_is_not_overridden_by_previous_latin_char() {
        let arabic_font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance/fonts/files/NotoNaskhArabic-Regular.ttf");
        let mut fonts = crate::fonts::FontRegistry::new();
        if arabic_font.exists() {
            fonts.load_file("TestFont", &arabic_font).unwrap();
        } else {
            fonts
                .load_bytes(
                    "TestFont",
                    include_bytes!("../tests/corpus/assets/ahem.woff").to_vec(),
                )
                .unwrap();
        }
        let font = fonts.get("TestFont").unwrap();
        let opts = ShapeOptions {
            font_size: 16.,
            font_weight: 400,
            rtl: true,
            vertical: false,
            lang: None,
            letter_spacing: 0.,
            word_spacing: 0.,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::normal(),
        };
        let clean = shape_context_run("مرحبا", font, opts, None);
        let after_latin = shape_context_run("مرحبا", font, opts, Some('o'));
        let clean_ids: Vec<u16> = clean.glyphs.iter().map(|g| g.glyph_id).collect();
        let after_ids: Vec<u16> = after_latin.glyphs.iter().map(|g| g.glyph_id).collect();
        assert_eq!(
            clean_ids, after_ids,
            "段首强阿拉伯脚本不得被前段拉丁字符污染而失去连写"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::break_all_pair_breaks;

    /// [`break_all_pair_breaks`] 的全部 49×49 结果按「第 c 列在第 c/8 字节的 0x80>>(c%8) 位」打包后的
    /// FNV-1a 64 摘要与置位数。改写前后逐位相同的证据；摘要变了说明 break-all 断行行为变了。
    #[test]
    fn break_all_pair_set_is_unchanged() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut ones = 0u32;
        for row in 0..49 {
            let mut bytes = [0u8; 7];
            for col in 0..49 {
                if break_all_pair_breaks(row, col) {
                    bytes[col / 8] |= 0x80 >> (col % 8);
                    ones += 1;
                }
            }
            for b in bytes {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        assert_eq!((hash, ones), (0xaedc_cb58_6795_d3e1, 102));
    }

    use super::{
        apply_overflow_cluster_floor, capitalize_boundaries, capitalize_cluster,
        complex_break_offsets, fallback_glyph_cluster_ends, joins_initial_hyphen,
        segment_graphemes,
    };

    #[test]
    fn capitalize_follows_word_boundaries_in_the_original_text() {
        let capitalize = |text: &str, previous: Option<char>| -> String {
            let boundaries = capitalize_boundaries(text, previous);
            segment_graphemes(text)
                .iter()
                .map(|slice| {
                    capitalize_cluster(
                        &slice.text,
                        !boundaries.contains(&slice.byte_start),
                        Some("fr"),
                    )
                })
                .collect()
        };
        assert_eq!(capitalize("l'été d’hiver", None), "L'été D’hiver");
        assert_eq!(capitalize("e.g. foo.bar a:b", None), "E.G. Foo.Bar A:B");
        assert_eq!(
            capitalize("a'b a’b a‘b a·b a_b", None),
            "A'b A’b A‘b A·b A_b"
        );
        assert_eq!(
            capitalize(
                "ab\u{FF0E}cd ab\u{FF1A}cd ab\u{FE55}cd é\u{FF0E}\u{301}cole",
                None
            ),
            "Ab\u{FF0E}Cd Ab\u{FF1A}Cd Ab\u{FE55}Cd É\u{FF0E}\u{301}Cole"
        );
        assert_eq!(
            capitalize(
                "a\u{FE52}b a\u{2024}b a\u{FF07}b a\u{FE13}b a\u{387}b",
                None
            ),
            "A\u{FE52}b A\u{2024}b A\u{FF07}b A\u{FE13}b A\u{387}b"
        );
        assert_eq!(
            capitalize("é.\u{301}cole a:b.c", None),
            "É.\u{301}Cole A:B.C"
        );
        assert_eq!(capitalize("'ami' saint-malo", None), "'Ami' Saint-Malo");
        assert_eq!(
            capitalize("e\u{301}cole co\u{ad}de", None),
            "E\u{301}cole Co\u{ad}de"
        );
        assert_eq!(capitalize("té doux", Some('é')), "té Doux");
        assert_eq!(capitalize("été", Some('\'')), "Été");
        assert_eq!(capitalize("'été", Some('l')), "'été");
        assert_eq!(capitalize("ami", Some(' ')), "Ami");
    }

    #[test]
    fn lithuanian_case_mapping_follows_special_casing() {
        use super::apply_text_transform;
        use crate::style::TextTransform;

        for lang in ["lt", "lt-LT", "LT"] {
            let lo = |s| apply_text_transform(s, TextTransform::Lowercase, Some(lang));
            let up = |s| apply_text_transform(s, TextTransform::Uppercase, Some(lang));
            assert_eq!(lo("\u{00CC}"), "i\u{0307}\u{0300}");
            assert_eq!(lo("\u{00CD}"), "i\u{0307}\u{0301}");
            assert_eq!(lo("\u{0128}"), "i\u{0307}\u{0303}");
            assert_eq!(lo("I\u{0301}"), "i\u{0307}\u{0301}");
            assert_eq!(lo("J\u{0301}"), "j\u{0307}\u{0301}");
            assert_eq!(lo("\u{012E}\u{0301}"), "\u{012F}\u{0307}\u{0301}");
            assert_eq!(lo("I\u{0323}\u{0301}"), "i\u{0307}\u{0323}\u{0301}");
            assert_eq!(lo("IJ\u{012E}"), "ij\u{012F}");
            assert_eq!(up("i\u{0307}"), "I");
            assert_eq!(up("j\u{0307}"), "J");
            assert_eq!(up("\u{012F}\u{0307}"), "\u{012E}");
            assert_eq!(up("i\u{0307}\u{0301}"), "I\u{0301}");
            assert_eq!(up("i\u{0323}\u{0307}"), "I\u{0323}");
            assert_eq!(up("i\u{0301}\u{0307}"), "I\u{0301}\u{0307}");
            assert_eq!(capitalize_cluster("i\u{0307}", false, Some(lang)), "I");
            assert_eq!(
                capitalize_cluster("i\u{0307}\u{0301}", false, Some(lang)),
                "I\u{0301}"
            );
            assert_eq!(capitalize_cluster("j\u{0307}", false, Some(lang)), "J");
            assert_eq!(
                capitalize_cluster("i\u{0307}", true, Some(lang)),
                "i\u{0307}"
            );
        }
        // 非立陶宛语保持标准 Unicode 映射。
        assert_eq!(
            apply_text_transform("\u{00CC}", TextTransform::Lowercase, Some("en")),
            "\u{00EC}"
        );
        assert_eq!(
            apply_text_transform("i\u{0307}", TextTransform::Uppercase, Some("en")),
            "I\u{0307}"
        );
    }

    #[test]
    fn width_mapping_round_trips_unicode_wide_and_narrow_pairs() {
        use super::{to_full_width_char, to_non_full_width_char};
        let mut count = 0;
        for c in '\0'..='\u{FFFF}' {
            let wide = to_full_width_char(c);
            if wide != c {
                assert_eq!(to_non_full_width_char(wide), c);
                assert_eq!(to_full_width_char(wide), wide);
                count += 1;
            }
        }
        assert_eq!(count, 226);
        assert_eq!(
            "\u{FFA0}\u{FFA1}\u{FFC2}\u{FFDC}"
                .chars()
                .map(to_full_width_char)
                .collect::<String>(),
            "\u{3164}ㄱㅏㅣ"
        );
        assert_eq!(
            "ｶﾞﾊﾟ".chars().map(to_full_width_char).collect::<String>(),
            "カ\u{3099}ハ\u{309A}"
        );
        assert_eq!(
            "①㍍ﬃ"
                .chars()
                .map(to_non_full_width_char)
                .collect::<String>(),
            "①㍍ﬃ"
        );
    }

    #[test]
    fn full_width_and_full_size_kana_transforms() {
        use super::apply_text_transform;
        use crate::style::TextTransform;

        // ASCII 空格与可打印字符转全角（W3C css-epub-text-transform 竖排直立场景）。
        assert_eq!(
            apply_text_transform("123456abcdef !~", TextTransform::FullWidth, Some("ja")),
            "１２３４５６ａｂｃｄｅｆ\u{3000}！～"
        );
        // 半角标点、半角片假名、浊音半浊音记号。
        assert_eq!(
            apply_text_transform("｡｢｣､･ｦｧｨｩｪｫｬｭｮｯｰｱｶﾀﾅﾊﾏﾔﾗﾜﾝﾞﾟ", TextTransform::FullWidth, None),
            "。「」、・ヲァィゥェォャュョッーアカタナハマヤラワン\u{3099}\u{309A}"
        );
        // 半角货币/符号与框线箭头图形。
        assert_eq!(
            apply_text_transform(
                "¢£¬¯¦¥₩\u{FFE8}\u{FFE9}\u{FFEA}\u{FFEB}\u{FFEC}\u{FFED}\u{FFEE}",
                TextTransform::FullWidth,
                None
            ),
            "￠￡￢￣￤￥￦│←↑→↓■○"
        );
        // 汉字及非映射字符保持原样。
        assert_eq!(
            apply_text_transform("漢字あア", TextTransform::FullWidth, None),
            "漢字あア"
        );

        // 小书写平假名、小书写片假名、片假名语音扩展与半角小片假名。
        assert_eq!(
            apply_text_transform(
                "ぁぃぅぇぉっゃゅょゎゕゖ",
                TextTransform::FullSizeKana,
                Some("ja")
            ),
            "あいうえおつやゆよわかけ"
        );
        assert_eq!(
            apply_text_transform(
                "ァィゥェォッャュョヮヵヶ",
                TextTransform::FullSizeKana,
                Some("ja")
            ),
            "アイウエオツヤユヨワカケ"
        );
        assert_eq!(
            apply_text_transform(
                "ㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ",
                TextTransform::FullSizeKana,
                Some("ja")
            ),
            "クシストヌハヒフヘホムラリルレロ"
        );
        assert_eq!(
            apply_text_transform("ｧｨｩｪｫｯｬｭｮ", TextTransform::FullSizeKana, Some("ja")),
            "ｱｲｳｴｵﾂﾔﾕﾖ"
        );
        // 大字假名与非假名字符保持不变。
        assert_eq!(
            apply_text_transform("あアABC123", TextTransform::FullSizeKana, None),
            "あアABC123"
        );
    }

    /// Chrome 160 `width: 0` 实测。
    #[test]
    fn initial_hyphen_joins_al_unless_both_ascii() {
        for rest in [
            "вг",
            "éc",
            "ثم",
            "עולם",
            "§c",
            "①c",
            "ⅰc",
            "\u{378}c",
            "กขค",
            "ລາ",
            "កខ",
        ] {
            assert!(joins_initial_hyphen("-", rest), "-{rest}");
        }
        assert!(joins_initial_hyphen("\u{2010}", "éc"));
        assert!(joins_initial_hyphen("\u{2010}", "cd"));
        for rest in ["cd", "1", "١٢", "Ａc", "あい", "\u{e34}"] {
            assert!(!joins_initial_hyphen("-", rest), "-{rest}");
        }
        // U+2013 在 Unicode 16.0 起属 `HH`，与 U+2010 一样参与 LB20a；破折号 U+2014 属 `B2`。
        assert!(joins_initial_hyphen("\u{2013}", "éc"));
        assert!(!joins_initial_hyphen("\u{2014}", "éc"));
    }

    /// `prefix` 与 `rest` 拼成的文本在二者之间是否可断。
    fn breaks_between(prefix: &str, rest: &str, line_break: super::LineBreak, lang: &str) -> bool {
        let text = format!("{prefix}{rest}");
        super::line_break_opportunities_for_lang(
            &text,
            line_break,
            super::WordBreak::Normal,
            Some(lang),
        )
        .contains(&prefix.len())
    }

    /// UAX #14 LB25 按 ICU 78 `line.txt` 的正则式：前后缀只在完整数字表达式内部粘住。
    #[test]
    fn lb25_glues_affixes_only_inside_a_number_expression() {
        use super::LineBreak::Auto;
        // `CL × (PR | PO)` 要求 `CL` 前是 `NU (NU | SY | IS)*`。
        assert!(breaks_between("あ、", "+1", Auto, "ja"));
        assert!(breaks_between("文、", "$", Auto, "zh"));
        assert!(!breaks_between("1、", "+", Auto, "ja"));
        assert!(breaks_between("note)", "€", Auto, "en"));
        assert!(!breaks_between("40)", "€", Auto, "en"));
        // 数字主体内 `IS` 之后的 `PR` 同样粘住，不是数字时可断。
        assert!(!breaks_between("3.", "€", Auto, "en"));
        assert!(breaks_between("mark.", "€", Auto, "en"));
        // `(PR | PO) × OP` 要求后面接 `IS? NU`。
        assert!(breaks_between("fee€", "(net)", Auto, "en"));
        assert!(!breaks_between("fee€", "(12)", Auto, "en"));
        assert!(!breaks_between("fee€", "(.5)", Auto, "en"));
        // `SY × NU` 要求 `SY` 前是数字主体。
        assert!(breaks_between("a/", "٣", Auto, "en"));
        assert!(!breaks_between("7/", "٣", Auto, "en"));
    }

    /// Blink 快速断行表覆盖 `U+0021..=U+00FF`：含 Latin-1 的字符对逐对单独交给 ICU，不看上下文。
    #[test]
    fn latin1_pairs_use_the_context_free_fast_table() {
        use super::LineBreak::{Auto, Loose};
        // `°(` 单独两字符时 LB25 匹配不到数字，恒可断，后面接数字也一样。
        assert!(breaks_between("kiln°", "(hot)", Auto, "en"));
        assert!(breaks_between("kiln°", "(9)", Auto, "en"));
        assert!(breaks_between("cost£", "(7)", Auto, "en"));
        // 同一对字符单独求值仍受 LB24 / LB25 / LB19a / LB12a 约束。
        assert!(!breaks_between("20", "°C", Auto, "en"));
        assert!(!breaks_between("20°", "C", Auto, "en"));
        assert!(!breaks_between("a", "«b", Auto, "fr"));
        assert!(!breaks_between("a\u{a0}", "b", Auto, "fr"));
        assert!(breaks_between("a\u{85}", "b", Auto, "en"));
        // `1°` 走快速表（ICU `en`），loose 中文下也不按 `line_loose_cj.txt` 放开。
        assert!(!breaks_between("1", "°", Loose, "zh"));
        // 快速表只看两个字符：`-` 后接非 ASCII 时交回 ICU 结合上下文判定。
        assert!(!breaks_between("-", "é", Auto, "en"));
    }

    /// 每一行都溢出（`width: 0`）时，归档 Blink 后端下簇内只有字形簇最后一个标量前的断行机会被取用。
    #[test]
    fn overflow_floor_keeps_only_the_last_scalar_of_each_glyph_cluster_breakable() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::FreeType,
            || {
                let check = |parts: &[&str], lang: &str| {
                    let text = parts.concat();
                    let expected: Vec<_> = parts
                        .iter()
                        .scan(0, |end, part| {
                            *end += part.len();
                            Some(*end)
                        })
                        .collect();
                    let mut breaks = line_break_opportunities_for_lang(
                        &text,
                        LineBreak::Auto,
                        WordBreak::BreakAll,
                        Some(lang),
                    );
                    apply_overflow_cluster_floor(&text, &mut breaks);
                    assert_eq!(breaks.into_iter().collect::<Vec<_>>(), expected, "{text}");
                };
                // 同一元音单独使用、带 AA 元音和再带 asat 时，最后一个可断的附标不同：
                // UAX #29 把 AA（U+102C）、ါ（U+102B）、း（U+1038）切成新字素簇，HarfBuzz 仍按标记并入。
                check(&["တ", "ေ"], "my");
                check(&["တေ", "ာ"], "my");
                check(&["တော", "်"], "my");
                check(&["ပေ", "ါ", "င်", "း"], "my");
                check(&["ကျ", "ွ", "န", "်", "တော", "်"], "my");
                check(&["မ", "ြ", "န", "်", "မ", "ာ"], "my");
                check(&["န", "ေ", "ကေ", "ာ", "င်", "း"], "my");
                // 行从簇中间开始时行首 x 仍是簇首 x：剩下的标量各自成行。
                check(&["กิ", "้"], "th");
                check(&["น้", "ำ", "ใ", "จ", "ด", "ี"], "th");
                // 隐形叠加符把后一个辅音并入同一字形簇，叠加符前的机会被跳过。
                check(&["က\u{1039}", "က"], "my");
                check(&["ក្", "ក", "ខ្ម", "ែ", "រ"], "km");
            },
        );
    }

    /// 归档 Blink 后端下 break-all 的整段断行机会保留簇内每个 `SA` 标量前的位置
    /// （Blink 类对表 `SA` 对 `SA` 置位），取舍交给整形结果。
    #[test]
    fn break_all_reports_every_sa_scalar_boundary_inside_a_cluster() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::FreeType,
            || {
                let breaks = |text: &str| {
                    line_break_opportunities_for_lang(
                        text,
                        LineBreak::Auto,
                        WordBreak::BreakAll,
                        None,
                    )
                    .into_iter()
                    .collect::<Vec<_>>()
                };
                assert_eq!(breaks("กิ้"), ["ก".len(), "กิ".len(), "กิ้".len()]);
                assert_eq!(breaks("ក្ក"), ["ក".len(), "ក្".len(), "ក្ក".len()]);
                // 非 SA 字素簇内部（天城文连写、拉丁字母加 CM 标记）仍不可断。
                assert_eq!(breaks("स्ते"), ["स्ते".len()]);
                assert_eq!(breaks("e\u{301}"), ["e\u{301}".len()]);
            },
        );
    }

    #[test]
    fn complex_break_offsets_cover_adjacent_sa_scalars_only() {
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::FreeType,
            || {
                assert_eq!(complex_break_offsets("น้ำ"), ["น".len(), "น้".len()]);
                assert_eq!(complex_break_offsets("ក្"), ["ក".len()]);
                assert!(complex_break_offsets("ก").is_empty());
                assert!(complex_break_offsets("é").is_empty());
                assert!(complex_break_offsets("स्ते").is_empty());
            },
        );
    }

    #[test]
    fn exact_inseparable_pairs_survive_break_all_and_anywhere() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        for pair in ["——", "――", "……", "‥‥"] {
            for mode in [LineBreak::Auto, LineBreak::Strict, LineBreak::Anywhere] {
                let breaks =
                    line_break_opportunities_for_lang(pair, mode, WordBreak::BreakAll, Some("zh"));
                assert_eq!(breaks.into_iter().collect::<Vec<_>>(), [pair.len()]);
            }
        }
    }

    /// `Exact` 模式下 `break-all` 与 `line-break: anywhere` 严格保护 ILREQ / SEALREQ 音节簇完整性。
    #[test]
    fn exact_mode_preserves_ilreq_and_sealreq_akshara_in_break_all_and_anywhere() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::Exact,
            || {
                fn parts(text: &str, lb: LineBreak, wb: WordBreak) -> Vec<&str> {
                    let mut start = 0;
                    line_break_opportunities_for_lang(text, lb, wb, None)
                        .into_iter()
                        .map(|end| {
                            let seg = &text[start..end];
                            start = end;
                            seg
                        })
                        .collect()
                }

                // 单音节 SA 字素簇内部在 Exact 模式下不再拆碎。
                assert!(complex_break_offsets("น้ำ").is_empty());
                assert!(complex_break_offsets("ក្").is_empty());

                // 天城文 `क्षत्रिय` 按完整 Akshara 切分，绝不拆碎 `क्ष` 或 `त्रि`。
                assert_eq!(
                    parts("क्षत्रिय", LineBreak::Auto, WordBreak::BreakAll),
                    ["क्ष", "त्रि", "य"]
                );
                assert_eq!(
                    parts("क्षत्रिय", LineBreak::Anywhere, WordBreak::Normal),
                    ["क्ष", "त्रि", "य"]
                );

                // 缅甸文 `အင်္ဂလိပ်` 保护闭音节 `လိပ်` 与叠辅音 `င်္ဂ` 整体不断。
                assert_eq!(
                    parts("အင်္ဂလိပ်", LineBreak::Auto, WordBreak::BreakAll),
                    ["အ", "င်္ဂ", "လိပ်"]
                );
                assert_eq!(
                    parts("အင်္ဂလိပ်", LineBreak::Anywhere, WordBreak::Normal),
                    ["အ", "င်္ဂ", "လိပ်"]
                );
                assert!(!line_break_opportunities_for_lang(
                    "အင်္ဂလိပ်",
                    LineBreak::Auto,
                    WordBreak::Normal,
                    Some("my"),
                )
                .contains(&"အင်္ဂလိ".len()));

                // 泰文前置元音与 `ๆ`/`ฯ` 粘连不断；高棉文 `Coeng` 叠辅音不断。
                assert_eq!(
                    parts("เมือง", LineBreak::Auto, WordBreak::BreakAll),
                    ["เมื", "อ", "ง"]
                );
                assert_eq!(
                    parts("เมือง", LineBreak::Anywhere, WordBreak::Normal),
                    ["เมื", "อ", "ง"]
                );
                assert_eq!(
                    parts("เด็กๆ", LineBreak::Anywhere, WordBreak::Normal),
                    ["เด็", "กๆ"]
                );
                assert!(!line_break_opportunities_for_lang(
                    "เด็กๆ",
                    LineBreak::Auto,
                    WordBreak::BreakAll,
                    Some("th"),
                )
                .contains(&"เด็ก".len()));
                assert_eq!(
                    parts("หวานฯลฯ", LineBreak::Anywhere, WordBreak::Normal),
                    ["ห", "ว", "า", "นฯ", "ลฯ"]
                );
                assert_eq!(parts("ស្ត្រី", LineBreak::Auto, WordBreak::BreakAll), ["ស្ត្រី"]);
                assert_eq!(parts("ក្ក", LineBreak::Auto, WordBreak::BreakAll), ["ក្ក"]);
            },
        );
    }

    /// `Exact` 模式下藏文遵守 TLREQ：`tsek` 后可断、`NB-tsek` 两侧禁断、`shad` 不落下行首。
    #[test]
    fn exact_mode_enforces_tlreq_tibetan_line_break_rules() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::Exact,
            || {
                fn parts(text: &str, lb: LineBreak, wb: WordBreak) -> Vec<&str> {
                    let mut start = 0;
                    line_break_opportunities_for_lang(text, lb, wb, Some("bo"))
                        .into_iter()
                        .map(|end| {
                            let seg = &text[start..end];
                            start = end;
                            seg
                        })
                        .collect()
                }

                for (lb, wb) in [
                    (LineBreak::Auto, WordBreak::Normal),
                    (LineBreak::Auto, WordBreak::BreakAll),
                    (LineBreak::Anywhere, WordBreak::Normal),
                ] {
                    assert_eq!(parts("བོད་སྐད་", lb, wb), ["བོད་", "སྐད་"]);
                    assert_eq!(parts("བོད\u{0F0C}སྐད་", lb, wb), ["བོད\u{0F0C}སྐད་"]);
                    assert_eq!(parts("བོད་།", lb, wb), ["བོད་།"]);
                    assert_eq!(parts("བོད་༎", lb, wb), ["བོད་༎"]);
                    assert_eq!(parts("བོད་།སྐད་", lb, wb), ["བོད་།", "སྐད་"]);
                    assert_eq!(parts("བོད་། སྐད་", lb, wb), ["བོད་། ", "སྐད་"]);
                }
            },
        );
    }

    /// `Exact` 模式下传统蒙古文遵守 MLREQ：`NNBS` / `MVS` / `FVS` 两侧均禁止断行。
    #[test]
    fn exact_mode_enforces_mlreq_mongolian_joiner_protection() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::Exact,
            || {
                for (lb, wb) in [
                    (LineBreak::Auto, WordBreak::Normal),
                    (LineBreak::Auto, WordBreak::BreakAll),
                    (LineBreak::Anywhere, WordBreak::Normal),
                ] {
                    let nnbs = "ᠮᠣᠩᠭᠣᠯ\u{202F}ᠤᠨ";
                    let nnbs_breaks = line_break_opportunities_for_lang(nnbs, lb, wb, Some("mn"));
                    assert!(!nnbs_breaks.contains(&"ᠮᠣᠩᠭᠣᠯ".len()));
                    assert!(!nnbs_breaks.contains(&"ᠮᠣᠩᠭᠣᠯ\u{202F}".len()));

                    let mvs = "ᠪᠠᠶᠢᠨ\u{180E}ᠠ";
                    let mvs_breaks = line_break_opportunities_for_lang(mvs, lb, wb, Some("mn"));
                    assert!(!mvs_breaks.contains(&"ᠪᠠᠶᠢᠨ".len()));
                    assert!(!mvs_breaks.contains(&"ᠪᠠᠶᠢᠨ\u{180E}".len()));

                    let fvs = "ᠮᠣᠩ\u{180B}ᠭᠣᠯ";
                    let fvs_breaks = line_break_opportunities_for_lang(fvs, lb, wb, Some("mn"));
                    assert!(!fvs_breaks.contains(&"ᠮᠣᠩ".len()));
                    assert!(!fvs_breaks.contains(&"ᠮᠣᠩ\u{180B}".len()));
                }
            },
        );
    }

    #[test]
    fn fallback_glyph_clusters_merge_marks_and_stacked_consonants() {
        // UAX #29 把缅文 AA 切成新字素簇，HarfBuzz 仍把它并入前一簇。
        assert_eq!(fallback_glyph_cluster_ends("တော"), ["တော".len()]);
        // 隐形叠加符 U+1039 之后的辅音并入同簇。
        assert_eq!(
            fallback_glyph_cluster_ends("က\u{1039}ကခ"),
            ["က\u{1039}က".len(), "က\u{1039}ကခ".len()]
        );
        assert_eq!(fallback_glyph_cluster_ends("ab"), [1, 2]);
    }

    #[test]
    fn opentype_script_and_lang_tags_map_expected_values() {
        use super::{opentype_lang_tag, opentype_script_tag, script, Tag};
        assert_eq!(opentype_script_tag(script::LATIN), Tag::from_bytes(b"latn"));
        assert_eq!(
            opentype_script_tag(script::HIRAGANA),
            Tag::from_bytes(b"kana")
        );
        assert_eq!(
            opentype_script_tag(script::KATAKANA),
            Tag::from_bytes(b"kana")
        );
        assert_eq!(opentype_script_tag(script::HAN), Tag::from_bytes(b"hani"));
        assert_eq!(
            opentype_script_tag(script::COMMON),
            Tag::from_bytes(b"DFLT")
        );
        assert_eq!(opentype_lang_tag("ja"), Some(Tag::from_bytes(b"JAN ")));
        assert_eq!(opentype_lang_tag("zh-CN"), Some(Tag::from_bytes(b"ZHS ")));
        assert_eq!(opentype_lang_tag("zh-HK"), Some(Tag::from_bytes(b"ZHH ")));
        assert_eq!(opentype_lang_tag("tr"), Some(Tag::from_bytes(b"TRK ")));
        assert_eq!(opentype_lang_tag("en"), None);
    }

    #[test]
    #[ignore = "需要本地锁定字体 conformance/fonts/files/NotoSansJP.ttf"]
    fn variable_font_gpos_kern_preserves_fractional_variation_deltas() {
        use super::{shape_run, Feature, FontRegistry, ShapeOptions, Tag};
        let font_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance/fonts/files/NotoSansJP.ttf");
        let mut fonts = FontRegistry::new();
        fonts
            .load_file("FL Noto Sans JP", &font_path)
            .expect("加载 NotoSansJP.ttf 失败");
        let font = fonts.get("FL Noto Sans JP").expect("字体已注册");

        // wght=400 相对默认轴 100 的 GPOS PairPos 含小数变化量（如 ce、e-）；
        // 1000 px 下 1 设计单位 = 1.0 px，补回小数残差后不应全部是整数。
        let base_opts = ShapeOptions {
            font_size: 1000.0,
            font_weight: 400,
            rtl: false,
            vertical: false,
            lang: Some("ja"),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::normal(),
        };
        let run_400 = shape_run("space-all", font, base_opts);
        let has_fractional_400 = run_400
            .glyphs
            .iter()
            .any(|g| (g.x_advance - g.x_advance.round()).abs() > 0.05);
        assert!(
            has_fractional_400,
            "wght=400 下应保留 GPOS Device::Variation 的小数前进量：{:?}",
            run_400
                .glyphs
                .iter()
                .map(|g| g.x_advance)
                .collect::<Vec<_>>()
        );

        // 显式关闭 kern=0 时不应再施加 GPOS 字距小数残差。
        let no_kern = [Feature::new(Tag::from_bytes(b"kern"), 0, ..)];
        let run_no_kern = shape_run(
            "space-all",
            font,
            ShapeOptions {
                extra_features: &no_kern,
                ..base_opts
            },
        );
        assert!(
            run_no_kern
                .glyphs
                .iter()
                .all(|g| (g.x_advance - g.x_advance.round()).abs() < 1e-6),
            "kern=0 时不应包含 PairPos 小数残差"
        );
    }

    #[test]
    #[ignore = "需要本地锁定字体 conformance/fonts/files/NotoSansHebrew.ttf"]
    fn variable_font_pairpos_format1_applies_full_variation_delta_in_internal_order() {
        use super::{shape_run, FontRegistry, ShapeOptions};
        let font_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance/fonts/files/NotoSansHebrew.ttf");
        let mut fonts = FontRegistry::new();
        fonts
            .load_file("FL Noto Sans Hebrew", &font_path)
            .expect("加载 NotoSansHebrew.ttf 失败");
        let font = fonts.get("FL Noto Sans Hebrew").expect("字体已注册");

        // 默认轴为 wght=100。PairPos Format 1 的 ר→פ 在默认主轴上字距为 0，全部来自
        // Device::Variation（wght=400 下 −11.25）；ל→פ 为 −20 + 4.25。期望值为 fontTools
        // 在 wght=400 下算出的首字形前进量（ר 523、ל 522 设计单位，1000 px 下 1 单位 = 1 px）。
        let opts = |rtl: bool| ShapeOptions {
            font_size: 1000.0,
            font_weight: 400,
            rtl,
            vertical: false,
            lang: Some("he"),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::normal(),
        };
        let advances = |text: &str, rtl: bool| -> Vec<f64> {
            shape_run(text, font, opts(rtl))
                .glyphs
                .iter()
                .map(|g| g.x_advance)
                .collect()
        };
        for (text, reversed, first_advance) in [("רפ", "פר", 511.75), ("לפ", "פל", 505.75)]
        {
            // RTL 输出为视觉顺序，逻辑首字形在末尾。
            assert_eq!(
                advances(text, true).last().copied(),
                Some(first_advance),
                "{text:?} rtl"
            );
            // 强制 LTR 时 HarfBuzz 倒转字素后仍按 RTL 整形（hb_ensure_native_direction），
            // 字形与前进量应与倒序文本的 RTL 整形逐一相同。
            assert_eq!(
                advances(text, false),
                advances(reversed, true),
                "{text:?} 强制 LTR"
            );
        }
    }

    #[test]
    fn blink_ascii_fast_break_matches_chromium_rules() {
        use super::{line_break_opportunities_for_lang, LineBreak, WordBreak};

        let join = |s: &str, wb: WordBreak| -> String {
            let breaks = line_break_opportunities_for_lang(s, LineBreak::Auto, wb, Some("en"));
            let mut out = String::new();
            let mut prev = 0;
            for b in breaks {
                if b > prev && b <= s.len() {
                    if !out.is_empty() {
                        out.push('|');
                    }
                    out.push_str(&s[prev..b]);
                    prev = b;
                }
            }
            out
        };

        // 字母/数字后的 `-` 与数字之间可断，前导或负号语境不断。
        assert_eq!(join("HK-2026", WordBreak::Normal), "HK-|2026");
        assert_eq!(join("a-2026", WordBreak::Normal), "a-|2026");
        assert_eq!(join("1-2026", WordBreak::Normal), "1-|2026");
        assert_eq!(join("-2026", WordBreak::Normal), "-2026");
        assert_eq!(join("$-2026", WordBreak::Normal), "$-2026");
        assert_eq!(join("(-2026)", WordBreak::Normal), "(-2026)");
        assert_eq!(join("a -2026", WordBreak::Normal), "a |-2026");
        assert_eq!(join("中-2026", WordBreak::Normal), "中-2026");

        // `/` 后在常规与 keep-all 模式下不断行；break-all 仍可按字断行。
        assert_eq!(
            join("slash/separated/tokens", WordBreak::Normal),
            "slash/separated/tokens"
        );
        assert_eq!(join("a/b/c", WordBreak::KeepAll), "a/b/c");
        assert_eq!(join("a/b", WordBreak::BreakAll), "a/|b");

        // FillAscii 常规兼容断点。
        assert_eq!(join("well-known", WordBreak::Normal), "well-|known");
        assert_eq!(join("a?b", WordBreak::Normal), "a?|b");
        assert_eq!(join("](", WordBreak::Normal), "]|(");
        assert_eq!(join("a(b", WordBreak::Normal), "a(b");
    }
}

/// 使用 ICU4X（含 ICU 东南亚词典数据）计算逻辑文本中所有允许断行的字节边界集合，
/// 并在断点层面按 UAX #14（Unicode 15.1+ LB19/LB19a）、CSS Text 3 §5.2/§5.3 及 ICU4C CJ 规则修正
/// （默认 `white-space: normal`）。
pub fn line_break_opportunities_for_lang(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> BTreeSet<usize> {
    line_break_opportunities_with_white_space(
        text,
        line_break,
        word_break,
        WhiteSpace::Normal,
        lang,
    )
}

/// Blink 快速断行表的码位范围（`character_property_data_generator.cc` 的 `LineBreakData`：
/// `kMinChar = '!'`、`kMaxChar = 0xFF`）。
const FAST_LINE_BREAK_MIN: char = '!';
const FAST_LINE_BREAK_MAX: char = '\u{FF}';

/// 对齐 Blink `LazyLineBreakIterator::ShouldBreakFast` 与构建期生成的 `kFastLineBreakTable`。
///
/// 该表覆盖 `U+0021..=U+00FF` 的全部字符对，两字符都落在表内时直接按表判定，不再交给 ICU：
/// - 两侧都是 ASCII（`0x21..=0x7F`）时按 `LineBreakData::FillAscii` 的兼容性规则。特别处理
///   `-` 后接数字（仅当 `-` 前一字符为 ASCII 字母或数字时允许断，如 `HK-2026`、`1-2026`；
///   `-2026`、`$-2026`、`(-2026)`、`中-2026` 均不断）以及 `/` 后在常规模式下不断行；
/// - 至少一侧是 Latin-1（`0x80..=0xFF`）时按 `LineBreakData::FillFromIcu`：对两字符串单独
///   运行 ICU `en` 行断行器取 `isBoundary(1)`（见 [`icu_isolated_pair_breaks`]），不看更远的
///   上下文。例如 `°(` 恒可断，即使后面接数字；
/// - `-` 后接非 ASCII 字符时 Blink 返回 `kUnknown`，交回 ICU 结合上下文判定。
///
/// 返回 `None` 表示不在快表范围内（低于 `U+0021` 的控制字符与空格另有处理，这里不建模）。
fn blink_fast_break(prev_prev: Option<char>, left: char, right: char) -> Option<bool> {
    let in_table = |ch: char| (FAST_LINE_BREAK_MIN..=FAST_LINE_BREAK_MAX).contains(&ch);
    if !in_table(left) || !in_table(right) {
        return None;
    }
    if left == '-' && !right.is_ascii() {
        return None;
    }
    if !left.is_ascii() || !right.is_ascii() {
        return Some(icu_isolated_pair_breaks(left, right));
    }
    if left == '-' {
        if right.is_ascii_digit() {
            return Some(prev_prev.is_some_and(|c| c.is_ascii_alphanumeric()));
        }
        return Some(!matches!(
            right,
            '$' | '!' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'
        ));
    }
    if left == '?' {
        return Some(!matches!(
            right,
            '!' | '"' | '\'' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'
        ));
    }
    if matches!(right, '(' | '<' | '[' | '{') {
        return Some(!matches!(
            left,
            '$' | '\''
                | '('
                | '/'
                | '0'..='9'
                | '<'
                | '@'
                | 'A'..='Z'
                | '['
                | '^'..='`'
                | 'a'..='z'
                | '{'
                | '\x7F'
        ));
    }
    Some(false)
}

fn fast_break_at(text: &str, pos: usize) -> Option<bool> {
    let before = text.get(..pos)?;
    let after = text.get(pos..)?;
    let left = before.chars().next_back()?;
    let right = after.chars().next()?;
    let prev_prev = before[..before.len() - left.len_utf8()].chars().next_back();
    blink_fast_break(prev_prev, left, right)
}

/// Blink `LineBreakData::FillFromIcu`：把 `left`、`right` 两个字符单独组成字符串，交给 ICU `en`
/// 行断行器（`line.txt`）判定二者之间是否为边界。
///
/// 两字符串里没有更远的上下文：`sot` 紧接 `left`、`eot` 紧接 `right`。按同一套 UAX #14 规则
/// 求值（`line.txt` 与 `line_normal.txt` 只在 `CJ` 上不同，Latin-1 中没有 `CJ`）：
/// - LB4 / LB5：`left` 为强制换行类（U+0085 NEL）时必断；
/// - LB9：`right` 为组合标记（C1 控制字符属 `CM`）时并入 `left`，不是边界；
/// - LB10：开头孤立的 `CM` 按 `AL` 处理（[`collect_lb_units`] 已实现）；
/// - 其余规则由 [`allow_break_at`] 求值，LB25 按 ICU 78 正则式（[`blocked_by_lb25`]）。
fn icu_isolated_pair_breaks(left: char, right: char) -> bool {
    let mut pair = String::with_capacity(left.len_utf8() + right.len_utf8());
    pair.push(left);
    pair.push(right);
    let units = collect_lb_units(&pair, LineBreakProfile::Strict, WordBreak::Normal);
    if units.len() < 2 {
        return false;
    }
    if is_uax14_mandatory_break(units[0].eff_lb) {
        return true;
    }
    allow_break_at(&units, 1, LineBreakProfile::Strict, WordBreak::Normal)
}

/// 同 [`line_break_opportunities`]，并按 CSS Text 3 `white-space` 调整：`nowrap` 只保留文本末尾，
/// `pre` 只保留强制换行，`line-break: anywhere` 下按 [`anywhere_line_break_opportunities`]
/// 区分悬挂空白。其余 `line-break` 取值不受 `white-space` 影响（`break-spaces` 在空白后追加的
/// 断点未建模）。
pub fn line_break_opportunities_with_white_space(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    white_space: WhiteSpace,
    lang: Option<&str>,
) -> BTreeSet<usize> {
    if text.is_empty() {
        return BTreeSet::new();
    }

    match white_space {
        WhiteSpace::Nowrap => return BTreeSet::from([text.len()]),
        WhiteSpace::Pre => return mandatory_break_opportunities(text),
        _ => {}
    }

    let profile = resolve_line_break_profile(line_break, lang);

    if profile == LineBreakProfile::Anywhere {
        return anywhere_line_break_opportunities(text, white_space);
    }

    // 底盘使用 ICU4X 1.5：仅启用 Strict/Normal（保持 ja_zh = false 规避 1.5 对 OP/QU 短路与
    // loose IN 漏检左值的缺陷）；`word-break: break-all` 经 `compute_effective_lb` 按 CSS Text 3
    // §5.2 语义将 AL/HL/NU 与原始类 SA 映射为 ID，既避开 ICU4X 1.5 仅改写左操作数及 Strict+BreakAll
    // 误改 CJ 的缺陷，又完整覆盖 `a|(`、`0|$`、`,|b`、`°|C` 等双侧规则。
    let mut opts = LineBreakOptions::default();
    opts.strictness = if profile == LineBreakProfile::Strict {
        LineBreakStrictness::Strict
    } else {
        LineBreakStrictness::Normal
    };
    // ICU4X 1.5 的 KeepAll 同时抑制 HY 和 ID（含 emoji）旁的合法断点。
    // 保留普通分词，在 LB9 折叠后按字母、数字类别抑制词内断点。
    opts.word_option = LineBreakWordOption::Normal;
    opts.ja_zh = false;

    let segmenter = LineSegmenter::new_dictionary_with_options(opts);
    let mut breaks: BTreeSet<usize> = segmenter
        .segment_str(text)
        .filter(|&pos| pos > 0 && pos <= text.len())
        .collect();

    if word_break != WordBreak::BreakAll {
        dictbe::dictionary_breaks(text, &mut breaks);
    }
    let units = collect_lb_units(text, profile, word_break);
    // break-all 回落到普通规则时使用的行断单元（按需建立）。
    let mut normal_units: Option<Vec<LbUnit>> = None;
    for i in 1..units.len() {
        let left = units[i - 1];
        let right = units[i];
        let pos = right.byte_start;
        // Blink `NextBreakablePosition`（`BreakSpaceType::kAfterSpaceRun`）在可断空格串之后
        // 无条件返回断点，不经 ICU。ICU4X 按 LB13 会把空格与随后的标点粘在一起，按 LB14 /
        // LB15 / LB16 / LB17 会把 `( `、`“ (`、`) ゃ`、`— —` 与后文粘在一起，这里统一恢复。
        if left.raw_lb == UaxLb::Space
            && right.raw_lb != UaxLb::Space
            && matches!(white_space, WhiteSpace::Normal | WhiteSpace::PreLine)
        {
            breaks.insert(pos);
            continue;
        }
        // ICU4X 的词典在 SA 字串末尾额外报告一个边界。LB7 不允许在空格前断行。
        if left.raw_lb == UaxLb::ComplexContext && right.raw_lb == UaxLb::Space {
            breaks.remove(&pos);
            continue;
        }
        // Blink `NextBreakablePosition` 的判定顺序：快速断行表（`U+0021..=U+00FF`，见
        // blink_fast_break）可断即断；break-all 再查类对表，置位处无条件断行；快速表判为不可断的
        // 不再交给 ICU。
        let fast = fast_break_at(text, pos);
        if fast == Some(true) {
            breaks.insert(pos);
            continue;
        }
        if word_break == WordBreak::BreakAll && break_all_table_breaks(left, right, profile) {
            breaks.insert(pos);
            continue;
        }
        if fast == Some(false) {
            breaks.remove(&pos);
            continue;
        }
        if word_break != WordBreak::BreakAll && right.base_char.is_ascii_alphanumeric() {
            // Blink 在 ASCII 路径、单词与表达式中不在斜杠和感叹号后换行。
            if matches!(left.base_char, '/' | '!') {
                breaks.remove(&pos);
                continue;
            }
            if matches!(left.base_char, '-' | '?')
                && i >= 2
                && units[i - 2].base_char.is_ascii_alphanumeric()
            {
                breaks.insert(pos);
                continue;
            }
        }
        if word_break == WordBreak::KeepAll {
            // ICU4X 直接按 ID 禁断时会把 emoji 当成文字。按类别区分符号和字母，
            // 但保留肤色修饰符与 ZWJ 序列的约束。
            if is_letter_or_number(left.gc)
                && is_letter_or_number(right.gc)
                && left.raw_lb != UaxLb::ComplexContext
                && right.raw_lb != UaxLb::ComplexContext
            {
                breaks.remove(&pos);
                continue;
            }
            if !left.ends_with_zwj
                && is_ideographic_or_hangul(left.eff_lb)
                && !is_letter_or_number(left.gc)
                && right.eff_lb == UaxLb::Alphabetic
            {
                breaks.insert(pos);
                continue;
            }
        }
        // Chrome 的 break-all 不改写行断类：只在 [`break_all_pair_breaks`] 放开的类对之间
        // 额外断行，其余回落到普通 ICU 规则。右侧为 SA 只在部分左类后放开，如 `.`（IS）、`%`（PO）后接 SA 时按普通规则判定：
        // SA 经 LB1 归为 AL，LB29 / LB24 不断。
        if word_break == WordBreak::BreakAll
            && right.raw_lb == UaxLb::ComplexContext
            && !right.is_sa_mark()
            && !break_all_table_breaks(left, right, profile)
        {
            let normal = normal_units
                .get_or_insert_with(|| collect_lb_units(text, profile, WordBreak::Normal));
            if let Ok(j) = normal.binary_search_by_key(&pos, |unit| unit.byte_start) {
                if allow_break_at(normal, j, profile, WordBreak::Normal) {
                    breaks.insert(pos);
                } else {
                    breaks.remove(&pos);
                }
                continue;
            }
        }
        if !boundary_needs_rule_override(&units, i, profile, word_break) {
            continue;
        }
        if allow_break_at(&units, i, profile, word_break) {
            breaks.insert(pos);
        } else {
            breaks.remove(&pos);
        }
    }

    // UAX #14 LB20a（ICU 78 `line_normal.txt`：`^($HY | $HH) $CM* ($ALPlus | $HL)` 及 GL、
    // `CB $CM* ZWJ`、`OP SP+`、LB15a 引号后空格之后的同类规则，ICU4X 1.5 未实现）：ICU 在连字符
    // 前给出断点（段首、空格、ZW、强制换行之后）或连字符前是 GL、`CB ZWJ` 时，连字符不与后面的
    // 字母分开。ICU 另列 `OP SP+` 与 LB15a 两条，是因为那里空格后不断行、`^` 不成立；这里凡空格
    // 都已按「连字符前有断点」计入，两条规则自然被覆盖，不必再判。break-all 下由 Blink 类对表
    // 额外给出的连字符前断点不经 ICU，ICU 只在它自己的文本起点（即行首）对这类连字符应用此规则，
    // 由排版在行首单独处理（见 `joins_initial_hyphen`）。
    for i in 0..units.len().saturating_sub(1) {
        let hyphen = units[i];
        let icu_break_before = i == 0
            || matches!(
                units[i - 1].raw_lb,
                UaxLb::Space
                    | UaxLb::ZWSpace
                    | UaxLb::MandatoryBreak
                    | UaxLb::CarriageReturn
                    | UaxLb::LineFeed
                    | UaxLb::NextLine
            )
            || (word_break != WordBreak::BreakAll && breaks.contains(&hyphen.byte_start));
        // `CB $CM* ZWJ`：LB8a 不在 ZWJ 后断行，ICU 单列此条（CM / ZWJ 已按 LB9 并入前一单元）。
        let preceded = icu_break_before
            || units[i - 1].raw_lb == UaxLb::Glue
            || (units[i - 1].raw_lb == UaxLb::ContingentBreak && units[i - 1].ends_with_zwj);
        let after = units[i + 1].byte_start;
        if preceded && joins_initial_hyphen(&text[hyphen.byte_start..], &text[after..]) {
            breaks.remove(&after);
        }
    }

    // break-all 的类对表也会在天城文连写、emoji 序列等字素簇内部给出断点（如虚拉马后的辅音），
    // 排版的行内项以字素簇为单位，不能在这些位置断开，这里只保留簇内相邻两标量都是 `SA` 的
    // 机会（见 complex_break_offsets）。它们在窄行里是否被取用取决于字形簇，由排版按整形结果
    // 判定（`overflow_break_floor`），不在这里按字素猜测。
    if word_break == WordBreak::BreakAll && !text.is_ascii() {
        let mut start = 0;
        for end in grapheme_boundaries(text).into_iter().skip(1) {
            let cluster = &text[start..end];
            let keep = complex_break_offsets(cluster);
            for (offset, _) in cluster.char_indices().skip(1) {
                if !keep.contains(&offset) {
                    breaks.remove(&(start + offset));
                }
            }
            start = end;
        }
    }
    filter_exact_script_line_breaks(text, &mut breaks, line_break == LineBreak::Loose);
    if keep_japanese_digits(lang, line_break, word_break) {
        breaks.retain(|&pos| !numeric_boundary(text[..pos].chars().rev(), text[pos..].chars()));
    }
    breaks
}

/// 新行从 `line_start` 开始时，按 Blink 的行首上下文修正其后的词典断点。
///
/// Blink `LineBreaker` 在每行开头调用 `LazyLineBreakIterator::SetStartOffset`（min-content 的
/// `HandleTextForFastMinContent` 也在每个断点处这样做），ICU 断行器只看到行首之后的文本，
/// 行首所在的词典段因此从行首重新切分。泰、老挝、缅甸、高棉文按 ICU `dictbe.cpp` 的四个
/// 词典引擎建模（见 `text/dictbe.rs`）；`line-break: anywhere` 与 `word-break: break-all`
/// 不走词典，保持不变。
///
/// `breaks` 应是按同一组 `line-break` / `word-break` 求出的整段断点（逐元素样式过滤之前）；
/// 返回断点可能改变的字节区间，调用方据此只对这一段重新应用逐元素过滤。
pub fn resegment_dictionary_at_line_start(
    text: &str,
    line_start: usize,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
    breaks: &mut BTreeSet<usize>,
) -> Option<std::ops::Range<usize>> {
    if word_break == WordBreak::BreakAll
        || resolve_line_break_profile(line_break, lang) == LineBreakProfile::Anywhere
    {
        return None;
    }
    let changed = dictbe::resegment_from(text, line_start, breaks);
    if changed.is_some() {
        filter_exact_script_line_breaks(text, breaks, line_break == LineBreak::Loose);
    }
    changed
}

/// 单个整形后的字形及其归属的字符字节偏移。
#[derive(Debug, Clone)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    /// 对应输入 `run_text` 里的 UTF-8 字节偏移（HarfBuzz cluster）。
    pub cluster_byte: usize,
    pub x_advance: f64,
    pub y_advance: f64,
    pub x_offset: f64,
    pub y_offset: f64,
    /// 合成小型大写的字形以缩小后的字号整形（Blink `SmallCapsFontData`），绘制时需用此字号；
    /// `None` 表示沿用元素字号。
    pub synthetic_size: Option<f64>,
    /// HarfBuzz `HB_GLYPH_FLAG_UNSAFE_TO_BREAK`（含 `HanKerning` / `text-autospace` 跨边界依赖）：
    /// 为真时不能在该字形前直接切分整形结果，需退回前一个安全点重整形行尾。
    pub unsafe_to_break: bool,
}

impl ShapedGlyph {
    /// 竖排无 VORG 的 TrueType 字体用实例化墨迹上界修正原点。正文与列表标记共用。
    pub(crate) fn vertical_origin(
        &self,
        face: Option<&rustybuzz::ttf_parser::Face<'_>>,
        glyph_size: f64,
    ) -> f64 {
        face.and_then(|face| {
            let id = rustybuzz::ttf_parser::GlyphId(self.glyph_id);
            let design = face.tables().glyf?.bbox(id)?;
            let instance = face.glyph_bounding_box(id)?;
            let scale = glyph_size / f64::from(face.units_per_em());
            // 在字体设计单位中先扣掉原始顶边，避免 16.16 的截断误差
            // 使恰好半个像素的上边距在最终绘制时落入相邻像素。
            let offset = (-self.y_offset / scale).round() - f64::from(design.y_max);
            Some((f64::from(instance.y_max) * scale).ceil() + offset * scale)
        })
        .unwrap_or(-self.y_offset)
    }

    /// 取当前排版行进轴上的正向前进距离（水平取 `x_advance`，竖排取 `-y_advance`）。
    #[inline]
    pub fn inline_advance(&self, vertical: bool) -> f64 {
        if vertical {
            -self.y_advance
        } else {
            self.x_advance
        }
    }
}

/// 一次整形的结果（视觉顺序排列）。
#[derive(Debug, Clone)]
pub struct ShapedRun {
    pub font_family: String,
    pub total_advance: f64,
    pub glyphs: Vec<ShapedGlyph>,
}

impl ShapedRun {
    /// 结构体本身加字形数组与族名的字节数估计（整形缓存按字节封顶用）。
    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.font_family.len()
            + self.glyphs.len() * std::mem::size_of::<ShapedGlyph>()
    }
}

/// `shape_run` 参数集合。
#[derive(Debug, Clone, Copy)]
pub struct ShapeOptions<'a> {
    pub font_size: f64,
    pub font_weight: u16,
    pub rtl: bool,
    pub vertical: bool,
    pub lang: Option<&'a str>,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub han_kerning: bool,
    pub prev_char: Option<char>,
    pub next_char: Option<char>,
    pub extra_features: &'a [Feature],
    /// 元素的 OpenType 特性属性（font-variant-*、font-feature-settings 等）与书写模式上下文。
    pub font: crate::font_features::FontContext<'a>,
}

/// 按 Blink `HanKerning::GetCharType` 判定字符的标点挤压类别：原始类别见
/// [`cjk_spacing::han_kerning_char_type`]，句读 / 冒号 / 分号 / 弯引号再按字体字形边界解析。
fn classify_han_punct(ch: char, data: &HanKerningFontData) -> HanPunctClass {
    use cjk_spacing::HanKerningCharType as Raw;
    match cjk_spacing::han_kerning_char_type(ch) {
        Raw::Other => HanPunctClass::Other,
        Raw::Open => HanPunctClass::Open,
        Raw::Close => HanPunctClass::Close,
        Raw::Middle => HanPunctClass::Middle,
        Raw::OpenNarrow => HanPunctClass::OpenNarrow,
        Raw::CloseNarrow => HanPunctClass::CloseNarrow,
        Raw::Dot => data.type_for_dot,
        Raw::Colon => data.type_for_colon,
        Raw::Semicolon => data.type_for_semicolon,
        Raw::OpenQuote => {
            if data.is_quote_fullwidth {
                HanPunctClass::Open
            } else {
                HanPunctClass::OpenNarrow
            }
        }
        Raw::CloseQuote => {
            if data.is_quote_fullwidth {
                HanPunctClass::Close
            } else {
                HanPunctClass::CloseNarrow
            }
        }
    }
}

/// 行末超宽时才允许压缩收尾标点，不影响同段中仍放得下的全宽标点。
pub(crate) fn allows_end_trim(ch: char, font: &LoadedFont, opts: ShapeOptions<'_>) -> bool {
    // 行尾空间不足时，Chromium 可压缩闭括号。句读点仅参与相邻标点挤压，
    // 即使字体提供 halt，也不因此额外增加一个能装下句读点的断行机会。
    // 字体没有 halt / vhal 时 Blink 不做 HanKerning，也就无从压缩。
    // 句读点、冒号、分号即使按字体归为 Close 类，也只参与相邻挤压，不作为行尾压缩对象。
    // Blink `ShapingLineBreaker` 只对 `MaybeHanKerningClose`（闭括号与闭弯引号）尝试行末挤压，
    // 句读、冒号、分号的原始类别不在其中。
    let data = font.han_kerning_data(opts.vertical, opts.lang);
    data.has_alternate_spacing
        && cjk_spacing::maybe_han_kerning_close(ch)
        && classify_han_punct(ch, &data) == HanPunctClass::Close
}

/// Blink `HanKerning::ShouldKern`：开标点前接开/居中/闭/窄开标点时挤压自身。
#[inline]
fn should_kern_open(cur: HanPunctClass, prev: HanPunctClass) -> bool {
    cur == HanPunctClass::Open
        && matches!(
            prev,
            HanPunctClass::Open
                | HanPunctClass::Middle
                | HanPunctClass::Close
                | HanPunctClass::OpenNarrow
        )
}

/// Blink `HanKerning::ShouldKernLast`：闭标点后接闭/居中/窄闭标点时挤压自身。
#[inline]
fn should_kern_close(next: HanPunctClass, cur: HanPunctClass) -> bool {
    cur == HanPunctClass::Close
        && matches!(
            next,
            HanPunctClass::Close | HanPunctClass::Middle | HanPunctClass::CloseNarrow
        )
}

/// Blink `IsSpaceForRubyOverhang`：一般类别为 `Zs`（空格分隔符，含 U+3000 与 U+00A0）。
pub(crate) fn is_space_for_ruby_overhang(ch: char) -> bool {
    maps::general_category().get(ch) == GeneralCategory::SpaceSeparator
}

/// Blink `MaybeHanKerningOpenOrCloseFast`：只按码位范围粗筛开 / 闭标点。
fn maybe_han_kerning_open_or_close_fast(ch: char) -> bool {
    ('\u{2018}'..='\u{301F}').contains(&ch) || ('\u{FF08}'..='\u{FF60}').contains(&ch)
}

/// Blink 字符属性表 `SetHanKerning` 的 `[[:blk=CJK_Symbols:][:ea=F:]]`。
fn is_cjk_symbols_or_fullwidth(ch: char) -> bool {
    ('\u{3000}'..='\u{303F}').contains(&ch)
        || maps::east_asian_width().get(ch) == EastAsianWidth::Fullwidth
}

/// Blink `unicode::MaybeHanKerningOpen`：不看字体时可能属于 `kOpen` / `kOpenQuote` 的字符。
pub(crate) fn maybe_han_kerning_open(ch: char) -> bool {
    maybe_han_kerning_open_or_close_fast(ch)
        && (matches!(ch, '\u{2018}' | '\u{201C}')
            || (is_cjk_symbols_or_fullwidth(ch)
                && maps::general_category().get(ch) == GeneralCategory::OpenPunctuation))
}

/// Blink `unicode::MaybeHanKerningClose`：不看字体时可能属于 `kClose` / `kCloseQuote` 的字符。
/// 句读点、冒号、分号属于 `kDot` / `kColon` / `kSemicolon`，不在其内。
pub(crate) fn maybe_han_kerning_close(ch: char) -> bool {
    maybe_han_kerning_open_or_close_fast(ch)
        && (matches!(ch, '\u{2019}' | '\u{201D}')
            || (is_cjk_symbols_or_fullwidth(ch)
                && maps::general_category().get(ch) == GeneralCategory::ClosePunctuation))
}

/// Blink `unicode::MaybeHanKerningMiddle`：U+3000、U+00B7、U+2027、U+30FB。
pub(crate) fn maybe_han_kerning_middle(ch: char) -> bool {
    matches!(ch, '\u{3000}' | '\u{00B7}' | '\u{2027}' | '\u{30FB}')
}

/// Blink `CanTrimHanKerningOpen`（`ruby_utils.cc`）：开标点可去掉前半个字宽。
/// `full_width` 为该字形前进宽度是否大于字号的 0.9 倍（`IsFullWidthGlyph`）；`prev` 为段落
/// 文本里的前一字符（`None` 表示段首）；`space_all` 为 `text-spacing-trim: space-all`。
pub(crate) fn can_trim_han_kerning_open(
    ch: char,
    prev: Option<char>,
    full_width: bool,
    data: &HanKerningFontData,
    space_all: bool,
) -> bool {
    if !maybe_han_kerning_open(ch) || !full_width {
        return false;
    }
    let Some(prev) = prev else {
        return true;
    };
    space_all || !should_kern_open(classify_han_punct(ch, data), classify_han_punct(prev, data))
}

/// Blink `CanTrimHanKerningClose`（`ruby_utils.cc`）：闭标点可去掉后半个字宽。
/// `next` 为段落文本里的后一字符（`None` 表示段末），其余参数同 [`can_trim_han_kerning_open`]。
pub(crate) fn can_trim_han_kerning_close(
    ch: char,
    next: Option<char>,
    full_width: bool,
    data: &HanKerningFontData,
    space_all: bool,
) -> bool {
    if !maybe_han_kerning_close(ch) || !full_width {
        return false;
    }
    let Some(next) = next else {
        return true;
    };
    space_all || !should_kern_close(classify_han_punct(next, data), classify_han_punct(ch, data))
}

type FacePoolKey = (usize, u32, u16, usize);
type FacePoolMap<'a> = std::collections::HashMap<FacePoolKey, Option<rustybuzz::Face<'a>>>;

/// 布局期间复用的已解析 `rustybuzz::Face` 池（全安全代码、零 `unsafe`）。
///
/// 解析大字体（如 9.6 MB NotoSansJP）的 GSUB/GPOS 表约需 450 µs；在整次布局期间按
/// `(字体字节指针, face_index, 字重, 实例指针)` 复用已解析的 `Face`，冷启动整形速度提升一个数量级。
#[derive(Default)]
pub(crate) struct FacePool<'a> {
    faces: std::cell::RefCell<FacePoolMap<'a>>,
}

impl<'a> FacePool<'a> {
    pub(crate) fn with_face<R>(
        &self,
        font: &'a LoadedFont,
        weight: u16,
        f: impl FnOnce(&rustybuzz::Face<'a>) -> R,
    ) -> Option<R> {
        let key = (
            std::sync::Arc::as_ptr(&font.data) as usize,
            font.face_index,
            weight,
            font.instance
                .as_deref()
                .map_or(0, |i| i as *const _ as usize),
        );
        if !self.faces.borrow().contains_key(&key) {
            let parsed = font.rustybuzz_face(weight);
            self.faces.borrow_mut().insert(key, parsed);
        }
        let map = self.faces.borrow();
        map.get(&key)?.as_ref().map(f)
    }
}

/// 粗筛可能触发 HanKerning（`Open`/`Close`/`Dot`/`Colon`/`Semicolon`/`OpenQuote`/`CloseQuote`）的码位：
/// 覆盖 U+2018..=201D 弯引号、U+3000..=303F CJK 标点与全部 EastAsianWidth=Fullwidth 区间。
#[inline]
fn may_emit_han_kern(ch: char) -> bool {
    matches!(
        ch,
        '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}'
            | '\u{3000}'..='\u{303F}'
            | '\u{FF01}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
    )
}

/// 为行内 CJK 标点计算 Blink `HanKerning`（CSS Text 4 `text-spacing-trim: normal`）对应的
/// OpenType `halt` / `vhal` 特性范围列表，同时返回因前后文依赖而不宜直接断开的字节边界。
fn compute_han_kerning_features(
    text: &str,
    font: &LoadedFont,
    opts: ShapeOptions<'_>,
) -> (Vec<Feature>, Vec<usize>) {
    if !text.chars().any(may_emit_han_kern) {
        return (Vec::new(), Vec::new());
    }
    let font_data = font.han_kerning_data(opts.vertical, opts.lang);
    if !font_data.has_alternate_spacing {
        return (Vec::new(), Vec::new());
    }
    let tag = if opts.vertical {
        Tag::from_bytes(b"vhal")
    } else {
        Tag::from_bytes(b"halt")
    };
    let prev_outer = opts
        .prev_char
        .map_or(HanPunctClass::Other, |c| classify_han_punct(c, &font_data));
    let next_outer = opts
        .next_char
        .map_or(HanPunctClass::Other, |c| classify_han_punct(c, &font_data));

    // 字体有 `chws` / `vchw`（Blink `has_contextual_spacing`）时段内交给字体特性，
    // 这里只补字体特性管不到的段首（与前文）与段尾（与后文）两处边界。
    let contextual = font_data.has_contextual_spacing;
    let mut features: Vec<Feature> = Vec::new();
    let mut unsafe_boundaries: Vec<usize> = Vec::new();
    let mut iter = text.char_indices().peekable();
    let mut prev_t = prev_outer;
    let mut is_first = true;
    while let Some((bs, ch)) = iter.next() {
        let be = bs + ch.len_utf8();
        let cur = classify_han_punct(ch, &font_data);
        let (is_last, next_t) = match iter.peek() {
            Some(&(_, next_ch)) => (false, classify_han_punct(next_ch, &font_data)),
            None => (true, next_outer),
        };
        let kern_open = (!contextual || is_first) && should_kern_open(cur, prev_t);
        let kern_close = (!contextual || is_last) && should_kern_close(next_t, cur);
        if kern_open || kern_close {
            features.push(Feature::new(tag, 1, bs..be));
        }
        if kern_open {
            unsafe_boundaries.push(bs);
        }
        if kern_close {
            unsafe_boundaries.push(be);
        }
        prev_t = cur;
        is_first = false;
    }
    (features, unsafe_boundaries)
}

/// 连写文字的整形段（Blink `shape_result.cc` 的 `IsCursiveScript`）：字母之间不容许间隙。
/// 按整段的文字系统判断，段内的数字、标点跟随所在段。
fn is_cursive_shaping_script(sc: Script) -> bool {
    [
        script::ARABIC,
        script::HANIFI_ROHINGYA,
        script::MANDAIC,
        script::MONGOLIAN,
        script::NKO,
        script::PHAGS_PA,
        script::SYRIAC,
    ]
    .contains(&sc)
}

/// 连写文字段内仍施加 `letter-spacing` 的字形（`rest` 从该字形的字符开始）。
///
/// CSS Text 4 §8.2.1：连写字母之间不加字距，词间空格照加。对齐 Blink
/// `ShapeResultSpacing::ComputeSpacing` 的 `treat_as_space`，制表符不算。
fn spaces_cursive_run(rest: &str) -> bool {
    matches!(rest.chars().next(), Some(' ' | '\n' | '\u{00A0}'))
}

/// CSS Text 3 §8.1 词分隔符（`word-spacing` 作用对象）：U+0020、U+00A0、U+1361、
/// U+10100、U+10101、U+1039F、U+1091F。
pub fn is_word_separator(ch: char) -> bool {
    matches!(
        ch,
        '\u{0020}'
            | '\u{00A0}'
            | '\u{1361}'
            | '\u{10100}'
            | '\u{10101}'
            | '\u{1039F}'
            | '\u{1091F}'
    )
}

/// 对一段同字体、同方向的连续文本执行 `rustybuzz` HarfBuzz 整形。
pub fn shape_run(text: &str, font: &LoadedFont, opts: ShapeOptions<'_>) -> ShapedRun {
    shape_context_run(text, font, opts, None)
}

/// 视觉段或换行边界不会重置 UAX #24 文字上下文。弱字符在独立的缓冲区里
/// 也应沿用逻辑前文的文字系统，以便选到同一套 OpenType 本地化标点。
pub(crate) fn shape_context_run(
    text: &str,
    font: &LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
) -> ShapedRun {
    shape_context_run_within(text, font, opts, previous, "", "")
}

/// 同 [`shape_context_run`]，另把段外相邻文本交给 HarfBuzz 作前后文（`hb_buffer_add_utf16`
/// 的 item 偏移语义）。
///
/// 对齐 Blink `HarfBuzzShaper`：整形器持有整个行内格式化上下文的文本，每段只整形
/// `[start, end)`，段外字符仍作为 HarfBuzz 的 pre/post context。阿拉伯 / 蒙古等连写文字
/// 因此在样式不同、不能合并整形的行内元素边界两侧仍按连写取形（蒙古文 FVS 这类透明字符
/// 也能越过边界找到相邻的连接字符）。
/// `before` / `after` 只当上下文，不进入输出字形与 cluster 偏移。
pub(crate) fn shape_context_run_within(
    text: &str,
    font: &LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
) -> ShapedRun {
    shape_context_run_within_with_pool(text, font, opts, previous, before, after, None)
}

pub(crate) fn shape_run_with_pool<'a>(
    text: &str,
    font: &'a LoadedFont,
    opts: ShapeOptions<'_>,
    pool: &FacePool<'a>,
) -> ShapedRun {
    shape_context_run_within_with_pool(text, font, opts, None, "", "", Some(pool))
}

pub(crate) fn shape_context_run_within_with_pool<'a>(
    text: &str,
    font: &'a LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
    pool: Option<&FacePool<'a>>,
) -> ShapedRun {
    use icu_properties::Script as UnicodeScript;

    // 同一字体可能同时覆盖几种文字。HarfBuzz 每个缓冲区只能应用一种脚本的
    // GSUB/GPOS；整段按首字符跑会使混排中后续文字丢失字偶距、组合定位等。
    // Common/Inherited 跟随当前文字，开头的弱字符并入首个有明确脚本的片段。
    let script = maps::script();
    let prev_script = previous.map(|c| script.get(c)).filter(|&sc| {
        !matches!(
            sc,
            UnicodeScript::Common | UnicodeScript::Inherited | UnicodeScript::Unknown
        )
    });
    let mut current = prev_script;
    let mut start = 0;
    let mut ranges = Vec::new();
    let mut saw_strong = false;
    let mut first_strong_matches_prev = true;
    for (index, ch) in text.char_indices() {
        let sc = script.get(ch);
        if matches!(
            sc,
            UnicodeScript::Common | UnicodeScript::Inherited | UnicodeScript::Unknown
        ) {
            continue;
        }
        if !saw_strong {
            saw_strong = true;
            if index == 0 && prev_script.is_some_and(|prev| prev != sc) {
                first_strong_matches_prev = false;
            }
        }
        if index > 0 && current.is_some_and(|prev| prev != sc) {
            ranges.push(start..index);
            start = index;
        }
        current = Some(sc);
    }
    let effective_previous =
        previous.filter(|_| prev_script.is_some() && first_strong_matches_prev);
    if ranges.is_empty() {
        return shape_with_caps(text, font, opts, effective_previous, before, after, pool);
    }
    ranges.push(start..text.len());

    let whole_cache = shape_cache_enabled()
        && *opts.font.variant == crate::font_features::FontVariantStyle::NORMAL;
    let whole_ctx = if whole_cache {
        let b = context_tail(before);
        let a = context_head(after);
        let key_ref = WholeShapeKeyRef {
            text,
            before: b,
            after: a,
            previous,
            font_size: opts.font_size.to_bits(),
            font_weight: opts.font_weight,
            instance: font.instance.as_deref(),
            rtl: opts.rtl,
            vertical: opts.vertical,
            lang: opts.lang,
            letter_spacing: opts.letter_spacing.to_bits(),
            word_spacing: opts.word_spacing.to_bits(),
            han_kerning: opts.han_kerning,
            prev_char: opts.prev_char,
            next_char: opts.next_char,
            vertical_writing: opts.font.vertical_writing,
            trim_adjacent: opts.font.trim_adjacent,
            extra_features: opts.extra_features,
            metrics_backend: crate::glyph_metrics::backend(),
        };
        let hash = key_ref.hash_key();
        if let Some(hit) = font.cached_whole_shape_ref(hash, &key_ref) {
            return hit;
        }
        Some((hash, key_ref))
    } else {
        None
    };

    if opts.rtl && !opts.vertical {
        ranges.reverse();
    }
    let local_pool;
    let active_pool = match pool {
        Some(p) => Some(p),
        None => {
            local_pool = FacePool::default();
            Some(&local_pool)
        }
    };
    let mut result = ShapedRun {
        font_family: font.family.clone(),
        total_advance: 0.,
        glyphs: Vec::new(),
    };
    for range in ranges {
        let mut local = opts;
        if range.start > 0 {
            local.prev_char = text[..range.start].chars().next_back();
        }
        if range.end < text.len() {
            local.next_char = text[range.end..].chars().next();
        }
        let mut features = Vec::new();
        for feat in opts.extra_features {
            let mut f = *feat;
            f.start = f.start.saturating_sub(range.start as u32);
            f.end = f.end.saturating_sub(range.start as u32);
            if f.end > f.start {
                features.push(f);
            }
        }
        local.extra_features = &features;
        // 文字系统分段的前后文接上段外上下文，与整段文本里的位置一致。
        let pre_context = context_before(before, &text[..range.start]);
        let post_context = context_after(&text[range.end..], after);
        let run = shape_with_caps(
            &text[range.clone()],
            font,
            local,
            effective_previous.filter(|_| range.start == 0),
            &pre_context,
            &post_context,
            active_pool,
        );
        result.total_advance += run.total_advance;
        result.glyphs.extend(run.glyphs.into_iter().map(|mut g| {
            g.cluster_byte += range.start;
            g
        }));
    }
    if let Some((hash, key_ref)) = whole_ctx {
        font.store_whole_shape(hash, key_ref.to_owned_key(), &result);
    }
    result
}

/// 还原可变字体中 MarkToBase 锚点的小数设计单位。只有两个锚点的
/// 整数差和整形器返回的相对位置都吻合时才采用，避免把未启用的
/// 文字/语言查找表误套到当前字形。此处不改字符前进量。
fn mark_fraction(
    face: &rustybuzz::Face<'_>,
    base: u16,
    mark: u16,
    relative: [i32; 2],
) -> Option<[f64; 2]> {
    use rustybuzz::ttf_parser::{
        gpos::{Device, PositioningSubtable},
        GlyphId,
    };
    let tables = face.tables();
    let gpos = tables.gpos?;
    let gdef = tables.gdef?;
    let delta = |device: Option<Device<'_>>| -> Option<f32> {
        match device {
            Some(Device::Variation(v)) => gdef.glyph_variation_delta(
                v.outer_index,
                v.inner_index,
                face.variation_coordinates(),
            ),
            None => Some(0.),
            _ => None,
        }
    };
    for feature in gpos.features {
        if feature.tag != Tag::from_bytes(b"mark") {
            continue;
        }
        for index in feature.lookup_indices {
            let Some(lookup) = gpos.lookups.get(index) else {
                continue;
            };
            for table in lookup.subtables.into_iter::<PositioningSubtable>() {
                let PositioningSubtable::MarkToBase(t) = table else {
                    continue;
                };
                let Some((class, m)) = t
                    .mark_coverage
                    .get(GlyphId(mark))
                    .and_then(|i| t.marks.get(i))
                else {
                    continue;
                };
                let Some(b) = t
                    .base_coverage
                    .get(GlyphId(base))
                    .and_then(|row| t.anchors.get(row, class))
                else {
                    continue;
                };
                let mut correction = [0.; 2];
                let base_adjust = [delta(b.x_device)?, delta(b.y_device)?];
                let mark_adjust = [delta(m.x_device)?, delta(m.y_device)?];
                let origin = [
                    i32::from(b.x) - i32::from(m.x),
                    i32::from(b.y) - i32::from(m.y),
                ];
                let mut matches = true;
                for axis in 0..2 {
                    let da = base_adjust[axis];
                    let db = mark_adjust[axis];
                    let rounded = da.round() - db.round();
                    if origin[axis] + rounded as i32 != relative[axis] {
                        matches = false;
                        break;
                    }
                    correction[axis] = f64::from(da - db - rounded);
                }
                if matches {
                    return Some(correction);
                }
            }
        }
    }
    None
}

/// 按 Blink `HarfBuzzShaper::ShapeSegment` 处理 `font-variant-caps`：字体完整支持时直接叠加
/// 大小写特性；否则按 `SmallCapsIterator` 切分大小写段，按需转换大小写并以 0.7 倍字号合成。
/// 把整段上的特性区间换到大小写分段 `range` 经大小写映射后的字节偏移；与本段无交集时为
/// `None`。rustybuzz 的 `Feature::end` 含端点。
///
/// `u32::MAX` 是「到缓冲区末尾」（全区间特性如 halt / vhal），原样保留：32 位目标上 `usize`
/// 与 `u32` 同宽，再 `+ 1` 会溢出，使 32 / 64 位输出不同。
fn map_case_feature(
    feat: &Feature,
    range: std::ops::Range<usize>,
    table: &[(usize, usize)],
    mapped_len: usize,
) -> Option<Feature> {
    use crate::font_features::to_mapped;
    let (first, last) = (feat.start as usize, feat.end as usize);
    if last < range.start || first >= range.end {
        return None;
    }
    let mut f = *feat;
    f.start = to_mapped(table, first.saturating_sub(range.start), mapped_len) as u32;
    f.end = if feat.end == u32::MAX || last.saturating_add(1) >= range.end {
        u32::MAX
    } else {
        to_mapped(table, last + 1 - range.start, mapped_len).saturating_sub(1) as u32
    };
    Some(f)
}

/// HarfBuzz 缓冲区前后文各最多保留的字符数（`hb_buffer_t::CONTEXT_LENGTH`，rustybuzz
/// `CONTEXT_LENGTH`）。更远的字符对整形没有影响。
pub(crate) const SHAPE_CONTEXT_CHARS: usize = 5;

/// `s` 末尾最多 [`SHAPE_CONTEXT_CHARS`] 个字符（前文）。
fn context_tail(s: &str) -> &str {
    let start = s
        .char_indices()
        .rev()
        .nth(SHAPE_CONTEXT_CHARS - 1)
        .map_or(0, |(i, _)| i);
    &s[start..]
}

/// `s` 开头最多 [`SHAPE_CONTEXT_CHARS`] 个字符（后文）。
fn context_head(s: &str) -> &str {
    let end = s
        .char_indices()
        .nth(SHAPE_CONTEXT_CHARS)
        .map_or(s.len(), |(i, _)| i);
    &s[..end]
}

/// 拼接 `outer + near` 后的前文，只取末尾可见的部分，不复制整段前缀。
fn context_before(outer: &str, near: &str) -> String {
    let near = context_tail(near);
    let missing = SHAPE_CONTEXT_CHARS - near.chars().count();
    let outer_start = outer
        .char_indices()
        .rev()
        .nth(missing.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    let outer = if missing == 0 {
        ""
    } else {
        &outer[outer_start..]
    };
    [outer, near].concat()
}

/// 拼接 `near + outer` 后的后文，只取开头可见的部分。
fn context_after(near: &str, outer: &str) -> String {
    let near = context_head(near);
    let missing = SHAPE_CONTEXT_CHARS - near.chars().count();
    let outer_end = outer
        .char_indices()
        .nth(missing)
        .map_or(outer.len(), |(i, _)| i);
    [near, &outer[..outer_end]].concat()
}

fn shape_with_caps<'a>(
    text: &str,
    font: &'a LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
    pool: Option<&FacePool<'a>>,
) -> ShapedRun {
    use crate::font_features::{
        case_map_with_clusters, small_caps_runs, synthetic_small_caps_size, to_original, Caps,
        CapsSupport,
    };
    let variant = opts.font.variant;
    if variant.caps == Caps::Normal || text.is_empty() {
        return shape_script(
            text,
            font,
            opts,
            previous,
            before,
            after,
            Caps::Normal,
            pool,
        );
    }
    let script = {
        let mut probe = UnicodeBuffer::new();
        probe.push_str(text);
        probe.guess_segment_properties();
        probe.script()
    };
    let support = CapsSupport::new(font, variant.caps, variant.synthesis_small_caps, script);
    if !support.needs_run_case_splitting() {
        let caps = support.feature_to_use(crate::font_features::CaseRun::SameCase);
        return shape_script(text, font, opts, previous, before, after, caps, pool);
    }
    let mut pieces = small_caps_runs(text);
    if opts.rtl && !opts.vertical {
        pieces.reverse();
    }
    let mut result = ShapedRun {
        font_family: font.family.clone(),
        total_advance: 0.,
        glyphs: Vec::new(),
    };
    for (range, run_case) in pieces {
        let intend = support.case_change(run_case);
        let synthetic = support.needs_synthetic_font(run_case);
        let (mapped, table) = case_map_with_clusters(&text[range.clone()], intend, opts.lang);
        let mut local = opts;
        if synthetic {
            local.font_size = synthetic_small_caps_size(opts.font_size);
        }
        if range.start > 0 {
            local.prev_char = text[..range.start].chars().next_back();
        }
        if range.end < text.len() {
            local.next_char = text[range.end..].chars().next();
        }
        let mut features = Vec::new();
        features.extend(
            opts.extra_features
                .iter()
                .filter_map(|feat| map_case_feature(feat, range.clone(), &table, mapped.len())),
        );
        local.extra_features = &features;
        let pre = context_before(before, &text[..range.start]);
        let post = context_after(&text[range.end..], after);
        let run = shape_script(
            &mapped,
            font,
            local,
            previous.filter(|_| range.start == 0),
            &pre,
            &post,
            support.feature_to_use(run_case),
            pool,
        );
        result.total_advance += run.total_advance;
        result.glyphs.extend(run.glyphs.into_iter().map(|mut g| {
            g.cluster_byte = range.start + to_original(&table, g.cluster_byte);
            if synthetic {
                g.synthetic_size = Some(local.font_size);
            }
            g
        }));
    }
    result
}

/// [`shape_script`] 结果缓存的键：整形结果依赖的全部输入（字体文件由缓存所挂的
/// [`crate::fonts`] 派生缓存区分）。
///
/// 对齐 Blink `ShapeCache`：整形结果按字体缓存，键含文本、方向与影响字形选择 / 定位的
/// 字体描述（字号、字重、实例的变体轴坐标、语言、间距、最终交给 HarfBuzz 的 OpenType 特性）。
/// 特性列表在查缓存前算好（含 `font-variant-*`、大小写合成、HanKerning 的 halt / vhal 区间），
/// 因而 `font-feature-settings`、`@font-feature-values`、标点挤压的相邻字符等输入都经它进入键；
/// 前后文参与上下文整形，也计入键。
/// 字体匹配实例在缓存键里的形式：(轴标签, 坐标 f32 按位) 列表、合成粗体、合成斜体。
type InstanceKey = (Vec<([u8; 4], u32)>, bool, bool);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ShapeKey {
    text: String,
    before: String,
    after: String,
    previous: Option<char>,
    font_size: u64,
    font_weight: u16,
    /// 字体匹配实例的变体轴坐标（f32 按位）与合成粗体 / 斜体标记；同一文件的各实例共用缓存表。
    instance: Option<InstanceKey>,
    rtl: bool,
    vertical: bool,
    lang: Option<String>,
    /// `font-language-override` 换给 HarfBuzz 的语言。
    language_override: Option<String>,
    letter_spacing: u64,
    word_spacing: u64,
    /// 每个 OpenType 特性的 (tag, value, start, end)，即交给 HarfBuzz 的最终列表。
    features: Vec<(u32, u32, u32, u32)>,
    /// 字形度量后端（线程级设置，决定前进量的缩放模型）。
    metrics_backend: crate::glyph_metrics::GlyphMetricsBackend,
}

fn instance_matches(
    stored: Option<&InstanceKey>,
    live: Option<&crate::fonts::font_match::FontInstance>,
) -> bool {
    match (stored, live) {
        (None, None) => true,
        (Some((vars, sb, si)), Some(inst)) => {
            *sb == inst.synthetic_bold
                && *si == inst.synthetic_italic
                && vars.len() == inst.variations.len()
                && vars
                    .iter()
                    .zip(&inst.variations)
                    .all(|(&(t1, v1), &(t2, v2))| t1 == t2 && v1 == v2.to_bits())
        }
        _ => false,
    }
}

fn hash_instance<H: std::hash::Hasher>(
    inst: Option<&crate::fonts::font_match::FontInstance>,
    h: &mut H,
) {
    use std::hash::Hash;
    match inst {
        None => 0_u8.hash(h),
        Some(i) => {
            1_u8.hash(h);
            i.variations.len().hash(h);
            for &(tag, val) in &i.variations {
                tag.hash(h);
                val.to_bits().hash(h);
            }
            i.synthetic_bold.hash(h);
            i.synthetic_italic.hash(h);
        }
    }
}

fn own_instance(inst: Option<&crate::fonts::font_match::FontInstance>) -> Option<InstanceKey> {
    inst.map(|i| {
        (
            i.variations
                .iter()
                .map(|&(t, v)| (t, v.to_bits()))
                .collect(),
            i.synthetic_bold,
            i.synthetic_italic,
        )
    })
}

fn features_match(stored: &[(u32, u32, u32, u32)], live: &[Feature]) -> bool {
    stored.len() == live.len()
        && stored
            .iter()
            .zip(live)
            .all(|(&(t, v, s, e), f)| t == f.tag.0 && v == f.value && s == f.start && e == f.end)
}

/// [`ShapeKey`] 的借用查询视图，命中缓存时零堆分配。
pub(crate) struct ShapeKeyRef<'a> {
    text: &'a str,
    before: &'a str,
    after: &'a str,
    previous: Option<char>,
    font_size: u64,
    font_weight: u16,
    instance: Option<&'a crate::fonts::font_match::FontInstance>,
    rtl: bool,
    vertical: bool,
    lang: Option<&'a str>,
    language_override: Option<&'a str>,
    letter_spacing: u64,
    word_spacing: u64,
    features: &'a [Feature],
    metrics_backend: crate::glyph_metrics::GlyphMetricsBackend,
}

impl ShapeKeyRef<'_> {
    fn hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.text.hash(&mut h);
        self.before.hash(&mut h);
        self.after.hash(&mut h);
        self.previous.hash(&mut h);
        self.font_size.hash(&mut h);
        self.font_weight.hash(&mut h);
        hash_instance(self.instance, &mut h);
        self.rtl.hash(&mut h);
        self.vertical.hash(&mut h);
        self.lang.hash(&mut h);
        self.language_override.hash(&mut h);
        self.letter_spacing.hash(&mut h);
        self.word_spacing.hash(&mut h);
        self.features.len().hash(&mut h);
        for f in self.features {
            (f.tag.0, f.value, f.start, f.end).hash(&mut h);
        }
        self.metrics_backend.hash(&mut h);
        h.finish()
    }

    fn to_owned_key(&self) -> ShapeKey {
        ShapeKey {
            text: self.text.to_owned(),
            before: self.before.to_owned(),
            after: self.after.to_owned(),
            previous: self.previous,
            font_size: self.font_size,
            font_weight: self.font_weight,
            instance: own_instance(self.instance),
            rtl: self.rtl,
            vertical: self.vertical,
            lang: self.lang.map(str::to_owned),
            language_override: self.language_override.map(str::to_owned),
            letter_spacing: self.letter_spacing,
            word_spacing: self.word_spacing,
            features: self
                .features
                .iter()
                .map(|f| (f.tag.0, f.value, f.start, f.end))
                .collect(),
            metrics_backend: self.metrics_backend,
        }
    }
}

impl ShapeKey {
    pub(crate) fn matches(&self, other: &ShapeKeyRef<'_>) -> bool {
        self.font_size == other.font_size
            && self.font_weight == other.font_weight
            && self.rtl == other.rtl
            && self.vertical == other.vertical
            && self.previous == other.previous
            && self.letter_spacing == other.letter_spacing
            && self.word_spacing == other.word_spacing
            && self.metrics_backend == other.metrics_backend
            && self.text == other.text
            && self.before == other.before
            && self.after == other.after
            && self.lang.as_deref() == other.lang
            && self.language_override.as_deref() == other.language_override
            && instance_matches(self.instance.as_ref(), other.instance)
            && features_match(&self.features, other.features)
    }

    /// 键本身加各字符串与特性数组的字节数估计（整形缓存按字节封顶用）。
    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.text.len()
            + self.before.len()
            + self.after.len()
            + self.lang.as_ref().map_or(0, String::len)
            + self.language_override.as_ref().map_or(0, String::len)
            + self.instance.as_ref().map_or(0, |i| i.0.len() * 8)
            + self.features.len() * std::mem::size_of::<(u32, u32, u32, u32)>()
    }
}

/// 多脚本整段整形缓存键（仅用于 `FontVariantStyle::NORMAL` 且存在多脚本切分的段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WholeShapeKey {
    text: String,
    before: String,
    after: String,
    previous: Option<char>,
    font_size: u64,
    font_weight: u16,
    instance: Option<InstanceKey>,
    rtl: bool,
    vertical: bool,
    lang: Option<String>,
    letter_spacing: u64,
    word_spacing: u64,
    han_kerning: bool,
    prev_char: Option<char>,
    next_char: Option<char>,
    vertical_writing: Option<bool>,
    trim_adjacent: bool,
    extra_features: Vec<(u32, u32, u32, u32)>,
    metrics_backend: crate::glyph_metrics::GlyphMetricsBackend,
}

pub(crate) struct WholeShapeKeyRef<'a> {
    text: &'a str,
    before: &'a str,
    after: &'a str,
    previous: Option<char>,
    font_size: u64,
    font_weight: u16,
    instance: Option<&'a crate::fonts::font_match::FontInstance>,
    rtl: bool,
    vertical: bool,
    lang: Option<&'a str>,
    letter_spacing: u64,
    word_spacing: u64,
    han_kerning: bool,
    prev_char: Option<char>,
    next_char: Option<char>,
    vertical_writing: Option<bool>,
    trim_adjacent: bool,
    extra_features: &'a [Feature],
    metrics_backend: crate::glyph_metrics::GlyphMetricsBackend,
}

impl WholeShapeKeyRef<'_> {
    fn hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.text.hash(&mut h);
        self.before.hash(&mut h);
        self.after.hash(&mut h);
        self.previous.hash(&mut h);
        self.font_size.hash(&mut h);
        self.font_weight.hash(&mut h);
        hash_instance(self.instance, &mut h);
        self.rtl.hash(&mut h);
        self.vertical.hash(&mut h);
        self.lang.hash(&mut h);
        self.letter_spacing.hash(&mut h);
        self.word_spacing.hash(&mut h);
        self.han_kerning.hash(&mut h);
        self.prev_char.hash(&mut h);
        self.next_char.hash(&mut h);
        self.vertical_writing.hash(&mut h);
        self.trim_adjacent.hash(&mut h);
        self.extra_features.len().hash(&mut h);
        for f in self.extra_features {
            (f.tag.0, f.value, f.start, f.end).hash(&mut h);
        }
        self.metrics_backend.hash(&mut h);
        h.finish()
    }

    fn to_owned_key(&self) -> WholeShapeKey {
        WholeShapeKey {
            text: self.text.to_owned(),
            before: self.before.to_owned(),
            after: self.after.to_owned(),
            previous: self.previous,
            font_size: self.font_size,
            font_weight: self.font_weight,
            instance: own_instance(self.instance),
            rtl: self.rtl,
            vertical: self.vertical,
            lang: self.lang.map(str::to_owned),
            letter_spacing: self.letter_spacing,
            word_spacing: self.word_spacing,
            han_kerning: self.han_kerning,
            prev_char: self.prev_char,
            next_char: self.next_char,
            vertical_writing: self.vertical_writing,
            trim_adjacent: self.trim_adjacent,
            extra_features: self
                .extra_features
                .iter()
                .map(|f| (f.tag.0, f.value, f.start, f.end))
                .collect(),
            metrics_backend: self.metrics_backend,
        }
    }
}

impl WholeShapeKey {
    pub(crate) fn matches(&self, other: &WholeShapeKeyRef<'_>) -> bool {
        self.font_size == other.font_size
            && self.font_weight == other.font_weight
            && self.rtl == other.rtl
            && self.vertical == other.vertical
            && self.han_kerning == other.han_kerning
            && self.trim_adjacent == other.trim_adjacent
            && self.vertical_writing == other.vertical_writing
            && self.previous == other.previous
            && self.prev_char == other.prev_char
            && self.next_char == other.next_char
            && self.letter_spacing == other.letter_spacing
            && self.word_spacing == other.word_spacing
            && self.metrics_backend == other.metrics_backend
            && self.text == other.text
            && self.before == other.before
            && self.after == other.after
            && self.lang.as_deref() == other.lang
            && instance_matches(self.instance.as_ref(), other.instance)
            && features_match(&self.extra_features, other.extra_features)
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.text.len()
            + self.before.len()
            + self.after.len()
            + self.lang.as_ref().map_or(0, String::len)
            + self.instance.as_ref().map_or(0, |i| i.0.len() * 8)
            + self.extra_features.len() * std::mem::size_of::<(u32, u32, u32, u32)>()
    }
}

#[allow(clippy::too_many_arguments)]
fn shape_script<'a>(
    text: &str,
    font: &'a LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
    caps: crate::font_features::Caps,
    pool: Option<&FacePool<'a>>,
) -> ShapedRun {
    // 顺序对齐 Blink：`ShapeRange` 前插的 alternates、`CapsFeatureSettingsScopedOverlay`
    // 前插的大小写特性、`FromFontDescription`（含 letter-spacing 关闭可选连字、chws 默认值），
    // 最后是 HanKerning 的 halt / vhal 区间。同标签的全局特性后者生效。
    let mut owned_features: Vec<Feature>;
    let features_slice: &[Feature];
    let han_unsafe: Vec<usize>;
    if let Some(base) = opts
        .font
        .fast_default_features(caps, opts.letter_spacing, opts.vertical)
    {
        let (han_features, unsafe_boundaries) = if opts.han_kerning {
            compute_han_kerning_features(text, font, opts)
        } else {
            (Vec::new(), Vec::new())
        };
        han_unsafe = unsafe_boundaries;
        if han_features.is_empty() && opts.extra_features.is_empty() {
            features_slice = base;
        } else {
            owned_features =
                Vec::with_capacity(base.len() + han_features.len() + opts.extra_features.len());
            owned_features.extend_from_slice(base);
            owned_features.extend(han_features);
            owned_features.extend_from_slice(opts.extra_features);
            features_slice = &owned_features;
        }
    } else {
        let (mut features, han_allowed) =
            opts.font
                .features(font, caps, opts.letter_spacing, opts.vertical);
        han_unsafe = if opts.han_kerning && han_allowed {
            let (han_features, unsafe_boundaries) = compute_han_kerning_features(text, font, opts);
            features.extend(han_features);
            unsafe_boundaries
        } else {
            Vec::new()
        };
        features.extend_from_slice(opts.extra_features);
        owned_features = features;
        features_slice = &owned_features;
    }
    // HarfBuzz 只看前后各 `SHAPE_CONTEXT_CHARS` 个字符：截到同一上限再建键，缓存键不随整段
    // 前后文增长，前后文不同但可见部分相同的整形也能命中。
    let before = context_tail(before);
    let after = context_head(after);
    let override_lang = opts.font.variant.override_language();
    let key_ref = ShapeKeyRef {
        text,
        before,
        after,
        previous,
        font_size: opts.font_size.to_bits(),
        font_weight: opts.font_weight,
        instance: font.instance.as_deref(),
        rtl: opts.rtl,
        vertical: opts.vertical,
        lang: opts.lang,
        language_override: override_lang.as_ref().map(|l| l.as_str()),
        letter_spacing: opts.letter_spacing.to_bits(),
        word_spacing: opts.word_spacing.to_bits(),
        features: features_slice,
        metrics_backend: crate::glyph_metrics::backend(),
    };
    let cache_on = shape_cache_enabled();
    let hash = if cache_on { key_ref.hash_key() } else { 0 };
    if cache_on {
        if let Some(hit) = font.cached_shape_ref(hash, &key_ref) {
            return hit;
        }
    }
    let mut run = shape_script_uncached(
        text,
        font,
        opts,
        previous,
        before,
        after,
        features_slice,
        pool,
    );
    if !han_unsafe.is_empty() {
        for g in &mut run.glyphs {
            if han_unsafe.contains(&g.cluster_byte) {
                g.unsafe_to_break = true;
            }
        }
    }
    if cache_on {
        font.store_shape(hash, key_ref.to_owned_key(), &run);
    }
    run
}

/// 整形缓存开关：环境变量 `FL_SHAPE_CACHE=0` 时关闭（只供确定性比对：缓存开与关的输出必须
/// 逐字节一致），其余情况开启。进程内只读一次。
fn shape_cache_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("FL_SHAPE_CACHE").is_none_or(|v| v != "0"))
}

#[allow(clippy::too_many_arguments)]
fn shape_script_uncached<'a>(
    text: &str,
    font: &'a LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
    features: &[Feature],
    pool: Option<&FacePool<'a>>,
) -> ShapedRun {
    let shaped = match pool {
        Some(pool) => pool.with_face(font, opts.font_weight, |face| {
            shape_script_with_face(text, font, face, opts, previous, before, after, features)
        }),
        None => font.rustybuzz_face(opts.font_weight).map(|face| {
            shape_script_with_face(text, font, &face, opts, previous, before, after, features)
        }),
    };
    shaped.unwrap_or_else(|| ShapedRun {
        font_family: font.family.clone(),
        total_advance: 0.0,
        glyphs: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn shape_script_with_face(
    text: &str,
    font: &LoadedFont,
    face: &rustybuzz::Face<'_>,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
    features: &[Feature],
) -> ShapedRun {
    let upem = f64::from(face.units_per_em()).max(1.0);
    let metrics_backend = crate::glyph_metrics::backend();
    let exact = metrics_backend == crate::glyph_metrics::GlyphMetricsBackend::Exact;
    let freetype = metrics_backend == crate::glyph_metrics::GlyphMetricsBackend::FreeType;
    let size = crate::fonts::cached_font_size(opts.font_size);
    let text_unit = |px: f32| f64::from(px * 65536.0).trunc() / 65536.0;
    let letter_spacing = if exact {
        opts.letter_spacing
    } else {
        text_unit(opts.letter_spacing as f32)
    };
    let word_spacing = if exact {
        opts.word_spacing
    } else {
        text_unit(opts.word_spacing as f32)
    };
    let scaled = |units: i32| -> f64 {
        if exact {
            f64::from(units) * size / upem
        } else {
            let pixels = (f64::from(units) * size / upem) as f32;
            text_unit(pixels)
        }
    };

    // GPOS 锚点和附标偏移：`Exact` 直接双精度线性缩放；归档浏览器后端缩放到最近的 16.16 定点。
    let offset = |units: i32| {
        if exact {
            f64::from(units) * size / upem
        } else {
            (f64::from(units) * size * 65536.0 / upem).round() / 65536.0
        }
    };
    // 同一缓冲区可能要整形两次（见下方连笔附着探测），构建过程放进闭包。
    let make_buffer = || {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        // U+200D 等连接字符可能被归入相邻的 Script 段。保留两侧上下文供
        // HarfBuzz 判定连接形式，不在当前段重复输出相邻字符。
        buffer.set_pre_context(before);
        buffer.set_post_context(after);
        buffer.set_direction(if opts.vertical {
            HbDirection::TopToBottom
        } else if opts.rtl {
            HbDirection::RightToLeft
        } else {
            HbDirection::LeftToRight
        });
        if let Some(lang) = opts.lang {
            if let Ok(hb_lang) = Language::from_str(lang) {
                buffer.set_language(hb_lang);
            }
            // 当分段仅含空格/标点（UAX #24 Common）时，结合文档语言设置默认脚本，
            // 对齐 Blink ScriptRunIterator 使字体 `locl`（如 NotoSansKR `hang/KOR ` 空格）生效。
            // 已知前文时下方改用前文的文字系统。
            if text.chars().all(|c| !c.is_alphabetic()) {
                if let Some(sc) = default_script_for_lang(lang) {
                    buffer.set_script(sc);
                }
            }
        }
        // font-language-override 只替换交给 HarfBuzz 的语言（Blink
        // `GetLanguageFromFontDescription`）；默认脚本推断与 HanKerning 仍用内容语言。
        if let Some(hb_lang) = opts.font.variant.override_language() {
            buffer.set_language(hb_lang);
        }

        if let Some(ch) = previous {
            // 只借用 script，不能把前文塞进待绘字串或改变 cluster 的字节偏移。
            let mut context = UnicodeBuffer::new();
            context.add(ch, 0);
            context.guess_segment_properties();
            buffer.set_script(context.script());
        }
        buffer.guess_segment_properties();
        buffer
    };

    let buffer = make_buffer();
    let shaped_script = buffer.script();
    let output = rustybuzz::shape(face, features, buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();
    // FreeType 后端的标称前进与 HarfBuzz 按字号缩放的锚点不在同一尺度。连笔附着
    // 改写的前进只含锚点，不能再拆出 FreeType 标称前进；用探测字体找出这些字形。
    // 探测结果按整形输入缓存在字体上（同一字节的字体在进程内共用），命中时不再解析探测字体、
    // 不再整形第二遍。
    let rewrites = (freetype && !opts.vertical)
        .then(|| {
            let key = crate::fonts::AdvanceProbeKey {
                weight: opts.font_weight,
                text: text.to_owned(),
                before: before.to_owned(),
                after: after.to_owned(),
                previous,
                rtl: opts.rtl,
                vertical: opts.vertical,
                lang: opts.lang.map(str::to_owned),
                language_override: opts
                    .font
                    .variant
                    .override_language()
                    .map(|l| l.as_str().to_owned()),
                features: features
                    .iter()
                    .map(|f| (f.tag.0, f.value, f.start, f.end))
                    .collect(),
            };
            font.advance_rewrites(key, |probe_face| {
                let probe = rustybuzz::shape(&probe_face, features, make_buffer());
                let probe = probe.glyph_positions();
                if probe.len() == positions.len() {
                    probe
                        .iter()
                        .zip(positions)
                        .map(|(p, q)| p.x_advance == q.x_advance)
                        .collect()
                } else {
                    vec![false; positions.len()]
                }
            })
        })
        .flatten();
    let rewritten = |idx: usize| {
        rewrites
            .as_ref()
            .is_some_and(|flags| flags.get(idx).copied().unwrap_or(false))
    };
    let var_residuals = variable_font_advance_residuals(
        face,
        infos,
        shaped_script,
        opts.lang,
        opts.vertical,
        gpos_order_is_backward(shaped_script, text, opts.rtl, opts.vertical),
        features,
    );

    let mut glyphs: Vec<ShapedGlyph> = Vec::with_capacity(infos.len());
    let mut total_advance: f64 = 0.0;
    let cursive = is_cursive_shaping_script(shaped_script);

    let variable_kerning = !opts.vertical
        && !opts.rtl
        && face.is_variable()
        && face.variation_coordinates().iter().any(|v| v.get() != 0)
        && !features
            .iter()
            .any(|f| f.tag == Tag::from_bytes(b"kern") && f.value == 0);
    // 字体没有 vmtx 时，Blink `OpenTypeVerticalData::AdvanceHeight` 的竖排前进量取
    // `HarfBuzzFontData` 设下的回退高度：FontMetrics 取整后的 ascent + descent；
    // HarfBuzz 自身的回退是未取整的 ascender - descender（设计单位）。二者之差补到前进量上，
    // GPOS 竖排字距照常叠加。
    let vmtx_fallback = (opts.vertical && face.tables().vmtx.is_none()).then(|| {
        let m = font.metrics(opts.font_size);
        let hb = i32::from(face.ascender()) - i32::from(face.descender());
        (m.ascent + m.descent, hb)
    });
    let fontations_color = (!opts.vertical)
        .then(|| font.windows_color_face())
        .flatten();
    // `Exact` 模式下开启 `letter-spacing` 时预计算正字法音节簇（Akshara）边界，
    // 确保多字形音节簇仅在最后一个有正向前进量的字形上施加一次字距（W3C ILREQ / SEALREQ）。
    let akshara_bounds = (exact && letter_spacing != 0.0 && !text.is_ascii())
        .then(|| crate::akshara::akshara_boundaries(text));
    for (idx, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
        let cluster_byte = info.cluster as usize;
        // 字体后端返回的标称前进先截断到 16.16，GPOS 字距则单独缩放、舍入后
        // 累加。在设计单位合并再缩放会让子像素相位临界点跨越一档。
        // 非默认变体轴的字距保留下方的插值余量；拆分其整数分量会额外舍入一次。
        let mut x_adv = if exact {
            if let Some(color) = fontations_color
                .as_ref()
                .filter(|_| !opts.vertical && pos.x_advance > 0)
            {
                let glyph = skrifa::GlyphId::new(info.glyph_id);
                let bitmap_adv = (!crate::colr::has_color_glyph(color, glyph))
                    .then(|| crate::bitmap_glyph::horizontal_advance(color, glyph, size as f32))
                    .flatten();
                if let Some(bmp) = bitmap_adv {
                    let base = face
                        .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                        .map_or(pos.x_advance, i32::from);
                    f64::from(bmp) + offset(pos.x_advance - base)
                } else {
                    scaled(pos.x_advance)
                }
            } else {
                scaled(pos.x_advance)
            }
        } else if let Some(color) = fontations_color
            .as_ref()
            .filter(|_| !freetype && pos.x_advance > 0)
        {
            let base = face
                .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                .map_or(pos.x_advance, i32::from);
            let design = (f64::from(base) * size / upem) as f32;
            text_unit(crate::glyph_metrics::color_advance(
                color,
                info.glyph_id,
                size as f32,
                design,
            )) + offset(pos.x_advance - base)
        } else if !opts.vertical && freetype && pos.x_advance > 0 && rewritten(idx) {
            offset(pos.x_advance)
        } else if !opts.vertical && freetype && fontations_color.is_some() && pos.x_advance > 0 {
            // Linux 上 Chrome 同样将 CBDT/CBLC、sbix、COLRv1 等彩色网页字体交给 Fontations
            // （`WebFontTypefaceFactory::CreateTypeface`）。在 `--font-render-hinting=none` 下
            // `SkFontationsScalerContext::generateMetrics` 取未微调的浮点线性前进
            // `unhinted_advance_width_or_zero`，不经过 FreeType 的 26.6 字号截断。
            let base = face
                .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                .map_or(pos.x_advance, i32::from);
            let kerning = pos.x_advance - base;
            scaled(base) + if kerning == 0 { 0.0 } else { offset(kerning) }
        } else if !opts.vertical && freetype && pos.x_advance > 0 {
            // FreeType 后端：标称前进取 linearHoriAdvance（已是 16.16 定点），
            // HarfBuzz 在其上叠加按自身字号缩放的 GPOS 字距。
            let nominal = face
                .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                .map_or(pos.x_advance, i32::from);
            let kerning = pos.x_advance - nominal;
            crate::glyph_metrics::freetype_advance_px(nominal, face.units_per_em(), size)
                + if kerning == 0 { 0.0 } else { offset(kerning) }
        } else if !opts.vertical && !variable_kerning && pos.x_advance > 0 {
            match face
                .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                .map(i32::from)
            {
                Some(base) if base != pos.x_advance => scaled(base) + offset(pos.x_advance - base),
                _ => scaled(pos.x_advance),
            }
        } else {
            scaled(pos.x_advance)
        };
        let mut y_adv = scaled(pos.y_advance);
        if let Some((blink, hb)) = vmtx_fallback {
            if pos.y_advance != 0 {
                y_adv = scaled(pos.y_advance + hb) - blink;
            }
        }
        // 可变字体的 GPOS 字距变化量：rustybuzz 舍去的小数与 ttf-parser 漏读的 PairPos
        // Format 1 设备表，见 variable_font_advance_residuals。
        let residual = var_residuals.get(idx).copied().unwrap_or(0.0) * size / upem;
        if opts.vertical {
            y_adv -= residual;
        } else {
            x_adv += residual;
        }
        let mut x_off = offset(pos.x_offset);
        let mut y_off = offset(pos.y_offset);
        // 同簇、紧随基字且无前进量的附标可直接重建两锚点的相对位置。
        if !opts.rtl
            && !opts.vertical
            && idx > 0
            && pos.x_advance == 0
            && positions[idx - 1].x_advance > 0
            && info.cluster == infos[idx - 1].cluster
            && face.is_variable()
            && face.variation_coordinates().iter().any(|v| v.get() != 0)
        {
            let prev = positions[idx - 1];
            let relative = [
                pos.x_offset + prev.x_advance - prev.x_offset,
                pos.y_offset - prev.y_offset,
            ];
            if let Some([dx, dy]) = mark_fraction(
                face,
                infos[idx - 1].glyph_id as u16,
                info.glyph_id as u16,
                relative,
            ) {
                x_off += dx * size / upem;
                y_off += dy * size / upem;
            }
        }

        let mongolian_joiner = exact
            && letter_spacing != 0.0
            && text
                .get(cluster_byte..)
                .and_then(|s| s.chars().next())
                .is_some_and(crate::akshara::is_mongolian_formatting_joiner);
        let inside_akshara_non_final = if let Some(bounds) = akshara_bounds.as_deref() {
            let cur_ak = bounds
                .partition_point(|&b| b <= cluster_byte)
                .saturating_sub(1);
            infos[idx + 1..]
                .iter()
                .zip(&positions[idx + 1..])
                .find(|&(_, p)| {
                    if opts.vertical {
                        p.y_advance < 0
                    } else {
                        p.x_advance > 0
                    }
                })
                .is_some_and(|(next_info, _)| {
                    let next_ak = bounds
                        .partition_point(|&b| b <= next_info.cluster as usize)
                        .saturating_sub(1);
                    next_ak == cur_ak
                })
        } else {
            false
        };
        let letter_spacing = if (cursive && !spaces_cursive_run(&text[cluster_byte..]))
            || mongolian_joiner
            || inside_akshara_non_final
        {
            0.0
        } else {
            letter_spacing
        };
        if opts.vertical {
            let mut v_adv = -y_adv;
            if v_adv > 0.0 {
                v_adv += letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    v_adv += word_spacing;
                }
            }
            y_adv = -v_adv;
            total_advance += v_adv;
        } else {
            // 仅在有前进宽度的基字形上叠加字距 / 词距（避免附加组合符号被拉开）。
            if x_adv > 0.0 {
                x_adv += letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    x_adv += word_spacing;
                }
            }
            total_advance += x_adv;
        }

        glyphs.push(ShapedGlyph {
            glyph_id: info.glyph_id as u16,
            cluster_byte,
            x_advance: x_adv,
            y_advance: y_adv,
            x_offset: x_off,
            y_offset: y_off,
            synthetic_size: None,
            unsafe_to_break: info.unsafe_to_break(),
        });
    }

    ShapedRun {
        font_family: font.family.clone(),
        total_advance,
        glyphs,
    }
}

/// 补回可变字体在非默认轴坐标下 `GPOS` 字距变化量与 `rustybuzz` 实际施加值之差（设计单位）。
///
/// 两类偏差，按 HarfBuzz（Blink 同款）的结果补齐：
/// - 小数部分：`rustybuzz` 把 `Device::Variation` 增量四舍五入为整数设计单位，HarfBuzz 在
///   16.16 定点像素尺度下保留小数；
/// - PairPos Format 1 的整个增量：`ttf-parser` 0.25 解析 PairValueRecord 的设备表偏移时以
///   记录数组为基准，而 OpenType 规定以 PairSet 起点为基准，设备表落在切片外即丢失，
///   `rustybuzz` 只施加了默认主轴上的字距（Noto Sans Hebrew 等默认轴为细体的字体在
///   `wght=400` 下整对字距缺失）。这里从原始 `GPOS` 字节按规范偏移重新取设备表。
///
/// `GPOS` 按内部整形方向的顺序施加；内部方向为反向时输出是其倒序，`backward` 时倒序走字形。
fn variable_font_advance_residuals(
    face: &rustybuzz::Face<'_>,
    infos: &[rustybuzz::GlyphInfo],
    shaped_script: Script,
    lang: Option<&str>,
    vertical: bool,
    backward: bool,
    features: &[Feature],
) -> Vec<f64> {
    if infos.is_empty() || !face.is_variable() || !face.has_non_default_variation_coordinates() {
        return Vec::new();
    }
    let mut logical: Vec<(usize, rustybuzz::ttf_parser::GlyphId)> = infos
        .iter()
        .enumerate()
        .map(|(idx, info)| (idx, rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16)))
        .collect();
    if backward {
        logical.reverse();
    }
    let mut residuals = vec![0.0_f64; infos.len()];
    add_gpos_kern_variation_residuals(
        face,
        &logical,
        shaped_script,
        lang,
        vertical,
        features,
        &mut residuals,
    );
    residuals
}

/// `rustybuzz`（同 HarfBuzz `hb_ensure_native_direction`）内部整形方向是否为反向（RTL）。
///
/// 水平方向与文字系统固有方向不一致时，HarfBuzz 先倒转字素再按固有方向整形，最后输出
/// 请求方向的视觉顺序：强制 LTR 的希伯来文内部仍按 RTL 施加 `GPOS`，RTL 中的拉丁文与
/// 公用字符内部按 LTR 施加。固有方向表镜像 `hb_script_get_horizontal_direction`。
fn gpos_order_is_backward(script: Script, text: &str, rtl: bool, vertical: bool) -> bool {
    use rustybuzz::script as sc;
    if vertical {
        return false;
    }
    // `UnicodeBuffer::script` 对未定文字系统返回 UNKNOWN，内部此时不改方向。
    if script == sc::UNKNOWN {
        return rtl;
    }
    let native_rtl = match script {
        sc::ARABIC
        | sc::HEBREW
        | sc::SYRIAC
        | sc::THAANA
        | sc::CYPRIOT
        | sc::KHAROSHTHI
        | sc::PHOENICIAN
        | sc::NKO
        | sc::LYDIAN
        | sc::AVESTAN
        | sc::IMPERIAL_ARAMAIC
        | sc::INSCRIPTIONAL_PAHLAVI
        | sc::INSCRIPTIONAL_PARTHIAN
        | sc::OLD_SOUTH_ARABIAN
        | sc::OLD_TURKIC
        | sc::SAMARITAN
        | sc::MANDAIC
        | sc::MEROITIC_CURSIVE
        | sc::MEROITIC_HIEROGLYPHS
        | sc::MANICHAEAN
        | sc::MENDE_KIKAKUI
        | sc::NABATAEAN
        | sc::OLD_NORTH_ARABIAN
        | sc::PALMYRENE
        | sc::PSALTER_PAHLAVI
        | sc::HATRAN
        | sc::ADLAM
        | sc::HANIFI_ROHINGYA
        | sc::OLD_SOGDIAN
        | sc::SOGDIAN
        | sc::ELYMAIC
        | sc::CHORASMIAN
        | sc::YEZIDI
        | sc::OLD_UYGHUR => Some(true),
        // harfbuzz#1000：这些文字系统两种方向都有，不改请求方向。
        sc::OLD_HUNGARIAN | sc::OLD_ITALIC | sc::RUNIC | sc::TIFINAGH => None,
        _ => Some(false),
    };
    match native_rtl {
        // 固有 RTL 文字系统里只有数字（或区域指示符）、没有字母的 LTR 段按 LTR 整形。
        Some(true) if !rtl => !only_numbers_or_regional_indicators(text),
        Some(native) => native,
        None => rtl,
    }
}

/// 镜像 HarfBuzz 的判断：含十进制数字或区域指示符且不含字母。
fn only_numbers_or_regional_indicators(text: &str) -> bool {
    use icu_properties::GeneralCategoryGroup;
    let mut found = false;
    for c in text.chars() {
        let gc = maps::general_category().get(c);
        if gc == GeneralCategory::DecimalNumber {
            found = true;
        } else if GeneralCategoryGroup::Letter.contains(gc) {
            return false;
        } else if matches!(u32::from(c), 0x1F1E6..=0x1F1FF) {
            found = true;
        }
    }
    found
}

/// 逐对补字距变化量时共用的只读上下文。
struct PairResidualContext<'a> {
    gdef: rustybuzz::ttf_parser::gdef::Table<'a>,
    coords: &'a [rustybuzz::ttf_parser::NormalizedCoordinate],
    /// 原始 `GPOS` 表字节，用于按规范偏移解析 PairPos Format 1 的设备表。
    raw_gpos: Option<&'a [u8]>,
    vertical: bool,
}

fn add_gpos_kern_variation_residuals(
    face: &rustybuzz::Face<'_>,
    glyphs: &[(usize, rustybuzz::ttf_parser::GlyphId)],
    shaped_script: Script,
    lang: Option<&str>,
    vertical: bool,
    features: &[Feature],
    residuals: &mut [f64],
) {
    let kern_tag = if vertical {
        Tag::from_bytes(b"vkrn")
    } else {
        Tag::from_bytes(b"kern")
    };
    if features.iter().any(|f| f.tag == kern_tag && f.value == 0) {
        return;
    }
    let tables = face.tables();
    let (Some(gpos), Some(gdef)) = (tables.gpos, tables.gdef) else {
        return;
    };
    let lookup_indices = collect_gpos_feature_lookups(gpos, shaped_script, lang, kern_tag);
    if lookup_indices.is_empty() {
        return;
    }
    let ctx = PairResidualContext {
        gdef,
        coords: face.variation_coordinates(),
        raw_gpos: face.raw_face().table(Tag::from_bytes(b"GPOS")),
        vertical,
    };
    for lookup_idx in lookup_indices {
        if let Some(lookup) = gpos.lookups.get(lookup_idx) {
            apply_pair_lookup_residuals(lookup, lookup_idx, &ctx, glyphs, residuals);
        }
    }
}

/// `glyphs` 为逻辑顺序的 `(输出下标, 字形)`，残差按输出下标累加。
fn apply_pair_lookup_residuals(
    lookup: rustybuzz::ttf_parser::opentype_layout::Lookup<'_>,
    lookup_idx: u16,
    ctx: &PairResidualContext<'_>,
    glyphs: &[(usize, rustybuzz::ttf_parser::GlyphId)],
    residuals: &mut [f64],
) {
    use rustybuzz::ttf_parser::gpos::{PairAdjustment, PositioningSubtable};

    let ignored = |gid| is_lookup_ignored_glyph(lookup.flags, ctx.gdef, gid);
    let mut i = 0;
    while i < glyphs.len() {
        let (out1, g1) = glyphs[i];
        if ignored(g1) {
            i += 1;
            continue;
        }
        let Some(j) = ((i + 1)..glyphs.len()).find(|&k| !ignored(glyphs[k].1)) else {
            break;
        };
        let (out2, g2) = glyphs[j];
        let matched = lookup
            .subtables
            .into_iter::<PositioningSubtable<'_>>()
            .enumerate()
            .find_map(|(sub_idx, sub)| match sub {
                PositioningSubtable::Pair(pair) => {
                    lookup_pair_adjustment(pair, g1, g2).map(|recs| (sub_idx, pair, recs))
                }
                _ => None,
            });
        if let Some((sub_idx, pair, (v1, v2))) = matched {
            let true_devices = match pair {
                PairAdjustment::Format1 { coverage, .. } => coverage
                    .get(g1)
                    .and_then(|cov_idx| {
                        let sub = raw_gpos_subtable(ctx.raw_gpos?, lookup_idx, sub_idx)?;
                        raw_pair_format1_devices(sub, cov_idx, g2.0, ctx.vertical)
                    })
                    .unwrap_or([None, None]),
                // Format 2 的设备表偏移以子表为基准，`ttf-parser` 解析正确。
                PairAdjustment::Format2 { .. } => [
                    parsed_variation_device(&v1, ctx.vertical),
                    parsed_variation_device(&v2, ctx.vertical),
                ],
            };
            residuals[out1] += device_advance_correction(&v1, true_devices[0], ctx);
            residuals[out2] += device_advance_correction(&v2, true_devices[1], ctx);
            // 对齐 HarfBuzz `PairSet::apply`：匹配后 `if (len2) pos++; buffer->idx = pos;`。
            // 第二个值记录非空时第二个字形已被本对调整过，下一对从它之后开始；否则它作为下一对的首字形。
            i = if is_empty_value_record(&v2) { j } else { j + 1 };
            continue;
        }
        i += 1;
    }
}

fn is_lookup_ignored_glyph(
    flags: rustybuzz::ttf_parser::opentype_layout::LookupFlags,
    gdef: rustybuzz::ttf_parser::gdef::Table<'_>,
    gid: rustybuzz::ttf_parser::GlyphId,
) -> bool {
    use rustybuzz::ttf_parser::gdef::GlyphClass;
    match gdef.glyph_class(gid) {
        Some(GlyphClass::Mark) => flags.ignore_marks(),
        Some(GlyphClass::Base) => flags.ignore_base_glyphs(),
        Some(GlyphClass::Ligature) => flags.ignore_ligatures(),
        _ => false,
    }
}

/// `ttf-parser` 解析出的前进方向 `Device::Variation` 索引 `(外层, 内层)`。
fn parsed_variation_device(
    rec: &rustybuzz::ttf_parser::gpos::ValueRecord<'_>,
    vertical: bool,
) -> Option<(u16, u16)> {
    use rustybuzz::ttf_parser::gpos::Device;
    let dev = if vertical {
        rec.y_advance_device
    } else {
        rec.x_advance_device
    };
    match dev {
        Some(Device::Variation(var)) => Some((var.outer_index, var.inner_index)),
        _ => None,
    }
}

/// 应得的变化量（`true_device` 的精确值）减去 `rustybuzz` 已施加的值
/// （它按 `ttf-parser` 解析出的设备表取整施加；`Device::Hinting` 在无 ppem 时不施加）。
fn device_advance_correction(
    parsed: &rustybuzz::ttf_parser::gpos::ValueRecord<'_>,
    true_device: Option<(u16, u16)>,
    ctx: &PairResidualContext<'_>,
) -> f64 {
    let delta = |dev: Option<(u16, u16)>| {
        dev.and_then(|(outer, inner)| ctx.gdef.glyph_variation_delta(outer, inner, ctx.coords))
    };
    let exact = delta(true_device).map_or(0.0, f64::from);
    let applied =
        delta(parsed_variation_device(parsed, ctx.vertical)).map_or(0.0, |v| f64::from(v.round()));
    exact - applied
}

fn read_be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// 原始 `GPOS` 字节里第 `lookup_idx` 个查找的第 `sub_idx` 个子表（展开 Extension 查找）。
fn raw_gpos_subtable(gpos: &[u8], lookup_idx: u16, sub_idx: usize) -> Option<&[u8]> {
    // GPOS 头：majorVersion、minorVersion、scriptList、featureList、lookupList（均为 Offset16）。
    let lookup_list = gpos.get(usize::from(read_be_u16(gpos, 8)?)..)?;
    let lookup_offset = read_be_u16(lookup_list, 2 + 2 * usize::from(lookup_idx))?;
    let lookup = lookup_list.get(usize::from(lookup_offset)..)?;
    let lookup_type = read_be_u16(lookup, 0)?;
    if sub_idx >= usize::from(read_be_u16(lookup, 4)?) {
        return None;
    }
    let sub = lookup.get(usize::from(read_be_u16(lookup, 6 + 2 * sub_idx)?)..)?;
    if lookup_type == 9 {
        // ExtensionPosFormat1：posFormat、extensionLookupType、Offset32 extensionOffset。
        let ext = usize::try_from(read_be_u32(sub, 4)?).ok()?;
        return sub.get(ext..);
    }
    Some(sub)
}

/// PairPos Format 1 子表里 `(第一字形的覆盖下标, 第二字形)` 两个值记录的前进方向
/// `Device::Variation` 索引。设备表偏移以 PairSet 起点为基准（OpenType GPOS PairPosFormat1）。
fn raw_pair_format1_devices(
    sub: &[u8],
    cov_idx: u16,
    second: u16,
    vertical: bool,
) -> Option<[Option<(u16, u16)>; 2]> {
    if read_be_u16(sub, 0)? != 1 {
        return None;
    }
    let formats = [read_be_u16(sub, 4)?, read_be_u16(sub, 6)?];
    if cov_idx >= read_be_u16(sub, 8)? {
        return None;
    }
    let set = sub.get(usize::from(read_be_u16(sub, 10 + 2 * usize::from(cov_idx))?)..)?;
    let count = usize::from(read_be_u16(set, 0)?);
    let lens = formats.map(|f| 2 * f.count_ones() as usize);
    let record_len = 2 + lens[0] + lens[1];
    let record_at = |k: usize| 2 + k * record_len;
    // PairValueRecord 按第二字形升序排列，二分查找。
    let (mut lo, mut hi) = (0, count);
    let mut found = None;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match read_be_u16(set, record_at(mid))?.cmp(&second) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                found = Some(mid);
                break;
            }
        }
    }
    let record = record_at(found?);
    let device_bit: u16 = if vertical { 0x0080 } else { 0x0040 };
    let device = |format: u16, start: usize| -> Option<(u16, u16)> {
        if format & device_bit == 0 {
            return None;
        }
        // 值记录字段按格式位从低到高排列，每个 2 字节。
        let field = (format & (device_bit - 1)).count_ones() as usize;
        let offset = usize::from(read_be_u16(set, start + 2 * field)?);
        if offset == 0 {
            return None;
        }
        let table = set.get(offset..)?;
        // deltaFormat 0x8000 = VariationIndex：deltaSetOuterIndex、deltaSetInnerIndex。
        (read_be_u16(table, 4)? == 0x8000)
            .then(|| Some((read_be_u16(table, 0)?, read_be_u16(table, 2)?)))
            .flatten()
    };
    Some([
        device(formats[0], record + 2),
        device(formats[1], record + 2 + lens[0]),
    ])
}

fn collect_gpos_feature_lookups(
    gpos: rustybuzz::ttf_parser::opentype_layout::LayoutTable<'_>,
    shaped_script: Script,
    lang: Option<&str>,
    feature_tag: Tag,
) -> Vec<u16> {
    let script_tag = opentype_script_tag(shaped_script);
    let script = gpos
        .scripts
        .find(script_tag)
        .or_else(|| gpos.scripts.find(Tag::from_bytes(b"DFLT")))
        .or_else(|| gpos.scripts.find(Tag::from_bytes(b"dflt")))
        .or_else(|| gpos.scripts.find(Tag::from_bytes(b"latn")));
    let Some(script) = script else {
        return Vec::new();
    };
    let lang_sys = lang
        .and_then(opentype_lang_tag)
        .and_then(|tag| script.languages.find(tag))
        .or(script.default_language);
    let Some(lang_sys) = lang_sys else {
        return Vec::new();
    };
    let mut lookups = BTreeSet::new();
    for feat_idx in lang_sys.feature_indices {
        if let Some(feat) = gpos.features.get(feat_idx) {
            if feat.tag == feature_tag {
                for li in feat.lookup_indices {
                    lookups.insert(li);
                }
            }
        }
    }
    lookups.into_iter().collect()
}

fn lookup_pair_adjustment<'a>(
    pair: rustybuzz::ttf_parser::gpos::PairAdjustment<'a>,
    g1: rustybuzz::ttf_parser::GlyphId,
    g2: rustybuzz::ttf_parser::GlyphId,
) -> Option<(
    rustybuzz::ttf_parser::gpos::ValueRecord<'a>,
    rustybuzz::ttf_parser::gpos::ValueRecord<'a>,
)> {
    use rustybuzz::ttf_parser::gpos::PairAdjustment;
    match pair {
        PairAdjustment::Format1 { coverage, sets } => {
            let cov_idx = coverage.get(g1)?;
            sets.get(cov_idx)?.get(g2)
        }
        PairAdjustment::Format2 {
            coverage,
            classes,
            matrix,
        } => {
            coverage.get(g1)?;
            matrix.get((classes.0.get(g1), classes.1.get(g2)))
        }
    }
}

fn is_empty_value_record(rec: &rustybuzz::ttf_parser::gpos::ValueRecord<'_>) -> bool {
    rec.x_placement == 0
        && rec.y_placement == 0
        && rec.x_advance == 0
        && rec.y_advance == 0
        && rec.x_placement_device.is_none()
        && rec.y_placement_device.is_none()
        && rec.x_advance_device.is_none()
        && rec.y_advance_device.is_none()
}

fn opentype_script_tag(shaped_script: Script) -> Tag {
    let bytes = shaped_script.tag().to_bytes();
    match &bytes {
        b"Hira" | b"Kana" => Tag::from_bytes(b"kana"),
        b"Hani" => Tag::from_bytes(b"hani"),
        b"Zyyy" | b"Zinh" | b"Zzzz" => Tag::from_bytes(b"DFLT"),
        _ => Tag::from_bytes(&bytes.map(|b| b.to_ascii_lowercase())),
    }
}

fn opentype_lang_tag(lang: &str) -> Option<Tag> {
    let lower = lang.to_ascii_lowercase();
    let tag = match lower.as_str() {
        "ja" | "ja-jp" => b"JAN ",
        "zh-hk" | "zh-mo" => b"ZHH ",
        "zh-tw" => b"ZHT ",
        "zh" | "zh-cn" | "zh-sg" => b"ZHS ",
        "ko" | "ko-kr" => b"KOR ",
        "tr" | "tr-tr" => b"TRK ",
        "ar" => b"ARA ",
        "th" => b"THA ",
        "ru" => b"RUS ",
        _ => return None,
    };
    Some(Tag::from_bytes(tag))
}

fn default_script_for_lang(lang: &str) -> Option<Script> {
    let primary = lang.split(['-', '_']).next().unwrap_or("");
    match primary {
        "ko" => Some(script::HANGUL),
        "ja" => Some(script::HAN),
        "zh" => Some(script::HAN),
        "ar" | "fa" | "ur" => Some(script::ARABIC),
        "th" => Some(script::THAI),
        "ru" | "uk" | "bg" | "sr" => Some(script::CYRILLIC),
        _ => None,
    }
}

/// 按 UAX #50（CSS Writing Modes `text-orientation: mixed`）判断字符在竖排中是否直立显示。
///
/// 对齐 Blink `Character::IsUprightInMixedVertical`：`Vertical_Orientation` 不是 `R` 即直立
/// （`Tr` / `Tu` 的竖排变体由整形时的 `vert` 特性负责）。数据表见 [`crate::vertical_orientation`]。
pub fn is_vertical_upright(ch: char) -> bool {
    vertical_orientation(ch) != VerticalOrientation::Rotated
}

/// 判断字符是否属于在 CSS Ruby `space-around` 均分时允许展开间距的 CJK 字符
/// （汉字、假名、谚文及全角形式；不含 UAX #50 里其余直立符号）。
pub fn is_cjk_expansion_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x11FF
            | 0x2018..=0x201F
            | 0x2026
            | 0x2E80..=0x2FDF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

/// 双向重排后的视觉段（从左到右顺序）。
#[derive(Debug, Clone)]
pub struct VisualBidiRun {
    pub byte_start: usize,
    pub byte_end: usize,
    pub rtl: bool,
}

/// 判定文本是否严格由纯 LTR / 中性字符组成（不含 R/AL/AN、段落分隔符或双向控制字符）：
/// 满足该条件时在 `Direction::Ltr` 段落中 UAX #9 必然解析为单段 0 级 LTR，可跳过 `BidiInfo` 分配。
#[inline]
pub(crate) fn is_pure_ltr_text(s: &str) -> bool {
    s.chars().all(|c| {
        matches!(
            c,
            '\t'
                | '\u{0020}'..='\u{0084}'
                | '\u{0086}'..='\u{058F}'
                | '\u{2010}'..='\u{2027}'
                | '\u{3000}'..='\u{A4CF}'
                | '\u{AC00}'..='\u{D7AF}'
                | '\u{FF00}'..='\u{FFEF}'
        )
    })
}

/// 对单行逻辑文本运行 UAX #9 双向算法，返回从左到右排列的视觉段列表。
pub fn bidi_visual_runs(line_text: &str, base_direction: Direction) -> Vec<VisualBidiRun> {
    if line_text.is_empty() {
        return Vec::new();
    }
    if base_direction == Direction::Ltr && is_pure_ltr_text(line_text) {
        return vec![VisualBidiRun {
            byte_start: 0,
            byte_end: line_text.len(),
            rtl: false,
        }];
    }
    let base_level = match base_direction {
        Direction::Ltr => Level::ltr(),
        Direction::Rtl => Level::rtl(),
    };
    let bidi = BidiInfo::new(line_text, Some(base_level));
    let Some(para) = bidi.paragraphs.first() else {
        return vec![VisualBidiRun {
            byte_start: 0,
            byte_end: line_text.len(),
            rtl: base_direction == Direction::Rtl,
        }];
    };
    let (levels, runs) = bidi.visual_runs(para, 0..line_text.len());
    runs.into_iter()
        .map(|range| {
            let rtl = levels
                .get(range.start)
                .map_or(base_direction == Direction::Rtl, Level::is_rtl);
            VisualBidiRun {
                byte_start: range.start,
                byte_end: range.end,
                rtl,
            }
        })
        .collect()
}

/// 按字符在 `font-family` 回退栈中挑出第一个包含字形的锁定字体；
/// 簇内有 emoji 变体序列（VS15 / VS16）时，只取接受这些序列的字体（见
/// [`LoadedFont::accepts_emoji_sequence`]）。
pub fn pick_font_for_cluster<'a>(
    fonts: &'a FontRegistry,
    stack: &[String],
    cluster_text: &str,
) -> Option<&'a LoadedFont> {
    pick_font_for_cluster_with_pool(fonts, stack, cluster_text, None)
}

pub(crate) fn pick_font_for_cluster_with_pool<'a>(
    fonts: &'a FontRegistry,
    stack: &[String],
    cluster_text: &str,
    pool: Option<&FacePool<'a>>,
) -> Option<&'a LoadedFont> {
    let base_ch = cluster_text
        .chars()
        .find(|&c| !c.is_control())
        .or_else(|| cluster_text.chars().next())?;
    let is_single_scalar = base_ch.len_utf8() == cluster_text.len();
    // 单标量簇不含任何变体选择符（VS15/VS16/IVS 至少 2 个标量），免去 ICU/cmap14 查询。
    let sequences = if is_single_scalar {
        Vec::new()
    } else {
        EmojiPresentation::sequences_of_cluster(cluster_text)
    };
    let fits = |font: &LoadedFont| {
        sequences
            .iter()
            .all(|&(ch, presentation)| font.accepts_emoji_sequence(ch, presentation))
    };
    // 其他变体序列（标准化变体、表意文字变体）先找 cmap 14 收录该序列的字体。
    if !is_single_scalar && sequences.is_empty() {
        if let Some(font) = fonts.variation_face(stack, cluster_text) {
            return Some(font);
        }
    }
    let mut first = None;
    let mut first_drawable = None;
    let mut first_decomposed_fits = None;
    let mut first_decomposed_drawable = None;
    let mut first_base_fits = None;
    let mut first_base_drawable = None;
    let cluster_drawable = |font: &LoadedFont| -> bool {
        let Some(face) = font.rustybuzz_face(400) else {
            return false;
        };
        let mut input = UnicodeBuffer::new();
        input.push_str(cluster_text);
        input.guess_segment_properties();
        let shaped = rustybuzz::shape(&face, &[], input);
        !shaped.glyph_infos().is_empty()
            && shaped.glyph_infos().iter().all(|info| info.glyph_id != 0)
    };
    for font in fonts.candidates_for_char(stack, base_ch) {
        first.get_or_insert(font);
        let direct_cmap = is_single_scalar && font.has_glyph(base_ch);
        if !is_single_scalar && font.has_glyph(base_ch) {
            if fits(font) {
                first_base_fits.get_or_insert(font);
            } else {
                first_base_drawable.get_or_insert(font);
            }
        }
        let drawable = if direct_cmap {
            true
        } else {
            // cmap 没有预组字符时，HarfBuzz 仍可能用基字和组合符号绘出整簇。
            // 同理，仅命中基字不代表组合标记也可绘制，必须整簇检查 .notdef；
            // 结果是字体字节与字素簇的纯函数，缓存在 FaceCaches 上避免重复整形。
            font.can_shape_cluster(cluster_text, || {
                let probe = |face: &rustybuzz::Face<'_>| {
                    let mut input = UnicodeBuffer::new();
                    input.push_str(cluster_text);
                    input.guess_segment_properties();
                    let shaped = rustybuzz::shape(face, &[], input);
                    !shaped.glyph_infos().is_empty()
                        && shaped.glyph_infos().iter().all(|info| info.glyph_id != 0)
                };
                match pool {
                    Some(pool) => pool.with_face(font, 400, probe).unwrap_or(false),
                    None => font.rustybuzz_face(400).is_some_and(|face| probe(&face)),
                }
            })
        };
        if !drawable {
            continue;
        }
        // 单标量预组字符若当前字体 cmap 未收录、仅靠 HarfBuzz 拆成基字+组合符绘制，
        // 须先扫描后续回退字体寻找原生预组字形（对齐 Blink 全栈 cmap 优先策略，避免无拉丁
        // GPOS 锚点的中日文字体抢占带变音符拉丁字母而使组合符落到下一字母上方）。
        if is_single_scalar && !direct_cmap {
            if fits(font) {
                first_decomposed_fits.get_or_insert(font);
            } else {
                first_decomposed_drawable.get_or_insert(font);
            }
            continue;
        }
        if fits(font) {
            return Some(font);
        }
        first_drawable.get_or_insert(font);
    }
    // 多标量字素簇（如键帽序列 `1\u{FE0F}\u{20E3}`）中，子集化表情/符号字体的 unicode-range
    // 可能只覆盖后续组合标量（如 U+20E3）而排除 ASCII 基字符；在基字符候选未完全覆盖时再按
    // 后续非控制标量扫描一次，仅接受可完整绘制整簇（无 .notdef）的字体。
    if !is_single_scalar {
        for sc in cluster_text.chars() {
            if sc == base_ch
                || sc.is_control()
                || matches!(sc, '\u{FE0E}' | '\u{FE0F}' | '\u{200D}')
            {
                continue;
            }
            for font in fonts.candidates_for_char(stack, sc) {
                if !cluster_drawable(font) {
                    continue;
                }
                if fits(font) {
                    return Some(font);
                }
                first_drawable.get_or_insert(font);
            }
        }
    }
    first_decomposed_fits
        .or(first_drawable)
        .or(first_decomposed_drawable)
        .or(first_base_fits)
        .or(first_base_drawable)
        .or(first)
}

/// 按 Blink `LayoutUnit`（1/64 CSS px）量化坐标。
#[inline]
pub fn snap_layout_unit(px: f64) -> f64 {
    (px * 64.0).round() / 64.0
}

/// 按 Blink `LayoutUnit::FromFloatFloor` 向下量化至 1/64 CSS px（用于字素簇左边界）。
#[inline]
pub fn floor_layout_unit(px: f64) -> f64 {
    (px * 64.0).floor() / 64.0
}

/// 按 Blink `LayoutUnit::FromFloatCeil` 向上量化至 1/64 CSS px（用于字素簇右边界）。
#[inline]
pub fn ceil_layout_unit(px: f64) -> f64 {
    (px * 64.0).ceil() / 64.0
}
