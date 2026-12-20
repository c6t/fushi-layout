//! 装饰线几何，逐项对齐 Chromium 158（Blink 分支 8127）的
//! `TextDecorationInfo`、`TextDecorationOffset`、`DecorationGeometry::Make`、
//! `DecorationLinePainter::Bounds` 与 `StyledStrokeData` 的虚线参数。
//!
//! 所有偏移都在「行相对」坐标中给出：原点为文本片段（或装饰盒）的 line-over 边，
//! 正方向朝 line-under。横排即物理 y 向下；竖排（顺时针旋转）对应物理 x 向左。
//! 取整全部在这里完成，绘制端只负责把结果映射到设备像素。
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/paint/text_decoration_info.cc
use crate::fonts::{FontMetrics, LoadedFont};
use crate::style::decoration::{Decoration, Pattern, Position, Side};
use crate::text::snap_layout_unit;
use rustybuzz::ttf_parser;

/// Blink `ResolvedUnderlinePosition`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnderlinePlacement {
    /// 字母基线附近，`auto`。
    NearAuto,
    /// 字母基线附近，取字体 post 表位置。
    NearFromFont,
    /// 字面（em 框）下缘之下。
    Under,
    /// 竖排中位于 line-over 侧；此时下划线与上划线互换（`flip_underline_and_overline`）。
    Over,
}

/// 三种装饰线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineKind {
    Underline,
    Overline,
    LineThrough,
}

/// 装饰盒主字体在使用字号下的度量（Blink `UsedFont` / `SimpleFontData`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FontFrame {
    /// 使用字号（px）。
    pub size: f64,
    /// 取整后的升部。Windows / Linux 的 Skia 不使用小数升降部，`FloatAscent` 与 `Ascent` 相同。
    pub ascent: f64,
    pub descent: f64,
    /// OS/2 typo 度量归一化到 1em 后的 em 框升部 / 降部（LayoutUnit）。
    pub em_ascent: f64,
    pub em_descent: f64,
    /// post 表下划线位置（基线以下为正，px）与粗细（px）。
    pub underline_position: Option<f64>,
    pub underline_thickness: Option<f64>,
}

impl FontFrame {
    /// 由主字体读取。`metrics` 为同一字体同一字号的布局度量（升降部已取整）。
    pub(crate) fn new(
        font: Option<&LoadedFont>,
        size: f64,
        weight: u16,
        metrics: FontMetrics,
    ) -> Self {
        let mut frame = Self {
            size,
            ascent: metrics.ascent,
            descent: metrics.descent,
            em_ascent: snap_layout_unit(size * 0.8),
            em_descent: snap_layout_unit(size) - snap_layout_unit(size * 0.8),
            underline_position: None,
            underline_thickness: None,
        };
        let Some(font) = font else {
            return frame;
        };
        if let Ok(face) = ttf_parser::Face::parse(&font.data, font.face_index) {
            // 与 `LoadedFont::metrics` 相同的归一化：typo 升降部按比例缩放到 1em，
            // 先取 em 总高与升部的 LayoutUnit，降部为两者之差。
            let (raw_asc, raw_desc) = match face.tables().os2 {
                Some(os2) if os2.use_typographic_metrics() => (
                    f64::from(os2.typographic_ascender()),
                    -f64::from(os2.typographic_descender()),
                ),
                _ => (f64::from(face.ascender()), -f64::from(face.descender())),
            };
            let (a, d) = face
                .tables()
                .os2
                .map(|os2| {
                    (
                        f64::from(os2.typographic_ascender()),
                        -f64::from(os2.typographic_descender()),
                    )
                })
                .filter(|&(a, d)| a > 0. && d >= 0.)
                .unwrap_or((raw_asc, raw_desc));
            let truncated = if crate::glyph_metrics::backend()
                == crate::glyph_metrics::GlyphMetricsBackend::Exact
            {
                size
            } else {
                f64::from((size as f32 * 100.).floor()) / 100.
            };
            let em = snap_layout_unit(truncated);
            if a + d > 0. {
                frame.em_ascent = snap_layout_unit(a * truncated / (a + d));
                frame.em_descent = em - frame.em_ascent;
            }
        }
        if let Some(face) = font.rustybuzz_face(weight) {
            if let Some(u) = face.underline_metrics() {
                let scale = size / f64::from(face.units_per_em());
                frame.underline_position = Some(-f64::from(u.position) * scale);
                frame.underline_thickness = Some(f64::from(u.thickness) * scale);
            }
        }
        frame
    }

