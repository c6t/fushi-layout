//! 位图字形（CBDT / sbix / EBDT）缩放进字形图，逐位复现 Chrome 158 的 Skia
//! `SkFontationsScalerContext::generateBitmapImage`。Linux 的 tiny-skia 绘制端与 windows-skia
//! 绘制端共用本模块，两端都不再调用 Skia 自己的 `drawImage`。
//!
//! 上游步骤：在清零的字形图画布上依次 `translate(-left, -top)`、`concat(剩余矩阵)`、
//! `translate(次像素)`、`translate(外层偏移)`、`scale(ppem / strike)`、`translate(图内偏移)`、
//! （sbix）`translate(0, -图高)`，然后 `drawImage(src, 0, 0, SkSamplingOptions(kLinear, kNearest))`。
//! Chrome 的 Skia 配置（`skia/BUILD.gn` 定义 `SK_ENABLE_LEGACY_SHADERCONTEXT`，编译带
//! `-ffp-contract=off`，光栅管线档位按全仓统一的 `fl_blur::pipeline::RASTER_PIPELINE_TIER`，
//! 规则见 docs/conformance.md「参考端光栅流水线的指令集档位」）下，这次 `drawImage` 按源图格式与矩阵落到
//! 以下实现（`SkBitmapDevice::drawImageRect` → `SkDraw::drawBitmap` → `SkBlitter::Choose`）：
//!
//! 1. PNG 源（N32）且平移为整数、缩放使边界取整后等于原尺寸：精灵拷贝（`SkTreatAsSprite`）；
//! 2. PNG 源、逆矩阵只有缩放平移：旧式着色器 `SkBitmapProcState`——32.32 定点坐标、16.16 打包、
//!    4 位双线性权重（`filter_scale` + `S32_alpha_D32_filter_DX`），全部是整数运算；
//! 3. PNG 源、90° 旋转（侧转文字）：x86 没有 `S32_alpha_D32_filter_DXDY`，改走光栅管线 lowp
//!    `bilerp_clamp_8888`——坐标量化成 16.16 定点、Q15 乘法（`mulhrs`）插值；
//! 4. A8 源（单色 strike）：A8 目标只能走光栅管线，通用双线性只有 highp 实现
//!    （`bilinear_setup` / `bilinear_nx…` / `accumulate`，HSW 档的 `mad` 是融合乘加）；
//!    逆矩阵为整数平移时 `tweak_sampling` 降为最近邻。
//!
//! 每条路径都先经 `SkMipmapAccessor` 按逆矩阵选最近的 mip 层（`SkMipmap::ComputeLevel` 的
//! `-log2(scale) - 0.5` 四舍五入），mip 层由 `SkMipmapHQDownSampler` 逐级生成：偶数边 2 抽头盒式、
//! 奇数边 1-2-1 三角、长度 1 的边 1 抽头，整数求和后右移截断。
//!
//! 确定性：采样与下采样是整数 / 定点运算；坐标矩阵沿用 Skia 自己的单精度运算，按 `SkM44`、
//! `SkMatrix` 与各管线阶段的运算顺序逐个标量求值（不用 SIMD，加乘分开舍入；只有 highp 阶段的
//! `mad` 调 `fl_blur::pipeline::mad`，按统一档位决定是否融合乘加），IEEE 基本运算在各平台逐位相同。
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/ports/SkTypeface_fontations.cpp
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/core/SkBitmapProcState.cpp
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/opts/SkRasterPipeline_opts.h

use crate::bitmap_glyph::{BitmapGlyph, Metrics, Pixels};
use crate::images::skia_bitmap::{ceil2int, draw_image, floor2int, Mat, Raster};

/// 缩放好的字形图。`left` / `top` 相对字形原点（设备像素）。
pub(crate) struct GlyphImage {
    pub(crate) left: i32,
    pub(crate) top: i32,
    /// 每行像素数；行数由 `pixels.len()` 与每像素字节数（`argb` 时 4，否则 1）得出。
    pub(crate) width: usize,
    /// `true`：预乘 RGBA（PNG 源，`kARGB32_Format`）；`false`：A8 覆盖率（单色 strike）。
    pub(crate) argb: bool,
    pub(crate) pixels: Vec<u8>,
}

/// `generateMetrics` + `generateBitmapImage`：字号 `ppem`（`fScale.y()`）、剩余矩阵
/// `remaining`（x' = m0·x + m2·y，y' = m1·x + m3·y）与次像素平移 `offset` 下的字形图。
/// 源图无法解码或字形图为空时返回 `None`。
pub(crate) fn render(
    glyph: &BitmapGlyph<'_>,
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
) -> Option<GlyphImage> {
    let source = decode(&glyph.pixels)?;
    let [left, top, right, bottom] = bounds(
        &glyph.metrics,
        (source.width, source.height),
        ppem,
        upem,
        remaining,
        offset,
    )?;
    let width = usize::try_from(i64::from(right) - i64::from(left)).ok()?;
    let height = usize::try_from(i64::from(bottom) - i64::from(top)).ok()?;
    // SkGlyph 的宽高是 16 位；再大的字形 Chrome 改走路径 / drawable，不在本模块范围。
    if width > usize::from(u16::MAX) || height > usize::from(u16::MAX) {
        return None;
    }
    let ctm = canvas_matrix(
        &glyph.metrics,
        source.height,
        ppem,
        upem,
        remaining,
        offset,
        [left, top],
    );
    let pixels = draw_image(&source, &ctm, width, height);
    Some(GlyphImage {
        left,
        top,
        width,
        argb: source.bpp == 4,
        pixels,
    })
}

