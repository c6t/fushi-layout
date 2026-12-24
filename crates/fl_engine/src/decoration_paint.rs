//! 横排装饰。几何（位置、粗细、双线与波浪偏移、虚线间隔）由
//! [`super::decoration_geometry`] 按 Blink `TextDecorationInfo` / `DecorationGeometry`
//! 求出；这里只负责墨迹避让和输出。旧显示列表保留矩形，新帧利用已有内嵌 SVG
//! 路径表示曲线、虚线与圆点。
use super::decoration_geometry::{self as geometry, Dash, LineGeometry, LineKind};
use super::{DisplayItem, LoadedFont, PositionedGlyph};
use crate::style::decoration::{Pattern, SkipInk};
use rustybuzz::ttf_parser::GlyphId;

#[cfg(all(windows, feature = "windows-skia"))]
#[path = "windows_ink.rs"]
mod windows_ink;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "windows_wave.rs"]
mod windows_wave;

pub(super) enum InkSource {
    Portable,
    #[cfg(all(windows, feature = "windows-skia"))]
    Windows(windows_ink::Ink),
}

impl InkSource {
    pub(super) fn new(mode: crate::frame::RasterMode) -> Self {
        match mode {
            crate::frame::RasterMode::Portable => Self::Portable,
            #[cfg(all(windows, feature = "windows-skia"))]
            crate::frame::RasterMode::Windows => Self::Windows(windows_ink::Ink::default()),
        }
    }
}

pub(super) struct Run<'a> {
    pub ink: &'a InkSource,
    pub x: f64,
    pub width: f64,
    pub glyphs: &'a [PositionedGlyph],
    pub font: Option<&'a LoadedFont>,
    pub size: f64,
    pub weight: u16,
}

#[derive(Default)]
pub(super) struct Lines {
    pub below: Part,
    pub above: Part,
}

#[derive(Default)]
pub(super) struct Part {
    legacy: Vec<DisplayItem>,
    vectors: Vec<(usize, Vector)>,
    clips: Vec<(usize, crate::frame::InkClip)>,
}

impl Part {
    pub fn enqueue(self, runs: &mut crate::frame::PaintRuns, owner: crate::dom::NodeId) {
        for (index, clip) in self.clips {
            runs.record_ink_clip(runs.len() + index, clip);
        }
        for (index, vector) in self.vectors {
            runs.register_decoration(runs.len() + index, vector);
        }
        for rect in self.legacy {
            runs.push((owner, rect));
        }
    }
}

/// 记录一个可见片段及其在兼容列表中的起点。到试排与行框定位完成后，
/// 以首个矩形的实际位移还原矢量路径，二者共享同一份布局结果。
#[derive(Clone)]
pub(crate) struct Vector {
    gaps: Vec<[f64; 2]>,
    #[cfg(all(windows, feature = "windows-skia"))]
    wave: Option<std::sync::Arc<windows_wave::Tile>>,
    line: Stroke,
    left: f64,
    right: f64,
    anchor: [f64; 2],
    pub count: usize,
}

/// SVG 路径中的一段方头笔画或一个圆点。
fn dash_path(
    path: &mut String,
    dots: &mut String,
    points: geometry::StrokePoints,
    line: &Stroke,
    left: f64,
    right: f64,
    half: f64,
) -> Option<()> {
    use std::fmt::Write;
    match geometry::dash(line.pattern, points.pen, points.length) {
        Dash::Solid => {
            write!(
                path,
                "M{} {half}H{}",
                points.start - left,
                points.end - left
            )
            .ok()?;
        }
        Dash::Intervals { dash, gap } => {
            if dash + gap <= 0. {
                return None;
            }
            // 从吸附后的起点开始重复，末段在终点截断（Skia 虚线路径效果，见 dash_segments）。
            for (x, end) in geometry::dash_segments(points.start, points.end, dash, gap) {
                if x >= right {
                    break;
                }
                if end > left {
                    write!(path, "M{} {half}H{}", x - left, end - left).ok()?;
                }
            }
        }
        Dash::RoundSolid => {
            // 圆头笔画：端点向内收半个笔宽，两端半圆的直径为实际粗细（填充成胶囊形）。
            let r = line.width / 2.;
            let from = points.start + points.pen / 2. - left;
            let to = points.end - points.pen / 2. - left;
            let (top, bottom) = (half - r, half + r);
            write!(
                dots,
                "M{from} {top}H{to}A{r} {r} 0 0 1 {to} {bottom}H{from}A{r} {r} 0 0 1 {from} {top}Z"
            )
            .ok()?;
        }
        Dash::Dots { period } => {
            // 零长度笔画加圆头：端点向内收半个笔宽，圆的直径为实际粗细。
            let r = line.width / 2.;
            let from = points.start + points.pen / 2.;
            let to = points.end - points.pen / 2.;
            let first = ((left - r - from) / period).ceil().max(0.);
            let mut c = from + period * first;
            for _ in 0..8192 {
                if c > to || c - r >= right {
                    break;
                }
                let x = c - r - left;
                write!(
                    dots,
                    "M{x} {half}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 {} 0Z",
                    2. * r,
                    -2. * r
                )
                .ok()?;
                c += period;
            }
        }
    }
    Some(())
}

