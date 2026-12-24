//! CPU 绘制端的 `push_transform` 分组，按 Blink / cc 决定怎样绘制：
//!
//! - 没有合成层的仿射分组（2D 旋转、斜切、独立属性……）：Blink 把变换记进属性树，
//!   cc 栅格化时在同一张 `SkCanvas` 上 `concat` 矩阵，路径、字形与图片按变换后的几何直接
//!   光栅化（`cc::DisplayItemList::Raster` → `PaintOpBuffer` 的 `ConcatOp`）。这里的
//!   [`Space`] 把矩阵带进绘制端，轴对齐的正缩放与平移直接改写命令坐标，与无变换时走同一条
//!   精确面积路径；含旋转、斜切或翻转时把矩阵交给 tiny-skia 的 `fill_path` / `fill_rect`。
//! - 有合成层（`Command::PushTransform::layer`）或射影矩阵：cc 先按层的理想栅格比例
//!   （`PictureLayerImpl::UpdateIdealScales`）在局部坐标栅格化，再由合成器把瓦片四边形按
//!   屏幕矩阵画出：纹理双线性采样、边缘夹取，四边形边缘做解析抗锯齿（Skia `kLinear`、
//!   `SkCanvas::experimental_DrawEdgeAAQuad`）。见 [`composite_group`]。
//!
//! 超越函数不参与，结果全平台一致。
use crate::{
    fonts::LoadedFont,
    fragments::Rect as Bounds,
    frame::{affine, Affine, BoxBleed, Command, DropShadow, FilterOp},
    transform3d::{
        projective_inverse, projective_mul, projective_rect_bounds, Projective, PROJECTIVE_IDENTITY,
    },
};
use tiny_skia::{Pixmap, Transform};

/// 一次绘制共享的资源与画布参数。
pub(crate) struct Target<'a> {
    /// 可拼接视口的完整帧和补片使用同一种路径坐标系。
    pub grid: Option<crate::layers::ScrollGrid>,
    pub cache: Option<&'a crate::RasterCache>,
    pub images: &'a [String],
    pub faces: &'a [&'a LoadedFont],
    /// 帧里的字体条目（与 `faces` 同下标），带合成粗体等协议字段。
    pub keys: &'a [crate::frame::FontKey],
    /// CSS px 的画布尺寸。
    pub viewport: [f64; 2],
    /// 每 CSS px 的画布像素数。
    pub dpr: f64,
    /// 画布左上角在整帧设备像素中的整数偏移（默认 `[0, 0]`）。
    /// 平移只在设备像素整数上进行，避免 CSS px 浮点平移引入末位差（#139）。
    pub origin: [i32; 2],
    /// 显式设备像素尺寸；`None` 时按 `round(viewport * dpr)` 取整帧尺寸。
    pub size: Option<[u32; 2]>,
}

/// 与 `index` 处的 `push_transform` 配对的 `pop` 下标。
pub(crate) fn group_end(commands: &[Command], index: usize) -> Result<usize, String> {
    let mut depth = 0usize;
    for (i, cmd) in commands.iter().enumerate().skip(index) {
        match cmd {
            Command::Push { .. }
            | Command::PushShadow { .. }
            | Command::PushPath { .. }
            | Command::PushOutside { .. }
            | Command::PushEffect { .. }
            | Command::PushTransform { .. } => depth += 1,
            Command::Pop => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
    }
    Err("图层栈不平衡".into())
}

/// 末行为 `(0, 0, w)`、`w ≠ 0` 的矩阵归一化成仿射；射影矩阵返回 `None`。
pub(crate) fn affine(m: &Projective) -> Option<Projective> {
    if m[6] != 0. || m[7] != 0. || m[8] == 0. || !m.iter().all(|v| v.is_finite()) {
        return None;
    }
    let w = m[8];
    Some([
        m[0] / w,
        m[1] / w,
        m[2] / w,
        m[3] / w,
        m[4] / w,
        m[5] / w,
        0.,
        0.,
        1.,
    ])
}

/// 分组是否在所属画布上矢量绘制：Blink 没有给它合成层，且矩阵是仿射。
pub(crate) fn draws_in_place(matrix: &Projective, layer: bool) -> bool {
    !layer && affine(matrix).is_some()
}

/// 当前绘制空间：局部 CSS px 到画布 CSS px 的累积仿射（f64）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Space(pub Projective);

/// 绘制命令在当前空间下的走法。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    /// 单位矩阵：原有路径。
    Identity,
    /// 正缩放加平移 `(sx, sy, tx, ty)`：改写命令坐标后走原有路径。
    AxisAligned([f64; 4]),
    /// 含旋转、斜切或翻转：把「局部 CSS px × DPR → 设备像素」的矩阵交给光栅器。
    General(Transform),
}

