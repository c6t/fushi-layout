//! CSS Ruby 探出与相邻文本的配合，遵循 JLREQ §3.3.7 与 CSS Ruby 1：
//! - `ruby-overhang: none`：完全禁止向相邻文本探出；
//! - `ruby-overhang: spaces`：只探入相邻的空格分隔符与可挤压的中日韩标点；
//! - `ruby-overhang: auto`：按 `ruby-align` 与精确注音半字宽求探出上限，允许向假名及可挤压约物探出，
//!   **严格禁止探入相邻汉字（`cl-19`）**，且相邻文本字号更大或带着重号与注音同侧时不探出。
//!
//! Blink 的相邻「项」是整段同样式文本（`kText`）或控制字符（`kControl`，制表符与零宽空格）。本引擎
//! 的行内项按字素簇切分，这里把同一元素的连续文本字素簇合并为一个 `kText` 项。

use super::tab_stops::is_preserved_tab;
use super::{
    ceil_layout_unit, floor_layout_unit, parse_vertical_bopomofo, visible_ruby_text, InlineItem,
    InlinePayload, LayoutContext, NodeId, ParagraphContext, RubyPosition,
};
use crate::ruby::{compute_ruby_overhang, ruby_expansion_gap};
use crate::style::{ComputedStyle, Direction, RubyAlign, RubyOverhang, TextSpacingTrim};
use crate::text::{
    can_trim_han_kerning_close, can_trim_han_kerning_open, is_space_for_ruby_overhang,
    maybe_han_kerning_middle,
};
use icu_properties::{maps, Script};

/// Blink `kHanKerningHalf` / `kHanKerningQuarter`。
const HAN_KERNING_HALF: f64 = 0.5;
const HAN_KERNING_QUARTER: f64 = 0.25;

/// 一个 ruby 柱求探出所需的上下文。
pub(super) struct RubyOverhangQuery<'a> {
    /// 本行的行内项，`idx` 是该 ruby 柱的下标。
    pub line_items: &'a [InlineItem],
    pub idx: usize,
    pub vertical: bool,
    /// 本行之后的段落内容，仅旧版兼容度量允许跨行提交末端探出。
    pub following: &'a [InlineItem],
    pub ruby_elem: NodeId,
    pub is_first_in_ruby: bool,
    pub is_last_in_ruby: bool,
    /// 已去掉行尾可折叠空格的基文项。
    pub base_items: &'a [InlineItem],
    /// 去掉首尾空格后的注音项。
    pub rt_items: &'a [InlineItem],
    /// `ruby_size - base_line.Width()`。
    pub space: f64,
    pub align: RubyAlign,
    pub rt_font_size: f64,
    /// 为假时只求末端探出：`ruby-overhang: spaces` 回看前一 ruby 已提交的末端探出时用，避免递归。
    pub with_start: bool,
}

/// Blink 控制项（`kControl`）：制表符与零宽空格。
fn is_control(it: &InlineItem) -> bool {
    it.is_plain_text()
        && !it.shaped_text.is_empty()
        && it
            .shaped_text
            .chars()
            .all(|c| matches!(c, '\t' | '\u{200B}'))
}

/// Blink 文本项（`kText`）的一个字素簇。
fn is_text(it: &InlineItem) -> bool {
    it.is_plain_text() && !is_control(it)
}

/// 字素簇是否整个由空格分隔符组成。
fn is_space_cluster(it: &InlineItem) -> bool {
    !it.shaped_text.is_empty() && it.shaped_text.chars().all(is_space_for_ruby_overhang)
}

/// Blink `ComputeRubyBaseInset`：按 `space-around` 为基文求首尾内缩（与 `ruby-align` 无关）。
/// 空基文或没有余量时为 `None`；没有扩展机会时取余量的一半。
fn ruby_base_inset(base_items: &[InlineItem], space: f64) -> Option<f64> {
    if base_items.is_empty() || space <= 0.0 {
        return None;
    }
    let gaps = base_items
        .windows(2)
        .filter(|pair| ruby_expansion_gap(&pair[0].shaped_text, &pair[1].shaped_text))
        .count();
    if gaps == 0 {
        return Some(floor_layout_unit(space / 2.0));
    }
    let outer = floor_layout_unit(space / (gaps + 1) as f64);
    Some(floor_layout_unit(outer / 2.0))
}

