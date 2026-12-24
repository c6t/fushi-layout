//! CSS Ruby（`<ruby>` / `<rt>` / `<rp>`）均分与探出（overhang）算法，以及竖排纵中横（`text-combine-upright: all`）整形辅助。
//!
//! 对齐 Blink `ruby_utils.cc` / `JustificationUtils` 与 CSS Ruby / Writing Modes 规范：
//! - `ruby-align: space-around`：在 CJK 扩展机会之间均分间距，并在首尾各留半个间距（拉丁整词无内部机会时首尾各半居中）；
//! - `ruby-overhang: auto`：当 `<rt>` 宽于基文时，首尾可探出相邻普通文本（`start` 对齐只探末端），上限见 [`compute_ruby_overhang`]；
//! - 纵中横：保留能放下的自然字宽，否则按顺序尝试窄字形，最后才等比压缩原始字形的横向尺寸。

use rustybuzz::ttf_parser::Tag;
use rustybuzz::Feature;

use crate::font_features::css::EmojiPreference;
use crate::fonts::{FontMetrics, LoadedFont};
use crate::style::RubyAlign;
use crate::text::{is_cjk_expansion_char, ShapeOptions, ShapedGlyph, ShapedRun};

/// 词间空格之后或中日韩文字的两侧可以分配额外间距。
pub(crate) fn ruby_expansion_gap(left: &str, right: &str) -> bool {
    left.chars()
        .next_back()
        .is_some_and(|ch| ch == ' ' || is_cjk_expansion_char(ch))
        || right.chars().next().is_some_and(is_cjk_expansion_char)
}

/// 对一条 Ruby 基文或注音的字素簇前进宽度按 `ruby-align: space-around` 展开到 `target_size`。
///
/// 返回 `(每个字素簇调整后的占位宽度, 首字符前的左/上内缩 inset)`。
pub fn distribute_ruby_space_around(
    cluster_texts: &[&str],
    natural_advances: &[f64],
    target_size: f64,
) -> (Vec<f64>, f64) {
    let n = natural_advances.len();
    if n == 0 {
        return (Vec::new(), 0.0);
    }
    let nat_total: f64 = natural_advances.iter().sum();
    let extra = (target_size - nat_total).max(0.0);
    if extra <= 1e-6 {
        return (natural_advances.to_vec(), 0.0);
    }

    // 统计相邻字素簇之间的内部扩展机会（任意一侧为 CJK 字符，或位于词间空格之后）。
    let mut gap_after = vec![false; n];
    let mut num_gaps: usize = 0;
    for i in 0..n.saturating_sub(1) {
        if ruby_expansion_gap(cluster_texts[i], cluster_texts[i + 1]) {
            gap_after[i] = true;
            num_gaps += 1;
        }
    }

    // 首尾各 0.5 份 + 每个内部间隔 1.0 份 = num_gaps + 1 份。
    // 对齐 Blink `LayoutUnit` 整除：首尾内缩向零截断到 1/64 px 网格。
    let total_units = (num_gaps as f64) + 1.0;
    let gap = extra / total_units;
    let inset = ((gap * 0.5) * 64.0).trunc() / 64.0;

    let mut out = natural_advances.to_vec();
    out[0] += inset;
    for i in 0..n.saturating_sub(1) {
        if gap_after[i] {
            out[i] += gap;
        }
    }
    out[n - 1] += inset;
    (out, inset)
}

/// 计算 Ruby 首尾可能探出（overhang）的上限（`ruby-overhang: auto`，参照 JLREQ §3.3.7 与 CSS Ruby 1）：
/// - `space-between` 不探出；
/// - `start` 只在末端探出 `min(space, half)`，`space` 为柱宽减基文宽；
/// - 其余对齐首尾各探出 `min(基文内缩, half)`。
///
/// `half` 取注音精确计算字号的一半（`rt_font_size * 0.5`），不再模仿 Blink 先四舍五入到整像素再整除 2。
/// 相邻文本是否允许探出（如 JLREQ 禁止探入相邻汉字）由调用方判定。
pub fn compute_ruby_overhang(
    align: RubyAlign,
    space: f64,
    base_inset: f64,
    rt_font_size: f64,
) -> (f64, f64) {
    let half_width = rt_font_size.max(0.0) * 0.5;
    let layout_unit = |v: f64| (v.max(0.0) * 64.0).trunc() / 64.0;
    match align {
        RubyAlign::SpaceBetween => (0.0, 0.0),
        RubyAlign::Start => (0.0, layout_unit(space.min(half_width))),
        RubyAlign::Center | RubyAlign::SpaceAround => {
            let limit = layout_unit(base_inset.min(half_width));
            (limit, limit)
        }
    }
}