impl Vector {
    pub(crate) fn correct_line_origin(&mut self, dy: f64) {
        if matches!(self.line.pattern, Pattern::Dashed | Pattern::Dotted) {
            self.anchor[1] += dy;
        }
    }

    fn clipped_dash(
        &self,
        scene: &mut crate::frame::Scene,
        uri: &str,
        rect: crate::fragments::Rect,
        dpr: f64,
    ) {
        use crate::fragments::Rect;
        use crate::frame::{Clip, Command};
        let pen = self.line.width.round().max(1.);
        let mid = rect.y + rect.height / 2. - (pen % 2.) * 0.5;
        let snap = |v: f64| (v * dpr + 0.5).floor() / dpr;
        let clip_top = snap(mid - (pen + 1.) * 0.5);
        let clip_bottom = snap(mid + (pen + 1.) * 0.5);
        let dx = rect.x - self.line.left.floor();
        let left = (rect.x * dpr).floor() / dpr;
        let right = ((rect.x + rect.width) * dpr).ceil() / dpr;
        let y0 = ((mid - self.line.width) * dpr).floor() / dpr;
        let y1 = ((mid + self.line.width + 1.) * dpr).ceil() / dpr;
        let visible = |scene: &mut crate::frame::Scene, x0: f64, x1: f64, top: f64, bottom: f64| {
            if x1 <= x0 || bottom <= top {
                return;
            }
            let bounds = Rect {
                x: x0,
                y: top,
                width: x1 - x0,
                height: bottom - top,
            };
            scene.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(Clip {
                    rect: bounds,
                    radii: [[0.; 2]; 4],
                    transform: None,
                }),
                fold: false,
                transformed: false,
            });
            scene.image(uri, rect);
            scene.commands.push(Command::Pop);
        };
        let mut start = left;
        for [a, b] in &self.gaps {
            let edge = snap(a + dx).clamp(start, right);
            let end = snap(b + dx).clamp(edge, right);
            visible(scene, start, edge, y0, y1);
            let ymid = rect.y + rect.height / 2.;
            if ymid - self.line.width / 2. < clip_top {
                visible(scene, edge, end, y0, clip_top);
            }
            if ymid + self.line.width / 2. > clip_bottom {
                visible(scene, edge, end, clip_bottom, y1);
            }
            start = end;
        }
        visible(scene, start, right, y0, y1);
    }

    pub fn render(
        self,
        scene: &mut crate::frame::Scene,
        item: &DisplayItem,
        dpr: f64,
    ) -> Option<usize> {
        use crate::fragments::Rect;
        use base64::{engine::general_purpose::STANDARD, Engine};
        use std::fmt::Write;
        let DisplayItem::TextDecoration { x, y, .. } = *item else {
            return None;
        };
        let line = self.line;
        let dashed = matches!(line.pattern, Pattern::Dotted | Pattern::Dashed);
        // 虚线实际笔画沿整数 CSS 起点分配，只有墨迹裁剪边沿保留浮点坐标。
        let left = if dashed && self.left == line.left {
            self.left.trunc()
        } else {
            self.left
        };
        let right = if dashed && self.right == line.right {
            self.right.trunc()
        } else {
            self.right
        };
        let width = right - left;
        let half = (line.width * 3. + 2.).ceil();
        if !(1.0..=16384.).contains(&width) || !(1.0..=128.).contains(&half) {
            return None;
        }
        if (width * dpr).ceil() * (2. * half * dpr).ceil() > crate::images::MAX_PIXELS as f64 {
            return None;
        }
        #[cfg(all(windows, feature = "windows-skia"))]
        if let Some(tile) = self.wave {
            let mut stroke = line;
            let dx = x - self.anchor[0];
            stroke.left += dx;
            stroke.right += dx;
            stroke.y += y - self.anchor[1] + line.wavy_offset;
            // 内边沿由墨迹避让硬裁剪；外边沿保留图案矩形自己的抗锯齿。
            let clip_start = if left == line.left {
                (stroke.left * dpr).floor() / dpr
            } else {
                ((left + dx) * dpr).round() / dpr
            };
            let clip_end = if right == line.right {
                (stroke.right * dpr).ceil() / dpr
            } else {
                ((right + dx) * dpr).round() / dpr
            };
            if clip_end > clip_start {
                let (uri, rect) = tile.pattern(stroke, [clip_start, clip_end]);
                scene.image(&uri, rect);
            }
            return Some(self.count);
        }
        let mut path = String::new();
        let mut dots = String::new();
        let (mid, pen) = match line.pattern {
            Pattern::Wavy => {
                // Blink `MakeWave` 与 `WavyCenterlinePath`：首个控制点总在中线下方，
                // 上划线不翻转曲线方向。
                let (period, control) = geometry::wave(line.width);
                geometry::write_wave_path(
                    &mut path,
                    -((self.left - line.left).rem_euclid(period)) - period,
                    width + period,
                    period,
                    half,
                    control,
                    false,
                );
                // 重复波形的笔宽间距先吸附到设备像素；路径本身保留原始粗细。
                // 删除线的波浪不偏移；中线位于路径原点下方半像素。
                let spacing = (line.width * dpr).round() / dpr;
                let shift = if line.wavy_offset == 0. {
                    0.
                } else {
                    line.wavy_offset.signum() * (spacing + 1.)
                };
                (line.y + shift + 0.5, line.width)
            }
            Pattern::Dashed | Pattern::Dotted => {
                let dy = y - self.anchor[1];
                let points =
                    geometry::stroke_points(line.left, line.right, line.y + dy, line.width);
                dash_path(&mut path, &mut dots, points, &line, left, right, half)?;
                // 奇数笔宽对齐半像素中心线，偶数笔宽对齐整像素中心线；笔迹仍使用实际粗细。
                (points.mid - dy, line.width)
            }
            _ => return None,
        };
        let [r, g, b, a] = line.color;
        let height = 2. * half;
        let opacity = f64::from(a) / 255.;
        let mut body = String::new();
        if !path.is_empty() {
            write!(
                body,
                r##"<path d="{path}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{pen}" stroke-opacity="{opacity}"/>"##
            )
            .ok()?;
        }
        if !dots.is_empty() {
            write!(
                body,
                r##"<path d="{dots}" fill="#{r:02x}{g:02x}{b:02x}" fill-opacity="{opacity}"/>"##
            )
            .ok()?;
        }
        if body.is_empty() {
            return Some(self.count);
        }
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{body}</svg>"##
        );
        let mut uri = String::from("data:image/svg+xml;base64,");
        STANDARD.encode_string(svg.as_bytes(), &mut uri);
        let rect = Rect {
            x: left + x - self.anchor[0],
            y: mid - half + y - self.anchor[1],
            width,
            height,
        };
        if self.gaps.is_empty() {
            scene.image(&uri, rect);
        } else {
            self.clipped_dash(scene, &uri, rect, dpr);
        }
        Some(self.count)
    }
}