/// 字号 `ppem`、恒等剩余矩阵、无次像素平移时位图字形的整数顶边（竖排原点用）。
pub(crate) fn top(glyph: &BitmapGlyph<'_>, ppem: f32, upem: u16) -> Option<f32> {
    let size = match &glyph.pixels {
        Pixels::Png(data) => png_size(data)?,
        Pixels::Alpha { width, height, .. } => (*width as usize, *height as usize),
    };
    let [_, top, _, _] = bounds(&glyph.metrics, size, ppem, upem, [1., 0., 0., 1.], [0., 0.])?;
    Some(top as f32)
}

/// 源图解码：PNG 按 Chrome 的 Rust PNG 解码器出 N32 预乘：调色板 / 灰度展开、16 位取高字节，
/// 预乘 `(c·a + 127) / 255`（`RGBA_to_rgbA`，与 tiny-skia 的 `premultiply_u8` 逐值相同）；
/// 解码到图像自身的色彩空间，不做色彩转换。A8 strike 原样取覆盖率。
fn decode(pixels: &Pixels<'_>) -> Option<Raster> {
    match pixels {
        Pixels::Png(data) => {
            let pixmap = tiny_skia::Pixmap::decode_png(data).ok()?;
            Some(Raster {
                width: pixmap.width() as usize,
                height: pixmap.height() as usize,
                bpp: 4,
                pixels: pixmap.take(),
            })
        }
        Pixels::Alpha {
            data,
            width,
            height,
        } => {
            let (width, height) = (*width as usize, *height as usize);
            (width > 0 && height > 0 && data.len() >= width * height).then(|| Raster {
                width,
                height,
                bpp: 1,
                pixels: data[..width * height].to_vec(),
            })
        }
    }
}

/// `SkImages::DeferredFromEncodedData` 只读 PNG 头就得到尺寸（IHDR 的宽高）。
/// 不要求 IHDR 声明长度为 13：Chrome 的 Rust PNG 解码器（png crate `parse_ihdr`）只按需读 13 字节。
fn png_size(data: &[u8]) -> Option<(usize, usize)> {
    let h = crate::images::png_ihdr(data)?;
    (h.width > 0 && h.height > 0).then_some((h.width as usize, h.height as usize))
}

/// `SkCanvas` 的当前矩阵（`SkM44`）。只保留 2D 仿射分量，运算顺序照 `SkM44` 的列向量求值：
/// a = fMat[0]、b = fMat[1]、c = fMat[4]、d = fMat[5]、tx = fMat[12]、ty = fMat[13]。
#[derive(Clone, Copy)]
struct Ctm {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    tx: f32,
    ty: f32,
}

impl Ctm {
    const IDENTITY: Ctm = Ctm {
        a: 1.,
        b: 0.,
        c: 0.,
        d: 1.,
        tx: 0.,
        ty: 0.,
    };

    /// `SkCanvas::translate` → `SkM44::preTranslate(x, y, 0)`：`c0·x + (c1·y + (c2·0 + c3))`。
    fn translate(&mut self, x: f32, y: f32) {
        if x == 0. && y == 0. {
            return;
        }
        self.tx = self.a * x + (self.c * y + (0. * 0. + self.tx));
        self.ty = self.b * x + (self.d * y + (0. * 0. + self.ty));
    }

    /// `SkCanvas::scale` → `SkM44::preScale(x, y)`。
    fn scale(&mut self, x: f32, y: f32) {
        if x == 1. && y == 1. {
            return;
        }
        self.a *= x;
        self.b *= x;
        self.c *= y;
        self.d *= y;
    }

    /// `SkCanvas::concat(SkMatrix)` → `SkM44::setConcat(*this, SkM44(m))`：
    /// 新列 = `c0·r0 + (c1·r1 + (c2·r2 + c3·r3))`，r 为 m 的 4×4 列。
    fn concat(&mut self, m: &Mat) {
        if m.is_identity() {
            return;
        }
        let Ctm { a, b, c, d, tx, ty } = *self;
        // c2 的前两行恒为 0，c3 = (tx, ty, 0, 1)。
        let column = |r0: f32, r1: f32, r3: f32| {
            (
                a * r0 + (c * r1 + (0. * 0. + tx * r3)),
                b * r0 + (d * r1 + (0. * 0. + ty * r3)),
            )
        };
        let (na, nb) = column(m.sx, m.ky, 0.);
        let (nc, nd) = column(m.kx, m.sy, 0.);
        let (ntx, nty) = column(m.tx, m.ty, 1.);
        *self = Ctm {
            a: na,
            b: nb,
            c: nc,
            d: nd,
            tx: ntx,
            ty: nty,
        };
    }