/// 计算水平排版下 `<rt>` 盒子的顶部 `y` 坐标与高度（空 `<rt>` 返回基线 `y` 与高度 `0`）。
pub fn horizontal_rt_vertical_span(
    base_text_top_y: f64,
    base_metrics: FontMetrics,
    rt_metrics: FontMetrics,
    rt_is_empty: bool,
    under: bool,
) -> (f64, f64) {
    if under {
        // 末像素下标加一得到字面边界。两者之间的距离由 typo 度量确定，
        // 不把 rt 字体自带的额外行距计入基线距离。
        let base_em_bottom = base_text_top_y
            + base_metrics.ascent
            + (base_metrics.typo_descent + 1.0).min(base_metrics.descent)
            + (rt_metrics.typo_ascent + 1.0).min(rt_metrics.ascent)
            - rt_metrics.ascent;
        if rt_is_empty {
            (base_em_bottom + rt_metrics.ascent, 0.0)
        } else {
            (base_em_bottom, rt_metrics.line_height_normal)
        }
    } else {
        let base_em_top = base_text_top_y + base_metrics.ascent
            - (base_metrics.typo_ascent + 1.0).min(base_metrics.ascent);
        let rt_top = base_em_top
            - (rt_metrics.typo_descent + 1.0).min(rt_metrics.descent)
            - rt_metrics.ascent;
        if rt_is_empty {
            (rt_top + rt_metrics.ascent, 0.0)
        } else {
            (rt_top, rt_metrics.line_height_normal)
        }
    }
}

/// 计算 `vertical-rl` 排版下 `<rt>` 盒子的左边缘 `x` 坐标与宽度（over 位于右侧，under 位于左侧）。
pub fn vertical_rl_rt_horizontal_span(
    base_col_x: f64,
    base_font_box_width: f64,
    base_font_size: f64,
    rt_font_size: f64,
    rt_metrics: FontMetrics,
    rt_is_empty: bool,
    under: bool,
) -> (f64, f64) {
    // Blink `kCentralBaseline` 下 em-box 上下半高均按 `(font_size / 2).ceil()` 对称取整，
    // 再扣去 `<rt>` 行框外侧半行距 `rt_width / 2 - rt_em_half`，使 over/under 两侧关于中央基线完全对称。
    let central_x = base_col_x + base_font_box_width / 2.0;
    let rt_width = rt_metrics.line_height_normal;
    let base_em_half = (base_font_size / 2.0).ceil();
    let rt_em_half = (rt_font_size / 2.0).ceil();
    let rt_leading = rt_width / 2.0 - rt_em_half;
    let rt_x = if under {
        central_x - base_em_half + rt_leading - rt_width
    } else {
        central_x + base_em_half - rt_leading
    };
    if rt_is_empty {
        // 空注音没有字形盒，起点取整数中央基线。保留列本身的亚像素位置，
        // 只对字体盒的半宽向下取整，奇数宽度时与几何中心相差半像素。
        (rt_x + (rt_width / 2.0).floor(), 0.0)
    } else {
        (rt_x, rt_width)
    }
}

/// 台湾直排注音符号右侧声调副列（阳平/上声/去声）相对注音主列宽度的附加比例（CLREQ §3.4.2）。
/// 存在右侧声调副列时，注音总横向厚度为 `main_width * (1.0 + 0.45) = main_width * 1.45`。
pub const BOPOMOFO_SIDE_TONE_WIDTH_RATIO: f64 = 0.45;

/// 轻声点 `˙`（`U+02D9`）在首字母正上方占用的纵向槽高与注音字母字号之比（CLREQ §3.4.2 图 58）。
pub const BOPOMOFO_NEUTRAL_SLOT_RATIO: f64 = 0.5;

/// 字符是否为国语注音符号主体字母（基本区 `U+3105..=U+312F` 或扩展区 `U+31A0..=U+31BF`）。
pub fn is_bopomofo_letter(ch: char) -> bool {
    matches!(ch, '\u{3105}'..='\u{312F}' | '\u{31A0}'..='\u{31BF}')
}

/// 国语注音符号声调类别（CLREQ §3.4；阴平无标号以 `None` 表示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BopomofoTone {
    /// 阳平 `ˊ`（`U+02CA`），置于注音主列右侧声调副列。
    Second,
    /// 上声 `ˇ`（`U+02C7`），置于注音主列右侧声调副列。
    Third,
    /// 去声 `ˋ`（`U+02CB`），置于注音主列右侧声调副列。
    Fourth,
    /// 轻声 `˙`（`U+02D9`），置于首个注音字母正上方居中。
    Neutral,
}