/// 一条线在当前文字片段内的范围与几何（行相对偏移已换算为绝对 y）。
#[derive(Clone, Copy)]
struct Stroke {
    left: f64,
    right: f64,
    /// 线框上沿（未吸附）。
    y: f64,
    /// 使用粗细（未取整）。
    width: f64,
    color: [u8; 4],
    /// 光栅流水线源色（见 fl-display/2 `box.source`）。
    source: Option<[f32; 4]>,
    pattern: Pattern,
    double_offset: f64,
    wavy_offset: f64,
}

impl Stroke {
    /// Blink `DecorationLinePainter::Bounds` 的块向范围。
    fn band(&self) -> (f64, f64) {
        geometry::bounds(&self.geometry(), self.y)
    }

    fn geometry(&self) -> LineGeometry {
        LineGeometry {
            pattern: self.pattern,
            offset: 0.,
            thickness: self.width,
            double_offset: self.double_offset,
            wavy_offset: self.wavy_offset,
            kind: LineKind::Underline,
        }
    }
}

impl Run<'_> {
    /// 画一条已解析的横排装饰线。`origin` 是这条线所相对的 line-over（绝对 y）：
    /// 下划线为装饰盒顶边，上划线与删除线为文字片段顶边。下划线和上划线在文字之前
    /// 绘制并避让墨迹，删除线在文字之后绘制、不避让。
    pub fn decorate(
        &self,
        line: &LineGeometry,
        origin: f64,
        (color, source): ([u8; 4], Option<[f32; 4]>),
        skip: SkipInk,
        lines: &mut Lines,
    ) {
        if self.width <= 0.
            || !self.width.is_finite()
            || !line.thickness.is_finite()
            || line.thickness <= 0.
        {
            return;
        }
        let stroke = Stroke {
            left: self.x,
            right: self.x + self.width,
            y: origin + line.offset,
            width: line.thickness,
            color,
            source,
            pattern: line.pattern,
            double_offset: line.double_offset,
            wavy_offset: line.wavy_offset,
        };
        match line.kind {
            LineKind::LineThrough => self.draw(stroke, false, &mut lines.above),
            LineKind::Underline | LineKind::Overline => {
                self.draw(stroke, skip != SkipInk::None, &mut lines.below)
            }
        }
    }

    /// 裁剪只改变可见区间，虚线和波浪线以整段起点为相位原点。
    fn draw(&self, line: Stroke, skip: bool, out: &mut Part) {
        let band = line.band();
        #[cfg(all(windows, feature = "windows-skia"))]
        let tile = match self.ink {
            InkSource::Windows(cache) if line.pattern == Pattern::Wavy => {
                cache.wave(line.width as f32)
            }
            _ => None,
        };
        #[cfg(all(windows, feature = "windows-skia"))]
        let band = tile
            .as_ref()
            .map_or(band, |tile| tile.band(line.y + line.wavy_offset));
        #[cfg(all(windows, feature = "windows-skia"))]
        let first = out.vectors.len();
        let mut clips = Vec::new();
        self.draw_segments(line, band, skip, out, &mut clips);
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(self.ink, InkSource::Windows(_))
            && !clips.is_empty()
            && clips.len() < 512
            && line.right - line.left <= 16384.
            && line.width <= 40.
            && out.vectors.len() > first
        {
            let old = out.vectors[first..].iter().map(|(_, v)| v.count).sum();
            out.vectors.truncate(first + 1);
            let v = &mut out.vectors[first].1;
            v.count = old;
            v.left = line.left;
            v.right = line.right;
            v.gaps = clips;
        }
        #[cfg(all(windows, feature = "windows-skia"))]
        if tile.is_some() {
            for (_, segment) in &mut out.vectors[first..] {
                segment.wave = tile.clone();
            }
        }
    }

    fn draw_segments(
        &self,
        line: Stroke,
        (top, bottom): (f64, f64),
        skip: bool,
        out: &mut Part,
        clips: &mut Vec<[f64; 2]>,
    ) {
        let mut start = line.left;
        if skip && self.size > 0. {
            if let Some(face) = self.font.and_then(|font| font.rustybuzz_face(self.weight)) {
                let scale = self.size / f64::from(face.units_per_em());
                // Blink `ClipDecorationLine`：求交带内缩半像素，缺口按粗细外扩，至多 13px。
                let clearance = line.width.min(geometry::CLIP_MAX_DILATION);
                let portable = || {
                    self.glyphs
                        .iter()
                        .flat_map(|glyph| {
                            ink_interval(&face, glyph, scale, top + 0.5, bottom - 0.5)
                        })
                        .collect::<Vec<_>>()
                };
                let mut gaps = match self.ink {
                    InkSource::Portable => portable(),
                    #[cfg(all(windows, feature = "windows-skia"))]
                    InkSource::Windows(cache) => cache
                        .intervals(self, top + 0.5, bottom - 0.5)
                        .unwrap_or_else(portable),
                };
                // 组合附标及双向文本的字形顺序不保证与遮挡区间顺序相同。
                gaps.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                for (a, b) in gaps {
                    let (edge, end) = (a - clearance, b + clearance);
                    if line.pattern == Pattern::Dashed {
                        clips.push([edge, end]);
                    }
                    if edge > start {
                        line.segment(start, edge.min(line.right), out);
                    } else if !matches!(self.ink, InkSource::Portable)
                        && start == line.left
                        && end > line.left
                        && line.pattern == Pattern::Solid
                    {
                        // 遮挡区与起笔点相交时，设备裁剪边可能落在起笔点右方。保留相对位置，
                        // 待行内盒完成最终平移后再决定是否有可见的首像素。
                        out.clips.push((
                            out.legacy.len(),
                            crate::frame::InkClip::Leading(edge - start),
                        ));
                        out.legacy.push(DisplayItem::TextDecoration {
                            x: start,
                            y: line.y,
                            width: 0.,
                            thickness: geometry::round_down_thickness(line.width),
                            color: line.color,
                            source: line.source,
                        });
                    }
                    start = start.max(end);
                    if start >= line.right {
                        return;
                    }
                }
            }
        }
        line.segment(start, line.right, out);
    }
}