impl Space {
    pub(crate) const IDENTITY: Self = Self(PROJECTIVE_IDENTITY);

    pub(crate) fn then(&self, matrix: &Projective) -> Option<Self> {
        affine(&projective_mul(&self.0, matrix)).map(Self)
    }

    /// 不可逆的矩阵不产生可见内容（CSS Transforms 1 §6）。
    pub(crate) fn invertible(&self) -> bool {
        let m = &self.0;
        let det = m[0] * m[4] - m[1] * m[3];
        det != 0. && det.is_finite()
    }

    pub(crate) fn mode(&self, dpr: f64) -> Mode {
        let m = &self.0;
        if *m == PROJECTIVE_IDENTITY {
            Mode::Identity
        } else if m[1] == 0. && m[3] == 0. && m[0] > 0. && m[4] > 0. {
            Mode::AxisAligned([m[0], m[4], m[2], m[5]])
        } else {
            Mode::General(self.device(dpr))
        }
    }

    /// `S(dpr)·M·S(1/dpr)`：命令坐标乘 DPR 之后再施加的设备矩阵。
    pub(crate) fn device(&self, dpr: f64) -> Transform {
        let m = &self.0;
        let k = |v: f64| v as f32;
        Transform::from_row(
            k(m[0]),
            k(m[3]),
            k(m[1]),
            k(m[4]),
            k(m[2] * dpr),
            k(m[5] * dpr),
        )
    }

    /// 投影映射到画布 CSS px：偏移是向量，经线性部分映射；模糊半径是标量，按线性部分
    /// 行列式绝对值的平方根缩放（与 `subframe_paint` 相同：平移、等比缩放、旋转下精确，
    /// 非等比缩放与斜切下按面积等效的各向同性半径表达）。
    pub(crate) fn map_shadows(&self, shadows: &[DropShadow]) -> Vec<DropShadow> {
        let m = self.affine();
        shadows.iter().map(|s| affine::map_shadow(&m, s)).collect()
    }

    /// 仿射部分，按 `[a, b, c, d, e, f]`（`x' = a·x + c·y + e`）排列。
    fn affine(&self) -> Affine {
        let m = &self.0;
        [m[0], m[3], m[1], m[4], m[2], m[5]]
    }

    /// 滤镜函数映射到画布 CSS px（`push_effect` 的滤镜与背景滤镜在局部坐标里）：
    /// 颜色矩阵不变；`blur()` 的两轴标准差在轴对齐空间按两轴缩放，否则按
    /// [`Space::map_shadows`] 的面积等效半径；`drop-shadow()` 同投影；SVG 滤镜的用户空间原点
    /// 按完整仿射映射（滤镜图本身仍按 DPR 栅格化，不随旋转、斜切变形）。
    pub(crate) fn map_filters(&self, ops: &[FilterOp]) -> Vec<FilterOp> {
        let m = self.affine();
        ops.iter().map(|op| affine::map_filter(&m, op)).collect()
    }

    /// 局部矩形（可带裁剪自身的仿射）映射到画布 CSS px 后的轴对齐包围盒。
    pub(crate) fn map_bounds(&self, r: &Bounds, affine: Option<Affine>) -> Bounds {
        let [a, b, c, d, e, f] = affine.unwrap_or([1., 0., 0., 1., 0., 0.]);
        let m = &self.0;
        let corners = [
            [r.x, r.y],
            [r.x + r.width, r.y],
            [r.x + r.width, r.y + r.height],
            [r.x, r.y + r.height],
        ]
        .map(|[x, y]| {
            let (x, y) = (a * x + c * y + e, b * x + d * y + f);
            [m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]]
        });
        let xs = corners.map(|p| p[0]);
        let ys = corners.map(|p| p[1]);
        let x0 = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let y0 = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let x1 = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let y1 = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Bounds {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    /// 局部 CSS px 的点映射到设备像素（f64，用于字形原点的相位量化）。
    pub(crate) fn device_point(&self, dpr: f64, x: f64, y: f64) -> [f64; 2] {
        let m = &self.0;
        [
            (m[0] * x + m[1] * y + m[2]) * dpr,
            (m[3] * x + m[4] * y + m[5]) * dpr,
        ]
    }
}

/// Skia `SkGlyphPositionRoundingSpec`：字形缓存按设备原点的四分之一像素相位取样。
/// 带旋转、斜切的矩阵 `computeAxisAlignmentForHText` 得到 `kNone`，两个轴都取
/// `floor(p + 1/8)` 的整数部分与四分之一相位，即 `floor(4p + 1/2) / 4`。
/// 字形在设备中任一方向超过 256 px 时 `SkStrikeSpec::ShouldDrawAsPath` 改画路径，不量化。
pub(crate) fn glyph_phase(p: f64) -> f64 {
    (4. * p + 0.5).floor() / 4.
}

/// Skia 字形缓存的上限：`SkStrikeSpec::ShouldDrawAsPath` 的 `memoryLimit`。
pub(crate) const GLYPH_PATH_THRESHOLD: f64 = 256.;

/// 单分组局部画布的像素上限。超过时降低栅格比例，不报错。
const MAX_GROUP_PIXELS: f64 = 16. * 1024. * 1024.;

fn union(acc: &mut Option<[f64; 4]>, [x0, y0, x1, y1]: [f64; 4]) {
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return;
    }
    *acc = Some(match *acc {
        None => [x0, y0, x1, y1],
        Some([a, b, c, d]) => [a.min(x0), b.min(y0), c.max(x1), d.max(y1)],
    });
}

