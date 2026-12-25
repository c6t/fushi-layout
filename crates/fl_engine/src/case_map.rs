//! 文本节点级的大小写映射（CSS Text 3 §2.1 `text-transform: uppercase | lowercase`）。
//!
//! 大小写映射有跨字素簇的上下文，逐个字素簇映射会把它丢掉：
//! - Unicode SpecialCasing 的 Final_Sigma（与语言无关）：词尾 `Σ` 小写为 `ς`，其余为 `σ`；
//! - 希腊语大写（`lang="el"`，ICU `GreekUpper`）：去掉调号与气号，去掉调号的元音后面的 `ι` / `υ`
//!   补分音符（`άι` → `ΑΪ`），独立成词的析取连词 `ή` 保留调号，下加 iota 变成大写 `Ι`。
//!
//! Chromium 对每个 DOM 文本节点整体调用 ICU 映射，上下文止于文本节点边界（`ή<span>x</span>`
//! 里的 `ή` 看不到 `x`，`ΟΔΟ<span>Σ</span>` 的 `Σ` 看不到前文）。这里按同样的窗口整体映射，
//! 再按输入字素簇拆回，字素簇与 DOM 偏移仍一一对应。

use std::collections::BTreeSet;

use icu_properties::{maps, sets, GeneralCategory};

use crate::greek_upper_data::{ACCENT, DIALYTIKA, GREEK_LETTERS, VOWEL, YPOGEGRAMMENI};
use crate::style::TextTransform;
use crate::text::{apply_text_transform, capitalize_cluster, GraphemeSlice};

/// 组合附标带来的分音符（区别于预组合的 [`DIALYTIKA`]：不改用预组合大写，只追加 U+0308）。
const COMBINING_DIALYTIKA: u8 = 0x10;
/// 其他希腊附标（气号、长短音符、koronis），大写时直接去掉。
const OTHER_DIACRITIC: u8 = 0x20;

/// 上一个字母是去掉了预组合调号的元音。
const AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT: u8 = 0x01;
/// 上一个字母是去掉了组合调号的元音。
const AFTER_VOWEL_WITH_COMBINING_ACCENT: u8 = 0x02;
/// 前文（跳过大小写可忽略字符）是有大小写的字符。
const AFTER_CASED: u8 = 0x04;

/// 一个 DOM 文本节点的全部字素簇按 `text-transform` 整体映射，返回与输入一一对应的映射结果。
///
/// `capitalize` 不在这里处理（它依赖词界，见 `text::capitalize_cluster`），按原样返回。
pub fn transform_text_node(
    slices: &[GraphemeSlice],
    transform: TextTransform,
    lang: Option<&str>,
) -> Vec<String> {
    match transform {
        TextTransform::Uppercase if is_greek(lang) => greek_uppercase(slices),
        TextTransform::Lowercase => {
            let mut out = map_each(slices, transform, lang);
            apply_final_sigma(slices, &mut out);
            out
        }
        TextTransform::None
        | TextTransform::Uppercase
        | TextTransform::Capitalize
        | TextTransform::FullWidth
        | TextTransform::FullSizeKana => map_each(slices, transform, lang),
    }
}

/// 逐个字素簇映射（不需要跨簇上下文的情形）。
fn map_each(slices: &[GraphemeSlice], transform: TextTransform, lang: Option<&str>) -> Vec<String> {
    slices
        .iter()
        .map(|s| apply_text_transform(&s.text, transform, lang))
        .collect()
}

/// 生效语言的主子标签是否为希腊语 `el`（ICU 只对 `el` 启用 `GreekUpper`，不含 `grc`）。
fn is_greek(lang: Option<&str>) -> bool {
    lang.and_then(|tag| tag.split(['-', '_']).next())
        .is_some_and(|primary| primary.eq_ignore_ascii_case("el"))
}

