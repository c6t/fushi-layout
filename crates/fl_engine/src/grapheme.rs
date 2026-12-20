//! 扩展字素簇边界：ICU4X `GraphemeClusterSegmenter`（UAX #29，根区域设置）+ Unicode 17.0 GB9c。
//!
//! ICU4X 1.5 内置 Unicode 15.1 数据，GB9c（印度系连写不断）只覆盖 6 个 virama。参考端
//! Chromium 的 `Intl.Segmenter('und')` 已是 Unicode 17.0：InCB=Linker 扩到 20 个（高棉 coeng
//! U+17D2、缅文 virama U+1039、傣担 sakot 等），`ស្ត្រី`、`င်္ဂ` 都是一个字素簇。这里在 ICU4X 的
//! 边界上按 17.0 的 InCB 数据（`incb_data.rs`，由 `scripts/gen_incb.mjs` 生成）删去 GB9c 禁止的
//! 边界。GB9c 只禁止断开、不新增边界，且排在 GB3–GB9b 之后不与它们冲突，所以只删不加。

use icu_segmenter::GraphemeClusterSegmenter;

use crate::incb_data::{INCB_CONSONANT, INCB_EXTEND, INCB_LINKER};

fn in_ranges(table: &[(u32, u32)], c: char) -> bool {
    let cp = u32::from(c);
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                std::cmp::Ordering::Less
            } else if lo > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// GB9c：`\p{InCB=Consonant} [\p{InCB=Extend}\p{InCB=Linker}]* \p{InCB=Linker}
/// [\p{InCB=Extend}\p{InCB=Linker}]* × \p{InCB=Consonant}`。
fn gb9c_forbids_break(text: &str, pos: usize) -> bool {
    if !text[pos..]
        .chars()
        .next()
        .is_some_and(|c| in_ranges(INCB_CONSONANT, c))
    {
        return false;
    }
    let mut seen_linker = false;
    for c in text[..pos].chars().rev() {
        if in_ranges(INCB_LINKER, c) {
            seen_linker = true;
        } else if !in_ranges(INCB_EXTEND, c) {
            return seen_linker && in_ranges(INCB_CONSONANT, c);
        }
    }
    false
}

/// 文本的扩展字素簇边界（UTF-8 字节偏移，含 0 与 `text.len()`；空文本只有 0）。
pub(crate) fn grapheme_boundaries(text: &str) -> Vec<usize> {
    GraphemeClusterSegmenter::new()
        .segment_str(text)
        .filter(|&pos| pos == 0 || pos >= text.len() || !gb9c_forbids_break(text, pos))
        .collect()
}

/// 返回文本首个扩展字素簇的 UTF-8 字节长度（空文本返回 0）。
///
/// 惰性推进到首个不被 Unicode 17.0 GB9c 禁止的边界，避免对整段文本分配边界数组。
pub(crate) fn first_grapheme_len(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    GraphemeClusterSegmenter::new()
        .segment_str(text)
        .find(|&pos| pos > 0 && (pos >= text.len() || !gb9c_forbids_break(text, pos)))
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::{first_grapheme_len, grapheme_boundaries};

    fn clusters(text: &str) -> Vec<&str> {
        grapheme_boundaries(text)
            .windows(2)
            .map(|w| &text[w[0]..w[1]])
            .collect()
    }

    #[test]
    fn unicode_17_conjunct_linkers_keep_stacks_together() {
        // 期望值为 Chromium 158 `Intl.Segmenter('und', { granularity: 'grapheme' })` 的结果。
        assert_eq!(clusters("ស្ត្រី ក្រុម"), ["ស្ត្រី", " ", "ក្រុ", "ម"]);
        assert_eq!(clusters("အင်္ဂလိပ်"), ["အ", "င်္ဂ", "လိ", "ပ်"]);
        assert_eq!(clusters("ပစ္စည်း"), ["ပ", "စ္စ", "ည်", "း"]);
        // Unicode 15.1 已有的天城文连写不受影响。
        assert_eq!(clusters("क्षत्रिय"), ["क्ष", "त्रि", "य"]);
    }

    #[test]
    fn non_conjunct_boundaries_are_unchanged() {
        assert_eq!(clusters(""), Vec::<&str>::new());
        assert_eq!(clusters("ab"), ["a", "b"]);
        // 叠加符后不是 InCB 辅音（空格、拉丁字母）时照常断开。
        assert_eq!(clusters("ក្ a"), ["ក្", " ", "a"]);
        assert_eq!(clusters("😀a"), ["😀", "a"]);
    }

    #[test]
    fn first_grapheme_len_matches_first_boundary() {
        assert_eq!(first_grapheme_len(""), 0);
        assert_eq!(first_grapheme_len("ab"), 1);
        assert_eq!(first_grapheme_len("😀a"), "😀".len());
        assert_eq!(first_grapheme_len("ស្ត្រី ក្រុម"), "ស្ត្រី".len());
        assert_eq!(first_grapheme_len("क्षत्रिय"), "क्ष".len());
        assert_eq!(first_grapheme_len("င်္ဂလိပ်"), "င်္ဂ".len());
    }
}
