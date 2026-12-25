//! 中日文间距属性在行内布局里的接线（`layout.rs` 的子模块）：
//!
//! - `text-spacing-trim` 行首挤压：段首（`trim-start`）与折行行首（`space-first` /
//!   `trim-start`）的开标点加 `halt` / `vhal`（Blink `HanKerning` 的 `apply_start`，
//!   见 `inline_node.cc` 与 `shaping_line_breaker.cc::FirstSafeOffset`）；
//! - `text-autospace`：出版模式在表意文字与西文字母 / 数字之间加四分字宽
//!   （Blink `TextAutoSpace` + `ShapeResult::ApplyTextAutoSpacing`）。行末的间距随行切断自然
//!   消失（Blink `UnapplyAutoSpacing`），因为每行只拿行内的后续字符作上下文；
//! - `text-justify`：按 `JustificationContext` 求每个字素簇前后的扩展机会。
//!
//! 字符分类本身在 [`crate::text::cjk_spacing`]。

use rustybuzz::ttf_parser::Tag;
use rustybuzz::Feature;

use super::{InlineItem, InlinePayload, LayoutContext, StyledFontSubrun};
use crate::dom::NodeId;
use crate::style::{ComputedStyle, Display, PunctuationStyle, TextAutospace, TextJustify};
use crate::text::cjk_spacing::{
    self, maybe_han_kerning_open, should_trim_start_of_paragraph,
    should_trim_start_of_wrapped_line, JustificationContext, JustifySlot,
};
use crate::text::{shape_run, ShapeOptions, ShapedRun};

type JustifyEntry = (usize, char, TextJustify);

#[derive(Clone, Copy)]
struct JustifyUnit {
    first: usize,
    last: usize,
    owner: Option<NodeId>,
    ch: char,
    previous: Option<char>,
    method: TextJustify,
    emoji: bool,
}

impl JustifyUnit {
    /// 空格自身的扩展方式取其所属元素。仅同一东南亚文字内部的普通短语空格
    /// 与音节间距同档，保留跨语种词间距及作者指定的逐词对齐。
    fn priority_to(self, next: char, exact: bool) -> cjk_spacing::JustifyPriority {
        if exact
            && self.method == TextJustify::Auto
            && self.ch == ' '
            && self
                .previous
                .and_then(sea_script)
                .is_some_and(|sc| sea_script(next) == Some(sc))
        {
            cjk_spacing::JustifyPriority::SeaSyllable
        } else {
            cjk_spacing::justify_boundary_priority(Some(self.ch), Some(next))
        }
    }

    fn method_at(self, common: TextJustify) -> TextJustify {
        // 字间机会取两侧的共同祖先。词间分隔符自身的机会由它的父元素决定。
        if !cjk_spacing::treat_as_space(self.ch) || common == TextJustify::InterCharacter {
            return common;
        }
        match self.method {
            TextJustify::InterCharacter => TextJustify::None,
            method => method,
        }
    }
}

/// 与音节保护共用同一份行文字。一个扩展字素可以由多个行内项共同提供。
struct JustifyText {
    text: String,
    ends: Vec<usize>,
    graphemes: Vec<usize>,
}

impl JustifyText {
    fn new(items: &[InlineItem], entries: &[JustifyEntry]) -> Self {
        let mut text = String::new();
        let mut ends = Vec::with_capacity(entries.len());
        for &(unit, ch, _) in entries {
            if let Some(item) = items.get(unit).filter(|it| it.is_plain_text()) {
                text.push_str(&item.shaped_text);
            } else {
                text.push(ch);
            }
            ends.push(text.len());
        }
        let graphemes = crate::grapheme::grapheme_boundaries(&text);
        Self {
            text,
            ends,
            graphemes,
        }
    }

    /// 只合并完整的连续文字项。行内原子、换行和分词边界不能成为修饰符的基字。
    fn cluster(
        &self,
        items: &[InlineItem],
        entries: &[JustifyEntry],
        idx: usize,
        boundaries: &mut &[usize],
    ) -> (usize, Option<char>) {
        let first = entries[idx].0;
        let Some(item) = items.get(first).filter(|it| it.is_plain_text()) else {
            return (idx, None);
        };
        let start = self.ends[idx] - item.shaped_text.len();
        let mut last = idx;
        // 用整行的边界判定跨节点字素，包括依赖前文的区域指示符配对。
        // 两个游标只往前走，避免每个行内项都重新分割整段后缀。
        while let Some(&(unit, _, _)) = entries.get(last + 1) {
            while boundaries.first().is_some_and(|&b| b < self.ends[last]) {
                *boundaries = &boundaries[1..];
            }
            if boundaries.first() == Some(&self.ends[last])
                || unit != entries[last].0 + 1
                || !items.get(unit).is_some_and(InlineItem::is_plain_text)
            {
                break;
            }
            last += 1;
        }
        (last, self.text[start..self.ends[last]].chars().nth(1))
    }
}

/// 判定字符是否属于 SEALREQ 东南亚无空格文字（泰/老挝/高棉/缅甸），返回对应脚本。
#[inline]
fn sea_script(ch: char) -> Option<icu_properties::Script> {
    if ch < '\u{0E00}' {
        return None;
    }
    use icu_properties::{maps, Script};
    let sc = maps::script().get(ch);
    matches!(
        sc,
        Script::Thai | Script::Lao | Script::Khmer | Script::Myanmar
    )
    .then_some(sc)
}