fn rect_box(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.x + r.width, r.y + r.height]
}

fn map(m: &Projective, x: f64, y: f64) -> Option<[f64; 2]> {
    let w = m[6] * x + m[7] * y + m[8];
    (w > 0.).then(|| {
        [
            (m[0] * x + m[1] * y + m[2]) / w,
            (m[3] * x + m[4] * y + m[5]) / w,
        ]
    })
}

/// 分组内容在局部坐标中的范围。字形按字号的两倍外扩，覆盖上伸与下伸部分。
fn content_bounds(commands: &[Command]) -> Option<[f64; 4]> {
    let mut acc = None;
    let mut skip_to = 0;
    for (i, cmd) in commands.iter().enumerate() {
        if i < skip_to {
            continue;
        }
        match cmd {
            Command::Box { rect, .. }
            | Command::Image { rect, .. }
            | Command::ImageRect { rect, .. }
            | Command::ImagePattern { area: rect, .. } => union(&mut acc, rect_box(rect)),
            Command::GlyphRun {
                font_size,
                glyphs,
                linear,
                ..
            } => {
                let [a, b, c, d] = *linear;
                let sx = (a.abs() + c.abs()).max(1.);
                let sy = (b.abs() + d.abs()).max(1.);
                let base_x = font_size.abs() * 2. * sx;
                let base_y = font_size.abs() * 2. * sy;
                for g in glyphs {
                    let adv_x = g.x_advance.abs();
                    let adv_y = g.y_advance.abs();
                    let px = base_x.max(adv_x * 1.5);
                    let py = base_y.max(adv_y * 1.5);
                    union(
                        &mut acc,
                        [g.x - px, g.y - py, g.x + px + adv_x, g.y + py + adv_y],
                    );
                }
            }
            Command::GlyphStroke {
                font_size,
                width,
                glyphs,
                linear,
                ..
            } => {
                let [a, b, c, d] = *linear;
                let sx = (a.abs() + c.abs()).max(1.);
                let sy = (b.abs() + d.abs()).max(1.);
                let stroke_pad = width.abs() * 2. * sx.max(sy);
                let base_x = font_size.abs() * 2. * sx + stroke_pad;
                let base_y = font_size.abs() * 2. * sy + stroke_pad;
                for g in glyphs {
                    let adv_x = g.x_advance.abs();
                    let adv_y = g.y_advance.abs();
                    let px = base_x.max(adv_x * 1.5 + stroke_pad);
                    let py = base_y.max(adv_y * 1.5 + stroke_pad);
                    union(
                        &mut acc,
                        [g.x - px, g.y - py, g.x + px + adv_x, g.y + py + adv_y],
                    );
                }
            }
            Command::PushTransform { matrix, .. } => {
                // 嵌套分组的范围经它自己的矩阵映射回本层。透视下部分角落在投影中心后方
                // （w ≤ 0）时按 cc `MathUtil::MapClippedRect` 先在齐次空间裁到 w ≥ ε 一侧，
                // 只保留观察者前方的部分，不整组排除。
                let end = group_end(commands, i).unwrap_or(commands.len() - 1);
                if let Some([x0, y0, x1, y1]) = content_bounds(&commands[i + 1..end]) {
                    let local = Bounds {
                        x: x0,
                        y: y0,
                        width: x1 - x0,
                        height: y1 - y0,
                    };
                    if let Some(r) = projective_rect_bounds(matrix, local) {
                        union(&mut acc, rect_box(&r));
                    }
                }
                skip_to = end + 1;
            }
            Command::Stroke { rect, width, .. } => {
                let [x0, y0, x1, y1] = rect_box(rect);
                let pad = width.abs() / 2.;
                union(&mut acc, [x0 - pad, y0 - pad, x1 + pad, y1 + pad]);
            }
            Command::PushShadow { shadows } => {
                // 投影把层内内容按偏移平移并模糊外扩（σ = blur / 2，取 3σ）。
                let end = group_end(commands, i).unwrap_or(commands.len() - 1);
                if let Some([x0, y0, x1, y1]) = content_bounds(&commands[i + 1..end]) {
                    union(&mut acc, [x0, y0, x1, y1]);
                    for s in shadows {
                        let spread = s.blur.abs() * 1.5;
                        let [dx, dy] = s.offset;
                        union(
                            &mut acc,
                            [
                                x0 + dx - spread,
                                y0 + dy - spread,
                                x1 + dx + spread,
                                y1 + dy + spread,
                            ],
                        );
                    }
                }
                skip_to = end + 1;
            }
            Command::PushEffect {
                filter,
                backdrop,
                clip,
                ..
            } => {
                // 滤镜按模糊与投影外扩；背景滤镜至少覆盖它的裁剪盒。
                let end = group_end(commands, i).unwrap_or(commands.len() - 1);
                let inner = content_bounds(&commands[i + 1..end]);
                if let Some(c) = clip.as_ref().filter(|_| !backdrop.is_empty()) {
                    let r = Space::IDENTITY.map_bounds(&c.rect, c.transform);
                    union(&mut acc, rect_box(&r));
                }
                if let Some([x0, y0, x1, y1]) = inner {
                    union(&mut acc, [x0, y0, x1, y1]);
                    for op in filter {
                        let (spread, [dx, dy]) = match op {
                            FilterOp::Blur { std_dev: [a, b] } => {
                                (a.abs().max(b.abs()) * 3., [0.; 2])
                            }
                            FilterOp::DropShadow { shadow } => {
                                (shadow.blur.abs() * 1.5, shadow.offset)
                            }
                            FilterOp::Matrix { .. } | FilterOp::Svg { .. } => (0., [0.; 2]),
                        };
                        union(
                            &mut acc,
                            [
                                x0 + dx.min(0.) - spread,
                                y0 + dy.min(0.) - spread,
                                x1 + dx.max(0.) + spread,
                                y1 + dy.max(0.) + spread,
                            ],
                        );
                    }
                }
                skip_to = end + 1;
            }
            Command::Push { .. }
            | Command::PushPath { .. }
            | Command::PushOutside { .. }
            | Command::Pop => {}
        }
    }
    acc
}

