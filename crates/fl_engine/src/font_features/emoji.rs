//! CSS Fonts 4 §9.3。为参与表情变体序列的基字提供呈现偏好。
//! 字体选择与整形使用相同的临时输入。DOM、断点、行内项和命中位置一直使用原文。
use super::css::EmojiPreference;
use crate::fonts::{EmojiPresentation, FontRegistry, LoadedFont};
use crate::style::ComputedStyle;
use crate::text::{self, FacePool, ShapeOptions, ShapedRun};
use rustybuzz::Feature;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[path = "../../data/emoji/ranges.rs"]
mod ranges;

/// 已有 VS15 / VS16 时，原文优先。只检查紧邻基字的选择符，ZWJ 组合中每个基字独立决定。
fn requested(
    text: &str,
    preference: EmojiPreference,
) -> impl Iterator<Item = (usize, char, char)> + '_ {
    text.char_indices().filter_map(move |(offset, base)| {
        let selector = preference.selector(base)?;
        let rest = &text[offset + base.len_utf8()..];
        (!rest.starts_with(['\u{fe0e}', '\u{fe0f}'])).then_some((offset, base, selector))
    })
}

fn in_ranges(cp: char, data: &[(u32, u32)]) -> bool {
    let cp = u32::from(cp);
    let i = data.partition_point(|&(_, end)| end < cp);
    data.get(i).is_some_and(|&(start, _)| start <= cp)
}

fn variant_default(base: char) -> Option<bool> {
    let cp = u32::from(base);
    let i = ranges::RANGES.partition_point(|&(_, end, _)| end < cp);
    let &(start, _, emoji) = ranges::RANGES.get(i)?;
    (start <= cp).then_some(emoji)
}

impl EmojiPreference {
    /// 在已登记基字上，原文没有指定选择符时是否需要补上选择符。
    fn requested_emoji(self, default: bool) -> Option<bool> {
        match self {
            Self::Normal => None,
            Self::Text => Some(false),
            Self::Emoji => Some(true),
            Self::Unicode => Some(default),
        }
    }

    /// CSS Fonts 4 §9.3 与 UTS #51。选择符只影响登记过的基字。
    /// UAX #29 已划出整个字素，只需判断起首基字的实际呈现方式。
    pub(crate) fn presents_emoji(self, base: char, next: Option<char>) -> bool {
        if base.is_ascii_alphabetic() {
            return false;
        }
        if let Some(emoji) = variant_default(base) {
            match next {
                Some('\u{fe0e}') => return false,
                Some('\u{fe0f}') => return true,
                _ => {}
            }
            if let Some(requested) = self.requested_emoji(emoji) {
                return requested;
            }
        }
        in_ranges(base, ranges::DEFAULT_EMOJI)
            || (next.is_some_and(|ch| in_ranges(ch, ranges::MODIFIER))
                && in_ranges(base, ranges::MODIFIER_BASE))
    }

    fn selector(self, base: char) -> Option<char> {
        if self == Self::Normal {
            return None;
        }
        let emoji = self.requested_emoji(variant_default(base)?)?;
        Some(
            if emoji {
                EmojiPresentation::Emoji
            } else {
                EmojiPresentation::Text
            }
            .selector(),
        )
    }

    pub(crate) fn shape(self, text: &str, font: &LoadedFont, opts: ShapeOptions<'_>) -> ShapedRun {
        self.shape_context(text, font, opts, (None, "", ""), None)
    }

    pub(crate) fn shape_pooled<'a>(
        self,
        text: &str,
        font: &'a LoadedFont,
        opts: ShapeOptions<'_>,
        pool: &FacePool<'a>,
    ) -> ShapedRun {
        self.shape_context(text, font, opts, (None, "", ""), Some(pool))
    }

    pub(crate) fn shape_context<'a>(
        self,
        text: &str,
        font: &'a LoadedFont,
        opts: ShapeOptions<'_>,
        (previous, before, after): (Option<char>, &str, &str),
        pool: Option<&FacePool<'a>>,
    ) -> ShapedRun {
        let shape = |s: &str, options: ShapeOptions<'_>| {
            text::shape_context_run_within_with_pool(
                s, font, options, previous, before, after, pool,
            )
        };
        let Some(projected) = Projection::new(text, self) else {
            return shape(text, opts);
        };
        let features: Vec<_> = opts
            .extra_features
            .iter()
            .map(|f| projected.feature(*f))
            .collect();
        let mut run = shape(
            &projected.text,
            ShapeOptions {
                extra_features: &features,
                ..opts
            },
        );
        for glyph in &mut run.glyphs {
            glyph.cluster_byte = projected.source(glyph.cluster_byte);
        }
        run
    }
}