/// CLREQ 开明制收窄为半宽的句末全角标点：句号（`。`）、叹号（`！`）、问号（`？`）。
/// 逗号（`，`）、顿号（`、`）、分号（`；`）、冒号（`：`）保持全角 `1em`。
#[inline]
pub(super) fn is_kaiming_halfwidth_punct(ch: char) -> bool {
    matches!(ch, '\u{3002}' | '\u{FF01}' | '\u{FF1F}')
}

/// 判定当前元素是否启用句内连续标点挤压：
/// - `PunctuationStyle::Fullwidth`（严格全身制）关闭句内连续标点挤压；
/// - `PunctuationStyle::Normal` / `Kaiming` 沿用 `text-spacing-trim` 规则。
#[inline]
pub(super) fn should_trim_adjacent_for_style(style: &ComputedStyle) -> bool {
    style.punctuation_style != PunctuationStyle::Fullwidth
        && super::should_trim_adjacent(style.text_spacing_trim)
}

/// CLREQ 开明制：为文本中的句末全角句号、叹号、问号（`。！？`）追加 `halt` / `vhal` 特性范围。
pub(super) fn push_kaiming_features(
    style: &ComputedStyle,
    text: &str,
    axis_vertical: bool,
    features: &mut Vec<Feature>,
) {
    if style.punctuation_style != PunctuationStyle::Kaiming {
        return;
    }
    let tag = Tag::from_bytes(if axis_vertical { b"vhal" } else { b"halt" });
    for (bs, ch) in text.char_indices() {
        if is_kaiming_halfwidth_punct(ch) {
            features.push(Feature::new(tag, 1, bs..bs + ch.len_utf8()));
        }
    }
}

/// CLREQ 开明制后处理：在 `Exact` 模式下，若字体未提供 `halt`/`vhal` 或未将
/// `。`/`！`/`？` 缩窄至 `<= 0.65 * font_size`，则将其字形前进量精确收窄 `0.5 * font_size`。
pub(super) fn apply_kaiming_punctuation(
    style: &ComputedStyle,
    text: &str,
    font: &crate::fonts::LoadedFont,
    font_size: f64,
    axis_vertical: bool,
    shaped: &mut ShapedRun,
) {
    if style.punctuation_style != PunctuationStyle::Kaiming
        || crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact
        || !font_size.is_finite()
        || font_size <= 0.0
    {
        return;
    }
    let threshold = 0.65 * font_size;
    let half_em = 0.5 * font_size;
    let mut face_loaded: Option<Option<(rustybuzz::Face<'_>, f64)>> = None;
    for g in &mut shaped.glyphs {
        let Some(ch) = text.get(g.cluster_byte..).and_then(|s| s.chars().next()) else {
            continue;
        };
        if !is_kaiming_halfwidth_punct(ch) {
            continue;
        }
        let adv = g.inline_advance(axis_vertical);
        if adv <= threshold {
            continue;
        }
        let delta = half_em.min((adv - half_em).max(0.0));
        if delta <= 0.0 {
            continue;
        }
        let new_adv = adv - delta;
        if axis_vertical {
            g.y_advance += delta;
        } else {
            g.x_advance -= delta;
        }
        shaped.total_advance = (shaped.total_advance - delta).max(0.0);
        // 居中排布的标点（如 `！`/`？` 或繁体居中 `。`）在收窄前进量后同步居中，避免字形溢入后字。
        if g.glyph_id != 0 {
            let face_scale = face_loaded.get_or_insert_with(|| {
                let face = font.rustybuzz_face(style.font_weight)?;
                let upem = f64::from(face.units_per_em());
                (upem > 0.0).then(|| (face, crate::fonts::cached_font_size(font_size) / upem))
            });
            if let Some((face, scale)) = face_scale.as_ref() {
                if let Some(bbox) =
                    face.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(g.glyph_id))
                {
                    if axis_vertical {
                        let ink_top = -g.y_offset - f64::from(bbox.y_max) * *scale;
                        let ink_bottom = -g.y_offset - f64::from(bbox.y_min) * *scale;
                        if ink_top >= 0.2 * font_size && ink_bottom > new_adv {
                            let shift = (delta * 0.5).min(ink_top);
                            g.y_offset += shift;
                        }
                    } else {
                        let ink_left = g.x_offset + f64::from(bbox.x_min) * *scale;
                        let ink_right = g.x_offset + f64::from(bbox.x_max) * *scale;
                        if ink_left >= 0.2 * font_size && ink_right > new_adv {
                            let shift = (delta * 0.5).min(ink_left);
                            g.x_offset -= shift;
                        }
                    }
                }
            }
        }
    }
}

/// 行首开标点挤压使用的 OpenType 特性：直立竖排为 `vhal`，其余为 `halt`。
pub(super) fn line_start_trim_feature(text: &str, axis_vertical: bool) -> Option<Feature> {
    let ch = text.chars().next()?;
    if !maybe_han_kerning_open(ch) {
        return None;
    }
    let tag = if axis_vertical {
        Tag::from_bytes(b"vhal")
    } else {
        Tag::from_bytes(b"halt")
    };
    Some(Feature::new(tag, 1, 0..ch.len_utf8()))
}