impl BopomofoTone {
    /// 由单个 Unicode 标量值识别注音声调符号。
    pub fn from_char(ch: char) -> Option<Self> {
        match ch {
            '\u{02CA}' => Some(Self::Second),
            '\u{02C7}' => Some(Self::Third),
            '\u{02CB}' => Some(Self::Fourth),
            '\u{02D9}' => Some(Self::Neutral),
            _ => None,
        }
    }

    /// 是否放置于注音主列右侧的声调副列（阳平、上声、去声）。
    pub fn is_side_column(self) -> bool {
        matches!(self, Self::Second | Self::Third | Self::Fourth)
    }
}

/// 单个国语注音音节的解析结果：1～3 个注音主体字母及可选声调。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BopomofoSyllable {
    /// 注音主体字母（按拼读顺序，长度 1～3）。
    pub letters: Vec<char>,
    /// 可选声调（阴平无标号时为 `None`）。
    pub tone: Option<BopomofoTone>,
    /// 声调原字符（若存在）。
    pub tone_char: Option<char>,
    /// 各注音主体字母在输入字素簇切片中的下标。
    pub letter_indices: Vec<usize>,
    /// 声调在输入字素簇切片中的下标（若存在）。
    pub tone_index: Option<usize>,
}

/// 从按字素簇切分好的切片解析单个国语注音音节（CLREQ §3.4）。
///
/// 合法格式：1～3 个注音字母（`U+3105..=U+312F` 或 `U+31A0..=U+31BF`）加至多 1 个声调：
/// - 阳平 `ˊ`、上声 `ˇ`、去声 `ˋ` 仅允许位于音节末尾；
/// - 轻声 `˙` 允许位于音节开头（`˙ㄉㄜ`）或音节末尾（`ㄉㄜ˙`）。
pub fn parse_bopomofo_clusters(clusters: &[&str]) -> Option<BopomofoSyllable> {
    if clusters.is_empty() || clusters.len() > 4 {
        return None;
    }
    let mut letters = Vec::with_capacity(3);
    let mut letter_indices = Vec::with_capacity(3);
    let mut tone = None;
    let mut tone_char = None;
    let mut tone_index = None;
    let last_idx = clusters.len() - 1;

    for (idx, cluster) in clusters.iter().enumerate() {
        let mut chars = cluster.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        if is_bopomofo_letter(ch) {
            // 音节末尾出现声调后不允许再接注音字母；仅开头轻声允许后接字母。
            if tone_index.is_some_and(|ti| ti > 0) || letters.len() >= 3 {
                return None;
            }
            letters.push(ch);
            letter_indices.push(idx);
        } else {
            let t = BopomofoTone::from_char(ch)?;
            if tone.is_some() {
                return None;
            }
            let valid_pos = match t {
                BopomofoTone::Neutral => idx == 0 || idx == last_idx,
                BopomofoTone::Second | BopomofoTone::Third | BopomofoTone::Fourth => {
                    idx == last_idx && !letters.is_empty()
                }
            };
            if !valid_pos {
                return None;
            }
            tone = Some(t);
            tone_char = Some(ch);
            tone_index = Some(idx);
        }
    }

    if letters.is_empty() {
        return None;
    }

    Some(BopomofoSyllable {
        letters,
        tone,
        tone_char,
        letter_indices,
        tone_index,
    })
}

/// 从纯字符串解析单个国语注音音节（自动忽略首尾空白）。
pub fn parse_bopomofo_syllable(text: &str) -> Option<BopomofoSyllable> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let slices: Vec<&str> = trimmed
        .char_indices()
        .map(|(i, c)| &trimmed[i..i + c.len_utf8()])
        .collect();
    parse_bopomofo_clusters(&slices)
}

/// 竖排台湾注音符号单音节几何定位结果（CLREQ §3.4.2）。
#[derive(Debug, Clone, PartialEq)]
pub struct BopomofoVerticalLayout {
    /// 注音主体字母实际字号（多字母或含轻声时自动按基文高度紧凑缩放，绝不撑开 1em 基文）。
    pub phonetic_font_size: f64,
    /// 声调符号实际字号。
    pub tone_font_size: f64,
    /// 各注音主体字母相对列顶的 `(y_offset, slot_height)`，与 `syllable.letters` 一一对应。
    pub letter_slots: Vec<(f64, f64)>,
    /// 轻声 `˙` 相对列顶的 `(y_offset, slot_height)`，位于首个注音字母正上方居中。
    pub neutral_tone_slot: Option<(f64, f64)>,
    /// 阳平/上声/去声在注音主列右侧声调副列的 `(x_offset_from_main, width, y_offset, slot_height)`。
    pub side_tone_slot: Option<(f64, f64, f64, f64)>,
    /// 注音主列占用的纵向总高度（严格不超过 `base_height`）。
    pub total_height: f64,
    /// 注音主列加可选右侧声调副列的总横向厚度（无副列为 `main_width`，有副列为 `main_width * 1.45`）。
    pub total_width: f64,
}