/// 生效语言的主子标签是否为荷兰语 `nl`（`nl`、`nl-NL`、`nl-BE` 等）。
pub(crate) fn is_dutch(lang: Option<&str>) -> bool {
    lang.and_then(|tag| tag.split(['-', '_']).next())
        .is_some_and(|primary| primary.eq_ignore_ascii_case("nl"))
}

/// 判断字素簇是否为指定 ASCII 拉丁字母（可选跟随组合附标，不含格式控制符）。
fn is_latin_letter_cluster(cluster: &str, lower: char, upper: char) -> bool {
    let mut chars = cluster.chars();
    matches!(chars.next(), Some(c) if c == lower || c == upper)
        && chars.all(|c| {
            matches!(
                maps::general_category().get(c),
                GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
            )
        })
}

/// 词首大小写转换与首字选择共用同一个二合字母定义，包括附标。
pub(crate) fn is_ij_pair(first: &str, second: &str) -> bool {
    is_latin_letter_cluster(first, 'i', 'I') && is_latin_letter_cluster(second, 'j', 'J')
}

/// 荷兰语（`lang` 主子标签为 `nl`）`text-transform: capitalize` 词首二合字母 `IJ` 判定：
/// 当前字素簇紧跟在词首 `i`/`I` 之后、同属一词且为 `j`/`J` 时返回 `true`，需一并大写为 `J`。
pub(crate) fn is_dutch_ij_second(
    slices: &[GraphemeSlice],
    cluster_idx: usize,
    starts: &BTreeSet<usize>,
    lang: Option<&str>,
) -> bool {
    if !is_dutch(lang) || cluster_idx == 0 {
        return false;
    }
    let curr = &slices[cluster_idx];
    if starts.contains(&curr.byte_start) {
        return false;
    }
    let prev = &slices[cluster_idx - 1];
    starts.contains(&prev.byte_start) && is_ij_pair(&prev.text, &curr.text)
}

/// 对整个文本节点按词界集合执行 `text-transform: capitalize`，含荷兰语词首 `IJ` 与立陶宛语去上点规则。
pub fn capitalize_text_node(
    slices: &[GraphemeSlice],
    starts: &BTreeSet<usize>,
    lang: Option<&str>,
) -> Vec<String> {
    slices
        .iter()
        .enumerate()
        .map(|(idx, slice)| {
            let is_start =
                starts.contains(&slice.byte_start) || is_dutch_ij_second(slices, idx, starts, lang);
            capitalize_cluster(&slice.text, !is_start, lang)
        })
        .collect()
}

/// 字符在大小写上下文里的类别（ICU `ucase_getTypeOrIgnorable`：可忽略优先于有大小写）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseKind {
    /// `Case_Ignorable`（组合附标、撇号、中点等）。
    Ignorable,
    /// `Cased`。
    Cased,
    /// 两者都不是（空白、标点、数字等）。
    Uncased,
}

fn case_kind(c: char) -> CaseKind {
    if sets::case_ignorable().contains(c) {
        CaseKind::Ignorable
    } else if sets::cased().contains(c) {
        CaseKind::Cased
    } else {
        CaseKind::Uncased
    }
}

/// 跳过大小写可忽略字符后，第一个字符是否有大小写；到头为否。
fn next_is_cased(mut chars: impl Iterator<Item = char>) -> bool {
    chars
        .find(|&c| case_kind(c) != CaseKind::Ignorable)
        .is_some_and(|c| case_kind(c) == CaseKind::Cased)
}

/// 把文本节点展开成 `(字素簇下标, 字符)` 序列。
fn flatten(slices: &[GraphemeSlice]) -> Vec<(usize, char)> {
    slices
        .iter()
        .enumerate()
        .flat_map(|(k, s)| s.text.chars().map(move |c| (k, c)))
        .collect()
}