    /// `FloatAscent(baseline)`：字母基线为升部，中央基线为字体总高的一半。
    fn float_ascent(&self, central: bool) -> f64 {
        if central {
            (self.ascent + self.descent) / 2.
        } else {
            self.ascent
        }
    }

    /// `Ascent(baseline)` 的整数值（`lroundf`，半数远离零）。
    fn int_ascent(&self, central: bool) -> f64 {
        self.float_ascent(central).round()
    }

    fn em_height_ascent(&self, central: bool) -> f64 {
        if central {
            snap_layout_unit((self.em_ascent + self.em_descent) / 2.)
        } else {
            self.em_ascent
        }
    }

    fn em_height_descent(&self, central: bool) -> f64 {
        if central {
            (self.em_ascent + self.em_descent) - self.em_height_ascent(true)
        } else {
            self.em_descent
        }
    }
}

/// Blink `FontVerticalPositionType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerticalPosition {
    TextTop,
    TopOfEmHeight,
    BottomOfEmHeight,
}

impl VerticalPosition {
    fn is_line_over_side(self) -> bool {
        matches!(self, Self::TextTop | Self::TopOfEmHeight)
    }
}

/// 中日韩的默认下划线：日文假名与韩文在竖排中把下划线放在 line-over 侧。
/// 只看语言标签的主语言（Blink 取字体描述的脚本，来自 `lang`）。
pub(crate) fn lang_prefers_over(lang: Option<&str>) -> bool {
    let Some(lang) = lang else {
        return false;
    };
    let primary = lang
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(primary.as_str(), "ja" | "ko")
}

/// Blink `ResolveUnderlinePosition`。`vertical` 指字体基线为中央基线（竖排书写模式），
/// 此时不存在近基线的两种位置，只在 over / under 之间选择。
pub(crate) fn resolve_placement(
    decorating: Decoration,
    vertical: bool,
    prefers_over: bool,
) -> UnderlinePlacement {
    if !vertical {
        return match decorating.position() {
            Position::Under => UnderlinePlacement::Under,
            Position::FromFont => UnderlinePlacement::NearFromFont,
            Position::Auto => UnderlinePlacement::NearAuto,
        };
    }
    if prefers_over {
        if decorating.side() == Side::Left {
            return UnderlinePlacement::Under;
        }
        return UnderlinePlacement::Over;
    }
    if decorating.side() == Side::Right {
        return UnderlinePlacement::Over;
    }
    UnderlinePlacement::Under
}

/// Blink `TextDecorationOffset::ComputeUnderlineOffsetForUnder`。返回相对 line-over 的整数偏移。
fn offset_for_under(
    font: &FontFrame,
    style_offset: f64,
    thickness: f64,
    position: VerticalPosition,
    central: bool,
) -> f64 {
    let mut offset_px = snap_layout_unit(style_offset);
    if position.is_line_over_side() {
        offset_px = -offset_px;
    }
    let vertical_position = match position {
        VerticalPosition::TextTop => font.int_ascent(central),
        VerticalPosition::TopOfEmHeight => font.em_height_ascent(central),
        VerticalPosition::BottomOfEmHeight => -font.em_height_descent(central),
    };
    let offset = snap_layout_unit(font.float_ascent(central) - vertical_position) + offset_px;
    // 只取本片段内的最远位置（Blink 同样未考虑整个装饰盒内的最远处）。
    let offset_int = offset.floor();
    match position {
        // 文字顶边本身含内部行距，不另留间隙；上划线向上长，扣掉粗细。
        VerticalPosition::TextTop => offset_int - thickness.floor(),
        VerticalPosition::BottomOfEmHeight => offset_int + 1.,
        VerticalPosition::TopOfEmHeight => offset_int - 1. - thickness.floor(),
    }
}