    /// `SkM44::asM33`。
    fn as_mat(&self) -> Mat {
        Mat {
            sx: self.a,
            kx: self.c,
            tx: self.tx,
            ky: self.b,
            sy: self.d,
            ty: self.ty,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// generateMetrics / generateBitmapImage 的矩阵
// ---------------------------------------------------------------------------------------------

/// `generateMetrics` 的位图分支：剩余矩阵 · 外层偏移 · 缩放 · 图内偏移 · sbix 左下角原点，
/// 后乘次像素平移，映射源图矩形后 `roundOut`。
fn bounds(
    m: &Metrics,
    (width, height): (usize, usize),
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
) -> Option<[i32; 4]> {
    if upem == 0 || m.ppem_y <= 0. {
        return None;
    }
    let image_to_size = ppem / m.ppem_y;
    let units_to_size = ppem / f32::from(upem);
    let mut matrix = Mat::remaining(remaining);
    matrix.pre_translate(m.bearing_x * units_to_size, -m.bearing_y * units_to_size);
    matrix.pre_scale(image_to_size, image_to_size);
    matrix.pre_translate(m.inner_bearing_x, -m.inner_bearing_y);
    let height_adjustment = if m.origin_bottom_left {
        height as f32
    } else {
        0.
    };
    matrix.pre_translate(0., -height_adjustment);
    matrix.post_translate(offset[0], offset[1]);
    let r = matrix.map_rect([0., 0., width as f32, height as f32]);
    let b = [
        floor2int(r[0]),
        floor2int(r[1]),
        ceil2int(r[2]),
        ceil2int(r[3]),
    ];
    (b[0] < b[2] && b[1] < b[3]).then_some(b)
}

/// `generateBitmapImage` 画源图时的画布矩阵（`SkCanvas` 依次调用 translate / concat / scale）。
fn canvas_matrix(
    m: &Metrics,
    height: usize,
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
    [left, top]: [i32; 2],
) -> Mat {
    let mut ctm = Ctm::IDENTITY;
    ctm.translate(-(left as f32), -(top as f32));
    ctm.translate(offset[0], offset[1]);
    ctm.concat(&Mat::remaining(remaining));
    let image_to_size = ppem / m.ppem_y;
    let units_to_size = ppem / f32::from(upem);
    ctm.translate(m.bearing_x * units_to_size, -m.bearing_y * units_to_size);
    ctm.scale(image_to_size, image_to_size);
    ctm.translate(m.inner_bearing_x, -m.inner_bearing_y);
    let height_adjustment = if m.origin_bottom_left {
        height as f32
    } else {
        0.
    };
    ctm.translate(0., -height_adjustment);
    ctm.as_mat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_bounds_follow_strike_scale() {
        // 20 ppem 的 20×20 图画到 10 ppem：缩放 0.5，图内偏移 y = 10 → 顶边 -5。
        let metrics = Metrics {
            inner_bearing_y: 10.,
            ppem_y: 20.,
            ..Metrics::default()
        };
        let glyph = BitmapGlyph {
            pixels: Pixels::Alpha {
                data: vec![255; 400],
                width: 20,
                height: 20,
            },
            metrics,
        };
        assert_eq!(top(&glyph, 10., 1000), Some(-5.));
        let image = render(&glyph, 10., 1000, [1., 0., 0., 1.], [0., 0.]).unwrap();
        assert_eq!(
            (
                image.left,
                image.top,
                image.width,
                image.pixels.len() / image.width
            ),
            (0, -5, 10, 10)
        );
        assert!(!image.argb);
        assert!(image.pixels.iter().all(|&a| a == 255));
    }

    #[test]
    fn subpixel_offset_aligns_with_bounds_under_rotation_and_non_uniform_scale() {
        let glyph = BitmapGlyph {
            pixels: Pixels::Alpha {
                data: vec![255; 16 * 16],
                width: 16,
                height: 16,
            },
            metrics: Metrics {
                ppem_y: 16.,
                ..Metrics::default()
            },
        };
        // 90° 侧转 + 次像素偏移：canvas_matrix 与 bounds 的平移顺序一致，源图完整落在输出位图内。
        let rotated = render(&glyph, 16., 1000, [0., 1., -1., 0.], [0.75, 0.25]).unwrap();
        let rot_cov: u64 = rotated.pixels.iter().map(|&a| u64::from(a)).sum();
        assert!(
            rot_cov >= 255 * 14 * 14,
            "90° 侧转位图覆盖量过低，疑似偏移错位裁剪：{rot_cov}"
        );

        // 非等比缩放 + 次像素偏移：水平压缩 0.5 时总墨迹应接近 8×16 像素。
        let scaled = render(&glyph, 16., 1000, [0.5, 0., 0., 1.], [0.75, 0.25]).unwrap();
        let scaled_cov: u64 = scaled.pixels.iter().map(|&a| u64::from(a)).sum();
        assert!(
            scaled_cov >= 255 * 7 * 14,
            "非等比缩放位图覆盖量过低，疑似偏移错位裁剪：{scaled_cov}"
        );
    }
}
