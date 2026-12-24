//! CSS Writing Modes 4 的书写模式细节：`text-orientation`、`writing-mode: sideways-*`、
//! 竖排行盒的主基线（central / alphabetic）以及 `direction` / `unicode-bidi` 的双向控制符注入。
//!
//! 全部对齐 Blink 的机制，而不是逐个用例打补丁：
//! - 字形朝向：`ComputedStyleBuilder::ComputeFontOrientation`——横排排版模式（`horizontal-tb`、
//!   `sideways-rl`、`sideways-lr`）下 `text-orientation` 无效，竖排时 `mixed` 按 UAX #50
//!   逐字判定、`upright` 全部直立、`sideways` 全部侧转；
//! - 主基线：`ComputedStyle::GetFontBaseline`——字体朝向为竖排混排或竖排直立时用 central，
//!   其余（横排、侧转）用 alphabetic；
//! - 双向：`InlineItemsBuilder::EnterBlock` / `EnterInline` 的控制符注入表（CSS Writing Modes 4
//!   §2.4.2 Table 2），`unicode-bidi: plaintext` 由 `LineBreaker::ComputeBaseDirection`
//!   按强制断行分段，取段内首个强字符（UAX #9 P2/P3，无强字符时取 LTR）。
//!
//! `sideways-rl` / `sideways-lr` 在样式里表示为块流方向（`WritingMode::VerticalRl` /
//! `VerticalLr`）加 `sideways` 标志：块级排版与 `vertical-*` 完全相同，差别只在排版模式
//! （字形全部侧转、alphabetic 基线、不做纵中横）和 `sideways-lr` 的行内方向自下而上。

use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};

use crate::dom::{DomTree, NodeId, NodeKind};
use crate::frame::Linear;
use crate::style::{ComputedStyle, Direction, WritingMode};
use crate::text::{is_vertical_upright, VisualBidiRun};

/// CSS `text-orientation` 计算值（`sideways-right` 是 `sideways` 的旧别名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOrientation {
    Mixed,
    Upright,
    Sideways,
}

/// 实际用于整形的字体朝向（Blink `FontOrientation`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontOrientation {
    /// 横排排版模式：`horizontal-tb` 与 `sideways-*`。
    Horizontal,
    /// 竖排 `text-orientation: mixed`：按 UAX #50 逐字决定直立或侧转。
    VerticalMixed,
    /// 竖排 `text-orientation: upright`：全部直立。
    VerticalUpright,
    /// 竖排 `text-orientation: sideways`：全部侧转。
    VerticalRotated,
}

/// 行盒的主基线（Blink `FontBaseline` 中与书写模式相关的两种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontBaseline {
    Alphabetic,
    Central,
}

/// CSS `unicode-bidi` 计算值（不继承）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnicodeBidi {
    Normal,
    Embed,
    Isolate,
    BidiOverride,
    IsolateOverride,
    Plaintext,
}

// UAX #9 显式格式化字符。
const LRE: char = '\u{202A}';
const RLE: char = '\u{202B}';
const PDF: char = '\u{202C}';
const LRO: char = '\u{202D}';
const RLO: char = '\u{202E}';
const LRI: char = '\u{2066}';
const RLI: char = '\u{2067}';
const FSI: char = '\u{2068}';
const PDI: char = '\u{2069}';

/// 解析 `writing-mode`，返回块流方向与是否为 `sideways-*`。
///
/// SVG 1.1 旧值按 CSS Writing Modes 3 §3.1.1 映射：`lr`、`lr-tb`、`rl`、`rl-tb` 为
/// `horizontal-tb`，`tb`、`tb-rl` 为 `vertical-rl`。
pub(crate) fn parse_writing_mode(val: &str) -> Option<(WritingMode, bool)> {
    Some(match val.trim().to_ascii_lowercase().as_str() {
        "horizontal-tb" | "lr" | "lr-tb" | "rl" | "rl-tb" => (WritingMode::HorizontalTb, false),
        "vertical-rl" | "tb" | "tb-rl" => (WritingMode::VerticalRl, false),
        "vertical-lr" => (WritingMode::VerticalLr, false),
        "sideways-rl" => (WritingMode::VerticalRl, true),
        "sideways-lr" => (WritingMode::VerticalLr, true),
        _ => return None,
    })
}