/// 按 CLREQ §3.4.2 计算竖排单汉字注音符号（Bopomofo）的主列与声调副列几何。
///
/// - 1～3 个注音字母垂直居中直立排布在 `base_height`（单字 1em）内，绝不撑开基文汉字字距；
/// - 阳平 `ˊ`、上声 `ˇ`、去声 `ˋ` 不占主列纵向高度，排在主列右侧副列、对齐末个注音字母旁；
/// - 轻声 `˙` 排在首个注音字母正上方居中。
pub fn layout_bopomofo_vertical(
    syllable: &BopomofoSyllable,
    base_height: f64,
    rt_font_size: f64,
    main_width: f64,
) -> BopomofoVerticalLayout {
    let n = syllable.letters.len();
    let has_neutral = syllable.tone == Some(BopomofoTone::Neutral);
    let has_side = syllable.tone.is_some_and(BopomofoTone::is_side_column);
    let neutral_units = if has_neutral {
        BOPOMOFO_NEUTRAL_SLOT_RATIO
    } else {
        0.0
    };
    let total_units = (n as f64) + neutral_units;

    let safe_base = base_height.max(0.0);
    let safe_rt = rt_font_size.max(0.0);
    let safe_main_w = main_width.max(0.0);

    let phonetic_font_size = if total_units > 0.0 && safe_base > 0.0 {
        safe_rt.min(safe_base / total_units)
    } else {
        safe_rt
    };
    let letter_h = phonetic_font_size;
    let neutral_h = if has_neutral {
        phonetic_font_size * BOPOMOFO_NEUTRAL_SLOT_RATIO
    } else {
        0.0
    };
    let total_height = (n as f64) * letter_h + neutral_h;
    let top_y = ((safe_base - total_height) * 0.5).max(0.0);

    let neutral_tone_slot = has_neutral.then_some((top_y, neutral_h));
    let letters_start_y = top_y + neutral_h;
    let mut letter_slots = Vec::with_capacity(n);
    for i in 0..n {
        letter_slots.push((letters_start_y + (i as f64) * letter_h, letter_h));
    }

    let tone_font_size = phonetic_font_size;
    let side_tone_slot = if has_side {
        let tone_w = safe_main_w * BOPOMOFO_SIDE_TONE_WIDTH_RATIO;
        let (anchor_y, anchor_h) = letter_slots.last().copied().unwrap_or((top_y, letter_h));
        Some((safe_main_w, tone_w, anchor_y, anchor_h))
    } else {
        None
    };

    let total_width = if has_side {
        safe_main_w * (1.0 + BOPOMOFO_SIDE_TONE_WIDTH_RATIO)
    } else {
        safe_main_w
    };

    BopomofoVerticalLayout {
        phonetic_font_size,
        tone_font_size,
        letter_slots,
        neutral_tone_slot,
        side_tone_slot,
        total_height,
        total_width,
    }
}

/// 竖排纵中横（`text-combine-upright: all`）水平整形结果。
pub struct CombinedRun {
    pub total_width: f64,
    pub cluster_widths: Vec<f64>,
    pub glyphs: Vec<ShapedGlyph>,
}

/// 对没有装饰线的 `text-combine-upright: all` 片段执行水平整形；横向两端可各探出 0.05em（CSS Writing Modes §10.1.1）。
pub fn shape_text_combine(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
) -> CombinedRun {
    shape_combined_glyphs(
        text,
        cluster_ranges,
        font,
        CombinedStyle {
            font_size,
            font_weight,
            lang,
            limit: font_size * 1.1,
            emoji: EmojiPreference::Normal,
        },
    )
    .0
}

/// 纵中横各次宽度试排与最终绘制共用的参数。
#[derive(Clone, Copy)]
pub(crate) struct CombinedStyle<'a> {
    pub font_size: f64,
    pub font_weight: u16,
    pub lang: Option<&'a str>,
    pub limit: f64,
    pub emoji: EmojiPreference,
}