/// 压缩机会存左右两项之间的边界号。试排可只核算容量，落字时才分配位移数组。
/// 分组内沿用从左到右的加法顺序，避免长段前缀相减的舍入改变临界断点。
#[derive(Default)]
pub(super) struct CompressionIndex {
    letters: Vec<usize>,
    groups: [Vec<Gap>; 3],
}

struct Gap {
    boundary: usize,
    before: bool,
    capacity: f64,
}

impl CompressionIndex {
    pub(super) fn enabled(style: &ComputedStyle, need: f64) -> bool {
        need > 0.
            && need.is_finite()
            && style.text_align == crate::style::TextAlign::Justify
            && style.text_justify != TextJustify::None
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
    }

    pub(super) fn fits(&self, start: usize, end: usize, need: f64) -> bool {
        self.distribute(start, end, need, None)
    }

    fn distribute(
        &self,
        start: usize,
        end: usize,
        need: f64,
        mut offsets: Option<&mut [(f64, f64)]>,
    ) -> bool {
        let first = self.letters.partition_point(|&i| i < start);
        if end <= start + 1 || self.letters.get(first).is_none_or(|&i| i >= end) {
            return false;
        }
        let mut left = need;
        for (k, group) in self.groups.iter().enumerate() {
            // 西文空格要求前一个字母也在本行，跨过行首的机会不能计入。
            let lo = group.partition_point(|g| g.boundary <= start + usize::from(k == 2));
            let rest = &group[lo..];
            let line = &rest[..rest.partition_point(|g| g.boundary < end)];
            let capacity = line.iter().map(|g| g.capacity).sum::<f64>();
            if capacity <= 0. {
                continue;
            }
            let ratio = (left / capacity).min(1.);
            if let Some(out) = offsets.as_deref_mut() {
                for gap in line {
                    let right = gap.boundary - start;
                    let slot = if gap.before {
                        &mut out[right].0
                    } else {
                        &mut out[right - 1].1
                    };
                    *slot -= gap.capacity * ratio;
                }
            }
            left -= capacity * ratio;
            if left <= 1e-8 {
                return true;
            }
        }
        false
    }

    fn build(ctx: &LayoutContext<'_>, items: &[InlineItem]) -> Self {
        use cjk_spacing::JlreqCharClass::*;
        let mut data = Self::default();
        for (i, item) in items.iter().enumerate() {
            if item.shaped_text.chars().any(|c| {
                matches!(
                    cjk_spacing::jlreq_char_class(c),
                    Cl15Hiragana | Cl16Katakana | Cl19Ideograph
                )
            }) {
                data.letters.push(i);
            }
        }
        if data.letters.is_empty() {
            return data;
        }
        for i in 1..items.len() {
            if let Some((tier, before, capacity)) = ctx.compression_gap(items, i - 1) {
                data.groups[tier].push(Gap {
                    boundary: i,
                    before,
                    capacity,
                });
            }
        }
        data
    }
}