/// 解析 `text-orientation`（继承属性）。不认识的值返回 `None`，声明被忽略。
pub(crate) fn parse_text_orientation(
    name: &str,
    val: &str,
    parent: TextOrientation,
) -> Option<TextOrientation> {
    Some(match val.trim().to_ascii_lowercase().as_str() {
        // EPUB 3.3 附录 E.1.1 只为该前缀属性保留这三个旧值。
        "vertical-right" if name == "-epub-text-orientation" => TextOrientation::Mixed,
        "rotate-right" | "rotate-normal" if name == "-epub-text-orientation" => {
            TextOrientation::Sideways
        }
        "mixed" | "initial" => TextOrientation::Mixed,
        "upright" => TextOrientation::Upright,
        "sideways" | "sideways-right" => TextOrientation::Sideways,
        "inherit" | "unset" => parent,
        _ => return None,
    })
}

/// 解析 `unicode-bidi`（非继承属性）。
pub(crate) fn parse_unicode_bidi(val: &str, parent: UnicodeBidi) -> Option<UnicodeBidi> {
    Some(match val.trim().to_ascii_lowercase().as_str() {
        "normal" | "initial" | "unset" => UnicodeBidi::Normal,
        "embed" => UnicodeBidi::Embed,
        "isolate" | "-webkit-isolate" => UnicodeBidi::Isolate,
        "bidi-override" => UnicodeBidi::BidiOverride,
        "isolate-override" | "-webkit-isolate-override" => UnicodeBidi::IsolateOverride,
        "plaintext" | "-webkit-plaintext" => UnicodeBidi::Plaintext,
        "inherit" => parent,
        _ => return None,
    })
}

/// `@supports` 判定：引擎能处理的 `writing-mode` / `text-orientation` / `unicode-bidi` 取值。
pub(crate) fn supports(name: &str, value: &str) -> Option<bool> {
    Some(match name {
        "text-orientation" | "-epub-text-orientation" | "-webkit-text-orientation" => {
            parse_text_orientation(name, value, TextOrientation::Mixed).is_some()
                && !matches!(value, "inherit" | "initial" | "unset")
        }
        "unicode-bidi" => {
            parse_unicode_bidi(value, UnicodeBidi::Normal).is_some()
                && !matches!(value, "inherit" | "initial" | "unset")
        }
        _ => return None,
    })
}

/// HTML 呈现层的双向默认值（Chromium html.css 与 HTML §4.3「dir 属性」）：
/// - `[dir=ltr|rtl|auto]`、`<bdi>`、`<output>`：`unicode-bidi: isolate`；
/// - `<bdo>`：`unicode-bidi: isolate-override`；
/// - `textarea[dir=auto]`、`pre[dir=auto]`：`unicode-bidi: plaintext`；
/// - `dir=auto` 与不带有效 dir 的 `<bdi>`：方向取 [`auto_direction`]。
///
/// 块容器上的 isolate 与 normal 等价（Blink `EnterBlock`），因此这里不区分显示类型。
pub(crate) fn apply_html_bidi_defaults(dom: &DomTree, id: NodeId, style: &mut ComputedStyle) {
    let Some(tag) = dom.tag_name(id) else {
        return;
    };
    let dir = dom.attr(id, "dir").map(str::trim);
    let dir_is = |v: &str| dir.is_some_and(|d| d.eq_ignore_ascii_case(v));
    let has_valid_dir = dir_is("ltr") || dir_is("rtl") || dir_is("auto");
    if matches!(tag, "bdi" | "output") || has_valid_dir {
        style.unicode_bidi = UnicodeBidi::Isolate;
    }
    if tag == "bdo" {
        style.unicode_bidi = UnicodeBidi::IsolateOverride;
    }
    if dir_is("auto") && matches!(tag, "textarea" | "pre") {
        style.unicode_bidi = UnicodeBidi::Plaintext;
    }
    if dir_is("auto") || (tag == "bdi" && !has_valid_dir) {
        style.direction = auto_direction(dom, id);
    }
}