/// 同 [`fit_text_combine`]，但字形坐标、前进量与簇宽已按横向缩放率压缩；同时返回该比例，
/// 栅格化时仍需按它缩放轮廓。`limit` 是组合盒可用宽度（有上、下划线时 Blink 只给 1em）。
pub(crate) fn shape_combined_glyphs(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    style: CombinedStyle<'_>,
) -> (CombinedRun, f64) {
    let limit = style.limit;
    let (mut run, scale) = fit_text_combine(text, cluster_ranges, font, style);
    if scale < 1.0 {
        // 压缩后总宽恰为上限，避免乘法舍入误差影响居中。
        run.total_width = limit;
    }
    for w in &mut run.cluster_widths {
        *w *= scale;
    }
    for glyph in &mut run.glyphs {
        glyph.x_advance *= scale;
        glyph.x_offset *= scale;
    }
    (run, scale)
}

/// 返回局部坐标中的整形结果和横向缩放率。布局端须先求每个簇的局部矩形，再变换到行内。
fn fit_text_combine(
    text: &str,
    cluster_ranges: &[(usize, usize)],
    font: &LoadedFont,
    CombinedStyle {
        font_size,
        font_weight,
        lang,
        limit,
        emoji,
    }: CombinedStyle<'_>,
) -> (CombinedRun, f64) {
    let shape = |features: &[Feature]| {
        emoji.shape(
            text,
            font,
            ShapeOptions {
                font_size,
                font_weight,
                rtl: false,
                vertical: false,
                lang,
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: features,
                // 这里没有元素样式；text-combine-upright 的宽度变体由调用方的特性列表给出。
                font: crate::font_features::FontContext::normal(),
            },
        )
    };

    let (shaped, scale) = select_combine_width(shape, limit);
    let mut cluster_widths = vec![0.0_f64; cluster_ranges.len()];
    for g in &shaped.glyphs {
        if let Some(pos) = cluster_ranges
            .iter()
            .position(|&(s, e)| s < e && g.cluster_byte >= s && g.cluster_byte < e)
        {
            cluster_widths[pos] += g.x_advance;
        }
    }

    (
        CombinedRun {
            total_width: shaped.total_advance,
            cluster_widths,
            glyphs: shaped.glyphs,
        },
        scale,
    )
}

fn select_combine_width(
    mut shape: impl FnMut(&[Feature]) -> ShapedRun,
    limit: f64,
) -> (ShapedRun, f64) {
    let natural = shape(&[]);
    if limit <= 0.0 || natural.total_advance <= limit {
        return (natural, 1.0);
    }
    // Blink 按整段实测宽度选择首个能放下的变体。全部超宽时保留自然字宽之间的比例。
    for tag in [b"hwid", b"twid", b"qwid"] {
        let candidate = shape(&[Feature::new(Tag::from_bytes(tag), 1, ..)]);
        if candidate.total_advance <= limit {
            return (candidate, 1.0);
        }
    }
    let scale = limit / natural.total_advance;
    (natural, scale)
}

/// 多字体纵中横输入段：绑定字体、分段文本与各簇 `(子项下标, 起始字节, 结束字节)`。
pub(crate) struct CombinedFontInput<'a> {
    pub emoji: EmojiPreference,
    pub font: &'a LoadedFont,
    pub text: &'a str,
    pub ranges: &'a [(usize, usize, usize)],
}

/// 多字体纵中横段（如 `"12月"` 分别命中拉丁字体与中文字体）。
pub(crate) struct CombinedFontSegment {
    pub font_family: String,
    pub glyphs: Vec<ShapedGlyph>,
}