impl LayoutContext<'_> {
    /// 一行（列）从 `items[line_start]` 开始时，行首开标点是否按 `text-spacing-trim` 挤压。
    ///
    /// Blink 区分两种行首：段首（块内第一段文字或强制换行之后，`inline_node.cc` 的
    /// `is_next_start_of_paragraph`）只认 `trim-start`；自动折行的行首
    /// （`ShapingLineBreaker::IsStartOfWrappedLine`）认 `space-first` 与 `trim-start`。
    /// 取值看行首字符所属元素的样式。行首被丢弃的可折叠空白不算前文。
    pub(super) fn line_start_trim(&self, items: &[InlineItem], line_start: usize) -> bool {
        let Some(first) = items.get(line_start) else {
            return false;
        };
        if !first.is_plain_text() {
            return false;
        }
        let Some(ch) = first.shaped_text.chars().next() else {
            return false;
        };
        if !maybe_han_kerning_open(ch) {
            return false;
        }
        let first_style = self.style(first.owner_elem);
        if first_style.punctuation_style == PunctuationStyle::Fullwidth {
            return false;
        }
        let value = first_style.text_spacing_trim;
        let mut k = line_start;
        while k > 0 && items[k - 1].is_space() {
            k -= 1;
        }
        let paragraph_start = k == 0 || items[k - 1].is_forced_break();
        if paragraph_start {
            should_trim_start_of_paragraph(value)
        } else {
            should_trim_start_of_wrapped_line(value)
        }
    }

    /// 构造遵循 `-fl-punctuation-style` 的字体特性上下文：`Fullwidth` 关闭默认 `chws` / `vchw`。
    pub(super) fn font_context_for_style<'s>(
        &'s self,
        style: &'s ComputedStyle,
    ) -> crate::font_features::FontContext<'s> {
        let mut ctx = crate::font_features::FontContext::new(style, self.fonts);
        if style.punctuation_style == PunctuationStyle::Fullwidth {
            ctx.trim_adjacent = false;
        }
        ctx
    }

    /// Blink `TextAutoSpace` 判定中文用的语言：取行内格式化上下文根（最近的非行内祖先）的
    /// `lang`，与 Blink 用 `InlineNode::Style()` 的区域设置一致。
    fn autospace_lang(&self, owner: NodeId) -> Option<String> {
        let mut cur = owner;
        loop {
            let inline = self.styles.get(&cur).is_none_or(|s| {
                matches!(
                    s.display,
                    Display::Inline | Display::Ruby | Display::RubyText | Display::Contents
                )
            });
            if !inline {
                break;
            }
            match self.dom.node(cur).parent {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        self.dom.effective_lang(cur)
    }

    /// JLREQ §3.2 / CLREQ 中西混排取四分字宽，归档度量保留 Blink 的八分字宽。
    /// 以主字体「水」的前进宽度为准，没有该字时用字号。
    fn autospace_inline_size(&self, style: &ComputedStyle) -> f64 {
        let ideographic = self
            .fonts
            .primary_font(&style.font_family)
            .filter(|font| font.has_glyph('\u{6C34}'))
            .map(|font| {
                shape_run(
                    "\u{6C34}",
                    font,
                    ShapeOptions {
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        rtl: false,
                        vertical: false,
                        lang: None,
                        letter_spacing: 0.0,
                        word_spacing: 0.0,
                        han_kerning: false,
                        prev_char: None,
                        next_char: None,
                        extra_features: &[],
                        // 字体度量探测（Blink `SimpleFontData`）不带元素的字体特性。
                        font: crate::font_features::FontContext::normal(),
                    },
                )
                .total_advance
            });
        let advance = ideographic.unwrap_or(style.font_size);
        if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact {
            advance / 4.
        } else {
            advance / 8.
        }
    }

    /// Blink 的 SpacingApplier 在有间距机会时才推进当前文本项。
    /// 如果上个机会仍停在更早的文本项，这次跨过整个左项才找到边界，
    /// 空隙属于右项的开头。禁用间距的文本项也会推进游标，但其内部会跳过。
    fn space_at_start(&self, items: &[InlineItem], at: usize, chinese: bool) -> bool {
        if at == 0 || at >= items.len() {
            return false;
        }
        let left = &items[at - 1];
        let right = &items[at];
        if !left.is_plain_text()
            || !right.is_plain_text()
            || left.paint_owner() == right.paint_owner()
            || self.style(left.owner_elem).text_autospace != TextAutospace::Normal
            || self.style(right.owner_elem).text_autospace != TextAutospace::Normal
            || !cjk_spacing::autospace_boundary(&left.shaped_text, &right.shaped_text, chinese)
        {
            return false;
        }
        for pair in items[..at].windows(2).rev() {
            let (a, b) = (&pair[0], &pair[1]);
            if !a.is_plain_text() || !b.is_plain_text() {
                break;
            }
            if !cjk_spacing::autospace_boundary(&a.shaped_text, &b.shaped_text, chinese) {
                continue;
            }
            if self.style(a.owner_elem).text_autospace != TextAutospace::Normal {
                continue;
            }
            return b.paint_owner() != left.paint_owner();
        }
        false
    }

    /// 对一个样式 / 字体子段的整形结果加上 `text-autospace` 间距。
    ///
    /// `end` 是子段之后的第一项在 `items` 里的下标：只有该项是同样启用 `text-autospace` 的文本时，
    /// 子段末尾与它之间的边界才加间距（Blink `SpacingApplier` 两侧都未禁用才插入）。
    /// `axis_vertical` 表示字形沿竖排轴整形（直立字形）。
    pub(super) fn apply_text_autospace(
        &self,
        shaped: &mut ShapedRun,
        sub: &StyledFontSubrun,
        items: &[InlineItem],
        end: usize,
        axis_vertical: bool,
        rtl: bool,
    ) {
        let style = self.style(sub.owner_elem);
        if style.text_autospace != TextAutospace::Normal {
            return;
        }
        let next = items
            .get(end)
            .filter(|it| {
                it.is_plain_text()
                    && self.style(it.owner_elem).text_autospace == TextAutospace::Normal
            })
            .and_then(|it| it.shaped_text.chars().next());
        let lang = self.autospace_lang(sub.owner_elem);
        let is_chinese = cjk_spacing::is_macrolanguage_chinese(lang.as_deref());
        let mut offsets = cjk_spacing::autospace_offsets(&sub.text, next, is_chinese);
        let mut leading = Vec::new();
        if !rtl {
            if self.space_at_start(items, sub.item_indices[0], is_chinese) {
                leading.push(0);
            }
            offsets.retain(|&offset| {
                let index = sub.local_ranges.partition_point(|&(_, hi)| hi <= offset);
                let at = sub.item_indices.get(index).copied().unwrap_or(end);
                if !self.space_at_start(items, at, is_chinese) {
                    return true;
                }
                if offset < sub.text.len() {
                    leading.push(offset);
                }
                false
            });
        }
        if offsets.is_empty() && leading.is_empty() {
            return;
        }
        let spacing = self.autospace_inline_size(style);
        for offset in leading {
            cjk_spacing::leading_autospace(shaped, offset, spacing, axis_vertical);
        }
        cjk_spacing::apply_autospace(shaped, &offsets, spacing, axis_vertical, rtl);
    }

    /// JLREQ 追込。边界容量与实际绘制采用相同的标点、中西间距、词距顺序。
    pub(super) fn compression_plan(
        &self,
        items: &[InlineItem],
        style: &ComputedStyle,
        need: f64,
    ) -> Option<Vec<(f64, f64)>> {
        if !CompressionIndex::enabled(style, need) {
            return None;
        }
        let data = CompressionIndex::build(self, items);
        if data.letters.is_empty() {
            return None;
        }
        let mut out = vec![(0., 0.); items.len()];
        data.distribute(0, items.len(), need, Some(&mut out))
            .then_some(out)
    }

    pub(super) fn compression_index(&self, items: &[InlineItem]) -> CompressionIndex {
        CompressionIndex::build(self, items)
    }

    fn compression_gap(&self, items: &[InlineItem], i: usize) -> Option<(usize, bool, f64)> {
        use cjk_spacing::JlreqCharClass::*;
        let (a, b) = (&items[i], &items[i + 1]);
        if !a.is_plain_text() || !b.is_plain_text() || !a.edges.is_empty() || !b.edges.is_empty() {
            return None;
        }
        let (sa, sb) = (self.style(a.owner_elem), self.style(b.owner_elem));
        if sa.text_justify == TextJustify::None || sb.text_justify == TextJustify::None {
            return None;
        }
        let l = a.shaped_text.chars().next_back()?;
        let r = b.shaped_text.chars().next()?;
        let letter = |c| {
            matches!(
                cjk_spacing::jlreq_char_class(c),
                Cl15Hiragana | Cl16Katakana | Cl19Ideograph | Cl11SmallKana | Cl10ProlongedSound
            )
        };
        let punct = |style: &ComputedStyle| {
            should_trim_adjacent_for_style(style)
                && style.punctuation_style == PunctuationStyle::Normal
        };
        let cap = |fs: f64, c| fs * if c == '・' { 0.125 } else { 0.25 };
        // 连续标点已在整形阶段挤压，不能重复扣减。全身制与 space-all 保持原状。
        if matches!(
            l,
            '。' | '、' | '，' | '．' | '」' | '』' | '）' | '】' | '》' | '・'
        ) && letter(r)
            && punct(sa)
        {
            return Some((0, false, cap(sa.font_size, l)));
        }
        if matches!(r, '「' | '『' | '（' | '【' | '《' | '・') && letter(l) && punct(sb) {
            return Some((0, true, cap(sb.font_size, r)));
        }
        if sa.text_autospace == TextAutospace::Normal
            && sb.text_autospace == TextAutospace::Normal
            && cjk_spacing::autospace_boundary(
                &a.shaped_text,
                &b.shaped_text,
                cjk_spacing::is_macrolanguage_chinese(self.autospace_lang(a.owner_elem).as_deref()),
            )
        {
            return Some((1, false, self.autospace_inline_size(sa) / 3.));
        }
        let space = l == ' '
            && i > 0
            && r.is_ascii_alphanumeric()
            && items[i - 1]
                .shaped_text
                .ends_with(|c: char| c.is_ascii_alphanumeric());
        space.then(|| {
            (
                2,
                false,
                (sa.font_size / 12. + sa.word_spacing.min(0.)).max(0.),
            )
        })
    }

    /// JLREQ 附录 A 的复合类别取决于排版单元及相邻内容，不能由码点唯一决定。
    fn jlreq_item_class(&self, items: &[InlineItem], i: usize) -> cjk_spacing::JlreqCharClass {
        use cjk_spacing::JlreqCharClass::*;
        let item = &items[i];
        match &item.payload {
            InlinePayload::TextCombine { .. } => return Cl30TateChuYoko,
            InlinePayload::RubyColumn {
                is_first_in_ruby,
                is_last_in_ruby,
                ..
            } => {
                return if *is_first_in_ruby && *is_last_in_ruby {
                    Cl22SimpleRuby
                } else {
                    Cl23Jukugo
                };
            }
            _ => {}
        }
        let owner = item.owner_elem;
        let ch = item.shaped_text.chars().next().unwrap_or_default();
        let class = cjk_spacing::jlreq_char_class(ch);
        if self.dom.attr(owner, "role") == Some("doc-noteref")
            || self.dom.tag_name(owner) == Some("sup")
        {
            return Cl20Reference;
        }
        if self.dom.attr(owner, "role") == Some("note") {
            match ch {
                '（' | '〔' | '［' => return Cl28WarichuOpen,
                '）' | '〕' | '］' => return Cl29WarichuClose,
                _ => {}
            }
        }
        if self.style(owner).emphasis_mark().is_some() {
            return Cl21Ornament;
        }
        let prev = i
            .checked_sub(1)
            .and_then(|j| items[j].shaped_text.chars().next_back());
        let next = items
            .get(i + 1)
            .and_then(|it| it.shaped_text.chars().next());
        use crate::text::{decimal_digit, decimal_separator};
        if decimal_digit(ch) && (prev.is_some_and(decimal_digit) || next.is_some_and(decimal_digit))
            || decimal_separator(ch)
                && prev.is_some_and(decimal_digit)
                && next.is_some_and(decimal_digit)
        {
            return Cl24Numeral;
        }
        if prev.is_some_and(decimal_digit)
            && matches!(
                ch,
                'Ω' | 'μ' | '℧' | 'Å' | '㎏' | '㎝' | '㎜' | '㎡' | '℃' | 'ℓ'
            )
        {
            return Cl25Unit;
        }
        class
    }

    /// CSS Text 3 §6.4.1。沿两个排印单元的 DOM 祖先链各走一遍，
    /// 路径长度之差由交换起点抵消。无盒元素也能控制子项之间的机会。
    fn shared_justify_owner(&self, left: NodeId, right: NodeId) -> Option<NodeId> {
        let mut a = Some(left);
        let mut b = Some(right);
        let next = |owner: Option<NodeId>, other| match owner {
            Some(id) => self.dom.node(id).parent,
            None => Some(other),
        };
        while a != b {
            a = next(a, right);
            b = next(b, left);
        }
        a
    }

    fn justify_owner(&self, items: &[InlineItem], first: usize, last: usize) -> Option<NodeId> {
        let mut owner = items.get(first)?.owner_elem;
        for index in first..last {
            owner = self.shared_justify_owner(owner, items[index + 1].owner_elem)?;
        }
        Some(owner)
    }

    /// 样式交界只重算这一对，不让祖先的选择改变下一对的上下文。
    fn boundary_opportunities(
        &self,
        left: JustifyUnit,
        right: JustifyUnit,
        ordinary: (bool, bool),
    ) -> (bool, bool) {
        let (Some(l), Some(r)) = (left.owner, right.owner) else {
            return ordinary;
        };
        if l == r && left.method == right.method {
            return ordinary;
        }
        let Some(owner) = self.shared_justify_owner(l, r) else {
            return ordinary;
        };
        let method = self.style(owner).text_justify;
        if method == left.method && method == right.method {
            return ordinary;
        }
        let mut ctx = JustificationContext::line_start();
        let (_, after) = ctx.check(left.method_at(method), left.ch, left.emoji);
        let (before, _) = ctx.check(right.method_at(method), right.ch, right.emoji);
        (after, before)
    }

    fn justify_emoji(
        &self,
        item: Option<&InlineItem>,
        ch: char,
        next: Option<char>,
        exact: bool,
    ) -> bool {
        if exact {
            item.is_some_and(|item| {
                item.is_plain_text()
                    && self
                        .style(item.owner_elem)
                        .font_emoji
                        .presents_emoji(ch, next)
            })
        } else {
            // 归档后端保留单码位的机会判定。
            icu_properties::sets::emoji_presentation().contains(ch)
                || icu_properties::sets::emoji_modifier_base().contains(ch)
        }
    }

    fn character_slots(
        &self,
        items: &[InlineItem],
        entries: &[JustifyEntry],
        input: Option<&JustifyText>,
        exact: bool,
    ) -> Vec<JustifySlot> {
        let mut ctx = JustificationContext::line_start();
        let mut slots = Vec::new();
        let mut boundaries = input.map_or(&[][..], |t| t.graphemes.as_slice());
        let mut previous: Option<JustifyUnit> = None;
        let mut idx = 0;
        while let Some(&(unit, ch, method)) = entries.get(idx) {
            let (last, next) = input.map_or((idx, None), |t| {
                t.cluster(items, entries, idx, &mut boundaries)
            });
            idx = last + 1;
            if cjk_spacing::is_default_ignorable(ch) {
                continue;
            }
            let last = entries[last].0;
            let owner = if exact {
                self.justify_owner(items, unit, last)
            } else {
                None
            };
            // 选择符或附标落在兄弟元素时，首码位的父元素并不包含整个字素。
            let method = if unit == last {
                method
            } else {
                owner.map_or(method, |id| self.style(id).text_justify)
            };
            let current = JustifyUnit {
                first: unit,
                last,
                owner,
                ch,
                previous: ctx.previous_char(),
                method,
                emoji: self.justify_emoji(items.get(unit), ch, next, exact),
            };
            let after = ctx.is_after_opportunity();
            let (before, _) = ctx.check(method, ch, current.emoji);
            // 延迟到有右邻时再写入，行末以及纯忽略字符前不会留下多余的机会。
            if let Some(left) = previous.replace(current) {
                let (after, before) = self.boundary_opportunities(left, current, (after, before));
                if after || before {
                    slots.push(JustifySlot {
                        unit: if after { left.last } else { current.first },
                        before: !after,
                        priority: left.priority_to(ch, exact),
                    });
                }
            }
        }
        slots
    }

    /// 一行（列）的两端对齐扩展机会，按逻辑顺序（Blink `SetupJustificationOpportunity` +
    /// JLREQ §3.8 优先级分级与 `cl-08` 不可分割对保护）。
    ///
    /// 文本项取字素簇首字符，原子行内盒按 U+FFFC，纵中横按 U+3042；强制换行与列表标记不参与。
    /// `hyphen` 为行尾插入的连字符：它参与机会判定（使前一字符的后置机会不再是行末），
    /// 本身的机会记在 `usize::MAX` 上，不分配到任何项。最后若停在后置机会上，
    /// 去掉行末那一处（`allows_trailing_expansion = false`）。
    pub(super) fn justification_slots(
        &self,
        items: &[InlineItem],
        hyphen: bool,
    ) -> Vec<JustifySlot> {
        let mut entries: Vec<JustifyEntry> = Vec::with_capacity(items.len() + 1);
        let mut last_method = TextJustify::Auto;
        for (unit, it) in items.iter().enumerate() {
            let ch = match it.payload {
                InlinePayload::Text { .. } => match it.shaped_text.chars().next() {
                    Some(ch) => ch,
                    None => continue,
                },
                InlinePayload::Atomic { .. } => '\u{FFFC}',
                InlinePayload::TextCombine { .. } => '\u{3042}',
                InlinePayload::RubyColumn { .. }
                    if crate::glyph_metrics::backend()
                        == crate::glyph_metrics::GlyphMetricsBackend::Exact =>
                {
                    '漢'
                }
                _ => continue,
            };
            let method = self.style(it.owner_elem).text_justify;
            last_method = method;
            entries.push((unit, ch, method));
        }
        if hyphen {
            entries.push((usize::MAX, '\u{2010}', last_method));
        }
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        let input = (exact
            && entries.iter().any(|&(unit, ch, _)| {
                !ch.is_ascii()
                    || ch.is_ascii_digit()
                    || matches!(ch, '#' | '*') && items[unit].shaped_text.len() > 1
            }))
        .then(|| JustifyText::new(items, &entries));
        let mut slots = self.character_slots(items, &entries, input.as_ref(), exact);
        // 字素内部不生成机会。跨字素的音节、数字和其他禁止扩展的边界仍与断行共用。
        if let Some(JustifyText {
            text,
            ends,
            graphemes,
        }) = input
        {
            let bounds = crate::akshara::merge_graphemes(&text, graphemes);
            let mut occupied = vec![[false; 2]; items.len()];
            let mut blocked = vec![[false; 2]; items.len()];
            for slot in &slots {
                if let Some(s) = occupied.get_mut(slot.unit) {
                    s[usize::from(slot.before)] = true;
                }
            }
            let mut added = false;
            for (idx, pair) in entries.windows(2).enumerate() {
                let (left, lc, lm) = pair[0];
                let (right, rc, rm) = pair[1];
                if right >= items.len() || right != left + 1 {
                    continue;
                }
                let boundary = ends[idx];
                use cjk_spacing::JlreqCharClass::*;
                let classes = (
                    self.jlreq_item_class(items, left),
                    self.jlreq_item_class(items, right),
                );
                // 同一熟语的各柱协同借位，不能再把词间余量塞进这些柱之间。
                let joined = matches!((&items[left].payload, &items[right].payload),
                    (InlinePayload::RubyColumn {ruby_elem: a, ..}, InlinePayload::RubyColumn {ruby_elem: b, ..}) if a == b);
                if joined
                    || self.joins_japanese_digits(items, right)
                    || matches!(
                        classes,
                        (Cl24Numeral, Cl24Numeral | Cl25Unit)
                            | (Cl28WarichuOpen, _)
                            | (_, Cl29WarichuClose | Cl20Reference)
                    )
                    || bounds.binary_search(&boundary).is_err()
                    || crate::text::protected_script_boundary(&text, boundary, false)
                {
                    blocked[left][0] = true;
                    blocked[right][1] = true;
                    continue;
                }
                let allows = |m| matches!(m, TextJustify::Auto | TextJustify::InterCharacter);
                if sea_script(lc).is_some_and(|sc| Some(sc) == sea_script(rc))
                    && self
                        .shared_justify_owner(items[left].owner_elem, items[right].owner_elem)
                        .map_or_else(
                            || allows(lm) && allows(rm),
                            |id| allows(self.style(id).text_justify),
                        )
                    && !occupied[left][0]
                    && !occupied[right][1]
                {
                    slots.push(JustifySlot {
                        unit: left,
                        before: false,
                        priority: cjk_spacing::JustifyPriority::SeaSyllable,
                    });
                    added = true;
                }
            }
            slots.retain(|s| {
                !blocked
                    .get(s.unit)
                    .is_some_and(|b| b[usize::from(s.before)])
            });
            if added {
                slots.sort_by_key(|s| (s.unit, !s.before));
            }
        }
        slots
    }
}

/// 把 `extra` 分给各扩展机会，汇总成每项的（前置，后置）间距。
///
/// - 默认 `GlyphMetricsBackend::Exact` 后端按 JLREQ §3.8 的机会容量逐档分配；
/// - 归档 `FreeType` / `DirectWrite` 后端保留 Blink 16.16 定点均分规则（`rank` 给出消费顺序，
///   余数归顺序最后的机会）。
pub(super) fn spread_justification(
    slots: &[JustifySlot],
    extra: f64,
    unit_count: usize,
    em: f64,
    rank: &dyn Fn(usize) -> usize,
) -> Vec<(f64, f64)> {
    let mut out = vec![(0.0_f64, 0.0_f64); unit_count];
    if slots.is_empty() || extra <= 0.0 {
        return out;
    }
    if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact {
        let amounts = cjk_spacing::distribute_priority_justification(extra, slots, em);
        for (slot, amount) in slots.iter().zip(amounts) {
            if slot.unit >= unit_count {
                continue;
            }
            if slot.before {
                out[slot.unit].0 += amount;
            } else {
                out[slot.unit].1 += amount;
            }
        }
        return out;
    }
    let amounts = cjk_spacing::distribute_justification(extra, slots.len());
    // 与 Blink `NextExpansion` 一致：每消费一处机会计数减一，计数归零的那一处领取余数，
    // 其余领等额。行尾连字符的机会计入了总数（`SetupJustificationOpportunity` 在结果之后
    // 数 `hyphen.Text()`），但 `JustifyResults` 只对各项的 ShapeResult 与原子项施加扩展，
    // 从不消费它：计数到不了零，没有任何一处领余数，连字符那份也不分给别处。
    let per = amounts[0];
    let remainder = amounts[slots.len() - 1];
    let never_consumed = slots.iter().any(|s| s.unit >= unit_count);
    let last = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.unit < unit_count && !never_consumed)
        .max_by_key(|(i, s)| (rank(s.unit), !s.before, *i))
        .map(|(i, _)| i);
    for (i, slot) in slots.iter().enumerate() {
        if slot.unit >= unit_count {
            continue;
        }
        let amount = if Some(i) == last { remainder } else { per };
        if slot.before {
            out[slot.unit].0 += amount;
        } else {
            out[slot.unit].1 += amount;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph_metrics::{with_backend, GlyphMetricsBackend};
    use crate::text::cjk_spacing::JustifyPriority;

    #[test]
    fn compression_respects_both_line_edges_and_uses_the_same_priority_when_painting() {
        // 第 2 项是汉字。边界 2 的标点压在右项之前，边界 3 的中西间距
        // 压在左项之后。边界 6 要求第 4 项的字母也在本行内。
        let gap = |boundary, before, capacity| Gap {
            boundary,
            before,
            capacity,
        };
        let index = CompressionIndex {
            letters: vec![2, 7],
            groups: [
                vec![gap(2, true, 4.)],
                vec![gap(3, false, 1.5)],
                vec![gap(6, false, 1.)],
            ],
        };
        for start in 0..8 {
            for end in start + 1..=8 {
                let mut capacity = 0.;
                if start <= 2 && end > 2 || end > 7 {
                    if start < 2 && end > 2 {
                        capacity += 4.;
                    }
                    if start < 3 && end > 3 {
                        capacity += 1.5;
                    }
                    if start < 5 && end > 6 {
                        capacity += 1.;
                    }
                }
                assert!(!index.fits(start, end, capacity + 1. / 64.));
                if capacity == 0. {
                    continue;
                }
                assert!(index.fits(start, end, capacity));
                let mut offsets = vec![(0., 0.); end - start];
                assert!(index.distribute(start, end, capacity, Some(&mut offsets)));
                assert_eq!(offsets.iter().map(|&(a, b)| a + b).sum::<f64>(), -capacity);
            }
        }
        let mut offsets = [(0., 0.); 7];
        assert!(index.distribute(1, 8, 5., Some(&mut offsets)));
        assert_eq!(offsets[1], (-4., -1.));
        assert_eq!(offsets[4], (0., 0.));
    }

    #[test]
    fn hyphen_opportunity_counts_but_is_never_consumed() {
        let slot = |unit, before| JustifySlot {
            unit,
            before,
            priority: JustifyPriority::Ideograph,
        };
        // 归档后端保留 Blink 16.16 定点均分与余数归末位语义。
        with_backend(GlyphMetricsBackend::FreeType, || {
            let out = spread_justification(&[slot(0, false), slot(1, false)], 1.0, 2, 24., &|u| u);
            assert_eq!(out, [(0.0, 0.5), (0.0, 0.5)]);
            let out =
                spread_justification(&[slot(0, false), slot(1, false)], 1.0 / 3.0, 2, 24., &|u| u);
            assert!(out[1].1 > out[0].1);
            // 行尾连字符：计入分母（三等分），但不消费，计数不归零，没有一处领余数。
            let slots = [slot(0, false), slot(1, false), slot(usize::MAX, false)];
            let out = spread_justification(&slots, 1.0, 2, 24., &|u| u);
            let per = (65536.0_f64 / 3.0).floor() / 65536.0;
            assert_eq!(out, [(0.0, per), (0.0, per)]);
        });
    }

    #[test]
    fn exact_backend_distributes_by_jlreq_priority_weights() {
        let slots = [
            JustifySlot {
                unit: 0,
                before: false,
                priority: JustifyPriority::WordSpace,
            },
            JustifySlot {
                unit: 1,
                before: false,
                priority: JustifyPriority::PunctOrScriptBoundary,
            },
            JustifySlot {
                unit: 2,
                before: false,
                priority: JustifyPriority::Ideograph,
            },
        ];
        with_backend(GlyphMetricsBackend::Exact, || {
            let out = spread_justification(&slots, 11.0, 3, 24., &|u| u);
            assert!((out[0].1 - 6.0).abs() < 1e-12);
            assert!((out[1].1 - 3.0).abs() < 1e-12);
            assert!((out[2].1 - 2.0).abs() < 1e-12);
            let total: f64 = out.iter().map(|(b, a)| b + a).sum();
            assert!((total - 11.0).abs() < 1e-12);
        });
    }

    #[test]
    fn sea_syllable_priority_shares_slack_with_word_space() {
        let slots = [
            JustifySlot {
                unit: 0,
                before: false,
                priority: JustifyPriority::SeaSyllable,
            },
            JustifySlot {
                unit: 1,
                before: false,
                priority: JustifyPriority::WordSpace,
            },
            JustifySlot {
                unit: 2,
                before: false,
                priority: JustifyPriority::SeaSyllable,
            },
        ];
        with_backend(GlyphMetricsBackend::Exact, || {
            let extra = 37.0;
            let out = spread_justification(&slots, extra, 3, 24., &|u| u);
            assert!((out[1].1 - 30.0).abs() < 1e-12);
            assert!((out[0].1 - 3.5).abs() < 1e-12);
            assert!((out[2].1 - 3.5).abs() < 1e-12);
            let total: f64 = out.iter().map(|(b, a)| b + a).sum();
            assert!((total - extra).abs() < 1e-12);
        });
    }
}