impl ComputedStyle {
    /// 列表标记、控件标签及自定义连字符和正文一样按完整字素簇选字。
    /// 只合并同一字体实例的连续簇，保留原文范围。
    pub(crate) fn cluster_fonts<'a>(
        &self,
        fonts: &'a FontRegistry,
        text: &str,
        pool: Option<&FacePool<'a>>,
        fallback: Option<&'a LoadedFont>,
    ) -> Vec<(Range<usize>, &'a LoadedFont)> {
        let mut groups: Vec<(Range<usize>, &LoadedFont)> = Vec::new();
        for (start, cluster) in text.grapheme_indices(true) {
            let Some(font) = self.pick_cluster(fonts, cluster, pool).or(fallback) else {
                continue;
            };
            let end = start + cluster.len();
            match groups.last_mut() {
                Some((range, f)) if std::ptr::eq(*f, font) && range.end == start => range.end = end,
                _ => groups.push((start..end, font)),
            }
        }
        groups
    }

    pub(crate) fn pick_cluster<'a>(
        &self,
        fonts: &'a FontRegistry,
        text: &str,
        pool: Option<&FacePool<'a>>,
    ) -> Option<&'a LoadedFont> {
        let resolve =
            |s: &str| text::pick_font_for_cluster_with_pool(fonts, &self.font_family, s, pool);
        if self.font_emoji == EmojiPreference::Normal {
            return resolve(text);
        }
        let mut chars = text.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            let Some(vs) = self.font_emoji.selector(ch) else {
                return resolve(text);
            };
            // 单标量簇连同选择符最多七字节。命中时无需为每次字体探测构造字符串。
            let mut buf = [0; 7];
            let n = ch.encode_utf8(&mut buf).len();
            let end = n + vs.encode_utf8(&mut buf[n..]).len();
            return resolve(std::str::from_utf8(&buf[..end]).expect("两个有效的 Unicode 标量"));
        }
        let projected = Projection::new(text, self.font_emoji);
        resolve(projected.as_ref().map_or(text, |p| &p.text))
    }
}

struct Insertion {
    base: usize,
    after: usize,
    projected_end: usize,
}

struct Projection {
    text: String,
    insertions: Vec<Insertion>,
}

const SELECTOR_BYTES: usize = '\u{fe0f}'.len_utf8();

impl Projection {
    fn new(source: &str, preference: EmojiPreference) -> Option<Self> {
        if preference == EmojiPreference::Normal {
            return None;
        }
        let mut text = String::new();
        let mut insertions = Vec::new();
        let mut start = 0;
        for (base, ch, selector) in requested(source, preference) {
            let after = base + ch.len_utf8();
            text.push_str(&source[start..after]);
            text.push(selector);
            insertions.push(Insertion {
                base,
                after,
                projected_end: text.len(),
            });
            start = after;
        }
        if insertions.is_empty() {
            return None;
        }
        text.push_str(&source[start..]);
        Some(Self { text, insertions })
    }

    /// HarfBuzz 的簇索引为 UTF-8 字节位置，RTL 输出的顺序也可能与输入相反。
    fn source(&self, index: usize) -> usize {
        let i = self
            .insertions
            .partition_point(|v| v.projected_end <= index);
        if let Some(v) = self.insertions.get(i) {
            if index >= v.projected_end - SELECTOR_BYTES {
                return v.base;
            }
        }
        index - i * SELECTOR_BYTES
    }

    /// OpenType 局部特性使用半开区间。把基字之后的边界一起推到隐式选择符之后。
    fn feature(&self, mut f: Feature) -> Feature {
        let map = |index: u32| {
            let n = self
                .insertions
                .partition_point(|v| v.after <= index as usize);
            index.saturating_add(u32::try_from(n * SELECTOR_BYTES).unwrap_or(u32::MAX))
        };
        f.start = map(f.start);
        f.end = map(f.end);
        f
    }
}