fn translation(dx: f64, dy: f64) -> Projective {
    [1., 0., dx, 0., 1., dy, 0., 0., 1.]
}

fn scaling(kx: f64, ky: f64) -> Projective {
    [kx, 0., 0., 0., ky, 0., 0., 0., 1.]
}

/// 把一条命令映射到 `x' = sx·x + tx`、`y' = sy·y + ty`（`sx, sy > 0`）的坐标系：
/// 矩形、圆角、边框宽度、裁剪、路径、字形原点与字形线性部分按轴缩放。
/// 轴对齐变换在 Blink 里同样只是把几何映射到设备，不改变光栅化方式。
/// 带仿射的裁剪把轴变换并进仿射；投影偏移按轴缩放、模糊按 √(sx·sy)（见 [`Space::map_shadows`]）；
/// 描边的线宽与虚线段长按 √(sx·sy) 缩放，只在等比时精确（绘制端在非等比空间里改用矩阵描边）。
pub(crate) fn map_axis(cmd: &Command, [sx, sy, tx, ty]: [f64; 4]) -> Command {
    // 正缩放加平移是 `subframe_paint` 轴对齐仿射的特例，几何公式共用 [`affine`]。
    let m: Affine = [sx, 0., 0., sy, tx, ty];
    let rect = |r: &Bounds| affine::axis_rect(&m, r);
    let radii = |r: &[[f64; 2]; 4]| affine::axis_radii(&m, r);
    let widths_of = |w: [f64; 4]| affine::axis_widths(&m, w);
    match cmd {
        Command::Box {
            rect: r,
            radii: k,
            widths,
            color,
            bleed,
            transformed,
            source,
        } => Command::Box {
            rect: rect(r),
            radii: radii(k),
            widths: widths.map(widths_of),
            color: *color,
            // 渗色规避的内缩宽度与边框宽度一样按轴缩放；`transformed` 原样保留。
            bleed: bleed.map(|b| match b {
                BoxBleed::ShrinkBackground {
                    widths: shrink,
                    fraction,
                } => BoxBleed::ShrinkBackground {
                    widths: widths_of(shrink),
                    fraction,
                },
                other => other,
            }),
            transformed: *transformed,
            source: *source,
        },
        Command::Image { resource, rect: r } => Command::Image {
            resource: *resource,
            rect: rect(r),
        },
        // 源矩形在图片自然坐标里，不随绘制空间缩放；图块间隔按轴缩放。
        Command::ImageRect {
            resource,
            rect: r,
            source,
            interpolation,
        } => Command::ImageRect {
            resource: *resource,
            rect: rect(r),
            source: *source,
            interpolation: *interpolation,
        },
        Command::ImagePattern {
            resource,
            area,
            tile,
            gap,
            source,
            interpolation,
        } => Command::ImagePattern {
            resource: *resource,
            area: rect(area),
            tile: rect(tile),
            gap: [gap[0] * sx, gap[1] * sy],
            source: *source,
            interpolation: *interpolation,
        },
        // 字形描边的笔宽在字形线性变换之前给出，随 linear 一起缩放（同绘制端）。
        Command::GlyphStroke {
            font,
            font_size,
            font_weight,
            color,
            width,
            linear,
            glyphs,
            source,
        } => {
            let (linear, glyphs) = affine::map_glyphs(&m, *linear, glyphs);
            Command::GlyphStroke {
                source: *source,
                font: *font,
                font_size: *font_size,
                font_weight: *font_weight,
                color: *color,
                width: *width,
                linear,
                glyphs,
            }
        }
        Command::GlyphRun {
            font,
            font_size,
            font_weight,
            color,
            linear,
            glyphs,
            source,
        } => {
            // 字形偏移 (a·x + c·y, b·x + d·y) 的两个分量分别按 sx、sy 缩放。
            let (linear, glyphs) = affine::map_glyphs(&m, *linear, glyphs);
            Command::GlyphRun {
                source: *source,
                font: *font,
                font_size: *font_size,
                font_weight: *font_weight,
                color: *color,
                linear,
                glyphs,
            }
        }
        Command::Push {
            opacity,
            clip,
            fold,
            transformed,
        } => Command::Push {
            opacity: *opacity,
            clip: clip.as_ref().map(|c| affine::map_clip(&m, c)),
            fold: *fold,
            transformed: *transformed,
        },
        Command::PushShadow { shadows } => Command::PushShadow {
            shadows: Space([sx, 0., tx, 0., sy, ty, 0., 0., 1.]).map_shadows(shadows),
        },
        Command::PushPath {
            fill_rule,
            path,
            antialias,
        } => Command::PushPath {
            fill_rule: *fill_rule,
            path: affine::map_path(&m, path),
            antialias: *antialias,
        },
        Command::PushOutside { clip } => Command::PushOutside {
            clip: affine::map_clip(&m, clip),
        },
        Command::PushEffect {
            opacity,
            blend,
            filter,
            backdrop,
            clip,
        } => {
            let space = Space([sx, 0., tx, 0., sy, ty, 0., 0., 1.]);
            Command::PushEffect {
                opacity: *opacity,
                blend: *blend,
                filter: space.map_filters(filter),
                backdrop: space.map_filters(backdrop),
                clip: clip.as_ref().map(|c| affine::map_clip(&m, c)),
            }
        }
        Command::Stroke {
            rect: r,
            radii: k,
            width,
            color,
            dash,
            round_cap,
            source,
        } => {
            let scale = (sx * sy).sqrt();
            Command::Stroke {
                source: *source,
                rect: rect(r),
                radii: radii(k),
                width: width * scale,
                color: *color,
                dash: dash.map(|d| d.map(|v| v * scale)),
                round_cap: *round_cap,
            }
        }
        // 嵌套分组的矩阵作用在外层局部坐标上：A·M·A⁻¹。
        Command::PushTransform { matrix, layer } => Command::PushTransform {
            matrix: projective_mul(
                &projective_mul(&[sx, 0., tx, 0., sy, ty, 0., 0., 1.], matrix),
                &[1. / sx, 0., -tx / sx, 0., 1. / sy, -ty / sy, 0., 0., 1.],
            ),
            layer: *layer,
        },
        Command::Pop => Command::Pop,
    }
}