/// Blink `TextDecorationOffset::ComputeUnderlineOffset`。
/// `style_offset` 为 `text-underline-offset` 的 px 值，`is_auto` 表示其为 auto。
fn underline_offset(
    placement: UnderlinePlacement,
    font: &FontFrame,
    style_offset: f64,
    is_auto: bool,
    thickness: f64,
    central: bool,
) -> f64 {
    let auto = || {
        // 偏移为定长时不留间隙；auto 至少留 1px，粗线留半个粗细。
        let gap = if is_auto {
            (thickness / 2.).ceil().max(1.)
        } else {
            0.
        };
        (font.ascent + gap + style_offset.round()).trunc()
    };
    match placement {
        UnderlinePlacement::NearFromFont => font
            .underline_position
            .map(|position| (font.ascent + position + style_offset).round())
            .unwrap_or_else(auto),
        UnderlinePlacement::NearAuto => auto(),
        UnderlinePlacement::Under | UnderlinePlacement::Over => offset_for_under(
            font,
            style_offset,
            thickness,
            VerticalPosition::BottomOfEmHeight,
            central,
        ),
    }
}

/// 一条已解析的装饰线（Blink `DecorationGeometry`），坐标为行相对。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineGeometry {
    pub pattern: Pattern,
    /// 线框上沿相对 line-over 的偏移（未吸附）。
    pub offset: f64,
    /// 使用粗细（未取整，至少 1px）。
    pub thickness: f64,
    /// 双线第二条相对第一条的偏移。
    pub double_offset: f64,
    /// 波浪线中线相对线框上沿的偏移。
    pub wavy_offset: f64,
    /// 下划线与上划线互换后画出的线仍记为原来的种类，用于选择墨迹避让。
    pub kind: LineKind,
}

/// 计算一条装饰线所需的输入。
pub(crate) struct LineInput<'a> {
    /// 发起装饰的盒的装饰样式（线型、颜色、粗细、偏移取自它）。
    pub decoration: Decoration,
    /// 决定下划线位置的样式：横排为装饰盒，竖排为目标文字。
    pub placement_style: Decoration,
    /// 装饰盒主字体（横排）或目标文字主字体（竖排）。
    pub font: &'a FontFrame,
    /// 是否为竖排中央基线。
    pub vertical: bool,
    /// 竖排时语言是否把下划线放在 over 侧。
    pub prefers_over: bool,
    /// 装饰盒 line-over 相对目标文字 line-over 的偏移（只作用于下划线；竖排为 0）。
    pub underline_shift: f64,
}