impl Stroke {
    fn segment(&self, left: f64, right: f64, out: &mut Part) {
        if right <= left {
            return;
        }
        let start = out.legacy.len();
        let mut emit = |x: f64, end: f64, y: f64, thickness: f64| {
            let x = x.max(left);
            let width = end.min(right) - x;
            if width > 0. {
                out.legacy.push(DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    color: self.color,
                    source: self.source,
                });
            }
        };
        let thickness = geometry::round_down_thickness(self.width);
        let length = self.right - self.left;
        match self.pattern {
            Pattern::Solid => emit(left, right, self.y, thickness),
            Pattern::Double => {
                emit(left, right, self.y, thickness);
                emit(left, right, self.y + self.double_offset, thickness);
            }
            Pattern::Dotted | Pattern::Dashed => {
                // 旧显示列表用方块近似每段笔画；圆点取外接正方形。
                let points = geometry::stroke_points(self.left, self.right, self.y, self.width);
                let pen = points.pen.max(1.);
                let y = points.mid - pen / 2.;
                match geometry::dash(self.pattern, points.pen, points.length) {
                    Dash::Solid => emit(points.start, points.end, y, pen),
                    // 胶囊形取外接矩形。
                    Dash::RoundSolid => emit(
                        points.start,
                        points.end,
                        points.mid - self.width / 2.,
                        self.width,
                    ),
                    Dash::Intervals { dash, gap } => {
                        for (x, end) in geometry::dash_segments(points.start, points.end, dash, gap)
                        {
                            if x >= right {
                                break;
                            }
                            emit(x, end, y, pen);
                        }
                    }
                    Dash::Dots { period } => {
                        let from = points.start + pen / 2.;
                        let to = points.end - pen / 2.;
                        let r = self.width / 2.;
                        let first = ((left - r - from) / period).ceil().max(0.) as usize;
                        for i in first..first + 4096 {
                            let c = from + period * i as f64;
                            if c > to || c - r >= right {
                                break;
                            }
                            emit(c - r, c + r, points.mid - r, self.width);
                        }
                    }
                }
            }
            Pattern::Wavy => {
                // 从 Blink 的波长和控制点推导（见 `geometry::wave_slice`）。
                let (period, _) = geometry::wave(self.width);
                let center = self.y + self.wavy_offset + 0.5;
                // 在局部切线上按法向笔宽求竖直切片，避免波峰附近变粗、斜段变细。
                let step = geometry::wave_slice_step(period, length);
                let first = ((left - self.left) / step).floor() as usize;
                for i in first..8192 {
                    let x = self.left + i as f64 * step;
                    if x >= right {
                        break;
                    }
                    let (offset, span) = geometry::wave_slice(x, step, self.left, self.width);
                    let y = center + offset;
                    emit(x, x + step, y - span / 2., span);
                }
            }
        }
        // 字形避让是硬裁剪，不给缺口二次抗锯齿。线条真正起止端仍保留小数像素。
        if matches!(self.pattern, Pattern::Solid | Pattern::Double)
            && (left > self.left || right < self.right)
        {
            for i in start..out.legacy.len() {
                out.clips.push((
                    i,
                    crate::frame::InkClip::Segment([left > self.left, right < self.right]),
                ));
            }
        }
        if matches!(
            self.pattern,
            Pattern::Wavy | Pattern::Dashed | Pattern::Dotted
        ) {
            if let Some(&DisplayItem::TextDecoration { x, y, .. }) = out.legacy.get(start) {
                out.vectors.push((
                    start,
                    Vector {
                        gaps: Vec::new(),
                        #[cfg(all(windows, feature = "windows-skia"))]
                        wave: None,
                        line: *self,
                        left,
                        right,
                        anchor: [x, y],
                        count: out.legacy.len() - start,
                    },
                ));
            }
        }
    }
}