/// Blink `GetTextEmphasisLineLogicalSide() == GetRubyPosition()`：相邻文本的着重号与注音同侧。
fn emphasis_on_ruby_side(ruby: &ComputedStyle, text: &ComputedStyle) -> bool {
    if text.text_emphasis.is_none() {
        return false;
    }
    // 横排 over / under 直接对应；竖排（非 sideways-lr）right 为 over、left 为 under。
    let emphasis_under = if text.writing_mode.is_vertical() {
        text.emphasis_left
    } else {
        text.emphasis_under
    };
    emphasis_under == (ruby.ruby_position == RubyPosition::Under)
}

/// JLREQ §3.3.7 禁止被 Ruby 注音探入的汉字类别（`cl-19`，含汉字叠字符 `々`、〆、〇、〻）。
fn is_jlreq_han_ideograph(ch: char) -> bool {
    maps::script().get(ch) == Script::Han
        || matches!(ch, '\u{3005}' | '\u{3006}' | '\u{3007}' | '\u{303B}')
}

/// 普通探出只借用相邻假名与约物的空间，不把其他文字当成可用余白。
fn allows_auto_overhang(ch: char) -> bool {
    if is_jlreq_han_ideograph(ch) {
        return false;
    }
    if crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact {
        return true;
    }
    use crate::text::cjk_spacing::{jlreq_char_class, JlreqCharClass::*};
    matches!(maps::script().get(ch), Script::Hiragana | Script::Katakana)
        || matches!(
            jlreq_char_class(ch),
            Cl01OpenBracket
                | Cl02CloseBracket
                | Cl05MiddleDot
                | Cl06FullStop
                | Cl07Comma
                | Cl10ProlongedSound
                | Cl11SmallKana
        )
}