/// 按 Blink `TextDecorationInfo::Compute{Underline,Overline,LineThrough}LineData`
/// 求出发起盒的全部线。CSS 的下划线 / 上划线在竖排 over 位置时互换。
pub(crate) fn compute_lines(
    input: &LineInput<'_>,
    underline: bool,
    overline: bool,
    line_through: bool,
) -> Vec<LineGeometry> {
    let font = input.font;
    let deco = input.decoration;
    let thickness = deco.thickness(font.size, font.underline_thickness);
    let placement = resolve_placement(input.placement_style, input.vertical, input.prefers_over);
    let flipped = placement == UnderlinePlacement::Over;
    let (has_under, has_over) = if flipped {
        (overline, underline)
    } else {
        (underline, overline)
    };
    let (style_offset, is_auto) = deco.underline_offset(font.size);
    let mut out = Vec::new();
    if has_under {
        // 互换后的「下划线」实为 CSS 上划线，不应用 text-underline-offset。
        let (offset, auto) = if flipped {
            (0., true)
        } else {
            (style_offset, is_auto)
        };
        let resolved = if flipped {
            UnderlinePlacement::Under
        } else {
            placement
        };
        let y = underline_offset(resolved, font, offset, auto, thickness, input.vertical)
            + if flipped { 0. } else { input.underline_shift };
        out.push(line_data(deco.pattern, LineKind::Underline, y, thickness));
    }
    if has_over {
        let (offset, position) = if flipped {
            (style_offset, VerticalPosition::TopOfEmHeight)
        } else {
            (0., VerticalPosition::TextTop)
        };
        let y = offset_for_under(font, offset, thickness, position, input.vertical);
        out.push(line_data(deco.pattern, LineKind::Overline, y, thickness));
    }
    if line_through {
        // 粗线从同一中心向两侧扩展。
        let y = 2. * font.ascent / 3. - thickness / 2.;
        out.push(line_data(deco.pattern, LineKind::LineThrough, y, thickness));
    }
    out
}

/// Blink `TextDecorationInfo::ComputeLineData` 与 `DecorationGeometry::Make`。
fn line_data(pattern: Pattern, kind: LineKind, offset: f64, thickness: f64) -> LineGeometry {
    let from_thickness = thickness + 1.;
    let (double_offset, wavy_offset) = match kind {
        LineKind::Underline => (from_thickness, from_thickness),
        LineKind::Overline => (-from_thickness, -from_thickness),
        // 双线删除线的间隙先向下取整，避免随位置舍入出现大小不同的缝。
        LineKind::LineThrough => (from_thickness.floor(), 0.),
    };
    LineGeometry {
        pattern,
        offset,
        thickness,
        double_offset,
        wavy_offset,
        kind,
    }
}

/// Blink `RoundDownThickness`。
pub(crate) fn round_down_thickness(thickness: f64) -> f64 {
    thickness.floor().max(1.)
}

/// Blink `SnapYAxis`：实线框上沿四舍五入到整数 CSS 像素。
pub(crate) fn snap_line_top(y: f64) -> f64 {
    (y + 0.5).floor()
}

/// Blink `MakeWave`：返回 `(波长, 控制点距离)`。粗细先夹到至少 1px。
pub(crate) fn wave(thickness: f64) -> (f64, f64) {
    let t = thickness.max(1.);
    let wavelength = 1. + 2. * (2. * t + 0.5).round();
    let control = 0.5 + (3. * t + 0.5).round();
    (wavelength, control)
}

/// 波浪线路径的段数上限（防止异常长度展开过多段）。
const WAVE_MAX_SEGMENTS: usize = 1 << 16;

/// 波浪线中线上各三次曲线段的 `(中点, 终点)`：从 `from` 起每段一个周期，直到起点不小于
/// `until`。三处绘制（横排、竖排、Windows 瓦片）共用这一条曲线（Blink `MakeWave`）。
pub(crate) fn wave_segments(
    from: f64,
    until: f64,
    period: f64,
) -> impl Iterator<Item = (f64, f64)> {
    let mut x = from;
    std::iter::from_fn(move || {
        // 起点不小于终点（或任一为 NaN）时结束。
        if x.partial_cmp(&until) != Some(std::cmp::Ordering::Less) {
            return None;
        }
        let mid = x + period / 2.;
        x += period;
        Some((mid, x))
    })
    .take(WAVE_MAX_SEGMENTS)
}