/// 装饰线只回避穿过笔画带的墨迹。例如小写 p 的字腹不遮住基线以下的线。
/// 按字体设计坐标求交再映射回 CSS px，保留组合附标的实际字形原点。
struct Band {
    top: f32,
    bottom: f32,
    spans: Vec<(f32, f32)>,
    crossings: Vec<(f32, i32)>,
    point: [f32; 2],
    first: [f32; 2],
}

impl Band {
    fn edge(&mut self, to: [f32; 2]) {
        let [x, y] = self.point;
        self.point = to;
        if y.max(to[1]) < self.top || y.min(to[1]) > self.bottom {
            return;
        }
        let dy = to[1] - y;
        let (x0, x1) = if dy == 0. {
            (x, to[0])
        } else {
            let at = |level: f32| x + (to[0] - x) * ((level - y) / dy).clamp(0., 1.);
            (at(self.top), at(self.bottom))
        };
        self.spans.push((x0.min(x1), x0.max(x1)));
        let mid = (self.top + self.bottom) * 0.5;
        if (y <= mid) != (to[1] <= mid) {
            self.crossings.push((
                x + (to[0] - x) * (mid - y) / dy,
                if dy > 0. { 1 } else { -1 },
            ));
        }
    }

    // 轮廓边在带内的投影，加上从顶到底全被墨迹覆盖的区段，恰好是墨迹投影。
    // 中线用非零绕数填充，保留空心字、附标和分离笔画之间可以穿线的空隙。
    fn intervals(mut self) -> Vec<(f32, f32)> {
        self.crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0;
        let mut start = 0.;
        for (x, dir) in self.crossings {
            if winding == 0 {
                start = x;
            }
            winding += dir;
            if winding == 0 {
                self.spans.push((start, x));
            }
        }
        self.spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out = Vec::<(f32, f32)>::new();
        for (l, r) in self.spans {
            if let Some(last) = out.last_mut().filter(|s| s.1 >= l) {
                last.1 = last.1.max(r);
            } else if r > l {
                out.push((l, r));
            }
        }
        out
    }
    fn curve(&mut self, a: [f32; 2], b: [f32; 2], c: [f32; 2]) {
        let start = self.point;
        if start[1].max(a[1]).max(b[1]).max(c[1]) < self.top
            || start[1].min(a[1]).min(b[1]).min(c[1]) > self.bottom
        {
            self.point = c;
            return;
        }
        // 仅对可能穿过带子的曲线细分，工作量按轮廓段有界。
        for n in 1..=16 {
            let t = n as f32 / 16.;
            let u = 1. - t;
            let at = |i: usize| {
                u * u * u * start[i]
                    + 3. * u * u * t * a[i]
                    + 3. * u * t * t * b[i]
                    + t * t * t * c[i]
            };
            self.edge([at(0), at(1)]);
        }
    }
}

