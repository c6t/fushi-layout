//! CSS Text 4 `text-wrap-style: balance | pretty`。
//!
//! 按 Chrome 158（Blink `refs/branch-heads/8127`）的实现重排一个行内格式化上下文的贪心断行结果。
//! 贪心断行仍由 `compute_line_breaks_ext` 与 `break_ruby_lines` 完成，这里只决定断点：
//!
//! - `LineBreakStrategy`（`inline_layout_algorithm.cc`）：balance 只在块首行发起（`!break_token`），
//!   先试 `ScoreLineBreaker::BalanceBreakPoints`（首段至多 `kMaxLinesForBalance` = 6 行），
//!   失败再试 `ParagraphLineBreaker::AttemptParagraphBalancing` 的二分可用宽度；pretty 对每个
//!   段落（以强制断行分隔）末尾至多 `kMaxLinesForOptimal` = 4 行打分，且只在
//!   `ShouldOptimize` 成立时打分；
//! - 打分断行：含 ruby、保留的制表符、`white-space: break-spaces` 时整体关闭
//!   （`IsScoreLineBreakDisabled` / `ShouldDisableScoreLineBreak`），段落内任何一行溢出时该段
//!   不打分；打分结果的行数与贪心不同则放弃（`Optimize` 末尾的回退）；
//! - 二分平衡：含强制断行（`DidAppendForcedBreak`）、被浮动收窄（多于一个布局机会）或任何
//!   一行溢出（`ShouldDisableBisectLineBreak`）时不做；贪心多于 6 行、按空格宽度估计多于 12 行
//!   （`EstimateNumLines`）时不做。
//!
//! 打分与位置按 Blink 用 `f32` 计算，可用宽度与行宽按 LayoutUnit（1/64 px）取整。

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::{
    line_indent, trim_trailing_spaces, CollapsedMark, InlineItem, InlinePayload, LayoutContext,
    LineInfo, NodeId, ParagraphContext,
};
use crate::style::{ComputedStyle, HyphenateLimitLast, TextAlign, TextWrapStyle, WhiteSpace};
use crate::text::{shape_run, ShapeOptions};

/// Blink `kMaxLinesForBalance`（`score_line_break_context.h`）。
const MAX_LINES_FOR_BALANCE: usize = 6;
/// `Exact` 模式下 `balance` 支持的最大平衡行数。
const MAX_LINES_FOR_BALANCE_EXACT: usize = 16;
/// Blink `kMaxLinesForOptimal`：pretty 只对段落末尾这么多行打分。
const MAX_LINES_FOR_OPTIMAL: usize = 4;
/// `Exact` 模式下 `pretty` 与两端对齐全段最优打分的最大窗口行数。
const MAX_LINES_FOR_OPTIMAL_EXACT: usize = 64;
/// Blink `ScoreLineBreaker::kScoreInfinity`。
const SCORE_INFINITY: f32 = f32::MAX;
/// Blink `ScoreLineBreaker::kScoreOverfull`。
const SCORE_OVERFULL: f32 = 1e12;
/// Blink `ScoreLineBreaker::kLastLinePenaltyMultiplier`。
const LAST_LINE_PENALTY_MULTIPLIER: f32 = 4.0;
/// Blink `ScoreLineBreaker::Optimize` 的 `kOrphansPenalty`。
const ORPHANS_PENALTY: f32 = 10000.0;
/// Blink `ShouldOptimize` 的 `kShortLineDenominator`。
const SHORT_LINE_DENOMINATOR: i64 = 3;
/// Blink `ShouldOptimize` 的 `kNumLastHyphenatedLines`。
const NUM_LAST_HYPHENATED_LINES: usize = 2;
/// Blink `Optimize` 的 `kMinCandidates`（不含首尾两个哨兵）。
const MIN_CANDIDATES: usize = 3;
/// `Exact` 模式下的最小内部候选断点数（允许对较短的两行段落与连字符限制求优）。
const MIN_CANDIDATES_EXACT: usize = 2;

/// 贪心断行的旁路记录（`compute_line_breaks_ext` 填写）。
#[derive(Debug, Default)]
pub(super) struct BreakProbe {
    /// 全部软断行机会：键是断点之后第一项的下标，值是在此断开时插入连字符的样式元素
    /// （断字点，Blink `LineBreakCandidate::is_hyphenated`）。
    pub(super) candidates: BTreeMap<usize, Option<NodeId>>,
    /// 第一个合法断点就超宽的行（溢出或词内截断重试）的起点下标。
    pub(super) overflow_starts: BTreeSet<usize>,
}

/// Blink `LineBreakCandidate`。
struct Candidate {
    offset: usize,
    /// 不在此断开时到此处的行内位置（含其前的空格）。
    pos_no_break: f32,
    /// 在此断开时本行的行内末端（不含行尾空格，含连字符）。
    pos_if_break: f32,
    penalty: f32,
    hyphen: Option<NodeId>,
}