impl LayoutContext<'_> {
    /// 求 ruby 柱的（首端, 末端）探出量。调用方已确认注音宽于基文。
    pub(super) fn ruby_column_overhang(&self, q: &RubyOverhangQuery<'_>) -> (f64, f64) {
        let ruby_style = self.style(q.ruby_elem);
        if ruby_style.ruby_overhang == RubyOverhang::None {
            return (0.0, 0.0);
        }
        let inset = ruby_base_inset(q.base_items, q.space);
        let spaces = ruby_style.ruby_overhang == RubyOverhang::Spaces;
        let (start, end) = if spaces {
            self.spaces_overhang_limits(q, inset)
        } else {
            // `auto`：start 只在末端探出，其余对齐首尾各取 min(基文内缩, 注音半字宽)。
            compute_ruby_overhang(q.align, q.space, inset.unwrap_or(0.0), q.rt_font_size)
        };
        let start = if q.with_start {
            self.apply_start_overhang(q, start, spaces)
        } else {
            0.0
        };
        let end = if spaces {
            self.commit_end_overhang_spaces(q, end)
        } else {
            self.commit_end_overhang_auto(q, end)
        };
        if !spaces
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            // 双侧均可借位时保持居中，肩付只在末端借位。相邻字各保留至少半字，
            // 即使同一假名夹在两组注音之间也不会发生墨迹交叠。
            let cap = q.rt_font_size.min(ruby_style.font_size * 0.5).max(0.);
            if q.align == RubyAlign::Start && end > 0. {
                return (0., self.commit_end_overhang_auto(q, cap.min(q.space)));
            }
            if start > 0. && end > 0. {
                let limit = cap.min(inset.unwrap_or(0.));
                let extra = self
                    .apply_start_overhang(q, limit, false)
                    .min(self.commit_end_overhang_auto(q, limit));
                return (start.max(extra), end.max(extra));
            }
        }
        (start, end)
    }

    /// 本柱之前的项是否为同一 `<ruby>` 的开标签之后的第一项（Blink `ruby_index == 0` 只出现在
    /// 跨行续排、开标签留在上一行的 ruby 柱上）。
    fn ruby_index_is_zero(q: &RubyOverhangQuery<'_>) -> bool {
        q.idx == 0 && !q.is_first_in_ruby
    }

    /// 同一元素、结束于 `end` 的连续文本字素簇的起点。
    fn text_run_start(items: &[InlineItem], end: usize) -> usize {
        let owner = items[end].owner_elem;
        let mut start = end;
        while start > 0 && is_text(&items[start - 1]) && items[start - 1].owner_elem == owner {
            start -= 1;
        }
        start
    }

    /// `items[k]` 末字符在段落文本里的后继：`items[k + 1]` 的首字符；紧接 ruby 柱时取其基文
    /// 首字符（开标签不占文本）。
    fn next_char_after(items: &[InlineItem], k: usize) -> Option<char> {
        let next = items.get(k + 1)?;
        match &next.payload {
            InlinePayload::RubyColumn { base_items, .. } => base_items
                .iter()
                .find_map(|it| it.shaped_text.chars().next()),
            _ => next.shaped_text.chars().next(),
        }
    }

    /// `IsFullWidthGlyph` + `CanTrimHanKerningClose`：`item` 的末字符（前进宽度 `advance`）能否
    /// 去掉后半个字宽。
    fn can_trim_close_at(
        &self,
        item: &InlineItem,
        advance: f64,
        next: Option<char>,
        vertical: bool,
    ) -> bool {
        let Some(ch) = item.shaped_text.chars().next_back() else {
            return false;
        };
        let style = self.style(item.owner_elem);
        let Some(font) = self.fonts.primary_font(&style.font_family) else {
            return false;
        };
        let lang = self.dom.effective_lang(item.owner_elem);
        let data = font.han_kerning_data(vertical, lang.as_deref());
        can_trim_han_kerning_close(
            ch,
            next,
            advance > style.font_size * 0.9,
            &data,
            style.text_spacing_trim == TextSpacingTrim::SpaceAll,
        )
    }

    /// `IsFullWidthGlyph` + `CanTrimHanKerningOpen`：`item` 的首字符能否去掉前半个字宽。
    fn can_trim_open_at(
        &self,
        item: &InlineItem,
        advance: f64,
        prev: Option<char>,
        vertical: bool,
    ) -> bool {
        let Some(ch) = item.shaped_text.chars().next() else {
            return false;
        };
        let style = self.style(item.owner_elem);
        let Some(font) = self.fonts.primary_font(&style.font_family) else {
            return false;
        };
        let lang = self.dom.effective_lang(item.owner_elem);
        let data = font.han_kerning_data(vertical, lang.as_deref());
        can_trim_han_kerning_open(
            ch,
            prev,
            advance > style.font_size * 0.9,
            &data,
            style.text_spacing_trim == TextSpacingTrim::SpaceAll,
        )
    }

    /// Blink `GetOverhang` 中 `ruby-overhang: spaces` 的分支：首端只探入前面连续的空格分隔符与
    /// 控制字符，另加前一字符可挤压的标点余白；末端上限为基文内缩（start 对齐为其两倍）。
    fn spaces_overhang_limits(&self, q: &RubyOverhangQuery<'_>, inset: Option<f64>) -> (f64, f64) {
        if q.align == RubyAlign::SpaceBetween || q.space <= 0.0 {
            return (0.0, 0.0);
        }
        // 只有注音行宽等于柱宽时才有注音半字宽；为零时不探出。
        let half = q.rt_font_size.max(0.0) * 0.5;
        if half <= 0.0 {
            return (0.0, 0.0);
        }
        if Self::ruby_index_is_zero(q) {
            let Some(inset) = inset else {
                return (0.0, 0.0);
            };
            let end = if q.align == RubyAlign::Start {
                q.space.min(half)
            } else {
                inset
            };
            return (0.0, floor_layout_unit(end.max(0.0)));
        }

        // 从前一项起向前累加：控制字符整项计入；文本项只计末尾的空格分隔符，整项都是空格时
        // 继续看更前一项。`sum` 为途经各项的行内尺寸之和（含停下的那一项）。Blink 的项序列里
        // 元素边界是开闭标签项：除紧挨 ruby 柱的标签外，越过空格遇到标签即停，只计标签的行内尺寸。
        let mut space_overhang = 0.0;
        let mut sum = 0.0;
        let mut kerning = 0.0;
        if q.with_start && q.is_first_in_ruby && q.idx > 0 {
            let items = q.line_items;
            let mut cursor = Some(q.idx - 1);
            while let Some(end) = cursor {
                let it = &items[end];
                if is_control(it) {
                    let width = if !q.vertical && is_preserved_tab(it) {
                        self.tab_advance_in_line(items, end)
                    } else {
                        ceil_layout_unit(
                            self.shape_ruby_run(std::slice::from_ref(it), q.vertical)
                                .advances
                                .iter()
                                .sum(),
                        )
                    };
                    sum += width;
                    space_overhang += width;
                    if let Some(tag) = end
                        .checked_sub(1)
                        .and_then(|p| self.tag_between(items, p, end))
                    {
                        sum += tag;
                        break;
                    }
                    cursor = end.checked_sub(1);
                    continue;
                }
                if !is_text(it) {
                    sum += self.measure_line_inline_size(
                        std::slice::from_ref(it),
                        q.vertical,
                        ParagraphContext::around(items, end, end + 1),
                    );
                    break;
                }
                let begin = Self::text_run_start(items, end);
                let run = &items[begin..=end];
                let advances = self.shape_ruby_run(run, q.vertical).advances;
                let width = ceil_layout_unit(advances.iter().sum());
                sum += width;
                let mut k = run.len();
                while k > 0 && is_space_cluster(&run[k - 1]) {
                    k -= 1;
                }
                if k == 0 {
                    // 整项都是空格。
                    space_overhang += width;
                    if let Some(tag) = begin
                        .checked_sub(1)
                        .and_then(|p| self.tag_between(items, p, begin))
                    {
                        sum += tag;
                        break;
                    }
                    cursor = begin.checked_sub(1);
                    continue;
                }
                if k < run.len() {
                    space_overhang += floor_layout_unit(advances[k..].iter().sum());
                }
                // 最后一个非空格字符：可去掉后半宽的闭标点给半个字号，居中标点给四分之一。
                let last = &run[k - 1];
                let next = if k < run.len() {
                    run[k].shaped_text.chars().next()
                } else {
                    Self::next_char_after(items, end)
                };
                let font_size = self.style(last.owner_elem).font_size.max(0.0);
                if self.can_trim_close_at(last, advances[k - 1], next, q.vertical) {
                    kerning = floor_layout_unit(font_size * HAN_KERNING_HALF);
                } else if last
                    .shaped_text
                    .chars()
                    .next_back()
                    .is_some_and(maybe_han_kerning_middle)
                {
                    kerning = floor_layout_unit(font_size * HAN_KERNING_QUARTER);
                }
                break;
            }
        }

        let Some(inset) = inset else {
            return (0.0, 0.0);
        };
        if q.align == RubyAlign::Start {
            return (0.0, floor_layout_unit(q.space.min(inset * 2.0).max(0.0)));
        }
        let start = if q.with_start && q.is_first_in_ruby && q.idx > 0 {
            // 不与前一 ruby 已探入的末端重叠。
            let previous_end = self.previous_ruby_end_overhang(q);
            inset.min(space_overhang + kerning).min(sum - previous_end)
        } else {
            0.0
        };
        (start, inset)
    }

    /// `items[prev]` 与 `items[next]` 之间的开闭标签（Blink `kOpenTag` / `kCloseTag`）：两者所属
    /// 元素不同即有标签，返回紧挨 `items[next]` 之前那个标签的行内尺寸（外边距、边框与内边距）。
    /// 该标签是 `items[next]` 所属元素的开标签；若它是 `items[prev]` 所属元素的祖先，则是
    /// `items[prev]` 一侧最外层的闭标签。
    fn tag_between(&self, items: &[InlineItem], prev: usize, next: usize) -> Option<f64> {
        let (a, b) = (&items[prev], &items[next]);
        if a.owner_elem == b.owner_elem {
            return None;
        }
        // `items[prev]` 所属元素的祖先链（含自身）里，`items[next]` 所属元素的直接子元素。
        let mut closing = None;
        let mut cur = Some(a.owner_elem);
        while let Some(id) = cur {
            let parent = self.dom.node(id).parent;
            if parent == Some(b.owner_elem) {
                closing = Some(id);
                break;
            }
            cur = parent;
        }
        let (item, elem, start_side) = match closing {
            Some(elem) => (a, elem, false),
            None => (b, b.owner_elem, true),
        };
        let ltr = self.style(elem).direction == Direction::Ltr;
        Some(
            item.edges
                .iter()
                .filter(|e| e.elem == elem && ((e.side == 3) == ltr) == start_side)
                .map(|e| e.advance)
                .sum(),
        )
    }

    /// Blink `FindPreviousRubyIndex`：越过文本与控制项找前一个 ruby 柱，取其在 `spaces` 模式下
    /// 已提交的末端探出（`auto` 模式的末端探出只改外边距，不计入 `end_overhang`）。
    fn previous_ruby_end_overhang(&self, q: &RubyOverhangQuery<'_>) -> f64 {
        let mut j = q.idx;
        while j > 0 {
            j -= 1;
            let it = &q.line_items[j];
            if let InlinePayload::RubyColumn { ruby_elem, .. } = &it.payload {
                if self.style(*ruby_elem).ruby_overhang != RubyOverhang::Spaces {
                    return 0.0;
                }
                return self
                    .measure_ruby_column_with(q.line_items, j, q.vertical, &[], false)
                    .end_overhang;
            }
            if !it.is_plain_text() {
                return 0.0;
            }
        }
        0.0
    }

    /// JLREQ §3.3.6 熟语注音（Jukugo Ruby）：当 `sibling` 是与当前柱同属一个 `ruby_elem` 的兄弟
    /// `RubyColumn` 且处于 `Exact` 模式时，返回该兄弟柱面向当前柱一侧可借用的富余空间（`Some(slack)`）。
    /// 非 `Exact` 模式、非兄弟柱或分属不同 `<ruby>` 元素时返回 `None`。
    fn jukugo_sibling_slack(
        &self,
        sibling: &InlineItem,
        ruby_elem: NodeId,
        vertical: bool,
        borrow_from_end_side: bool,
    ) -> Option<f64> {
        if crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact {
            return None;
        }
        let InlinePayload::RubyColumn {
            ruby_elem: sib_ruby,
            base_items: sib_base,
            rt_elem: sib_rt_elem,
            rt_items: sib_rt,
            rtc_elem: sib_rtc_elem,
            rtc_items: sib_rtc,
            ..
        } = &sibling.payload
        else {
            return None;
        };
        if *sib_ruby != ruby_elem {
            return None;
        }
        let sib_base_nat: f64 = self
            .shape_ruby_run(sib_base, vertical)
            .advances
            .iter()
            .sum();
        if sib_base_nat <= 0.0 {
            return Some(0.0);
        }
        let vis_rt = visible_ruby_text(sib_rt);
        let vis_rtc = visible_ruby_text(sib_rtc);
        let sib_ruby_style = self.style(*sib_ruby);
        let base_fs = sib_ruby_style.font_size;
        let ann_nat = |elem: Option<NodeId>, vis: &[InlineItem]| -> f64 {
            if vis.is_empty() {
                return 0.0;
            }
            if vertical {
                if let Some(syl) = parse_vertical_bopomofo(sib_base, vis) {
                    let ann_fs = elem.map_or(base_fs * 0.5, |id| self.style(id).font_size);
                    let ann_w = elem
                        .map(|id| self.resolve_font_metrics(self.style(id)).line_height_normal)
                        .unwrap_or(ann_fs);
                    return crate::ruby::layout_bopomofo_vertical(
                        &syl,
                        sib_base_nat,
                        ann_fs,
                        ann_w,
                    )
                    .total_height;
                }
            }
            self.shape_ruby_run(vis, vertical).advances.iter().sum()
        };
        let sib_ann_nat = ann_nat(*sib_rt_elem, vis_rt).max(ann_nat(*sib_rtc_elem, vis_rtc));
        if vis_rt.is_empty()
            && vis_rtc.is_empty()
            && sib_base
                .iter()
                .any(|b| emphasis_on_ruby_side(sib_ruby_style, self.style(b.owner_elem)))
        {
            return Some(0.0);
        }
        let total_slack = (sib_base_nat - sib_ann_nat).max(0.0);
        let sib_align =
            sib_rt_elem.map_or(sib_ruby_style.ruby_align, |id| self.style(id).ruby_align);
        let side_slack = match sib_align {
            RubyAlign::Start => {
                if borrow_from_end_side {
                    total_slack
                } else {
                    0.0
                }
            }
            RubyAlign::SpaceBetween => 0.0,
            RubyAlign::Center | RubyAlign::SpaceAround => total_slack * 0.5,
        };
        Some(floor_layout_unit(side_slack))
    }

    /// Blink `CanApplyStartOverhang`：前一项须为文本（`spaces` 时控制字符也可），字号不大于 ruby，
    /// 着重号不在注音同侧；`spaces` 还要求前一字符是空格、可挤压的闭标点或居中标点，
    /// 其余模式把探出量限制在前一文本项宽度的一半以内。
    /// `Exact` 模式下若前一项为同属一个 `<ruby>` 的兄弟柱，按 JLREQ §3.3.6 熟语注音规则借用其富余空间。
    fn apply_start_overhang(&self, q: &RubyOverhangQuery<'_>, start: f64, spaces: bool) -> f64 {
        if start <= 0.0 || q.idx == 0 {
            return 0.0;
        }
        let items = q.line_items;
        let prev = &items[q.idx - 1];
        if !spaces {
            if let Some(slack) = self.jukugo_sibling_slack(prev, q.ruby_elem, q.vertical, true) {
                return start.min(slack);
            }
        }
        if !q.is_first_in_ruby {
            return 0.0;
        }
        if spaces && is_control(prev) {
            return start;
        }
        if !is_text(prev) {
            return 0.0;
        }
        let ruby_style = self.style(q.ruby_elem);
        let prev_style = self.style(prev.owner_elem);
        if prev_style.font_size.max(0.0) > ruby_style.font_size.max(0.0)
            || emphasis_on_ruby_side(ruby_style, prev_style)
        {
            return 0.0;
        }
        if !spaces
            && !prev
                .shaped_text
                .chars()
                .next_back()
                .is_some_and(allows_auto_overhang)
        {
            // JLREQ §3.3.7：严禁注音探入前邻汉字，避免造成相邻汉字误读。
            return 0.0;
        }
        let begin = Self::text_run_start(items, q.idx - 1);
        let run = &items[begin..q.idx];
        let advances = self.shape_ruby_run(run, q.vertical).advances;
        if spaces {
            let ch = prev.shaped_text.chars().next_back();
            let next = Self::next_char_after(items, q.idx - 1);
            let advance = advances.last().copied().unwrap_or(0.0);
            let ok = ch.is_some_and(is_space_for_ruby_overhang)
                || self.can_trim_close_at(prev, advance, next, q.vertical)
                || ch.is_some_and(maybe_han_kerning_middle);
            return if ok { start } else { 0.0 };
        }
        if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact {
            return start.min(advances.last().copied().unwrap_or(0.).max(0.) * 0.5);
        }
        let prev_size = ceil_layout_unit(advances.iter().sum());
        start.min(floor_layout_unit(prev_size / 2.0))
    }

    /// 末端探出之后的可用内容。惰性迭代：提交探出只看紧随其后的
    /// 几项，不必每次把整段剩余行内项收集成数组。
    fn items_after<'a>(
        q: &RubyOverhangQuery<'a>,
    ) -> std::iter::Chain<std::slice::Iter<'a, InlineItem>, std::slice::Iter<'a, InlineItem>> {
        // 精确模式下断点本身就是探出边界，下一行的假名或空白不能给本行让宽。
        let following = if crate::glyph_metrics::backend()
            == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            &[][..]
        } else {
            q.following
        };
        q.line_items[q.idx + 1..].iter().chain(following.iter())
    }

    /// 相邻文本是否允许末端探出（字号与着重号条件）。
    fn end_neighbor_allows(&self, q: &RubyOverhangQuery<'_>, text: &InlineItem) -> bool {
        let ruby_style = self.style(q.ruby_elem);
        let text_style = self.style(text.owner_elem);
        ruby_style.font_size.max(0.0) >= text_style.font_size.max(0.0)
            && !emphasis_on_ruby_side(ruby_style, text_style)
    }

    /// `ruby-overhang: auto` 末端探出提交：只由紧随其后的非汉字文本项提交，
    /// 探出量不超过该文本项宽度的一半；控制字符与汉字（JLREQ §3.3.7）不提交。
    /// `Exact` 模式下若本行紧随其后的是同属一个 `<ruby>` 的兄弟柱，按 JLREQ §3.3.6 借用其富余空间；
    /// 跨行折断后本行末尾不再存在该兄弟柱，自动退回普通行尾规则。
    fn commit_end_overhang_auto(&self, q: &RubyOverhangQuery<'_>, pending: f64) -> f64 {
        if pending <= 0.0 {
            return 0.0;
        }
        if let Some(next_on_line) = q.line_items.get(q.idx + 1) {
            if let Some(slack) =
                self.jukugo_sibling_slack(next_on_line, q.ruby_elem, q.vertical, false)
            {
                return pending.min(slack);
            }
        }
        if !q.is_last_in_ruby {
            return 0.0;
        }
        let mut after = Self::items_after(q).peekable();
        let Some(first) = after.peek().copied() else {
            return 0.0;
        };
        if !is_text(first)
            || !self.end_neighbor_allows(q, first)
            || !first
                .shaped_text
                .chars()
                .next()
                .is_some_and(allows_auto_overhang)
        {
            return 0.0;
        }
        let next: Vec<InlineItem> = after
            .take_while(|it| is_text(it) && it.owner_elem == first.owner_elem)
            .cloned()
            .collect();
        let advances = self.shape_ruby_run(&next, q.vertical).advances;
        if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact {
            return pending.min(advances.first().copied().unwrap_or(0.).max(0.) * 0.5);
        }
        let next_size = advances.iter().sum::<f64>();
        pending.min(floor_layout_unit(floor_layout_unit(next_size) / 2.0))
    }

    /// Blink `CommitPendingEndOverhang`（`spaces`）：其后连续的控制字符与文本项依次提交，
    /// 文本项只计开头的空格分隔符，另加首个非空格字符可挤压的标点余白；遇到非空格字符即止。
    /// 字号更大或着重号同侧的项不提交，但不打断后续项。
    fn commit_end_overhang_spaces(&self, q: &RubyOverhangQuery<'_>, mut pending: f64) -> f64 {
        if pending <= 0.0 || !q.is_last_in_ruby {
            return 0.0;
        }
        let mut after = Self::items_after(q).peekable();
        // 段落文本中注音排在基文之后，紧随 ruby 的文本的前一字符是注音的末字符。
        let mut prev_char = q
            .rt_items
            .iter()
            .chain(q.base_items)
            .rev()
            .find_map(|it| it.shaped_text.chars().next_back());
        let mut total = 0.0;
        let mut k = 0;
        while pending > 0.0 {
            let Some(it) = after.peek().copied() else {
                break;
            };
            if is_control(it) {
                after.next();
                k += 1;
                if !self.end_neighbor_allows(q, it) {
                    prev_char = it.shaped_text.chars().next_back();
                    continue;
                }
                // 制表符的宽度取决于它在行内的位置：本行内按 `tab_stops` 求，折到下一行的按行首求。
                // `after[k - 1]`（`k` 已前进）即 `line_items[idx + k]`。
                let line_index = q.idx + k;
                let advance = if !q.vertical && is_preserved_tab(it) {
                    if line_index < q.line_items.len() {
                        self.tab_distance_in_line(q.line_items, line_index)
                    } else {
                        self.tab_distance(it, 0.0)
                    }
                } else {
                    self.shape_ruby_run(std::slice::from_ref(it), q.vertical)
                        .advances
                        .iter()
                        .sum()
                };
                let width = floor_layout_unit(advance);
                let overhang = width.min(pending);
                pending -= overhang;
                total += overhang;
                prev_char = it.shaped_text.chars().next_back();
                continue;
            }
            if !is_text(it) {
                break;
            }
            let owner = it.owner_elem;
            let mut run: Vec<InlineItem> = Vec::new();
            while let Some(x) = after.next_if(|x| is_text(x) && x.owner_elem == owner) {
                run.push(x.clone());
            }
            k += run.len();
            if !self.end_neighbor_allows(q, it) {
                prev_char = run.last().and_then(|x| x.shaped_text.chars().next_back());
                continue;
            }
            let advances = self.shape_ruby_run(&run, q.vertical).advances;
            let width = floor_layout_unit(advances.iter().sum());
            let lead = run.iter().take_while(|x| is_space_cluster(x)).count();
            let space_overhang = if lead == run.len() {
                width
            } else {
                floor_layout_unit(advances[..lead].iter().sum())
            };
            let mut kerning = 0.0;
            if lead < run.len() {
                let first = &run[lead];
                let before = if lead > 0 {
                    run[lead - 1].shaped_text.chars().next_back()
                } else {
                    prev_char
                };
                let font_size = self.style(first.owner_elem).font_size.max(0.0);
                if self.can_trim_open_at(first, advances[lead], before, q.vertical) {
                    kerning = floor_layout_unit(font_size * HAN_KERNING_HALF);
                } else if first
                    .shaped_text
                    .chars()
                    .next()
                    .is_some_and(maybe_han_kerning_middle)
                {
                    kerning = floor_layout_unit(font_size * HAN_KERNING_QUARTER);
                }
            }
            let overhang = pending.min(space_overhang + kerning);
            total += overhang;
            if lead < run.len() {
                break;
            }
            pending -= overhang;
            prev_char = run.last().and_then(|x| x.shaped_text.chars().next_back());
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_kerning_predicates_follow_blink_character_classes() {
        use crate::text::{maybe_han_kerning_close, maybe_han_kerning_open};
        // 全角括号与弯引号属于开 / 闭类；句读点属于 kDot，不在闭类。
        assert!(maybe_han_kerning_open('「'));
        assert!(maybe_han_kerning_open('（'));
        assert!(maybe_han_kerning_open('\u{201C}'));
        assert!(!maybe_han_kerning_open('('));
        assert!(maybe_han_kerning_close('」'));
        assert!(maybe_han_kerning_close('）'));
        assert!(maybe_han_kerning_close('\u{2019}'));
        assert!(!maybe_han_kerning_close('。'));
        assert!(!maybe_han_kerning_close(')'));
        assert!(maybe_han_kerning_middle('・'));
        assert!(maybe_han_kerning_middle('\u{3000}'));
        assert!(!maybe_han_kerning_middle('、'));
        // U+3000 与 U+00A0 是空格分隔符，制表符不是。
        assert!(is_space_for_ruby_overhang('\u{3000}'));
        assert!(is_space_for_ruby_overhang('\u{00A0}'));
        assert!(is_space_for_ruby_overhang(' '));
        assert!(!is_space_for_ruby_overhang('\t'));
    }
}