/// 把波浪线写成 SVG 路径：中线在横坐标（竖排为纵坐标）`center`，首个控制点偏离中线
/// `control`（第二个控制点反向），行内方向从 `from` 到 `until`。`vertical` 时行内方向为 y。
pub(crate) fn write_wave_path(
    d: &mut String,
    from: f64,
    until: f64,
    period: f64,
    center: f64,
    control: f64,
    vertical: bool,
) {
    use std::fmt::Write;
    let (c1, c2) = (center + control, center - control);
    if vertical {
        let _ = write!(d, "M{center} {from}");
        for (mid, end) in wave_segments(from, until, period) {
            let _ = write!(d, "C{c1} {mid} {c2} {mid} {center} {end}");
        }
    } else {
        let _ = write!(d, "M{from} {center}");
        for (mid, end) in wave_segments(from, until, period) {
            let _ = write!(d, "C{mid} {c1} {mid} {c2} {end} {center}");
        }
    }
}

/// 兼容显示列表用法向笔宽切片近似波浪线时的切片长度（`length` 为要覆盖的行内长度）。
pub(crate) fn wave_slice_step(period: f64, length: f64) -> f64 {
    (period / 24.).clamp(0.25, 0.5).max(length / 8192.)
}

/// 行内位置 `at` 起、长 `step` 的切片：相对中线的偏移（朝首个控制点一侧为正）与沿法向
/// 换算的笔宽。相位以 `origin` 为零点；三次曲线的振幅为控制点距离的 `1/(2√3)`。
pub(crate) fn wave_slice(at: f64, step: f64, origin: f64, thickness: f64) -> (f64, f64) {
    let (period, control) = wave(thickness);
    let amplitude = control / (2. * libm::sqrt(3.));
    let frequency = std::f64::consts::TAU / period;
    let phase = (at + step / 2. - origin) * frequency;
    let slope = amplitude * frequency * libm::cos(phase);
    (
        libm::sin(phase) * amplitude,
        thickness * libm::hypot(slope, 1.),
    )
}

/// 波浪带相对路径原点（中线在 +0.5）的上下界：三次曲线的极值为
/// 控制点距离的 `1/(2√3)`，加上半个笔宽后向外取整（Blink `ComputeWavyPatternRect`）。
pub(crate) fn wavy_band(thickness: f64) -> (f64, f64) {
    let (_, control) = wave(thickness);
    let amplitude = control / (2. * libm::sqrt(3.));
    let top = (0.5 - amplitude - thickness / 2.).floor();
    let bottom = (0.5 + amplitude + thickness / 2.).ceil();
    (top, bottom)
}

/// Blink `DecorationLinePainter::Bounds` 的块向范围（行相对，未缩进），用于墨迹求交。
/// `top` 为线框上沿（已加上片段原点）。
pub(crate) fn bounds(line: &LineGeometry, top: f64) -> (f64, f64) {
    match line.pattern {
        Pattern::Dotted | Pattern::Dashed => {
            let pen = line.thickness.round();
            let mid = (top + (line.thickness / 2.).max(0.5)).floor();
            (mid - pen / 2., mid + pen / 2.)
        }
        Pattern::Wavy => {
            let (a, b) = wavy_band(line.thickness);
            let origin = top + line.wavy_offset;
            (origin + a, origin + b)
        }
        Pattern::Double => {
            let second = top + line.double_offset;
            (
                top.min(second),
                (top + line.thickness).max(second + line.thickness),
            )
        }
        Pattern::Solid => (top, top + line.thickness),
    }
}

/// 墨迹避让的外扩上限（Blink `kDecorationClipMaxDilation`）。
pub(crate) const CLIP_MAX_DILATION: f64 = 13.;

/// 虚线 / 点线的绘制方式（Blink `DashEffectFromStrokeStyle`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Dash {
    /// 线太短，退化为实线笔画。
    Solid,
    /// 方头虚线：`[笔画, 间隙]` 从起点开始重复。
    Intervals { dash: f64, gap: f64 },
    /// 粗点线：零长度笔画加圆头，圆心间距为 `period`，首个圆心在起点。
    Dots { period: f64 },
    /// 圆头实线：粗点线的虚线效果被 Skia 拒绝时（见 [`dash`]），笔画仍带圆头，
    /// 从起点内收半个笔宽画到终点内收半个笔宽，两端圆头恰好补满整段长度。
    RoundSolid,
}