/// 整段不折行时的候选定位表（对齐 Blink `ShapeResult::EnsurePositionData`）。
struct UnbrokenText {
    /// 不在此断开时到每一项边界的行内位置（Blink `ShapeResult::CachedPositionForOffset`，
    /// 按 LayoutUnit 上取整）。长度 `items.len() + 1`。
    positions: Vec<f32>,
    /// 第 `i` 项前是否可安全断开（Blink `ShapeResultCharacterData::safe_to_break_before`）。
    safe_before: Vec<bool>,
}

impl UnbrokenText {
    /// Blink `ShapeResult::CachedPreviousSafeToBreakOffset`：不大于 `offset` 且不早于 `floor` 的
    /// 最近安全断点。段尾始终视作安全。
    fn previous_safe_to_break(&self, offset: usize, floor: usize) -> usize {
        if offset >= self.safe_before.len() {
            return offset;
        }
        let floor = floor.min(offset);
        for i in (floor..=offset).rev() {
            if self.safe_before[i] {
                return i;
            }
        }
        floor
    }
}

/// Blink `ScoreLineBreaker::LineBreakScore`。
struct Score {
    score: f32,
    prev: usize,
    line_index: usize,
    /// 截至当前候选断点已连续以连字符结尾的行数（用于 `hyphenate-limit-lines`）。
    consecutive_hyphens: u16,
    /// 截至当前候选断点的最优路径中是否存在超宽溢出行。
    overfull: bool,
}

/// 行内尺寸换成 LayoutUnit 原始值（1/64 px）。
fn lu(v: f64) -> i64 {
    (v * 64.0).round() as i64
}

/// Blink `LayoutUnit::ToFloat()`。
fn lu_to_f32(raw: i64) -> f32 {
    raw as f32 / 64.0
}

/// 按强制断行、已拆分的 ruby 柱断行及分页续排强制行首（`resumes_line_at`）切分独立打分区间。
impl LayoutContext<'_> {
    fn paragraph_ranges(
        &self,
        container: NodeId,
        lines: &[LineInfo],
        items: &[InlineItem],
    ) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            let forced = line.range.end > line.range.start
                && (items[line.range.end - 1].is_forced_break()
                    || items[line.range.end - 1].ends_line_in_ruby()
                    || self.resumes_line_at(container, items, line.range.end));
            if forced || i + 1 == lines.len() {
                out.push(start..i + 1);
                start = i + 1;
            }
        }
        out
    }
}

/// 段落里是否有溢出行（Blink 在该段 `SuspendUntilEndParagraph`，不打分）。
fn paragraph_overflowed(probe: &BreakProbe, lines: &[LineInfo]) -> bool {
    lines
        .iter()
        .any(|line| probe.overflow_starts.contains(&line.range.start))
}

/// Blink `LineBreaker::CanBreakInside(const LineInfo&)`：行内（不含行首、行尾）有软断行机会。
fn can_break_inside(probe: &BreakProbe, line: &LineInfo) -> bool {
    line.range.end > line.range.start + 1
        && probe
            .candidates
            .range(line.range.start + 1..line.range.end)
            .next()
            .is_some()
}

/// Blink `InlineItemsData::text_content` 的 UTF-16 长度：ruby 的注音文字也在其中，每个 ruby
/// 柱另有一对隔离控制符（`kOpenRubyColumn` / `kCloseRubyColumn`）。
fn text_content_length(text: &str, items: &[InlineItem]) -> usize {
    let ruby: usize = items
        .iter()
        .map(|item| match &item.payload {
            InlinePayload::RubyColumn { rt_items, .. } => {
                2 + rt_items
                    .iter()
                    .map(|rt| rt.shaped_text.encode_utf16().count())
                    .sum::<usize>()
            }
            _ => 0,
        })
        .sum();
    text.encode_utf16().count() + ruby
}