/// Unicode SpecialCasing Final_Sigma：`Σ` 前面（跳过可忽略字符）是有大小写的字符，
/// 后面（跳过可忽略字符）不是有大小写的字符时，小写为 `ς`。
fn apply_final_sigma(slices: &[GraphemeSlice], out: &mut [String]) {
    let chars = flatten(slices);
    for (pos, &(cluster, c)) in chars.iter().enumerate() {
        if c != 'Σ' {
            continue;
        }
        let before = next_is_cased(chars[..pos].iter().rev().map(|&(_, c)| c));
        let after = next_is_cased(chars[pos + 1..].iter().map(|&(_, c)| c));
        if before && !after {
            if let Some(rest) = out[cluster].strip_prefix('σ') {
                out[cluster] = format!("ς{rest}");
            }
        }
    }
}

/// 希腊字母查表：大写基字母与附标标志。
fn greek_letter(c: char) -> Option<(char, u8)> {
    GREEK_LETTERS
        .binary_search_by_key(&c, |&(cp, _, _)| cp)
        .ok()
        .map(|i| (GREEK_LETTERS[i].1, GREEK_LETTERS[i].2))
}

/// 跟在希腊字母后的组合附标（ICU `getDiacriticData`）；0 表示不是希腊附标。
fn diacritic_data(c: char) -> u8 {
    match c {
        // varia、tonos / oxia、perispomeni，及看起来像 perispomeni 的扬抑符、波浪号、倒短音符
        '\u{0300}' | '\u{0301}' | '\u{0342}' | '\u{0302}' | '\u{0303}' | '\u{0311}' => ACCENT,
        '\u{0308}' => COMBINING_DIALYTIKA,
        '\u{0344}' => COMBINING_DIALYTIKA | ACCENT,
        '\u{0345}' => YPOGEGRAMMENI,
        // 长音符、短音符、psili、dasia、koronis
        '\u{0304}' | '\u{0306}' | '\u{0313}' | '\u{0314}' | '\u{0343}' => OTHER_DIACRITIC,
        _ => 0,
    }
}