/// Skia `SkDashPath::InternalFilter` 对直线（`SpecialLineRec`）的展开：间隔是 `SkScalar`
/// （f32），沿路径的距离以 double 累加，每段端点 `SkDoubleToScalar` 后截到路径长度，再按
/// `fPts[0] + d` 以 f32 求坐标。返回各实段在 `start..end` 上的 `(起, 止)`。
pub(crate) fn dash_segments(start: f64, end: f64, dash: f64, gap: f64) -> Vec<(f64, f64)> {
    let (x0, length) = (start as f32, (end - start) as f32);
    let (on, off) = (f64::from(dash as f32), f64::from(gap as f32));
    let mut out = Vec::new();
    if on + off <= 0. {
        return out;
    }
    let at = |d: f32| f64::from(x0 + d.min(length));
    let mut distance = 0f64;
    // 与绘制端的上限一致，防止极短间隔展开过多段。
    while distance < f64::from(length) && out.len() < 8192 {
        out.push((at(distance as f32), at((distance + on) as f32)));
        distance += on;
        distance += off;
    }
    out
}

/// Blink `SelectBestDashGap`（开放路径）。Blink 的参数与运算都是 `float`，这里同样按 f32
/// 求段数与间隔（与边框虚线的 `border_line::best_dash_gap` 一致），结果再交给 f64 排布。
fn best_gap(length: f64, dash: f64, gap: f64) -> f64 {
    let (length, dash, gap) = (length as f32, dash as f32, gap as f32);
    let available = length + gap;
    let min_dashes = (available / (dash + gap)).floor();
    let max_dashes = min_dashes + 1.;
    let min_gap = (length - min_dashes * dash) / (min_dashes - 1.);
    let max_gap = (length - max_dashes * dash) / (max_dashes - 1.);
    f64::from(
        if max_gap <= 0. || (min_gap - gap).abs() < (max_gap - gap).abs() {
            min_gap
        } else {
            max_gap
        },
    )
}

/// `pen` 为四舍五入后的整数笔宽（`dash_thickness`），`length` 为吸附后的路径长度。
pub(crate) fn dash(pattern: Pattern, pen: f64, length: f64) -> Dash {
    let dotted = pattern == Pattern::Dotted;
    // 细点线按方头虚线画，长短相等；粗于 3px 才画成圆点。
    if !dotted || pen <= 3. {
        let (mut dash, mut gap) = (pen, pen);
        if !dotted {
            let (len_ratio, gap_ratio) = if pen >= 3. { (2., 1.) } else { (3., 2.) };
            dash *= len_ratio;
            gap *= gap_ratio;
        }
        if length <= dash * 2. {
            return Dash::Solid;
        }
        let two = 2. * dash + gap;
        if length <= two {
            let k = length / two;
            return Dash::Intervals {
                dash: dash * k,
                gap: gap * k,
            };
        }
        if !dotted {
            gap = best_gap(length, dash, gap);
        }
        return Dash::Intervals { dash, gap };
    }
    let per_dot = pen * 2.;
    if length < per_dot {
        return Dash::Dots { period: per_dot };
    }
    const EPSILON: f64 = 1.0e-2;
    let gap = best_gap(length, pen, pen);
    let period = gap + pen - EPSILON;
    // 长度恰为两个点宽时 `SelectBestDashGap` 只能放一个点，间隔除以零得到无穷（Blink 也如此）。
    // cc `DashPathEffect::GetSkPathEffect` 经 `SkDashPathEffect::Make`（`ValidDashPath`）
    // 遇非有限的间隔返回空，笔画没有虚线效果；但 `SetupPaintDashPathEffect` 已把笔头设为
    // 圆头，画出一段圆头实线（CfT 158 实测横排、竖排都是 8×4 的胶囊形）。
    if !period.is_finite() {
        return Dash::RoundSolid;
    }
    Dash::Dots { period }
}