/// cc `PictureLayerImpl::UpdateIdealScales`：理想栅格比例取屏幕矩阵 2D 部分两列长度的较大者
/// （`gfx::ComputeTransform2dScaleComponents`）；带透视时退回设备缩放（DPR）。
fn raster_scale(device: &Projective, dpr: f64) -> f64 {
    if device[6] != 0. || device[7] != 0. || device[8] == 0. {
        return dpr;
    }
    let w = device[8].abs();
    let col0 = (device[0] * device[0] + device[3] * device[3]).sqrt() / w;
    let col1 = (device[1] * device[1] + device[4] * device[4]).sqrt() / w;
    let k = col0.max(col1);
    if k.is_finite() && k > 0. {
        k
    } else {
        dpr
    }
}

/// 四边形边缘的解析抗锯齿：像素中心到每条边的有符号距离 `d`，覆盖率取
/// `∏ clamp(d + 1/2, 0, 1)`（Skia `GrQuadPerEdgeAA` 外扩、内缩半像素后线性插值的覆盖率）。
struct EdgeAa {
    /// 每条边：单位法向 `(nx, ny)` 与偏移 `c`，内侧 `nx·x + ny·y + c > 0`。
    edges: [[f64; 3]; 4],
}

impl EdgeAa {
    fn new(quad: [[f64; 2]; 4]) -> Option<Self> {
        // 顶点顺序的有向面积决定内侧方向。
        let mut area = 0.;
        for i in 0..4 {
            let [x0, y0] = quad[i];
            let [x1, y1] = quad[(i + 1) % 4];
            area += x0 * y1 - x1 * y0;
        }
        if area == 0. || !area.is_finite() {
            return None;
        }
        let sign = area.signum();
        let mut edges = [[0.; 3]; 4];
        for (i, edge) in edges.iter_mut().enumerate() {
            let [x0, y0] = quad[i];
            let [x1, y1] = quad[(i + 1) % 4];
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = (dx * dx + dy * dy).sqrt();
            if len == 0. {
                // 退化的边不约束覆盖率。
                *edge = [0., 0., 1.];
                continue;
            }
            let (nx, ny) = (-dy * sign / len, dx * sign / len);
            *edge = [nx, ny, -(nx * x0 + ny * y0)];
        }
        Some(Self { edges })
    }