/// 跨多字体整形纵中横内容：以所有分段合并后的总宽统一判定 `hwid`/`twid`/`qwid` 或横向缩放，
/// 避免单字体查找把混排字符渲染为缺字框。
pub(crate) fn shape_combined_multi_font(
    segments: &[CombinedFontInput<'_>],
    total_clusters: usize,
    font_size: f64,
    font_weight: u16,
    lang: Option<&str>,
    limit: f64,
) -> (Vec<CombinedFontSegment>, Vec<f64>, f64, f64) {
    let shape_all = |features: &[Feature]| -> (Vec<ShapedRun>, f64) {
        let mut runs = Vec::with_capacity(segments.len());
        let mut total = 0.0;
        for seg in segments {
            let run = seg.emoji.shape(
                seg.text,
                seg.font,
                ShapeOptions {
                    font_size,
                    font_weight,
                    rtl: false,
                    vertical: false,
                    lang,
                    letter_spacing: 0.0,
                    word_spacing: 0.0,
                    han_kerning: false,
                    prev_char: None,
                    next_char: None,
                    extra_features: features,
                    font: crate::font_features::FontContext::normal(),
                },
            );
            total += run.total_advance;
            runs.push(run);
        }
        (runs, total)
    };

    let (natural_runs, natural_total) = shape_all(&[]);
    let (mut chosen_runs, chosen_total, scale) = if limit <= 0.0 || natural_total <= limit {
        (natural_runs, natural_total, 1.0)
    } else {
        let mut picked = None;
        for tag in [b"hwid", b"twid", b"qwid"] {
            let (cand_runs, cand_total) = shape_all(&[Feature::new(Tag::from_bytes(tag), 1, ..)]);
            if cand_total <= limit {
                picked = Some((cand_runs, cand_total, 1.0));
                break;
            }
        }
        picked.unwrap_or((natural_runs, natural_total, limit / natural_total))
    };

    let total_width = if scale < 1.0 { limit } else { chosen_total };
    let mut cluster_widths = vec![0.0_f64; total_clusters];
    let mut out_segments = Vec::with_capacity(chosen_runs.len());
    for (run, seg) in chosen_runs.iter_mut().zip(segments.iter()) {
        for g in &mut run.glyphs {
            if let Some(&(child_idx, _, _)) = seg
                .ranges
                .iter()
                .find(|&&(_, s, e)| s < e && g.cluster_byte >= s && g.cluster_byte < e)
            {
                cluster_widths[child_idx] += g.x_advance * scale;
            }
            g.x_advance *= scale;
            g.x_offset *= scale;
        }
        out_segments.push(CombinedFontSegment {
            font_family: seg.font.family.clone(),
            glyphs: std::mem::take(&mut run.glyphs),
        });
    }
    (out_segments, cluster_widths, total_width, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_chooses_the_widest_fitting_variant_before_scaling() {
        let select = |widths: &[f64], limit: f64| {
            let mut attempts = 0;
            let (run, scale) = select_combine_width(
                |features| {
                    let expected = [None, Some(b"hwid"), Some(b"twid"), Some(b"qwid")];
                    assert_eq!(
                        features.first().map(|f| f.tag),
                        expected[attempts].map(Tag::from_bytes)
                    );
                    let total_advance = widths[attempts];
                    attempts += 1;
                    ShapedRun {
                        font_family: String::new(),
                        total_advance,
                        glyphs: vec![],
                    }
                },
                limit,
            );
            (run.total_advance, scale)
        };
        assert_eq!(select(&[0.0], 0.0), (0.0, 1.0));
        assert_eq!(select(&[11.0], 11.0), (11.0, 1.0));
        assert_eq!(select(&[14.0, 10.0], 11.0), (10.0, 1.0));
        assert_eq!(select(&[22.0, 16.0, 9.0], 11.0), (9.0, 1.0));
        assert_eq!(select(&[22.0, 18.0, 16.0, 14.0], 11.0), (22.0, 0.5));
    }

    #[test]
    fn space_around_truncates_inset_and_overhang_to_layout_unit() {
        // 奇数 1/64 px 余量（35/64 px）：对称首尾 inset 各向零截断为 17/64 px，
        // 单字符基文总宽为 16 + 34/64 = 16.53125（对齐 Blink LayoutUnit 整数除以 2）。
        let col_size = 16.0 + 35.0 / 64.0;
        let (advs, inset) = distribute_ruby_space_around(&["典"], &[16.0], col_size);
        assert_eq!(inset, 17.0 / 64.0);
        assert_eq!(advs, vec![16.0 + 34.0 / 64.0]);

        // 偶数 1/64 px 余量（412/64 px）：对称 inset 各为 206/64 px，单字符总宽精确等于列宽。
        let even_col = 16.0 + 412.0 / 64.0;
        let (even_advs, even_inset) = distribute_ruby_space_around(&["声"], &[16.0], even_col);
        assert_eq!(even_inset, 206.0 / 64.0);
        assert_eq!(even_advs, vec![even_col]);

        // 探出量上限按精确注音半字宽计算，再向零截断至 1/64 px 网格：
        // 7px → 3.5，8.75px → 4.375，9.5px → 4.75。
        let around = RubyAlign::SpaceAround;
        let tiny = 17.0 / 64.0;
        assert_eq!(compute_ruby_overhang(around, 1.0, tiny, 8.0), (tiny, tiny));
        assert_eq!(compute_ruby_overhang(around, 10.0, 5.0, 7.0), (3.5, 3.5));
        let center = RubyAlign::Center;
        assert_eq!(
            compute_ruby_overhang(center, 20.0, 8.75, 8.75),
            (4.375, 4.375)
        );
        assert_eq!(compute_ruby_overhang(around, 20.0, 8.75, 9.5), (4.75, 4.75));
        // start 对齐不看基文内缩，只在末端探出 min(space, half)；space-between 不探出。
        let start = RubyAlign::Start;
        assert_eq!(compute_ruby_overhang(start, 48.0, 0.0, 16.0), (0.0, 8.0));
        assert_eq!(compute_ruby_overhang(start, 3.5, 0.0, 16.0), (0.0, 3.5));
        let between = RubyAlign::SpaceBetween;
        assert_eq!(compute_ruby_overhang(between, 48.0, 0.0, 16.0), (0.0, 0.0));
    }

    #[test]
    fn space_around_expands_once_after_word_space() {
        // "m4 goi1" 只有空格之后一处扩展机会：'4' 保持自然宽，' ' 得到完整间距，首尾各得半份。
        let texts = ["m", "4", " ", "g", "o", "i", "1"];
        let nat = [6.5, 4.0, 1.5, 4.0, 4.0, 2.0, 4.0];
        let (advs, inset) = distribute_ruby_space_around(&texts, &nat, 28.0);
        assert_eq!(inset, 0.5);
        assert_eq!(advs, vec![7.0, 4.0, 2.5, 4.0, 4.0, 2.0, 4.5]);
    }

    fn stub_metrics(line_height_normal: f64) -> FontMetrics {
        FontMetrics {
            ascent: line_height_normal * 0.8,
            descent: line_height_normal * 0.2,
            line_height_normal,
            typo_ascent: line_height_normal * 0.8,
            typo_descent: line_height_normal * 0.2,
            line_gap: 0.0,
        }
    }

    #[test]
    fn vertical_rl_rt_span_is_symmetric_for_odd_and_fractional_font_sizes() {
        // 对应 Chromium 实测：(base_fs, base_w, rt_fs, rt_w, expected_gap_from_central)
        let cases = [
            (12.0, 17.0, 6.0, 9.0, 4.5),
            (13.0, 19.0, 6.5, 10.0, 6.0),
            (14.0, 20.0, 7.0, 10.0, 6.0),
            (14.0, 20.0, 6.2, 9.0, 6.5),
            (15.0, 21.0, 7.5, 11.0, 6.5),
            (16.0, 24.0, 8.0, 11.0, 6.5),
            (17.0, 25.0, 8.5, 12.0, 8.0),
            (18.0, 26.0, 9.0, 13.0, 7.5),
            (19.0, 27.0, 9.5, 14.0, 8.0),
            (20.0, 29.0, 10.0, 15.0, 7.5),
        ];
        for (base_fs, base_w, rt_fs, rt_w, expected_gap) in cases {
            let base_x = 1800.0;
            let central = base_x + base_w / 2.0;
            let m = stub_metrics(rt_w);
            let (over_x, over_w) =
                vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, false, false);
            let (under_x, under_w) =
                vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, false, true);
            for (under, origin) in [(false, over_x), (true, under_x)] {
                let empty =
                    vertical_rl_rt_horizontal_span(base_x, base_w, base_fs, rt_fs, m, true, under);
                assert_eq!(empty, (origin + (rt_w / 2.0).floor(), 0.0));
            }
            assert_eq!(over_w, rt_w);
            assert_eq!(under_w, rt_w);
            assert_eq!(over_x - central, expected_gap, "over base_fs={base_fs}");
            assert_eq!(
                central - (under_x + under_w),
                expected_gap,
                "under base_fs={base_fs}"
            );
        }
    }

    #[test]
    fn bopomofo_parser_recognizes_valid_syllables_and_rejects_invalid_sequences() {
        // 阴平（无调号）：1～3 个注音字母。
        let first = parse_bopomofo_syllable("ㄧ").expect("单字母阴平");
        assert_eq!(first.letters, vec!['ㄧ']);
        assert_eq!(first.tone, None);
        assert_eq!(first.letter_indices, vec![0]);
        assert_eq!(first.tone_index, None);

        // 阳平、上声、去声与扩展注音（U+31A0..=U+31BF）。
        let second = parse_bopomofo_syllable("ㄧㄢˊ").expect("阳平");
        assert_eq!(second.letters, vec!['ㄧ', 'ㄢ']);
        assert_eq!(second.tone, Some(BopomofoTone::Second));
        assert_eq!(second.tone_char, Some('ˊ'));
        assert_eq!(second.tone_index, Some(2));

        let third = parse_bopomofo_syllable("ㄓㄨㄤˇ").expect("三拼上声");
        assert_eq!(third.letters, vec!['ㄓ', 'ㄨ', 'ㄤ']);
        assert_eq!(third.tone, Some(BopomofoTone::Third));
        assert_eq!(third.letter_indices, vec![0, 1, 2]);
        assert_eq!(third.tone_index, Some(3));

        let fourth = parse_bopomofo_syllable("ㆠㄚˋ").expect("扩展注音去声");
        assert_eq!(fourth.letters, vec!['ㆠ', 'ㄚ']);
        assert_eq!(fourth.tone, Some(BopomofoTone::Fourth));

        // 轻声允许位于音节开头或音节末尾，解析后主体字母顺序一致。
        let neutral_head = parse_bopomofo_syllable("˙ㄉㄜ").expect("前置轻声");
        assert_eq!(neutral_head.letters, vec!['ㄉ', 'ㄜ']);
        assert_eq!(neutral_head.tone, Some(BopomofoTone::Neutral));
        assert_eq!(neutral_head.letter_indices, vec![1, 2]);
        assert_eq!(neutral_head.tone_index, Some(0));

        let neutral_tail = parse_bopomofo_syllable("ㄉㄜ˙").expect("后置轻声");
        assert_eq!(neutral_tail.letters, vec!['ㄉ', 'ㄜ']);
        assert_eq!(neutral_tail.tone, Some(BopomofoTone::Neutral));
        assert_eq!(neutral_tail.letter_indices, vec![0, 1]);
        assert_eq!(neutral_tail.tone_index, Some(2));

        // 非法序列：空串、纯声调、超过 3 个注音字母、前置二/三/四声、中置声调、双声调、多音节、非注音。
        for invalid in [
            "",
            "   ",
            "˙",
            "ˊ",
            "ㄅㄆㄇㄈ",
            "ˊㄅ",
            "ˇㄅㄚ",
            "ˋㄅㄚ",
            "ㄅ˙ㄚ",
            "ㄅˊㄚ",
            "˙ㄅˋ",
            "˙ㄉㄜ˙",
            "ㄓㄨㄥ ㄨㄣˊ",
            "かん",
            "han",
            "漢字",
        ] {
            assert!(
                parse_bopomofo_syllable(invalid).is_none(),
                "应拒绝非法注音序列: {invalid:?}"
            );
        }
    }

    #[test]
    fn bopomofo_vertical_layout_fits_within_base_em_and_places_tones_per_clreq() {
        // 三拼去声 `ㄓㄨㄤˋ` 配 20px 基文、10px 默认注音字号：自动缩放使总高恰好落入 20px，绝不撑开基文；
        // 去声 `ˋ` 落在主列右侧声调副列（总宽 1.45 倍），对齐第 3 个字母旁。
        let zhuang = parse_bopomofo_syllable("ㄓㄨㄤˋ").unwrap();
        let layout = layout_bopomofo_vertical(&zhuang, 20.0, 10.0, 10.0);
        assert!((layout.phonetic_font_size - 20.0 / 3.0).abs() < 1e-9);
        assert!(layout.total_height <= 20.0 + 1e-9);
        assert_eq!(layout.letter_slots.len(), 3);
        assert!(layout.neutral_tone_slot.is_none());
        let (tx, tw, ty, th) = layout.side_tone_slot.expect("去声应落在右侧声调副列");
        assert!((tx - 10.0).abs() < 1e-9);
        assert!((tw - 4.5).abs() < 1e-9);
        assert!((ty - layout.letter_slots[2].0).abs() < 1e-9);
        assert!((th - layout.letter_slots[2].1).abs() < 1e-9);
        assert!((layout.total_width - 14.5).abs() < 1e-9);

        // 轻声（不论前置 `˙ㄉㄜ` 或后置 `ㄉㄜ˙`）：置于首个注音字母正上方居中，无右侧声调副列。
        let head =
            layout_bopomofo_vertical(&parse_bopomofo_syllable("˙ㄉㄜ").unwrap(), 20.0, 10.0, 10.0);
        let tail =
            layout_bopomofo_vertical(&parse_bopomofo_syllable("ㄉㄜ˙").unwrap(), 20.0, 10.0, 10.0);
        assert_eq!(head, tail);
        assert!(head.side_tone_slot.is_none());
        assert!((head.total_width - 10.0).abs() < 1e-9);
        assert!(head.total_height <= 20.0 + 1e-9);
        let (ny, nh) = head.neutral_tone_slot.expect("轻声应位于主列顶部");
        assert!((ny + nh - head.letter_slots[0].0).abs() < 1e-9);

        // 单字母阴平 `ㄧ`：在 20px 基文中垂直居中，字号保持 10px，总宽不变。
        let yi =
            layout_bopomofo_vertical(&parse_bopomofo_syllable("ㄧ").unwrap(), 20.0, 10.0, 10.0);
        assert!((yi.phonetic_font_size - 10.0).abs() < 1e-9);
        assert!((yi.letter_slots[0].0 - 5.0).abs() < 1e-9);
        assert!((yi.total_width - 10.0).abs() < 1e-9);
    }
}