/// HTML「auto 方向性」：按树序找第一个强字符（L → ltr，R / AL → rtl），跳过 `<bdi>`、
/// `<script>`、`<style>`、`<textarea>` 以及带有效 `dir` 属性的后代子树；没有强字符时为 ltr。
pub(crate) fn auto_direction(dom: &DomTree, id: NodeId) -> Direction {
    fn walk(dom: &DomTree, id: NodeId) -> Option<Direction> {
        for &child in &dom.node(id).children {
            match &dom.node(child).kind {
                NodeKind::Text(text) => {
                    if let Some(dir) = first_strong_direction(text, false) {
                        return Some(dir);
                    }
                }
                NodeKind::Element { tag, .. } => {
                    let skip = matches!(tag.as_str(), "bdi" | "script" | "style" | "textarea")
                        || dom.attr(child, "dir").is_some_and(|d| {
                            let d = d.trim();
                            d.eq_ignore_ascii_case("ltr")
                                || d.eq_ignore_ascii_case("rtl")
                                || d.eq_ignore_ascii_case("auto")
                        });
                    if !skip {
                        if let Some(dir) = walk(dom, child) {
                            return Some(dir);
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
    walk(dom, id).unwrap_or(Direction::Ltr)
}

/// 是否处于横排排版模式（Blink `IsHorizontalTypographicMode`）：`horizontal-tb` 或 `sideways-*`。
pub(crate) fn is_horizontal_typographic(style: &ComputedStyle) -> bool {
    style.writing_mode == WritingMode::HorizontalTb || style.sideways
}

/// Blink `ComputeFontOrientation`：横排排版模式下 `text-orientation` 不起作用。
pub(crate) fn font_orientation(style: &ComputedStyle) -> FontOrientation {
    if is_horizontal_typographic(style) {
        return FontOrientation::Horizontal;
    }
    match style.text_orientation {
        TextOrientation::Mixed => FontOrientation::VerticalMixed,
        TextOrientation::Upright => FontOrientation::VerticalUpright,
        TextOrientation::Sideways => FontOrientation::VerticalRotated,
    }
}

/// 竖排行中该字符是否直立排列（否则侧转 90°）。
///
/// `mixed` 对齐 Blink `OrientationIterator`：UAX #50 `Vertical_Orientation` 不是 `R` 即直立；
/// `upright` 一律直立（Blink `kRotateCanvasUpright`）；`sideways` 与横排排版模式一律侧转。
pub(crate) fn is_upright_in_vertical(style: &ComputedStyle, ch: char) -> bool {
    match font_orientation(style) {
        FontOrientation::VerticalMixed => is_vertical_upright(ch),
        FontOrientation::VerticalUpright => true,
        FontOrientation::VerticalRotated | FontOrientation::Horizontal => false,
    }
}

/// Blink `GetFontBaseline`（非 SVG 元素的 `dominant-baseline` 恒为 auto）：
/// 字体朝向为竖排混排或竖排直立时用 central 基线，其余用 alphabetic 基线。
pub(crate) fn font_baseline(style: &ComputedStyle) -> FontBaseline {
    match font_orientation(style) {
        FontOrientation::VerticalMixed | FontOrientation::VerticalUpright => FontBaseline::Central,
        FontOrientation::VerticalRotated | FontOrientation::Horizontal => FontBaseline::Alphabetic,
    }
}

/// 行内方向是否自下而上（`sideways-lr`）。此时行内起点（ltr）在底边。
pub(crate) fn is_inline_reversed(style: &ComputedStyle) -> bool {
    style.sideways && style.writing_mode == WritingMode::VerticalLr
}

/// 把 `direction` 换算成「物理行内轴从上到下 / 从左到右」意义下的方向，供逻辑边映射使用：
/// `sideways-lr` 的行内轴自下而上，ltr 的起点在底边，等价于自上而下轴上的 rtl。
pub(crate) fn inline_axis_direction(style: &ComputedStyle) -> Direction {
    match (is_inline_reversed(style), style.direction) {
        (false, dir) => dir,
        (true, Direction::Ltr) => Direction::Rtl,
        (true, Direction::Rtl) => Direction::Ltr,
    }
}

/// 侧转字形的线性变换（排版阶段）。
///
/// 顺时针 90°（`[0, 1, -1, 0]`，字形上方朝 +x）用于 `vertical-*` 与 `sideways-rl`；
/// `sideways-lr` 的字形逆时针 90°，上方朝 −x。它的行内轴在整列排完后才沿 y 镜像
/// （见 [`mirror_inline_axis`]），镜像会把 `b`、`d` 取反，所以排版阶段先写 `[0, 1, 1, 0]`，
/// 镜像后恰为逆时针旋转 `[0, -1, 1, 0]`。
pub(crate) fn sideways_linear(style: &ComputedStyle) -> Linear {
    if is_inline_reversed(style) {
        [0., 1., 1., 0.]
    } else {
        crate::frame::SIDEWAYS
    }
}

/// 侧转字形「上方」（over）是否朝物理右侧。逆时针旋转（`sideways-lr`）时朝左。
pub(crate) fn sideways_over_is_right(style: &ComputedStyle) -> bool {
    !is_inline_reversed(style)
}

/// 竖排单列中 alphabetic 主基线的物理 x 坐标（Blink `InlineBoxState::ComputeTextMetrics`）。
///
/// 行距按 `CalculateLeadingSpace` 分配：over 侧取 `floor(L / 2)`，余量给 under 侧；
/// 侧转字形的上方（over）朝 `sideways_over_is_right` 指示的一侧。`col_left` 是行高盒左边，
/// `ascent` / `descent` 为根行内盒（strut）主字体的度量。
pub(crate) fn alphabetic_baseline_x(
    col_left: f64,
    line_height: f64,
    ascent: f64,
    descent: f64,
    over_is_right: bool,
) -> f64 {
    let leading = line_height - (ascent + descent);
    let over_leading = libm::floor(leading / 2.0);
    if over_is_right {
        col_left + line_height - over_leading - ascent
    } else {
        col_left + over_leading + ascent
    }
}

/// 一层双向上下文：`key` 标识产生它的元素（同一元素的上下文在相邻项间共享），
/// `enter` / `exit` 是注入的控制符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BidiContext {
    pub key: NodeId,
    pub enter: char,
    pub exit: char,
}

/// 块容器自身的 `unicode-bidi` 在 Blink `EnterBlock` 中注入的控制符：
/// `bidi-override` / `isolate-override` 用 LRO/RLO 包住整段；其余取值由段落基础方向处理。
pub(crate) fn block_contexts(key: NodeId, style: &ComputedStyle) -> Vec<BidiContext> {
    match style.unicode_bidi {
        UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride => vec![BidiContext {
            key,
            enter: if style.direction == Direction::Ltr {
                LRO
            } else {
                RLO
            },
            exit: PDF,
        }],
        _ => Vec::new(),
    }
}

/// 行内元素在 Blink `EnterInline` 中注入的控制符（CSS Writing Modes 4 §2.4.2 Table 2）。
pub(crate) fn inline_contexts(key: NodeId, style: &ComputedStyle, out: &mut Vec<BidiContext>) {
    let ltr = style.direction == Direction::Ltr;
    let pick = |l: char, r: char| if ltr { l } else { r };
    match style.unicode_bidi {
        UnicodeBidi::Normal => {}
        UnicodeBidi::Embed => out.push(BidiContext {
            key,
            enter: pick(LRE, RLE),
            exit: PDF,
        }),
        UnicodeBidi::BidiOverride => out.push(BidiContext {
            key,
            enter: pick(LRO, RLO),
            exit: PDF,
        }),
        UnicodeBidi::Isolate => out.push(BidiContext {
            key,
            enter: pick(LRI, RLI),
            exit: PDI,
        }),
        UnicodeBidi::Plaintext => out.push(BidiContext {
            key,
            enter: FSI,
            exit: PDI,
        }),
        UnicodeBidi::IsolateOverride => {
            out.push(BidiContext {
                key,
                enter: FSI,
                exit: PDI,
            });
            out.push(BidiContext {
                key,
                enter: pick(LRO, RLO),
                exit: PDF,
            });
        }
    }
}

/// 在逻辑行文本中按每个片段的双向上下文注入控制符，运行 UAX #9，再把视觉段映射回
/// 原始（未注入）字节偏移。`pieces` 按逻辑顺序给出 `(原始字节起止, 自外向内的上下文链)`，
/// 起止必须单调且覆盖 `text`。只含控制符的空段被丢弃。
pub(crate) fn bidi_runs_with_contexts(
    text: &str,
    pieces: &[((usize, usize), &[BidiContext])],
    base: Direction,
) -> Vec<VisualBidiRun> {
    if text.is_empty() {
        return Vec::new();
    }
    // 注入后的字符串，以及 (注入串起点, 原始起点, 长度) 的映射段。
    let mut aug = String::with_capacity(text.len() + 8);
    let mut segments: Vec<(usize, usize, usize)> = Vec::with_capacity(pieces.len());
    let mut open: Vec<BidiContext> = Vec::new();
    let mut cursor = 0usize;
    for &((start, end), chain) in pieces {
        // 片段之间（或之前）未被任何片段覆盖的原始文本按当前上下文原样保留。
        if start > cursor {
            segments.push((aug.len(), cursor, start - cursor));
            aug.push_str(&text[cursor..start]);
        }
        let common = open
            .iter()
            .zip(chain.iter())
            .take_while(|(a, b)| a == b)
            .count();
        while open.len() > common {
            if let Some(ctx) = open.pop() {
                aug.push(ctx.exit);
            }
        }
        for ctx in &chain[common..] {
            aug.push(ctx.enter);
            open.push(*ctx);
        }
        let (s, e) = (start.max(cursor), end.max(start.max(cursor)));
        if e > s {
            segments.push((aug.len(), s, e - s));
            aug.push_str(&text[s..e]);
        }
        cursor = cursor.max(end);
    }
    if cursor < text.len() {
        segments.push((aug.len(), cursor, text.len() - cursor));
        aug.push_str(&text[cursor..]);
    }
    while let Some(ctx) = open.pop() {
        aug.push(ctx.exit);
    }

    // 注入串偏移 → 原始偏移：落在映射段内按段平移，落在控制符上取下一个映射段的起点。
    let to_orig = |a: usize| -> usize {
        for &(aug_start, orig_start, len) in &segments {
            if a < aug_start {
                return orig_start;
            }
            if a <= aug_start + len {
                return orig_start + (a - aug_start);
            }
        }
        text.len()
    };

    let base_level = match base {
        Direction::Ltr => Level::ltr(),
        Direction::Rtl => Level::rtl(),
    };
    let bidi = BidiInfo::new(&aug, Some(base_level));
    let Some(para) = bidi.paragraphs.first() else {
        return vec![VisualBidiRun {
            byte_start: 0,
            byte_end: text.len(),
            rtl: base == Direction::Rtl,
        }];
    };
    let (levels, runs) = bidi.visual_runs(para, 0..aug.len());
    let mut out: Vec<VisualBidiRun> = Vec::with_capacity(runs.len());
    for range in runs {
        let (s, e) = (to_orig(range.start), to_orig(range.end));
        if e <= s {
            continue;
        }
        // 段的方向取段内第一个非控制符的级别（控制符被 X9 移除，级别无意义）。
        let rtl = aug[range.clone()]
            .char_indices()
            .find(|&(_, c)| !is_bidi_control(c))
            .and_then(|(i, _)| levels.get(range.start + i))
            .map_or(base == Direction::Rtl, |l| l.is_rtl());
        out.push(VisualBidiRun {
            byte_start: s,
            byte_end: e,
            rtl,
        });
    }
    if out.is_empty() {
        out.push(VisualBidiRun {
            byte_start: 0,
            byte_end: text.len(),
            rtl: base == Direction::Rtl,
        });
    }
    out
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, LRE | RLE | PDF | LRO | RLO | LRI | RLI | FSI | PDI)
}

/// UAX #9 P2/P3：段落首个强字符决定基础方向，`skip_isolates` 时跳过隔离符与其配对 PDI
/// 之间的字符；没有强字符时返回 `None`（调用方按 Blink 取 LTR）。`text` 须已按段落切好。
pub(crate) fn first_strong_direction(text: &str, skip_isolates: bool) -> Option<Direction> {
    let mut isolate_depth = 0usize;
    for c in text.chars() {
        match bidi_class(c) {
            BidiClass::LRI | BidiClass::RLI | BidiClass::FSI if skip_isolates => {
                isolate_depth += 1;
            }
            BidiClass::PDI if skip_isolates => {
                isolate_depth = isolate_depth.saturating_sub(1);
            }
            BidiClass::L if isolate_depth == 0 => return Some(Direction::Ltr),
            BidiClass::R | BidiClass::AL if isolate_depth == 0 => return Some(Direction::Rtl),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(key: NodeId, enter: char, exit: char) -> BidiContext {
        BidiContext { key, enter, exit }
    }

    #[test]
    fn writing_mode_keywords_map_to_block_flow_and_sideways_flag() {
        assert_eq!(
            parse_writing_mode("sideways-rl"),
            Some((WritingMode::VerticalRl, true))
        );
        assert_eq!(
            parse_writing_mode("SIDEWAYS-LR"),
            Some((WritingMode::VerticalLr, true))
        );
        assert_eq!(
            parse_writing_mode("tb-rl"),
            Some((WritingMode::VerticalRl, false))
        );
        assert_eq!(
            parse_writing_mode("lr-tb"),
            Some((WritingMode::HorizontalTb, false))
        );
        assert_eq!(parse_writing_mode("diagonal"), None);
    }

    #[test]
    fn text_orientation_accepts_legacy_alias() {
        assert_eq!(
            parse_text_orientation("text-orientation", "sideways-right", TextOrientation::Mixed),
            Some(TextOrientation::Sideways)
        );
        assert_eq!(
            parse_text_orientation("text-orientation", "inherit", TextOrientation::Upright),
            Some(TextOrientation::Upright)
        );
        assert_eq!(
            parse_text_orientation("text-orientation", "auto", TextOrientation::Mixed),
            None
        );
    }

    #[test]
    fn alphabetic_baseline_gives_floor_half_leading_to_the_over_side() {
        // 行高 30、升部 14、降部 4：行距 12，over 侧 6。
        assert_eq!(alphabetic_baseline_x(100., 30., 14., 4., true), 110.);
        assert_eq!(alphabetic_baseline_x(100., 30., 14., 4., false), 120.);
        // 奇数行距：over 侧向下取整。
        assert_eq!(
            alphabetic_baseline_x(0., 31., 14., 4., true),
            31. - 6. - 14.
        );
    }

    #[test]
    fn first_strong_skips_isolates_only_when_asked() {
        let text = "123 \u{2067}\u{05D0}\u{2069} abc";
        assert_eq!(first_strong_direction(text, true), Some(Direction::Ltr));
        assert_eq!(first_strong_direction(text, false), Some(Direction::Rtl));
        assert_eq!(first_strong_direction("123 !?", true), None);
    }

    #[test]
    fn override_reverses_latin_inside_ltr_paragraph() {
        // 「ab」+ <bdo dir=rtl>「cd」</bdo> + 「ef」：中间片段被 RLO 强制为 RTL。
        let text = "abcdef";
        let rlo = [ctx(7, RLO, PDF)];
        let none: &[BidiContext] = &[];
        let pieces = [((0, 2), none), ((2, 4), &rlo[..]), ((4, 6), none)];
        let runs = bidi_runs_with_contexts(text, &pieces, Direction::Ltr);
        let shape: Vec<(usize, usize, bool)> = runs
            .iter()
            .map(|r| (r.byte_start, r.byte_end, r.rtl))
            .collect();
        assert_eq!(shape, vec![(0, 2, false), (2, 4, true), (4, 6, false)]);
    }

    #[test]
    fn isolate_keeps_neighbouring_numbers_out_of_rtl_run() {
        // RTL 段落里隔离的 LTR 片段不与后面的数字合并成一段。
        let text = "\u{05D0} ab 12";
        let lri = [ctx(3, LRI, PDI)];
        let a_len = '\u{05D0}'.len_utf8();
        let none: &[BidiContext] = &[];
        let pieces = [
            ((0, a_len + 1), none),
            ((a_len + 1, a_len + 3), &lri[..]),
            ((a_len + 3, text.len()), none),
        ];
        let runs = bidi_runs_with_contexts(text, &pieces, Direction::Rtl);
        assert!(runs
            .iter()
            .any(|r| r.byte_start == a_len + 1 && r.byte_end == a_len + 3 && !r.rtl));
        // 映射回原始偏移后各段首尾相接覆盖全文。
        let mut covered: Vec<(usize, usize)> =
            runs.iter().map(|r| (r.byte_start, r.byte_end)).collect();
        covered.sort_unstable();
        assert_eq!(covered.first().map(|r| r.0), Some(0));
        assert_eq!(covered.last().map(|r| r.1), Some(text.len()));
        assert!(covered.windows(2).all(|w| w[0].1 == w[1].0));
    }
}