#[cfg(test)]
mod tests {
    use super::{in_ranges, ranges, EmojiPreference, Feature, Projection};
    use rustybuzz::ttf_parser::Tag;
    #[test]
    fn unicode_17_variants_are_disjoint_and_fully_mapped() {
        let mut totals = [(0_u64, 0_u64); 2];
        let mut previous = 0;
        for &(start, end, color) in ranges::RANGES {
            assert!(start > previous && end >= start);
            previous = end;
            let total = &mut totals[usize::from(color)];
            for cp in start..=end {
                total.0 += 1;
                total.1 += u64::from(cp);
                let base = char::from_u32(cp).unwrap();
                assert_eq!(EmojiPreference::Normal.selector(base), None);
                assert_eq!(EmojiPreference::Text.selector(base), Some('\u{fe0e}'));
                assert_eq!(EmojiPreference::Emoji.selector(base), Some('\u{fe0f}'));
                let expected = if color { '\u{fe0f}' } else { '\u{fe0e}' };
                assert_eq!(EmojiPreference::Unicode.selector(base), Some(expected));
                assert_eq!(EmojiPreference::Normal.presents_emoji(base, None), color);
                assert_eq!(EmojiPreference::Unicode.presents_emoji(base, None), color);
                assert!(EmojiPreference::Emoji.presents_emoji(base, None));
                assert!(!EmojiPreference::Text.presents_emoji(base, None));
                assert!(EmojiPreference::Text.presents_emoji(base, Some('\u{fe0f}')));
                assert!(!EmojiPreference::Emoji.presents_emoji(base, Some('\u{fe0e}')));
            }
        }
        // 从两份锁定的 Unicode 文件分别统计文本和表情两组的数量及码点总和。
        assert_eq!(totals, [(219, 13_493_671), (152, 12_387_723)]);
        for ch in [
            'A',
            '😀',
            '\u{fe0f}',
            '\u{20e3}',
            '\u{1f3fd}',
            '\u{200d}',
            '\u{10ffff}',
        ] {
            assert_eq!(EmojiPreference::Emoji.selector(ch), None);
        }
    }
    #[test]
    fn unicode_17_emoji_properties_cover_the_registered_sets() {
        for (data, expected) in [
            (ranges::DEFAULT_EMOJI, (1_219, 149_622_629_u64)),
            (ranges::MODIFIER, (5, 639_985)),
            (ranges::MODIFIER_BASE, (134, 16_544_374)),
        ] {
            let mut previous = 0;
            let mut totals = (0, 0);
            for &(lo, hi) in data {
                assert!(previous < lo && lo <= hi);
                previous = hi;
                for cp in lo..=hi {
                    totals.0 += 1;
                    totals.1 += u64::from(cp);
                    assert!(in_ranges(char::from_u32(cp).unwrap(), data));
                }
            }
            assert_eq!(totals, expected);
        }
        let normal = EmojiPreference::Normal;
        assert!(normal.presents_emoji('✍', Some('🏿')));
        assert!(!normal.presents_emoji('✍', None));
        assert!(!normal.presents_emoji('A', Some('🏿')));
        assert!(normal.presents_emoji('😀', Some('\u{fe0e}')));
    }

    #[test]
    fn projected_features_and_reverse_clusters_keep_utf8_offsets() {
        let src = "A❤🛳#\u{fe0e}Z";
        let projected = Projection::new(src, EmojiPreference::Emoji).unwrap();
        assert_eq!(projected.text, "A❤\u{fe0f}🛳\u{fe0f}#\u{fe0e}Z");
        // 倒序查询，包含两个插入的选择符和一个来自原文的选择符。
        for (dst, original) in [
            (19, 13),
            (18, 12),
            (15, 9),
            (14, 8),
            (11, 4),
            (7, 4),
            (4, 1),
            (1, 1),
            (0, 0),
        ] {
            assert_eq!(projected.source(dst), original);
        }
        let feature = Feature {
            tag: Tag::from_bytes(b"halt"),
            value: 1,
            start: 4,
            end: 8,
        };
        let mapped = projected.feature(feature);
        assert_eq!((mapped.start, mapped.end), (7, 14));
        let global = Feature {
            start: 0,
            end: u32::MAX,
            ..feature
        };
        assert_eq!(projected.feature(global), global);
        assert!(Projection::new(src, EmojiPreference::Normal).is_none());
        assert!(Projection::new("漢\u{e0101}❤\u{fe0e}3\u{fe0f}", EmojiPreference::Emoji).is_none());
    }
    #[test]
    fn implicit_selectors_are_attached_inside_extended_graphemes() {
        for (raw, expected) in [
            ("3\u{20e3}", "3\u{fe0f}\u{20e3}"),
            ("👍🏽", "👍\u{fe0f}🏽"),
            ("❤\u{fe0e}\u{200d}⌚", "❤\u{fe0e}\u{200d}⌚\u{fe0f}"),
        ] {
            assert_eq!(
                Projection::new(raw, EmojiPreference::Emoji).unwrap().text,
                expected
            );
        }
    }
}