impl LayoutContext<'_> {
    /// 行内格式化上下文的断行入口（横排与竖排共用）：贪心断行与 ruby 柱拆分之后，按容器的
    /// `text-wrap-style` 重排断点。`width` 是行的可用行内尺寸；`float_band` 是被前方浮动收窄时
    /// 收窄前的宽度。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wrap_inline_lines(
        &self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        width: f64,
        vertical: bool,
        collapsed: &mut [CollapsedMark],
        float_band: Option<f64>,
    ) -> Vec<LineInfo> {
        let style = self.style(container);
        let wrap = style.text_wrap_style;
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        // `stable` 显式退回贪心；`Exact` 模式下两端对齐段落也默认启用全段最优打分断行，
        // 消除贪心断行引发的松散字距“河流效应”，常规 `text-align: start` + `auto` 保持不变。
        let exact_justify_optimal =
            exact && style.text_align == TextAlign::Justify && wrap != TextWrapStyle::Stable;
        let applies = (matches!(wrap, TextWrapStyle::Balance | TextWrapStyle::Pretty)
            || exact_justify_optimal)
            && width.is_finite()
            && !matches!(style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre);
        // 二分平衡要在未拆分的 ruby 柱上以不同宽度重新断行，先留一份原始行内项与折叠标记。
        let original = (applies && wrap == TextWrapStyle::Balance)
            .then(|| (items.clone(), collapsed.to_vec()));
        let greedy =
            self.break_ruby_lines(container, items, text, width, width, vertical, collapsed);
        if !applies || greedy.len() <= 1 {
            return greedy;
        }
        let mut probe = BreakProbe::default();
        self.compute_line_breaks_ext(
            container,
            items,
            text,
            style,
            width,
            width,
            vertical,
            false,
            Some(&mut probe),
        );
        let score_disabled = self.score_line_break_disabled(style, items, exact);
        let paragraphs = self.paragraph_ranges(container, &greedy, items);

        if wrap == TextWrapStyle::Balance {
            let max_lines_for_balance = if exact {
                MAX_LINES_FOR_BALANCE_EXACT
            } else {
                MAX_LINES_FOR_BALANCE
            };
            // `LineBreakStrategy::Balance`：先在首段试打分平衡（若首段以分页续排点结尾则跳过前导区）。
            let first = paragraphs[0].clone();
            let ends_at_resume =
                self.resumes_line_at(container, items, greedy[first.end - 1].range.end);
            if !score_disabled
                && !ends_at_resume
                && first.len() > 1
                && first.len() <= max_lines_for_balance
                && !paragraph_overflowed(&probe, &greedy[first.clone()])
            {
                if let Some(balanced) = self.score_line_breaks(
                    style,
                    items,
                    &greedy[first.clone()],
                    &probe,
                    width,
                    float_band,
                    first.start,
                    vertical,
                    true,
                    exact,
                ) {
                    let mut lines = greedy;
                    lines[first].clone_from_slice(&balanced);
                    return lines;
                }
            }
            // 再试二分：只支持单个布局机会、没有强制断行、分页续排点与溢出的整块内容。
            let bisect_disabled = float_band.is_some()
                || !probe.overflow_starts.is_empty()
                || self.tracks.forced_line_starts.contains_key(&container)
                || items.iter().any(InlineItem::is_forced_break);
            if bisect_disabled {
                return greedy;
            }
            let Some((original_items, original_collapsed)) = original else {
                return greedy;
            };
            let Some(balanced_width) = self.bisect_balanced_width(
                container,
                style,
                &original_items,
                items,
                &greedy,
                text,
                width,
                vertical,
                max_lines_for_balance,
            ) else {
                return greedy;
            };
            // Blink `OverrideAvailableWidth`：整块各行都以平衡宽度断行（含 ruby 柱拆分），
            // 对齐仍用原可用宽度。
            *items = original_items;
            collapsed.copy_from_slice(&original_collapsed);
            return self.break_ruby_lines(
                container,
                items,
                text,
                balanced_width,
                width,
                vertical,
                collapsed,
            );
        }

        // `pretty`（以及 `Exact` 模式下的两端对齐段落）：逐段求全段/末尾窗口的最优断点。
        if score_disabled {
            return greedy;
        }
        let max_optimal = if exact {
            MAX_LINES_FOR_OPTIMAL_EXACT
        } else {
            MAX_LINES_FOR_OPTIMAL
        };
        let mut lines = Vec::with_capacity(greedy.len());
        for para in &paragraphs {
            // 分页续排记号之前的前导区间只用于推进胶片带前导区，保持原贪心断点不变。
            if self.resumes_line_at(container, items, greedy[para.end - 1].range.end)
                || paragraph_overflowed(&probe, &greedy[para.clone()])
            {
                lines.extend_from_slice(&greedy[para.clone()]);
                continue;
            }
            let start = para.end.saturating_sub(max_optimal).max(para.start);
            let window = &greedy[start..para.end];
            if window.len() <= 1
                || (!exact && !self.should_optimize(style, items, window, &probe, width, vertical))
            {
                lines.extend_from_slice(&greedy[para.clone()]);
                continue;
            }
            let window_start = lines.len() + (start - para.start);
            if let Some(optimal) = self.score_line_breaks(
                style,
                items,
                window,
                &probe,
                width,
                float_band,
                window_start,
                vertical,
                false,
                exact,
            ) {
                lines.extend_from_slice(&greedy[para.start..start]);
                lines.extend(optimal);
            } else {
                lines.extend_from_slice(&greedy[para.clone()]);
            }
        }
        lines
    }

    /// Blink `InlineNode::IsScoreLineBreakDisabled` 与 `LineBreaker::ShouldDisableScoreLineBreak`
    /// 中与内容有关的条件：`Exact` 模式下放开 `<ruby>` 柱，仅对保留制表符与 `break-spaces` 禁用。
    fn score_line_break_disabled(
        &self,
        style: &ComputedStyle,
        items: &[InlineItem],
        exact: bool,
    ) -> bool {
        style.white_space == WhiteSpace::BreakSpaces
            || items.iter().any(|item| {
                (!exact && matches!(item.payload, InlinePayload::RubyColumn { .. }))
                    || item.shaped_text.contains('\t')
                    || self.style(item.owner_elem).white_space == WhiteSpace::BreakSpaces
            })
    }

    /// Blink `LineInfo::Width()`：本行（含首行缩进、行尾连字符，不含行尾空格）的行内尺寸，
    /// LayoutUnit 原始值。
    fn line_used_width(
        &self,
        style: &ComputedStyle,
        items: &[InlineItem],
        line: &LineInfo,
        first: bool,
        width: f64,
        vertical: bool,
    ) -> i64 {
        let end = trim_trailing_spaces(items, line.range.start, line.range.end);
        let indent = line_indent(style, width, first);
        let tab_origin = if vertical { 0.0 } else { indent };
        let mut used = indent
            + self.measure_line_inline_size_at(
                &items[line.range.start..end],
                vertical,
                ParagraphContext::around(items, line.range.start, end).with_tab_origin(tab_origin),
                line.trim_start,
            );
        if let Some(owner) = line.hyphen_owner {
            used += self.hyphen_advance(owner);
        }
        lu(used)
    }

    /// Blink `SimpleFontData::SpaceWidth()`：主字体空格字形的前进宽度（不含字距调整）。
    fn primary_space_width(&self, style: &ComputedStyle) -> f32 {
        let Some(font) = self.fonts.primary_font(&style.font_family) else {
            return 0.0;
        };
        let run = shape_run(
            " ",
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
        );
        run.total_advance as f32
    }

    /// Blink `ShouldOptimize`：末行短于可用宽度的 1/3 且行内没有断行机会，或倒数第 2、3 行
    /// 都以连字符结束。`window` 是待打分的末尾几行（至少 2 行）。
    fn should_optimize(
        &self,
        style: &ComputedStyle,
        items: &[InlineItem],
        window: &[LineInfo],
        probe: &BreakProbe,
        width: f64,
        vertical: bool,
    ) -> bool {
        let n = window.len();
        let last = &window[n - 1];
        // 窗口至少两行，末行不是块首行，没有首行缩进。
        let last_width = self.line_used_width(style, items, last, false, width, vertical);
        if last_width < lu(width) / SHORT_LINE_DENOMINATOR && !can_break_inside(probe, last) {
            return true;
        }
        n > NUM_LAST_HYPHENATED_LINES
            && window[n - 2].hyphen_owner.is_some()
            && window[n - 3].hyphen_owner.is_some()
    }

    /// 计算不在候选点断行时的整段位置与安全断点，保留跨边界字偶距。
    fn unbroken_positions(&self, items: &[InlineItem], vertical: bool) -> Option<UnbrokenText> {
        if vertical
            || items.iter().any(|item| {
                !item.is_plain_text()
                    || !item.edges.is_empty()
                    || self.style(item.owner_elem).direction == crate::style::Direction::Rtl
            })
        {
            return None;
        }
        // 候选断开时按 Blink `LineBreaker::AppendCandidates` 只重整形不安全行尾，
        // 不断开时取整段整形的簇位置（`ShapeResult::CachedPositionForOffset`）。
        // 对含原子项、非单调字形或未绘制项的段落沿用逐候选测量。
        let mut positions = Vec::with_capacity(items.len() + 1);
        positions.push(0.);
        let mut safe_before = vec![true; items.len()];
        let mut base = 0.;
        let mut owner_total = 0.;
        let mut current_owner: Option<NodeId> = None;
        let indices: Vec<_> = (0..items.len()).collect();
        for sub in self.split_indexed_style_font_runs(items, &indices, false) {
            let first = sub.item_indices[0];
            let end = *sub.item_indices.last()? + 1;
            let (before, after) = super::line_shape_context(
                items,
                first,
                end,
                ParagraphContext::around(items, 0, items.len()),
            );
            let mut shaped = self.measure_subrun(
                &sub,
                false,
                super::prev_line_char(items, first),
                super::next_line_char(items, end),
                &items[first],
                (&before, &after),
                false,
            );
            let last_tail = shaped.glyphs.last().map(|g| g.x_advance - g.x_offset);
            self.apply_text_autospace(&mut shaped, &sub, items, end, false, false);
            if end < items.len()
                && (shaped.glyphs.last().map(|g| g.x_advance - g.x_offset) != last_tail
                    || items[end - 1]
                        .shaped_text
                        .chars()
                        .next_back()
                        .is_some_and(crate::text::maybe_han_kerning_close))
            {
                safe_before[end] = false;
            }
            if shaped
                .glyphs
                .windows(2)
                .any(|p| p[0].cluster_byte > p[1].cluster_byte)
            {
                return None;
            }
            let mut seen = vec![false; sub.item_indices.len()];
            for g in &shaped.glyphs {
                let local = sub
                    .local_ranges
                    .partition_point(|&(_, hi)| hi <= g.cluster_byte);
                if let Some(&li) = sub.item_indices.get(local) {
                    seen[local] = true;
                    if g.unsafe_to_break {
                        safe_before[li] = false;
                    }
                }
            }
            for (local, &has_glyph) in seen.iter().enumerate() {
                if !has_glyph {
                    safe_before[sub.item_indices[local]] = false;
                }
            }
            let advances = super::distribute_glyph_advances(
                |pos| items[sub.item_indices[pos]].paint_owner(),
                &shaped.glyphs,
                &sub.local_ranges,
                false,
                false,
            );
            for (&li, adv) in sub.item_indices.iter().zip(advances) {
                let item_owner = items[li].owner_elem;
                if current_owner.is_some_and(|id| id != item_owner) {
                    // 对齐 Blink `LineBreakCandidateContext::AppendLine`：元素开闭标签
                    // （`kOpenTag` / `kCloseTag`）处按 `SnappedPosition()` 对齐到 LayoutUnit。
                    base += super::ceil_layout_unit(owner_total);
                    owner_total = 0.;
                }
                current_owner = Some(item_owner);
                owner_total += adv;
                if positions.len() != li + 1 {
                    return None;
                }
                positions.push((base + super::ceil_layout_unit(owner_total)) as f32);
            }
        }
        (positions.len() == items.len() + 1).then_some(UnbrokenText {
            positions,
            safe_before,
        })
    }

    /// 测量行尾重整形切片的未取整宽度（Blink `ShapeResult::Width()`，单精度 `f32`）。
    fn measure_unsnapped_text(&self, slice: &[InlineItem], para: ParagraphContext<'_>) -> f32 {
        if slice.is_empty() {
            return 0.0;
        }
        let indices: Vec<_> = (0..slice.len()).collect();
        let mut total = 0.0;
        for sub in self.split_indexed_style_font_runs(slice, &indices, false) {
            let first = sub.item_indices[0];
            let end = *sub.item_indices.last().expect("子段非空") + 1;
            let (before, after) = super::line_shape_context(slice, first, end, para);
            let mut shaped = self.measure_subrun(
                &sub,
                false,
                super::prev_line_char(slice, first),
                super::next_line_char(slice, end),
                &slice[first],
                (&before, &after),
                false,
            );
            self.apply_text_autospace(&mut shaped, &sub, slice, end, false, false);
            total += shaped.total_advance;
        }
        total as f32
    }

    /// Blink `ScoreLineBreaker::Optimize`：对 `window`（同一段落相连的几行，末行是段尾）求总分
    /// 最低的断点。行数与贪心相同时返回新的行，否则返回 `None`（退回贪心）。
    ///
    /// `window_start` 是本窗口相对于块首行的行号（扣首行缩进，Blink `first_line_indent_`）；
    /// `balanced` 对应 `BalanceBreakPoints`（末行与其他行同样计宽度分）。
    #[allow(clippy::too_many_arguments)]
    fn score_line_breaks(
        &self,
        style: &ComputedStyle,
        items: &[InlineItem],
        window: &[LineInfo],
        probe: &BreakProbe,
        width: f64,
        float_band: Option<f64>,
        window_start: usize,
        vertical: bool,
        balanced: bool,
        exact: bool,
    ) -> Option<Vec<LineInfo>> {
        let s = window[0].range.start;
        let e = window[window.len() - 1].range.end;
        if e <= s {
            return None;
        }
        // Blink `LineWidths::Set`：有浮动排除时只处理行高可由支柱确定的内容。
        if float_band.is_some()
            && items[s..].iter().any(|item| {
                matches!(
                    item.payload,
                    InlinePayload::Atomic { .. } | InlinePayload::ListMarker { .. }
                )
            })
        {
            return None;
        }
        // Blink `LineBreakCandidateContext::AppendLine`：负外边距使断点位置不单调，不支持。
        // 含 `box-decoration-break: clone` 非零行内盒边时续行宽依赖具体行边界，退回贪心断行防止溢出。
        if items[s..e].iter().any(|item| {
            item.edges.iter().any(|edge| edge.advance < 0.0)
                || item.edges.iter().any(|edge| {
                    edge.advance > 0.0
                        && self.style(edge.elem).columns.decoration
                            == crate::style::BoxDecorationBreak::Clone
                })
        }) {
            return None;
        }
        let has_ruby = items[s..e]
            .iter()
            .any(|item| matches!(item.payload, InlinePayload::RubyColumn { .. }));

        // `SetupParameters`：与 Minikin `computePenalties()` 相同的启发式参数。缩放为 1。
        // `Exact` 模式下两端对齐允许在必要时增减行数，给予行罚分以避免无谓拉长行数，
        // 同时保持同行数方案间的相对排序完全不变。
        let zoom = 1.0_f32;
        let default_width = lu_to_f32(lu(float_band.unwrap_or(width)).max(0));
        let width_times_font_size = default_width * style.font_size as f32 / zoom;
        let justified = style.text_align == TextAlign::Justify;
        let (hyphen_penalty, line_penalty) = if justified {
            let line = if exact {
                width_times_font_size * 4.0
            } else {
                0.0
            };
            (width_times_font_size / 2.0, line)
        } else {
            let hyphen = width_times_font_size * 2.0;
            (hyphen, hyphen * 2.0)
        };

        // `ComputeCandidates`：首尾哨兵之间是全部软断行机会。
        let measure = |end: usize| -> f32 {
            self.measure_line_inline_size(
                &items[s..end],
                vertical,
                ParagraphContext::around(items, s, end),
            ) as f32
        };
        let unbroken = self.unbroken_positions(&items[s..e], vertical);
        let candidate = |prev_offset: usize, offset: usize, hyphen: Option<NodeId>| -> Candidate {
            let pos_no_break = unbroken
                .as_ref()
                .map_or_else(|| measure(offset), |u| u.positions[offset - s]);
            let trimmed = trim_trailing_spaces(items, s, offset);
            let mut pos_if_break = if let Some(u) = unbroken.as_ref() {
                let safe_rel = u.previous_safe_to_break(trimmed - s, prev_offset - s);
                let safe = s + safe_rel;
                if safe == trimmed {
                    u.positions[trimmed - s]
                } else {
                    // 对齐 Blink `LineBreaker::AppendCandidates`：不安全断点回退到前一个
                    // 安全点，重整形末尾切片并叠加未取整的 `ShapeResult::Width()`（`f32`）。
                    let tail = ParagraphContext {
                        before: &items[..safe],
                        after: &[],
                        tab_origin: 0.0,
                    };
                    u.positions[safe_rel] + self.measure_unsnapped_text(&items[safe..trimmed], tail)
                }
            } else if trimmed == offset {
                pos_no_break
            } else {
                measure(trimmed)
            };
            let mut penalty = 0.0;
            if let Some(owner) = hyphen {
                pos_if_break += self.hyphen_advance(owner) as f32;
                penalty = hyphen_penalty;
            }
            Candidate {
                offset,
                pos_no_break,
                pos_if_break,
                penalty,
                hyphen,
            }
        };
        let mut candidates = vec![Candidate {
            offset: s,
            pos_no_break: 0.0,
            pos_if_break: 0.0,
            penalty: 0.0,
            hyphen: None,
        }];
        for (&offset, &hyphen) in probe.candidates.range(s + 1..e) {
            // Blink LineBreaker::AppendCandidates 在切换样式前把下一文本项开头的
            // 折叠空格并入前项。若该空格只占据行尾，则沿用该行已确定的断点。
            let prev = offset - 1;
            if prev > s
                && items[prev - 1].is_plain_text()
                && items[prev].is_space()
                && items[prev].paint_owner() != items[prev - 1].paint_owner()
                && matches!(
                    self.style(items[prev - 1].owner_elem).white_space,
                    WhiteSpace::Nowrap | WhiteSpace::Pre
                )
                && !window.iter().any(|line| line.range.end == offset)
            {
                continue;
            }
            let prev_offset = candidates.last().map_or(s, |c| c.offset);
            candidates.push(candidate(prev_offset, offset, hyphen));
        }
        let prev_offset = candidates.last().map_or(s, |c| c.offset);
        candidates.push(candidate(
            prev_offset,
            e,
            window[window.len() - 1].hyphen_owner,
        ));
        let min_candidates = if exact {
            MIN_CANDIDATES_EXACT
        } else {
            MIN_CANDIDATES
        };
        if candidates.len() < min_candidates + 2 {
            return None;
        }
        // 提高末个断点（及其前连续的断字点）的罚分，避免末行只剩一个词。
        let orphans_penalty = ORPHANS_PENALTY * zoom;
        let last = candidates.len() - 1;
        for c in candidates[..last].iter_mut().rev() {
            c.penalty += orphans_penalty;
            if c.hyphen.is_none() {
                break;
            }
        }

        // `ComputeLineWidths` / `AvailableWidthToFit`：只有首行扣缩进，另加 1 个 LayoutUnit。
        let first_line_indent = if window_start == 0 {
            lu(line_indent(style, width, true))
        } else {
            0
        };
        // LayoutUnit 原始值，比较时不经浮点。
        let available_to_fit = |line_index: usize| -> i64 {
            // 分数和贪心断行必须使用同一行的浮动排除区，pretty 的窗口可能从段中开始。
            let mut raw = lu(self.line_width_at(window_start + line_index, width));
            if line_index == 0 {
                raw -= first_line_indent;
            }
            raw.max(0) + 1
        };

        // `ComputeScores`。
        let n = candidates.len();
        let mut scores = vec![Score {
            score: 0.0,
            prev: 0,
            line_index: 0,
            consecutive_hyphens: 0,
            overfull: false,
        }];
        let mut active = 0;
        for end in 1..n {
            let end_candidate = &candidates[end];
            let is_end_last_candidate = end == n - 1;
            let mut best = SCORE_INFINITY;
            let mut best_prev_index = 0;
            let mut best_overfull = true;
            let mut last_line_index = scores[active].line_index;
            let mut available_width = available_to_fit(last_line_index);
            let mut start_edge = end_candidate.pos_if_break - lu_to_f32(available_width);
            let mut best_hope = 0.0_f32;
            // Blink 在循环内前移 `active`，只影响下一个 `end` 的起点；本轮仍遍历原区间。
            let mut next_active = active;
            for start in active..end {
                let line_index = scores[start].line_index;
                if line_index != last_line_index {
                    last_line_index = line_index;
                    let new_available_width = available_to_fit(line_index);
                    if new_available_width != available_width {
                        available_width = new_available_width;
                        start_edge = end_candidate.pos_if_break - lu_to_f32(available_width);
                        best_hope = 0.0;
                    }
                }
                let start_score_value = scores[start].score;
                if start_score_value + best_hope >= best {
                    continue;
                }
                let start_candidate = &candidates[start];
                let delta = if has_ruby && start > 0 {
                    let mut line_s = start_candidate.offset;
                    while line_s < end_candidate.offset && items[line_s].is_space() {
                        line_s += 1;
                    }
                    let line_e = trim_trailing_spaces(items, line_s, end_candidate.offset);
                    if line_s < line_e
                        && (matches!(items[line_s].payload, InlinePayload::RubyColumn { .. })
                            || matches!(
                                items[line_s.saturating_sub(1)].payload,
                                InlinePayload::RubyColumn { .. }
                            ))
                    {
                        let mut exact_w = self.measure_line_inline_size(
                            &items[line_s..line_e],
                            vertical,
                            ParagraphContext::around(items, line_s, line_e),
                        ) as f32;
                        if let Some(owner) = end_candidate.hyphen {
                            exact_w += self.hyphen_advance(owner) as f32;
                        }
                        lu_to_f32(available_width) - exact_w
                    } else {
                        start_candidate.pos_no_break - start_edge
                    }
                } else {
                    start_candidate.pos_no_break - start_edge
                };
                let mut width_score = 0.0_f32;
                let mut additional_penalty = 0.0_f32;
                if (is_end_last_candidate || !justified) && delta < 0.0 {
                    width_score = SCORE_OVERFULL;
                } else if is_end_last_candidate && !balanced {
                    // 末行的断字点加重罚分。
                    additional_penalty = LAST_LINE_PENALTY_MULTIPLIER * start_candidate.penalty;
                } else if delta < 0.0 {
                    width_score = SCORE_OVERFULL;
                } else {
                    width_score = delta * delta / zoom;
                }
                // CSS Text 4 §6.3 `hyphenate-limit-lines`：限制连续连字符断行梯级，
                // `Exact` 模式下无显式上限时也对连续断字施加递增软罚分。
                if let Some(owner) = end_candidate.hyphen {
                    let prev_hyphs = scores[start].consecutive_hyphens;
                    let limit_lines = style
                        .hyphenate
                        .limit_lines
                        .or(self.style(owner).hyphenate.limit_lines);
                    if let Some(limit) = limit_lines {
                        if limit == 0 || prev_hyphs.saturating_add(1) > limit {
                            additional_penalty += SCORE_OVERFULL * 0.5;
                        } else if exact && prev_hyphs >= 1 {
                            additional_penalty += hyphen_penalty * 4.0 * f32::from(prev_hyphs);
                        }
                    } else if exact && prev_hyphs >= 1 {
                        additional_penalty += hyphen_penalty * 4.0 * f32::from(prev_hyphs);
                    }
                }
                // CSS Text 4 §6.4 `hyphenate-limit-last`：禁止段落倒数第二行以连字符结尾。
                if is_end_last_candidate && start > 0 {
                    if let Some(prev_owner) = start_candidate.hyphen {
                        let limit_last = if style.hyphenate.limit_last != HyphenateLimitLast::None {
                            style.hyphenate.limit_last
                        } else {
                            self.style(prev_owner).hyphenate.limit_last
                        };
                        if limit_last != HyphenateLimitLast::None {
                            additional_penalty += SCORE_OVERFULL * 0.5;
                        }
                    }
                }
                if delta < 0.0 {
                    next_active = start + 1;
                } else {
                    best_hope = width_score;
                }
                let score = start_score_value + width_score + additional_penalty;
                if score <= best {
                    best = score;
                    best_prev_index = start;
                    best_overfull = scores[start].overfull || delta < 0.0;
                }
            }
            active = next_active;
            let line_index = scores[best_prev_index].line_index + 1;
            let consecutive_hyphens = if end_candidate.hyphen.is_some() {
                scores[best_prev_index]
                    .consecutive_hyphens
                    .saturating_add(1)
            } else {
                0
            };
            scores.push(Score {
                score: best + end_candidate.penalty + line_penalty,
                prev: best_prev_index,
                line_index,
                consecutive_hyphens,
                overfull: best_overfull,
            });
        }

        // `ComputeBreakPoints`：从末个哨兵回溯。
        let mut breaks = Vec::new();
        let mut i = n - 1;
        while i > 0 {
            breaks.push(i);
            i = scores[i].prev;
        }
        breaks.reverse();
        // 非 Exact 或 balance 保持与贪心相同的行数；Exact 下 pretty / 两端对齐允许在无溢出且
        // 不超过 `window.len() + 1` 行时采纳最优解。
        if breaks.len() != window.len() {
            let accept_changed = exact
                && !balanced
                && !breaks.is_empty()
                && breaks.len() <= window.len() + 1
                && !scores[n - 1].overfull
                && scores[n - 1].score < SCORE_OVERFULL;
            if !accept_changed {
                return None;
            }
        } else if exact && scores[n - 1].overfull && probe.overflow_starts.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(breaks.len());
        let mut start = s;
        for &b in &breaks {
            let c = &candidates[b];
            while start < c.offset && items[start].is_space() {
                start += 1;
            }
            if start >= c.offset {
                return None;
            }
            out.push(LineInfo {
                range: start..c.offset,
                trim_start: self.line_start_trim(items, start),
                hyphen_owner: c.hyphen,
            });
            start = c.offset;
        }
        Some(out)
    }

    /// Blink `ParagraphLineBreaker::AttemptParagraphBalancing`：二分求能保持贪心行数的最小
    /// 可用宽度。`original` 是未拆分 ruby 柱的行内项，`items` / `greedy` 是原宽度下的贪心结果。
    #[allow(clippy::too_many_arguments)]
    fn bisect_balanced_width(
        &self,
        container: NodeId,
        style: &ComputedStyle,
        original: &[InlineItem],
        items: &[InlineItem],
        greedy: &[LineInfo],
        text: &str,
        width: f64,
        vertical: bool,
        max_lines_for_balance: usize,
    ) -> Option<f64> {
        let available = lu(width);
        if available <= 0 {
            return None;
        }
        // `EstimateNumLines`：按主字体空格宽度估计行数，超过上限的两倍即放弃。
        let space_width = self.primary_space_width(style);
        if space_width > 0.0 {
            let num_line_chars = (lu_to_f32(available) / space_width) as u64;
            let chars = text_content_length(text, original) as u64;
            let estimated = match num_line_chars {
                0 => u64::MAX,
                n => chars.div_ceil(n),
            };
            if estimated > (max_lines_for_balance * 2) as u64 {
                return None;
            }
        }
        let num_lines = greedy.len();
        if num_lines <= 1 || num_lines > max_lines_for_balance {
            return None;
        }
        // 下界取平均行宽的 80%；二分精度 1 CSS px（`FromFloatCeil(zoom)`）。
        let sum: i64 = greedy
            .iter()
            .enumerate()
            .map(|(i, line)| self.line_used_width(style, items, line, i == 0, width, vertical))
            .sum();
        let avg = sum / num_lines as i64;
        let min = (lu_to_f32(avg) * 0.8_f32 * 64.0_f32).round() as i64;
        let epsilon = 64;
        let (mut lower, mut upper) = (min, available);
        while lower + epsilon < upper {
            let middle = (upper + lower) / 2;
            if self.balance_trial_fits(
                container,
                style,
                original,
                text,
                middle as f64 / 64.0,
                width,
                vertical,
                num_lines,
            ) {
                upper = middle;
            } else {
                lower = middle;
            }
        }
        Some(upper as f64 / 64.0)
    }

    /// Blink `LineBreakResults::BreakLines` 返回 `kFinished`：以 `trial_width` 断行（含 ruby 柱拆分）
    /// 不超过 `max_lines` 行，且没有溢出行。
    #[allow(clippy::too_many_arguments)]
    fn balance_trial_fits(
        &self,
        container: NodeId,
        style: &ComputedStyle,
        original: &[InlineItem],
        text: &str,
        trial_width: f64,
        indent_base: f64,
        vertical: bool,
        max_lines: usize,
    ) -> bool {
        let mut trial = original.to_vec();
        let lines = self.break_ruby_lines(
            container,
            &mut trial,
            text,
            trial_width,
            indent_base,
            vertical,
            &mut [],
        );
        if lines.len() > max_lines {
            return false;
        }
        let mut probe = BreakProbe::default();
        self.compute_line_breaks_ext(
            container,
            &trial,
            text,
            style,
            trial_width,
            indent_base,
            vertical,
            false,
            Some(&mut probe),
        );
        probe.overflow_starts.is_empty()
    }
}