    fn coverage(&self, x: f64, y: f64) -> f64 {
        self.edges
            .iter()
            .map(|[nx, ny, c]| (nx * x + ny * y + c + 0.5).clamp(0., 1.))
            .product()
    }
}

/// 合成层内容的栅格化回调：`(局部命令, 局部视口 CSS px, 栅格比例)` → 透明画布。
pub(crate) type RenderLayer<'r> =
    dyn FnMut(&[Command], [f64; 2], f64) -> Result<Pixmap, String> + 'r;

/// 合成层：`device` 把分组的局部 CSS px 映射到设备像素（含 DPR 与外层的矢量变换）。
/// `render(局部命令, 局部视口 CSS px, 栅格比例)` 在透明画布上栅格化层内容。
pub(crate) fn composite_group(
    surface: &mut Pixmap,
    commands: &[Command],
    device: &Projective,
    dpr: f64,
    render: &mut RenderLayer<'_>,
) -> Result<(), String> {
    let Some(mut bounds) = content_bounds(commands) else {
        return Ok(());
    };
    // 不可逆的矩阵不产生可见内容（CSS Transforms 1 §6）。
    let Some(inverse) = projective_inverse(device) else {
        return Ok(());
    };
    let (sw, sh) = (f64::from(surface.width()), f64::from(surface.height()));
    let k = raster_scale(device, dpr);
    let area =
        |[x0, y0, x1, y1]: [f64; 4]| (x1.ceil() - x0.floor()) * (y1.ceil() - y0.floor()) * k * k;
    // 超出预算的层（透视下裁到 w = ε 的分组可以很大）先按 cc 只栅格化可见区域
    // （`visible_layer_rect`：画布经逆矩阵映射回局部、同样裁到 w ≥ ε）的做法收窄范围。
    if area(bounds) > MAX_GROUP_PIXELS {
        let canvas = Bounds {
            x: 0.,
            y: 0.,
            width: sw,
            height: sh,
        };
        let Some(visible) = projective_rect_bounds(&inverse, canvas) else {
            return Ok(());
        };
        let [x0, y0, x1, y1] = bounds;
        bounds = [
            x0.max(visible.x),
            y0.max(visible.y),
            x1.min(visible.x + visible.width),
            y1.min(visible.y + visible.height),
        ];
        if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
            return Ok(());
        }
    }
    let [x0, y0, x1, y1] = bounds;
    // cc 的层边界是局部坐标里的整数矩形；内容按理想比例栅格化。
    let (ox, oy) = (x0.floor(), y0.floor());
    let (lw, lh) = (x1.ceil() - ox, y1.ceil() - oy);
    let mut k = k;
    let area = lw * lh * k * k;
    if area > MAX_GROUP_PIXELS {
        k *= (MAX_GROUP_PIXELS / area).sqrt();
    }
    if lw <= 0. || lh <= 0. || (lw * k).round() < 1. || (lh * k).round() < 1. {
        return Ok(());
    }
    let local: Vec<Command> = commands
        .iter()
        .map(|c| map_axis(c, [1., 1., -ox, -oy]))
        .collect();
    let layer = render(&local, [lw, lh], k)?;
    let (tw, th) = (f64::from(layer.width()), f64::from(layer.height()));
    // 纹素 → 局部 CSS px → 设备像素，以及它的逆。
    let to_device = projective_mul(
        device,
        &projective_mul(&translation(ox, oy), &scaling(1. / k, 1. / k)),
    );
    let to_layer = projective_mul(
        &projective_mul(&scaling(k, k), &translation(-ox, -oy)),
        &inverse,
    );
    let quad = [[0., 0.], [tw, 0.], [tw, th], [0., th]].map(|[x, y]| map(&to_device, x, y));
    // 四角都在投影中心前方时用四边形的包围盒与边缘抗锯齿；否则扫描整张画布，按纹理范围取舍。
    let (range, aa) = match quad {
        [Some(a), Some(b), Some(c), Some(d)] => {
            let pts = [a, b, c, d];
            let xs = pts.iter().map(|p| p[0]);
            let ys = pts.iter().map(|p| p[1]);
            (
                [
                    (xs.clone().fold(f64::INFINITY, f64::min) - 1.)
                        .floor()
                        .max(0.),
                    (ys.clone().fold(f64::INFINITY, f64::min) - 1.)
                        .floor()
                        .max(0.),
                    (xs.fold(f64::NEG_INFINITY, f64::max) + 1.).ceil().min(sw),
                    (ys.fold(f64::NEG_INFINITY, f64::max) + 1.).ceil().min(sh),
                ],
                EdgeAa::new(pts),
            )
        }
        _ => ([0., 0., sw, sh], None),
    };
    let width = surface.width() as usize;
    let data = surface.data_mut();
    let (px0, py0, px1, py1) = (
        range[0].max(0.) as usize,
        range[1].max(0.) as usize,
        range[2].max(0.) as usize,
        range[3].max(0.) as usize,
    );
    for py in py0..py1 {
        for px in px0..px1 {
            let (cx, cy) = (px as f64 + 0.5, py as f64 + 0.5);
            let Some([u, v]) = map(&to_layer, cx, cy) else {
                continue;
            };
            let coverage = match &aa {
                Some(aa) => aa.coverage(cx, cy),
                None if (0. ..=tw).contains(&u) && (0. ..=th).contains(&v) => 1.,
                None => 0.,
            };
            if coverage <= 0. {
                continue;
            }
            // 双线性与图片平铺共用 images::sampling::bilinear（瓦片纹理夹边）。
            let s = crate::images::sampling::bilinear_clamp(&layer, u, v).map(|c| c * coverage);
            let alpha = s[3];
            if alpha <= 0. {
                continue;
            }
            let i = (py * width + px) * 4;
            let inverse_alpha = 1. - alpha / 255.;
            for c in 0..4 {
                let value = s[c] + f64::from(data[i + c]) * inverse_alpha;
                data[i + c] = value.round().clamp(0., 255.) as u8;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Frame, SCHEMA};

    fn frame(commands: Vec<Command>) -> Frame {
        Frame {
            schema: SCHEMA.into(),
            viewport: [20., 20.],
            dpr: 1.,
            fonts: Vec::new(),
            images: Vec::new(),
            commands,
        }
    }

    fn square(x: f64, y: f64, size: f64) -> Command {
        Command::Box {
            rect: Bounds {
                x,
                y,
                width: size,
                height: size,
            },
            radii: [[0.; 2]; 4],
            widths: None,
            color: [0, 0, 0, 255],
            bleed: None,
            transformed: false,
            source: None,
        }
    }

    #[test]
    fn translation_group_matches_direct_drawing() {
        let fonts = crate::fonts::FontRegistry::new();
        let direct = crate::painter::draw(&frame(vec![square(6., 4., 8.)]), &fonts).unwrap();
        let grouped = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [1., 0., 4., 0., 1., 2., 0., 0., 1.],
                    layer: false,
                },
                square(2., 2., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(direct.data(), grouped.data());
    }

    #[test]
    fn singular_group_draws_nothing_and_unbalanced_group_errors() {
        let fonts = crate::fonts::FontRegistry::new();
        let blank = crate::painter::draw(&frame(vec![]), &fonts).unwrap();
        let singular = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [0., 0., 0., 0., 1., 0., 0., 0., 1.],
                    layer: false,
                },
                square(2., 2., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(blank.data(), singular.data());
        assert!(crate::painter::draw(
            &frame(vec![Command::PushTransform {
                matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
                layer: false,
            }]),
            &fonts,
        )
        .is_err());
    }

    #[test]
    fn quarter_turn_draws_in_place_like_the_rotated_geometry() {
        // 绕 (10, 8) 转 90°：8×8 方块正好落回同一组整像素，矢量绘制不经重采样，逐字节相同。
        let fonts = crate::fonts::FontRegistry::new();
        let direct = crate::painter::draw(&frame(vec![square(6., 4., 8.)]), &fonts).unwrap();
        let rotated = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [0., -1., 18., 1., 0., -2., 0., 0., 1.],
                    layer: false,
                },
                square(6., 4., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(direct.data(), rotated.data());
    }

    #[test]
    fn composited_translation_samples_texel_centers_exactly() {
        // 合成层：理想比例 1，纹素中心与像素中心重合，层边缘的解析抗锯齿在像素中心处为 0 或 1。
        let fonts = crate::fonts::FontRegistry::new();
        let direct = crate::painter::draw(&frame(vec![square(6., 4., 8.)]), &fonts).unwrap();
        let layered = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [1., 0., 4., 0., 1., 2., 0., 0., 1.],
                    layer: true,
                },
                square(2., 2., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(direct.data(), layered.data());
    }

    #[test]
    fn glyph_phase_rounds_to_the_nearest_quarter_pixel() {
        assert_eq!(glyph_phase(1.12), 1.);
        assert_eq!(glyph_phase(1.13), 1.25);
        assert_eq!(glyph_phase(-0.13), -0.25);
    }

    #[test]
    fn perspective_group_partly_behind_the_viewer_keeps_its_visible_part() {
        // w = 1 − x/10：x > 10 的部分在投影中心后方。旧做法只要有一角 w ≤ 0 就整组排除。
        let commands = [
            Command::PushTransform {
                matrix: [1., 0., 0., 0., 1., 0., -0.1, 0., 1.],
                layer: true,
            },
            square(0., 0., 20.),
            Command::Pop,
        ];
        let [x0, y0, x1, y1] = content_bounds(&commands).unwrap();
        // 前方部分从原点开始，裁到 w = ε 处向 +x、+y 延伸到很远。
        assert_eq!([x0, y0], [0., 0.]);
        assert!(x1 > 1.0e4 && y1 > 1.0e4);

        // 套在合成层里绘制：外层范围很大，按可见区域收窄后照常画出前方部分（此前整层为空）。
        let fonts = crate::fonts::FontRegistry::new();
        let mut nested = vec![Command::PushTransform {
            matrix: PROJECTIVE_IDENTITY,
            layer: true,
        }];
        nested.extend(commands);
        nested.push(Command::Pop);
        let out = crate::painter::draw(&frame(nested), &fonts).unwrap();
        // 局部 (2, 2) 处 w = 0.8，映射到设备 (2.5, 2.5)，在方块内。
        assert_eq!(out.pixel(2, 2).unwrap().red(), 0);
        assert_eq!(out.pixel(2, 2).unwrap().alpha(), 255);
    }

    #[test]
    fn axis_mapping_scales_geometry_per_axis() {
        let mapped = map_axis(
            &Command::Box {
                rect: Bounds {
                    x: 1.,
                    y: 2.,
                    width: 3.,
                    height: 4.,
                },
                radii: [[1., 2.]; 4],
                widths: Some([1., 2., 3., 4.]),
                color: [0; 4],
                bleed: None,
                transformed: false,
                source: None,
            },
            [2., 3., 5., 7.],
        );
        let Command::Box {
            rect,
            radii,
            widths,
            ..
        } = mapped
        else {
            unreachable!();
        };
        assert_eq!(
            [rect.x, rect.y, rect.width, rect.height],
            [7., 13., 6., 12.]
        );
        assert_eq!(radii, [[2., 6.]; 4]);
        assert_eq!(widths, Some([3., 4., 9., 8.]));
    }
}