impl rustybuzz::ttf_parser::OutlineBuilder for Band {
    fn move_to(&mut self, x: f32, y: f32) {
        self.point = [x, y];
        self.first = self.point;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.edge([x, y]);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p = [
            (self.point[0] + 2. * x1) / 3.,
            (self.point[1] + 2. * y1) / 3.,
        ];
        let q = [(x + 2. * x1) / 3., (y + 2. * y1) / 3.];
        self.curve(p, q, [x, y]);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.curve([x1, y1], [x2, y2], [x, y]);
    }
    fn close(&mut self) {
        self.edge(self.first);
    }
}

pub(super) fn ink_interval(
    face: &rustybuzz::Face<'_>,
    glyph: &PositionedGlyph,
    scale: f64,
    top: f64,
    bottom: f64,
) -> Vec<(f64, f64)> {
    let id = GlyphId(glyph.glyph_id);
    let Some(bounds) = face.glyph_bounding_box(id) else {
        return Vec::new();
    };
    let y0 = ((glyph.y - bottom) / scale) as f32;
    let y1 = ((glyph.y - top) / scale) as f32;
    if f32::from(bounds.y_max) <= y0 || f32::from(bounds.y_min) >= y1 {
        return Vec::new();
    }
    let mut band = Band {
        top: y0,
        bottom: y1,
        spans: Vec::new(),
        crossings: Vec::new(),
        point: [0.; 2],
        first: [0.; 2],
    };
    face.outline_glyph(id, &mut band);
    band.intervals()
        .into_iter()
        .map(|(l, r)| {
            (
                glyph.x + f64::from(l) * scale,
                glyph.x + f64::from(r) * scale,
            )
        })
        .collect()
}