/// Blink `GetSnappedPointsForTextLine` 与 `DrawLineAsStroke` 的端点：
/// 返回 `(起点 x, 终点 x, 中线 y)`，起止点截断为整数，奇数笔宽的中线下移半像素；
/// 圆点线的端点向内收半个笔宽。`length` 为未内收前的路径长度。
pub(crate) fn stroke_points(left: f64, right: f64, top: f64, thickness: f64) -> StrokePoints {
    let pen = thickness.round();
    let mid = (top + (thickness / 2.).max(0.5)).floor();
    let start = left.trunc();
    let end = right.trunc();
    StrokePoints {
        start,
        end,
        mid: mid + if pen % 2. != 0. { 0.5 } else { 0. },
        pen,
        length: end - start,
    }
}

/// 见 [`stroke_points`]。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StrokePoints {
    pub start: f64,
    pub end: f64,
    pub mid: f64,
    pub pen: f64,
    pub length: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> FontFrame {
        FontFrame {
            size: 20.,
            ascent: 16.,
            descent: 4.,
            em_ascent: 16.,
            em_descent: 4.,
            underline_position: None,
            underline_thickness: None,
        }
    }

    #[test]
    fn wave_matches_blink_make_wave() {
        assert_eq!(wave(1.), (7., 4.5));
        assert_eq!(wave(0.4), (7., 4.5));
        assert_eq!(wave(2.), (11., 7.5));
    }

    #[test]
    fn under_position_counts_from_em_box_bottom_plus_one() {
        // 升部 16 + em 降部 4 = 20，再加 1px。
        let f = frame();
        assert_eq!(
            underline_offset(UnderlinePlacement::Under, &f, 0., true, 2., false),
            21.
        );
        // auto：升部 + max(1, ceil(t/2))。
        assert_eq!(
            underline_offset(UnderlinePlacement::NearAuto, &f, 0., true, 3., false),
            18.
        );
        // 定长偏移不留间隙。
        assert_eq!(
            underline_offset(UnderlinePlacement::NearAuto, &f, 2.6, false, 3., false),
            19.
        );
    }

    #[test]
    fn overline_sits_on_text_top_minus_thickness() {
        let f = frame();
        assert_eq!(
            offset_for_under(&f, 0., 2.5, VerticalPosition::TextTop, false),
            -2.
        );
    }

    #[test]
    fn thin_dots_are_square_dashes_and_thick_dots_are_round() {
        assert_eq!(
            dash(Pattern::Dotted, 2., 40.),
            Dash::Intervals { dash: 2., gap: 2. }
        );
        assert!(matches!(dash(Pattern::Dotted, 4., 40.), Dash::Dots { .. }));
        assert_eq!(dash(Pattern::Dashed, 1., 2.), Dash::Solid);
        // 长度恰为两个点宽：间隔为无穷，Skia 不加虚线效果，画圆头实线（Blink 8127）。
        assert_eq!(dash(Pattern::Dotted, 4., 8.), Dash::RoundSolid);
        // 稍长一点就是有限周期的圆点。
        assert!(matches!(
            dash(Pattern::Dotted, 4., 8.5),
            Dash::Dots { period } if period.is_finite()
        ));
    }

    #[test]
    fn vertical_japanese_underline_flips_to_over() {
        let d = Decoration::default();
        assert_eq!(resolve_placement(d, true, true), UnderlinePlacement::Over);
        assert_eq!(resolve_placement(d, true, false), UnderlinePlacement::Under);
        assert_eq!(
            resolve_placement(d, false, true),
            UnderlinePlacement::NearAuto
        );
    }
}