/// ICU `GreekUpper::toUpper` 在整个文本节点上运行，输出按字母所在的字素簇拆回。
fn greek_uppercase(slices: &[GraphemeSlice]) -> Vec<String> {
    let chars = flatten(slices);
    let mut out = vec![String::new(); slices.len()];
    let mut state: u8 = 0;
    let mut i = 0;
    while i < chars.len() {
        let (cluster, c) = chars[i];
        let mut next = i + 1;
        let mut next_state: u8 = match case_kind(c) {
            CaseKind::Ignorable => state & AFTER_CASED,
            CaseKind::Cased => AFTER_CASED,
            CaseKind::Uncased => 0,
        };
        let Some((mut upper, mut data)) = greek_letter(c) else {
            out[cluster].extend(c.to_uppercase());
            i = next;
            state = next_state;
            continue;
        };
        // 前一个元音去掉了调号（且没有分音符）时，后面的 ι / υ 补分音符，保住二合元音的读音。
        let after_accented_vowel =
            state & (AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT | AFTER_VOWEL_WITH_COMBINING_ACCENT);
        if data & VOWEL != 0 && after_accented_vowel != 0 && matches!(upper, 'Ι' | 'Υ') {
            data |= if state & AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT != 0 {
                DIALYTIKA
            } else {
                COMBINING_DIALYTIKA
            };
        }
        let mut ypogegrammeni = usize::from(data & YPOGEGRAMMENI != 0);
        let has_precomposed_accent = data & ACCENT != 0;
        while let Some(&(_, d)) = chars.get(next) {
            let extra = diacritic_data(d);
            if extra == 0 {
                break;
            }
            data |= extra;
            if extra & YPOGEGRAMMENI != 0 {
                ypogegrammeni += 1;
            }
            next += 1;
        }
        if data & (VOWEL | ACCENT | DIALYTIKA) == VOWEL | ACCENT {
            next_state |= if has_precomposed_accent {
                AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT
            } else {
                AFTER_VOWEL_WITH_COMBINING_ACCENT
            };
        }
        let mut add_tonos = false;
        let standalone =
            state & AFTER_CASED == 0 && !next_is_cased(chars[next..].iter().map(|&(_, c)| c));
        if upper == 'Η' && data & ACCENT != 0 && ypogegrammeni == 0 && standalone {
            // 析取连词「ή」（或）独立成词时保留调号，判定窗口与 Final_Sigma 相同。
            if has_precomposed_accent {
                upper = 'Ή';
            } else {
                add_tonos = true;
            }
        } else if data & DIALYTIKA != 0 {
            // 带分音符的 ι / υ 尽量输出预组合大写。
            match upper {
                'Ι' => upper = 'Ϊ',
                'Υ' => upper = 'Ϋ',
                _ => {}
            }
            if matches!(upper, 'Ϊ' | 'Ϋ') {
                data &= !(DIALYTIKA | COMBINING_DIALYTIKA);
            }
        }
        let s = &mut out[cluster];
        s.push(upper);
        if data & (DIALYTIKA | COMBINING_DIALYTIKA) != 0 {
            s.push('\u{0308}');
        }
        if add_tonos {
            s.push('\u{0301}');
        }
        for _ in 0..ypogegrammeni {
            s.push('Ι');
        }
        i = next;
        state = next_state;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::transform_text_node;
    use crate::style::TextTransform;
    use crate::text::segment_graphemes;

    fn map(text: &str, transform: TextTransform, lang: &str) -> String {
        transform_text_node(&segment_graphemes(text), transform, Some(lang)).concat()
    }

    /// 期望值均为 Chromium（chrome-headless-shell）`innerText` 的实测输出。
    #[test]
    fn greek_uppercase_matches_chromium() {
        let up = |t| map(t, TextTransform::Uppercase, "el");
        assert_eq!(
            up("άνθρωπος, ελληνικά, Μαΐου, ρολόι, αύριο"),
            "ΑΝΘΡΩΠΟΣ, ΕΛΛΗΝΙΚΑ, ΜΑΪΟΥ, ΡΟΛΟΪ, ΑΥΡΙΟ"
        );
        assert_eq!(up("ή εσύ ή εγώ; Ή, ήταν, ά-ή"), "Ή ΕΣΥ Ή ΕΓΩ; Ή, ΗΤΑΝ, Α-Ή");
        assert_eq!(
            up("ᾠδή ᾳ ᾼ ἀρχῇ ῥ ϊ ϋ ΐ ΰ άι άυ αϊ"),
            "ΩΙΔΗ ΑΙ ΑΙ ΑΡΧΗΙ Ρ Ϊ Ϋ Ϊ Ϋ ΑΪ ΑΫ ΑΪ"
        );
        // 组合附标：分音符保持组合形式，组合调号去掉后补的也是组合分音符，独立 ή 补组合 tonos。
        assert_eq!(
            up("ι\u{308}\u{301} α\u{301}ι η\u{301} ω\u{314}\u{342}\u{345}"),
            "Ι\u{308} ΑΙ\u{308} Η\u{301} ΩΙ"
        );
        // 上下文止于文本节点：节点末尾的 ή 后面没有字母。
        assert_eq!(up("ή"), "Ή");
    }

    #[test]
    fn greek_rules_only_apply_to_el() {
        assert_eq!(
            map("άνθρωπος ή", TextTransform::Uppercase, "en"),
            "ΆΝΘΡΩΠΟΣ Ή"
        );
        assert_eq!(map("ά", TextTransform::Uppercase, "el-GR"), "Α");
    }

    #[test]
    fn final_sigma_matches_chromium() {
        for lang in ["el", "en"] {
            let lo = |t| map(t, TextTransform::Lowercase, lang);
            // U+03C2 为词尾 ς，U+03C3 为词首 / 词中 / 孤立 σ。
            assert_eq!(
                lo("ΟΔΟΣ ΠΑΝΕΠΙΣΤΗΜΙΟΥ, ΣΟΦΟΣ ΚΑΙ ΠΙΣΤΟΣ Σ ΑΣ. ΑΣ' ΑΣ-Β"),
                "οδο\u{3C2} πανεπι\u{3C3}τημιου, \u{3C3}οφο\u{3C2} και πι\u{3C3}το\u{3C2} \
                 \u{3C3} α\u{3C2}. α\u{3C2}' α\u{3C2}-β"
            );
            assert_eq!(lo("ΟΔΟΣ"), "οδο\u{3C2}");
            assert_eq!(lo("ΣΟΦΟΣ."), "\u{3C3}οφο\u{3C2}.");
            assert_eq!(lo("Σ"), "\u{3C3}");
            assert_eq!(lo("ΑΣ'"), "α\u{3C2}'");
            assert_eq!(lo("ΑΣ-Β"), "α\u{3C2}-β");
        }
        // 上下文止于文本节点：只有 `Σ` 的节点看不到前文。
        assert_eq!(map("Σ", TextTransform::Lowercase, "el"), "\u{3C3}");
    }

    #[test]
    fn output_stays_aligned_with_clusters() {
        let slices = segment_graphemes("ά\u{301}ι Σ");
        let out = transform_text_node(&slices, TextTransform::Uppercase, Some("el"));
        assert_eq!(out.len(), slices.len());
    }

    #[test]
    fn dutch_capitalize_uppercases_initial_ij_digraph() {
        use super::capitalize_text_node;
        use crate::text::capitalize_boundaries;

        let cap = |text: &str, lang: &str| {
            let slices = segment_graphemes(text);
            let starts = capitalize_boundaries(text, None);
            capitalize_text_node(&slices, &starts, Some(lang)).concat()
        };
        for lang in ["nl", "nl-NL", "nl-BE"] {
            assert_eq!(cap("ijsselmeer", lang), "IJsselmeer");
            assert_eq!(cap("ijs", lang), "IJs");
            assert_eq!(cap("IJssel", lang), "IJssel");
            assert_eq!(cap("Ijssel", lang), "IJssel");
            assert_eq!(
                cap("het ijsselmeer en 'ijs', zij", lang),
                "Het IJsselmeer En 'IJs', Zij"
            );
        }
        assert_eq!(cap("ijsselmeer", "en"), "Ijsselmeer");
        assert_eq!(cap("ijs", "en"), "Ijs");
    }

    #[test]
    fn lithuanian_transform_text_node_preserves_and_strips_dot() {
        assert_eq!(
            map("\u{00CC} \u{00CD} \u{0128} I\u{0301} J\u{0301} \u{012E}\u{0301}", TextTransform::Lowercase, "lt"),
            "i\u{0307}\u{0300} i\u{0307}\u{0301} i\u{0307}\u{0303} i\u{0307}\u{0301} j\u{0307}\u{0301} \u{012F}\u{0307}\u{0301}"
        );
        assert_eq!(
            map(
                "i\u{0307} j\u{0307} i\u{0307}\u{0301}",
                TextTransform::Uppercase,
                "lt"
            ),
            "I J I\u{0301}"
        );
    }

    #[test]
    fn full_width_and_full_size_kana_preserve_cluster_alignment() {
        let slices = segment_graphemes("ab 12ｱﾞ");
        let fw = transform_text_node(&slices, TextTransform::FullWidth, Some("ja"));
        assert_eq!(fw.len(), slices.len());
        assert_eq!(fw.concat(), "ａｂ\u{3000}１２ア\u{3099}");

        let kana_slices = segment_graphemes("きょう・ショック・ｧｯ");
        let fsk = transform_text_node(&kana_slices, TextTransform::FullSizeKana, Some("ja"));
        assert_eq!(fsk.len(), kana_slices.len());
        assert_eq!(fsk.concat(), "きよう・シヨツク・ｱﾂ");
    }
}