/// 交换坐标轴后转交给 [`Band`]：用于竖排直立字形，求物理 x 带内轮廓的 y 范围。
struct Swapped<'a>(&'a mut Band);

impl rustybuzz::ttf_parser::OutlineBuilder for Swapped<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        rustybuzz::ttf_parser::OutlineBuilder::move_to(&mut *self.0, y, x);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        rustybuzz::ttf_parser::OutlineBuilder::line_to(&mut *self.0, y, x);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        rustybuzz::ttf_parser::OutlineBuilder::quad_to(&mut *self.0, y1, x1, y, x);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        rustybuzz::ttf_parser::OutlineBuilder::curve_to(&mut *self.0, y1, x1, y2, x2, y, x);
    }
    fn close(&mut self) {
        rustybuzz::ttf_parser::OutlineBuilder::close(&mut *self.0);
    }
}

/// 竖排直立字形的墨迹：轮廓不旋转，装饰带是物理 x 区间 `[left, right]`，
/// 返回轮廓穿过该带的物理 y 区间。
pub(super) fn upright_ink_interval(
    face: &rustybuzz::Face<'_>,
    glyph: &PositionedGlyph,
    scale: f64,
    left: f64,
    right: f64,
) -> Vec<(f64, f64)> {
    let id = GlyphId(glyph.glyph_id);
    let Some(bounds) = face.glyph_bounding_box(id) else {
        return Vec::new();
    };
    let x0 = ((left - glyph.x) / scale) as f32;
    let x1 = ((right - glyph.x) / scale) as f32;
    if f32::from(bounds.x_max) <= x0 || f32::from(bounds.x_min) >= x1 {
        return Vec::new();
    }
    let mut band = Band {
        top: x0,
        bottom: x1,
        spans: Vec::new(),
        crossings: Vec::new(),
        point: [0.; 2],
        first: [0.; 2],
    };
    face.outline_glyph(id, &mut Swapped(&mut band));
    band.intervals()
        .into_iter()
        .map(|(l, r)| {
            (
                glyph.y - f64::from(r) * scale,
                glyph.y - f64::from(l) * scale,
            )
        })
        .collect()
}

#[test]
fn separated_strokes_keep_the_gap_in_the_decoration_band() {
    use rustybuzz::ttf_parser::OutlineBuilder;
    let mut band = Band {
        top: 2.,
        bottom: 4.,
        spans: vec![],
        crossings: vec![],
        point: [0.; 2],
        first: [0.; 2],
    };
    for x in [0., 7.] {
        band.move_to(x, 0.);
        band.line_to(x + 2., 0.);
        band.line_to(x + 2., 6.);
        band.line_to(x, 6.);
        band.close();
    }
    assert_eq!(band.intervals(), vec![(0., 2.), (7., 9.)]);
}
