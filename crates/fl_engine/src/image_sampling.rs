//! 图片缩放采样。两个绘制端共用同一份决策：先按 Blink 与 cc 的规则把
//! `image-rendering` 换算成实际采样方式和 mip 层，再由各端执行。
//! 以下规则逐条对照 Chromium 158（refs/branch-heads/8127）源码核实：
//!
//! - Blink `ComputedStyle::GetInterpolationQuality`：`pixelated` 与 `crisp-edges` 为 None，
//!   `-webkit-optimize-contrast` 为 Low，其余为桌面默认的 High；
//!   `GraphicsContext::ComputeFilterQuality` 对惰性解码的位图取 min(默认, 样式质量)。
//! - Blink 位图都是惰性解码图（`PaintImage::IsLazyGenerated`），软件光栅经
//!   `PlaybackImageProvider` 一律走 cc `SoftwareImageDecodeCache`。
//!   `CacheKey::FromDrawImage` 只区分是否最近邻（质量为 None）：
//!   目标尺寸为 `SkScalarRoundToInt(|整数源矩形 × 缩放|)`（四舍五入，不是向上取整），
//!   `MipMapUtil::GetLevelForSize` 选层；最近邻或层为 0 时用原图（kOriginal），
//!   否则把整数源子图以 kMedium（双线性 + 最近 mip 层）`scalePixels` 到
//!   `GetSizeForLevel` 尺寸（kSubrectAndScale）。
//! - `GetDecodedFilterQuality`：解码结果只用 None 或 Low 绘制，
//!   `FilterQualityToSkSamplingOptions(kLow)` 为双线性、无 mip。因此软件光栅里放大也是双线性，
//!   High 的 Catmull-Rom 不会出现（旧版 cc 的「放大保留 High、缩小降 Medium」已在新版移除）。
//! - `MipMapUtil` 的各层尺寸是向上取整的 `(size + 2^level − 1) >> level`（至少 1），
//!   与 Skia `SkMipmap` 的向下取整不同。
//! - 自然尺寸、整数设备坐标时变换只是整数平移，Skia 图像着色器把双线性降为最近邻
//!   （Blink `ImagePainter` 已把目标矩形对齐到设备像素）。
//!
//! 两个绘制端共用同一份预缩放 [`scale_pixels`]：它是 `SkPixmap::scalePixels(kLinear, kNearest)`
//! 在 Chrome 的 Skia 配置下的逐位移植（N32 源、kSrc、旧式着色器 `SkBitmapProcState`，见
//! [`super::skia_bitmap`]），windows-skia 下的单测用真实 Skia 逐位对比。可移植端的 [`draw`] 对
//! 无平铺的双线性绘制同样按 `SkBitmapDevice::drawImageRect`（drawBitmap / 着色器两条路径）与旧式
//! SrcOver 混合逐位移植；平铺与最近邻仍是确定性的近似实现（见各函数说明）。双线性的浮点公式
//! [`bilinear`] 全仓只此一份（合成层的重采样也用它）。
//!
//! 参考：
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/cc/tiles/software_image_decode_cache_utils.cc
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/cc/tiles/software_image_decode_cache.cc
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/cc/tiles/mipmap_util.cc
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/cc/paint/paint_flags.cc
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/cc/paint/paint_op.cc
//! https://github.com/google/skia/blob/main/src/core/SkMipmap.cpp

use super::skia_bitmap::{self, Blit, Mat, Raster, Shading};
use crate::fragments::Rect;
use crate::frame::Interpolation;
use std::borrow::Cow;
use tiny_skia::Pixmap;

/// 实际采样滤镜。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Linear,
}

/// 一次绘制的采样计划：先取第 `mip_level` 层（0 为原图），再用 `filter` 采样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub filter: Filter,
    pub mip_level: u32,
}

/// `src` 是源矩形在图片自然坐标中的尺寸，`dst` 是目标在设备像素中的尺寸。
pub fn plan(quality: Interpolation, src: [f64; 2], dst: [f64; 2]) -> Plan {
    let original = |filter| Plan {
        filter,
        mip_level: 0,
    };
    let valid = src.iter().chain(&dst).all(|v| v.is_finite() && *v > 0.);
    if !valid || quality == Interpolation::None {
        // is_nearest_neighbor：原图 + 最近邻。
        return original(Filter::Nearest);
    }
    // 自然尺寸绘制时没有缩放，Skia 对整数平移把双线性退化为最近邻。
    if src == dst {
        return original(Filter::Nearest);
    }
    // Default 与 Low 在软件解码缓存里等价：都按 mip 层预缩放后以双线性绘制。
    // DrawImage::scale 是 float 矩阵分解出的缩放；目标尺寸按 SkScalarRoundToInt 四舍五入。
    let src_px = src.map(|v| v.ceil().max(1.) as u32);
    let scale = [(dst[0] / src[0]) as f32, (dst[1] / src[1]) as f32];
    let target = [0, 1].map(|i| round_to_int(src_px[i] as f32 * scale[i]));
    if target.contains(&0) {
        // 目标为空：cc 跳过解码，这里按原图绘制（结果本就不可见）。
        return original(Filter::Linear);
    }
    Plan {
        filter: Filter::Linear,
        mip_level: level_for_size(src_px, [target[0] as u32, target[1] as u32]),
    }
}

/// Skia `SkScalarRoundToInt`：float 上 `floor(x + 0.5)` 后饱和到 int。
fn round_to_int(x: f32) -> i64 {
    let r = (x + 0.5).floor();
    if r.is_nan() {
        0
    } else {
        r.clamp(i32::MIN as f32, i32::MAX as f32) as i64
    }
}

/// cc `ScaleAxisToMipLevel`：`(size + 2^level − 1) >> level`，至少为 1（向上取整）。
fn scale_axis_to_mip_level(size: u32, level: u32) -> u32 {
    if level == 0 {
        return size;
    }
    if level >= 32 {
        return 1;
    }
    let base = (u64::from(size) + (1u64 << level) - 1).min(i32::MAX as u64);
    ((base >> level) as u32).max(1)
}

/// cc `MipMapUtil::GetLevelForSize`：总是取不小于目标的最低分辨率层，只缩小不放大。
pub fn level_for_size(src: [u32; 2], target: [u32; 2]) -> u32 {
    let [src_w, src_h] = src;
    let [target_w, target_h] = target;
    let (mut next_w, mut next_h) = (src_w, src_h);
    let mut level = 0;
    loop {
        let (mip_w, mip_h) = (next_w, next_h);
        if level >= 31 {
            return level;
        }
        next_w = scale_axis_to_mip_level(src_w, level + 1);
        next_h = scale_axis_to_mip_level(src_h, level + 1);
        if next_h < target_h || next_w < target_w {
            return level;
        }
        if mip_w == 1 && mip_h == 1 {
            return level;
        }
        level += 1;
    }
}

/// cc `MipMapUtil::GetSizeForLevel`（向上取整）。
pub fn size_for_level(src: [u32; 2], level: u32) -> [u32; 2] {
    src.map(|v| scale_axis_to_mip_level(v, level))
}

/// cc 解码缓存的预缩放：`SkPixmap::scalePixels(target, SkSamplingOptions(kLinear, kNearest))`。
/// Skia 把它画成 `drawPaint`：`SkImageShader`（两轴夹边、本地矩阵为
/// `SkMatrix::RectToRect(源边界, 目标边界)`）、混合模式 kSrc。Chrome 定义了
/// `SK_ENABLE_LEGACY_SHADERCONTEXT`，N32 目标走旧式着色器：`SkMipmapAccessor` 按逆矩阵选最近的
/// mip 层（`SkMipmapHQDownSampler` 逐级生成），再以 `SkBitmapProcState` 的 4 位权重双线性采样。
/// 尺寸不变时 Skia 直接拷贝像素。
pub fn scale_pixels(base: &Pixmap, target: [u32; 2]) -> Option<Pixmap> {
    scale_pixels_as(base, target, Shading::Chrome)
}

/// [`scale_pixels`] 的实现；`shading` 选旧式着色器（Chrome）或光栅管线（skia-safe 预编译包）。
fn scale_pixels_as(base: &Pixmap, target: [u32; 2], shading: Shading) -> Option<Pixmap> {
    let (bw, bh) = (base.width(), base.height());
    if target == [bw, bh] {
        return Some(base.clone());
    }
    if target.contains(&0) {
        return None;
    }
    // RectToRect（kFill）：sx = 目标宽 / 源宽（单精度），平移 0 − 0·sx = 0。
    let m = Mat::scale(target[0] as f32 / bw as f32, target[1] as f32 / bh as f32);
    let inv = m.invert()?;
    let src = raster(base);
    let (level, upper) = skia_bitmap::mip_level(&src, &inv);
    let level = level.as_ref().unwrap_or(&src);
    let (tw, th) = (target[0] as usize, target[1] as usize);
    let mut out = vec![0_u8; tw * th * 4];
    let fill = [0, 0, target[0] as i32, target[1] as i32];
    let inv = Mat::concat(&upper, &inv);
    // RectToRect 的逆矩阵只有缩放，定点范围由目标尺寸（≤ MAX_PIXELS）保证。
    match shading {
        Shading::Chrome => skia_bitmap::legacy_bitmap_proc(level, &inv, fill, &mut out, tw),
        Shading::Pipeline => skia_bitmap::lowp_bilerp_8888(level, &inv, fill, &mut out, tw),
    }
    Pixmap::from_vec(out, tiny_skia::IntSize::from_wh(target[0], target[1])?)
}

fn raster(image: &Pixmap) -> Raster {
    Raster {
        width: image.width() as usize,
        height: image.height() as usize,
        bpp: 4,
        pixels: image.data().to_vec(),
    }
}

/// 截取整数像素子图。越界部分按图片边界裁掉。
pub fn crop(image: &Pixmap, [x, y, w, h]: [u32; 4]) -> Option<Pixmap> {
    let x1 = x.checked_add(w)?.min(image.width());
    let y1 = y.checked_add(h)?.min(image.height());
    if x >= x1 || y >= y1 {
        return None;
    }
    let (cw, ch) = (x1 - x, y1 - y);
    let mut out = Pixmap::new(cw, ch)?;
    let stride = image.width() as usize * 4;
    let bytes = cw as usize * 4;
    for (row, dst) in out.data_mut().chunks_exact_mut(bytes).enumerate() {
        let start = (y as usize + row) * stride + x as usize * 4;
        dst.copy_from_slice(&image.data()[start..start + bytes]);
    }
    Some(out)
}

/// 源矩形取整到像素：子图必须是整数像素块，平铺时才会在子图内回绕。
pub fn pixel_source(source: [f64; 4], size: [u32; 2]) -> Option<[u32; 4]> {
    if source.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let x0 = source[0].round().clamp(0., f64::from(size[0]));
    let y0 = source[1].round().clamp(0., f64::from(size[1]));
    let x1 = (source[0] + source[2])
        .round()
        .clamp(0., f64::from(size[0]));
    let y1 = (source[1] + source[3])
        .round()
        .clamp(0., f64::from(size[1]));
    (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// 平铺参数（设备像素）。`tile` 为一个图块的左上与尺寸，图块步长为尺寸加 `gap`。
#[derive(Debug, Clone, Copy)]
pub struct Tiling {
    pub tile: [f64; 4],
    pub gap: [f64; 2],
}

/// 可移植端的确定性绘制。`image` 为预乘 RGBA；`src` 为源矩形（图片像素），
/// `dst` 为目标矩形（设备像素）。平铺时 `dst` 是铺满区域，源矩形映射到每个图块。
/// 不做抗锯齿，填充范围按 Skia `SkRect::round` 取整（与 drawImageRect / drawRect 相同）。
/// 无平铺的双线性绘制逐位移植 Skia（[`draw_image_rect`]）；平铺与最近邻按像素中心映射后用
/// [`bilinear`] / 最近邻取样，再按 div255 舍入做 source-over。
pub fn draw(
    target: &mut Pixmap,
    image: &Pixmap,
    src: [f64; 4],
    dst: [f64; 4],
    filter: Filter,
    tiling: Option<Tiling>,
) {
    let (tw, th) = (target.width() as i64, target.height() as i64);
    let [dx, dy, dw, dh] = dst;
    if !(dw > 0. && dh > 0. && src[2] > 0. && src[3] > 0.) {
        return;
    }
    if filter == Filter::Linear && tiling.is_none() {
        draw_image_rect(target, image, src, dst, Shading::Chrome);
        return;
    }
    // `SkRect::round`：像素 i 被填充当且仅当 round(左) ≤ i < round(右)。
    let first = |v: f64| (v + 0.5).floor();
    let x0 = first(dx).max(0.) as i64;
    let y0 = first(dy).max(0.) as i64;
    let x1 = (first(dx + dw).max(0.) as i64).min(tw);
    let y1 = (first(dy + dh).max(0.) as i64).min(th);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // 整图按原尺寸平移，像素中心恰好对齐。先裁剪再换算首地址，不为透明区域逐像素做浮点变换。
    if filter == Filter::Nearest
        && tiling.is_none()
        && src == [0., 0., dw, dh]
        && dw == f64::from(image.width())
        && dh == f64::from(image.height())
        && dx.fract() == 0.
        && dy.fract() == 0.
    {
        let len = (x1 - x0) as usize * 4;
        for y in y0..y1 {
            let from =
                ((y - dy as i64) as usize * image.width() as usize + (x0 - dx as i64) as usize) * 4;
            let to = (y as usize * tw as usize + x0 as usize) * 4;
            let input = &image.data()[from..from + len];
            let output = &mut target.data_mut()[to..to + len];
            for (s, d) in input.chunks_exact(4).zip(output.chunks_exact_mut(4)) {
                let a = s[3];
                blend_texel(d, [s[0].min(a), s[1].min(a), s[2].min(a), a]);
            }
        }
        return;
    }
    let sampler = Sampler::new(
        image,
        src,
        filter,
        tiling.is_some() && tiling_has_no_gap(tiling),
    );
    let width = target.width() as usize;
    let data = target.data_mut();
    for py in y0..y1 {
        let cy = py as f64 + 0.5;
        let Some(v) = map_axis(
            cy,
            dy,
            dh,
            src[1],
            src[3],
            tiling.map(|t| (t.tile[1], t.tile[3], t.gap[1])),
        ) else {
            continue;
        };
        for px in x0..x1 {
            let cx = px as f64 + 0.5;
            let Some(u) = map_axis(
                cx,
                dx,
                dw,
                src[0],
                src[2],
                tiling.map(|t| (t.tile[0], t.tile[2], t.gap[0])),
            ) else {
                continue;
            };
            let s = sampler.sample(u, v);
            let o = (py as usize * width + px as usize) * 4;
            blend_texel(&mut data[o..o + 4], s);
        }
    }
}

fn blend_texel(d: &mut [u8], s: [u8; 4]) {
    if s[3] == 0 {
        return;
    }
    if s[3] == 255 {
        d.copy_from_slice(&s);
        return;
    }
    // 预乘 source-over：d = s + d × (255 − sa) / 255，按 Skia div255 的舍入。
    let inv = 255 - u32::from(s[3]);
    for c in 0..4 {
        let prod = u32::from(d[c]) * inv + 128;
        let scaled = (prod + (prod >> 8)) >> 8;
        d[c] = (u32::from(s[c]) + scaled).min(255) as u8;
    }
}

/// `SkCanvas::drawImageRect(image, src, dst, SkSamplingOptions(kLinear), paint, kFast)` 在单位画布矩阵、
/// N32 设备上的逐位移植（`SkBitmapDevice::drawImageRect`）。矩形先按调用方（`skia_image.rs`）的
/// `SkRect::MakeXYWH` 换成单精度；矩阵为 `SkMatrix::RectToRectOrIdentity(src, dst)`。源矩形超出图片时
/// 先与图片求交，并用矩阵映射出新的目标矩形。源矩形是图片的子集时走着色器路径（夹边的整图着色器，
/// `drawRect(dst)`），否则走 `drawBitmap`（精灵拷贝或按映射后的图片矩形填充）。着色后按旧式
/// `S32A_Opaque_BlitRow32` 做 source-over：`d' = s + (d·(256 − sa)) >> 8`（落到光栅管线时按 lowp `div255`）。
fn draw_image_rect(
    target: &mut Pixmap,
    image: &Pixmap,
    src: [f64; 4],
    dst: [f64; 4],
    shading: Shading,
) {
    let ltrb = |r: [f64; 4]| {
        let (x, y) = (r[0] as f32, r[1] as f32);
        [x, y, x + r[2] as f32, y + r[3] as f32]
    };
    let full = [0., 0., image.width() as f32, image.height() as f32];
    let s = ltrb(src);
    let mut d = ltrb(dst);
    let (sw, sh) = (s[2] - s[0], s[3] - s[1]);
    let m = if sw > 0. && sh > 0. {
        let sx = (d[2] - d[0]) / sw;
        let sy = (d[3] - d[1]) / sh;
        Mat {
            sx,
            tx: d[0] - s[0] * sx,
            sy,
            ty: d[1] - s[1] * sy,
            ..Mat::IDENTITY
        }
    } else {
        Mat::IDENTITY
    };
    let contains = |a: [f32; 4], b: [f32; 4]| {
        a[0] < a[2] && a[1] < a[3] && a[0] <= b[0] && a[1] <= b[1] && a[2] >= b[2] && a[3] >= b[3]
    };
    let mut clipped = s;
    if !contains(full, s) {
        clipped = [
            s[0].max(0.),
            s[1].max(0.),
            s[2].min(full[2]),
            s[3].min(full[3]),
        ];
        if !(clipped[0] < clipped[2] && clipped[1] < clipped[3]) {
            return;
        }
        d = m.map_rect(clipped);
        if !d.iter().all(|v| v.is_finite()) {
            return;
        }
    }
    let (width, height) = (target.width() as usize, target.height() as usize);
    let mut shaded = vec![0_u8; width * height * 4];
    let bitmap = raster(image);
    let blit = if !contains(clipped, full) {
        skia_bitmap::shade_rect(&bitmap, &m, d, &mut shaded, width, height, shading)
    } else {
        skia_bitmap::shade_image(&bitmap, &m, &mut shaded, width, height, false, shading)
    };
    for (dp, sp) in target
        .data_mut()
        .chunks_exact_mut(4)
        .zip(shaded.chunks_exact(4))
    {
        for c in 0..4 {
            dp[c] = match blit {
                Blit::Legacy => {
                    let scale = 256 - u32::from(sp[3]);
                    (u32::from(sp[c]) + ((u32::from(dp[c]) * scale) >> 8)) as u8
                }
                // lowp `srcover`：`s + div255(d·(255 − sa))`，x86 的 `div255(v) = (v + 255) / 256`。
                Blit::Pipeline => {
                    let v = u32::from(dp[c]) * (255 - u32::from(sp[3]));
                    (u32::from(sp[c]) + v.div_ceil(256)) as u8
                }
            };
        }
    }
}

/// 双线性插值（Skia `kLinear` 的浮点公式，像素中心在 .5）：`texel(x, y)` 给出整数格点的预乘值，
/// 夹边或回绕由调用方决定；返回未舍入的结果。图片平铺与合成层的重采样共用这一份。
pub fn bilinear(texel: impl Fn(i64, i64) -> [f64; 4], u: f64, v: f64) -> [f64; 4] {
    let (u, v) = (u - 0.5, v - 0.5);
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let (a, b, c, d) = (
        texel(x0, y0),
        texel(x0 + 1, y0),
        texel(x0, y0 + 1),
        texel(x0 + 1, y0 + 1),
    );
    [0, 1, 2, 3]
        .map(|k| (a[k] * (1. - fx) + b[k] * fx) * (1. - fy) + (c[k] * (1. - fx) + d[k] * fx) * fy)
}

/// 夹边取样的 [`bilinear`]。
///
/// 坐标先在浮点域夹到 `[−1, 尺寸 + 1]`（Skia `ix_and_ptr` 的 `clamp_ex` 先夹后取整）：有限坐标的
/// 结果不变，±∞ 不再在 [`bilinear`] 取整后 `+ 1` 溢出。
pub fn bilinear_clamp(src: &Pixmap, u: f64, v: f64) -> [f64; 4] {
    let (w, h) = (i64::from(src.width()), i64::from(src.height()));
    let u = u.clamp(-1., w as f64 + 1.);
    let v = v.clamp(-1., h as f64 + 1.);
    let data = src.data();
    bilinear(
        |x, y| {
            let (x, y) = (x.clamp(0, w - 1), y.clamp(0, h - 1));
            let i = ((y * w + x) * 4) as usize;
            [0, 1, 2, 3].map(|c| f64::from(data[i + c]))
        },
        u,
        v,
    )
}

fn tiling_has_no_gap(tiling: Option<Tiling>) -> bool {
    tiling.is_some_and(|t| t.gap == [0.; 2])
}

/// 把设备像素中心映射到源坐标。平铺时先求在图块内的局部坐标，落在间隙中返回 None。
fn map_axis(
    c: f64,
    start: f64,
    len: f64,
    src_start: f64,
    src_len: f64,
    tile: Option<(f64, f64, f64)>,
) -> Option<f64> {
    match tile {
        None => Some(src_start + (c - start) * src_len / len),
        Some((origin, size, gap)) => {
            if size.is_nan() || size <= 0. {
                return None;
            }
            let step = size + gap;
            let local = (c - origin).rem_euclid(step);
            if local < size {
                Some(src_start + local * src_len / size)
            } else {
                None
            }
        }
    }
}

struct Sampler<'a> {
    image: &'a Pixmap,
    /// 源矩形取整后的像素边界，采样邻点限制（或回绕）在其中。
    bounds: [i64; 4],
    filter: Filter,
    wrap: bool,
}

impl<'a> Sampler<'a> {
    fn new(image: &'a Pixmap, src: [f64; 4], filter: Filter, wrap: bool) -> Self {
        let (w, h) = (i64::from(image.width()), i64::from(image.height()));
        let x0 = (src[0].floor() as i64).clamp(0, w - 1);
        let y0 = (src[1].floor() as i64).clamp(0, h - 1);
        let x1 = ((src[0] + src[2]).ceil() as i64).clamp(x0 + 1, w);
        let y1 = ((src[1] + src[3]).ceil() as i64).clamp(y0 + 1, h);
        Self {
            image,
            bounds: if wrap { [x0, y0, x1, y1] } else { [0, 0, w, h] },
            filter,
            wrap,
        }
    }

    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let [x0, y0, x1, y1] = self.bounds;
        let fix = |v: i64, lo: i64, hi: i64| {
            if self.wrap {
                lo + (v - lo).rem_euclid(hi - lo)
            } else {
                v.clamp(lo, hi - 1)
            }
        };
        let (x, y) = (fix(x, x0, x1), fix(y, y0, y1));
        let o = (y as usize * self.image.width() as usize + x as usize) * 4;
        let p = &self.image.data()[o..o + 4];
        [p[0], p[1], p[2], p[3]].map(f32::from)
    }

    /// Skia 在浮点域里先平铺再取整（`SkRasterPipeline_opts.h` 的 `tile` / `exclusive_repeat` 与
    /// `ix_and_ptr` 里的 `clamp_ex`），坐标转成整数前一定落在图片范围内。这里同样先在浮点域处理：
    /// 回绕时把越出 `[lo, hi)` 的坐标按 `v − floor((v − lo) / n)·n` 折回（±∞ 得 NaN，与 Skia 的
    /// `exclusive_repeat` 一致）；夹边时夹到 `[lo − 1, hi + 1]`——两个抽头都落在边缘像素上，结果与
    /// 原坐标相同，但 ±∞ 不再在 `floor() as i64` 后 `+ 1` 溢出。NaN 原样保留，`as i64` 得 0，
    /// 权重为 NaN，量化后为透明（Skia `clamp_ex` 把 NaN 落到 0 号像素，权重同为 NaN）。
    fn tile(&self, v: f64, lo: i64, hi: i64) -> f64 {
        let (lo, hi) = (lo as f64, hi as f64);
        if self.wrap {
            if (lo..hi).contains(&v) {
                v
            } else {
                lo + (v - lo).rem_euclid(hi - lo)
            }
        } else {
            v.clamp(lo - 1., hi + 1.)
        }
    }

    fn sample(&self, u: f64, v: f64) -> [u8; 4] {
        let [x0, y0, x1, y1] = self.bounds;
        let (u, v) = (self.tile(u, x0, x1), self.tile(v, y0, y1));
        let acc = match self.filter {
            Filter::Nearest => self.texel(u.floor() as i64, v.floor() as i64),
            Filter::Linear => {
                bilinear(|x, y| self.texel(x, y).map(f64::from), u, v).map(|c| c as f32)
            }
        };
        // 量化：先夹住透明度，再把颜色限制在预乘范围内。按 Skia `to_unorm` 的 `max(0, v)` 写成
        // 比较式，NaN（非有限坐标得到的 NaN 权重）落到 0；`f32::clamp` 遇 NaN 上界会 panic。
        let pin = |v: f32, hi: f32| if v > 0. { v.min(hi) } else { 0. };
        let a = pin(acc[3].round_ties_even(), 255.);
        let mut px = [0u8; 4];
        for c in 0..3 {
            px[c] = pin(acc[c].round_ties_even(), a) as u8;
        }
        px[3] = a as u8;
        px
    }
}

/// 绘制前的准备结果，坐标均为设备像素（源矩形为所给位图的像素坐标）。
pub struct Prepared<'a> {
    pub bitmap: Cow<'a, Pixmap>,
    pub source: [f64; 4],
    pub dst: [f64; 4],
    pub filter: Filter,
    pub tiling: Option<Tiling>,
}

/// 两个绘制端共用的预处理：SVG 按目标倍率栅格化、平铺子图截取、按 cc 规则选 mip 层，
/// 并用 [`scale_pixels`]（`SkPixmap::scalePixels` 的逐位移植）做 kSubrectAndScale 预缩放。
/// `rect` 为绘制区域（平铺时为铺满区域），`tiling` 为 (单块矩形, 间隙)，均为 CSS px。
pub fn prepare<'a>(
    image: &'a super::Image,
    dpr: f64,
    rect: Rect,
    source: Option<Rect>,
    tiling: Option<(Rect, [f64; 2])>,
    quality: Interpolation,
) -> Result<Option<Prepared<'a>>, String> {
    let natural = image.natural_size();
    let src = source.map_or([0., 0., natural[0], natural[1]], |s| {
        [s.x, s.y, s.width, s.height]
    });
    let unit = tiling.map_or(rect, |(t, _)| t);
    let dst_unit = [unit.width * dpr, unit.height * dpr];
    if !(src[2] > 0.
        && src[3] > 0.
        && dst_unit[0] > 0.
        && dst_unit[1] > 0.
        && rect.width > 0.
        && rect.height > 0.)
    {
        return Ok(None);
    }
    // SVG 栅格化到接近目标的分辨率；面积受图片像素预算约束。
    let mut scale = (dst_unit[0] / src[2]).max(dst_unit[1] / src[3]);
    let area = natural[0] * natural[1] * scale * scale;
    let budget = super::MAX_PIXELS as f64;
    if area > budget {
        scale *= (budget / area).sqrt();
    }
    let (mut bitmap, k) = image.pixels(scale)?;
    let mut src_px = [src[0] * k[0], src[1] * k[1], src[2] * k[0], src[3] * k[1]];
    let whole = [
        0.,
        0.,
        f64::from(bitmap.width()),
        f64::from(bitmap.height()),
    ];
    // 平铺的子图必须是独立图像，块边缘只在子图内回绕。
    if tiling.is_some() && src_px != whole {
        let Some(px) = pixel_source(src_px, [bitmap.width(), bitmap.height()]) else {
            return Ok(None);
        };
        bitmap = Cow::Owned(crop(&bitmap, px).ok_or("图片子图截取失败")?);
        src_px = [0., 0., f64::from(px[2]), f64::from(px[3])];
    }
    let plan = plan(quality, [src_px[2], src_px[3]], dst_unit);
    if plan.mip_level > 0 {
        // cc kSubrectAndScale：先取包住源矩形的整数子图（GetSrcRect：roundOut 后夹进图片），
        // 再 scalePixels 到 GetSizeForLevel 尺寸；绘制时源矩形按 scale_adjustment 换算。
        let x0 = src_px[0].floor().max(0.);
        let y0 = src_px[1].floor().max(0.);
        let x1 = (src_px[0] + src_px[2])
            .ceil()
            .min(f64::from(bitmap.width()));
        let y1 = (src_px[1] + src_px[3])
            .ceil()
            .min(f64::from(bitmap.height()));
        if x1 <= x0 || y1 <= y0 {
            return Ok(None);
        }
        let sub = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        let base = if sub == [0, 0, bitmap.width(), bitmap.height()] {
            bitmap
        } else {
            Cow::Owned(crop(&bitmap, sub).ok_or("图片子图截取失败")?)
        };
        let size = size_for_level([base.width(), base.height()], plan.mip_level);
        let level = scale_pixels(&base, size).ok_or("生成 mip 层失败")?;
        let fx = f64::from(level.width()) / f64::from(base.width());
        let fy = f64::from(level.height()) / f64::from(base.height());
        src_px = [
            (src_px[0] - x0) * fx,
            (src_px[1] - y0) * fy,
            src_px[2] * fx,
            src_px[3] * fy,
        ];
        bitmap = Cow::Owned(level);
    }
    let px = |r: Rect| [r.x * dpr, r.y * dpr, r.width * dpr, r.height * dpr];
    Ok(Some(Prepared {
        bitmap,
        source: src_px,
        dst: px(rect),
        filter: plan.filter,
        tiling: tiling.map(|(t, g)| Tiling {
            tile: px(t),
            gap: [g[0] * dpr, g[1] * dpr],
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_axis_samples_only_inside_a_nonempty_tile() {
        let sample = |point, size| map_axis(point, 0., 20., 2., 8., Some((1., size, 2.)));
        assert_eq!(sample(1., 4.), Some(2.));
        assert_eq!(sample(3., 4.), Some(6.));
        assert_eq!(sample(5., 4.), None);
        assert_eq!(sample(7., 4.), Some(2.));
        assert_eq!(sample(f64::NAN, 4.), None);
        for size in [0., -1., f64::NAN] {
            assert_eq!(sample(1., size), None);
        }
    }

    #[test]
    fn non_finite_coordinates_tile_in_float_before_rounding() {
        // ±∞ 的采样坐标先在浮点域夹边 / 回绕，`floor() as i64 + 1` 不再溢出。
        let mut img = Pixmap::new(2, 1).unwrap();
        img.data_mut()
            .copy_from_slice(&[255, 0, 0, 255, 0, 0, 255, 255]);
        let right = [0., 0., 255., 255.];
        let left = [255., 0., 0., 255.];
        assert_eq!(bilinear_clamp(&img, f64::INFINITY, 0.5), right);
        assert_eq!(bilinear_clamp(&img, f64::NEG_INFINITY, 0.5), left);
        assert_eq!(bilinear_clamp(&img, 0.5, f64::INFINITY), left);
        assert!(bilinear_clamp(&img, f64::NAN, 0.5)
            .iter()
            .all(|c| c.is_nan()));
        for filter in [Filter::Nearest, Filter::Linear] {
            let clamp = Sampler::new(&img, [0., 0., 2., 1.], filter, false);
            assert_eq!(clamp.sample(f64::INFINITY, 0.5), [0, 0, 255, 255]);
            assert_eq!(clamp.sample(f64::NEG_INFINITY, 0.5), [255, 0, 0, 255]);
            assert_eq!(clamp.sample(f64::MAX, f64::MIN), [0, 0, 255, 255]);
            // Skia exclusive_repeat：±∞ 折回得 NaN；最近邻取 0 号像素，双线性权重为 NaN 得透明。
            let wrap = Sampler::new(&img, [0., 0., 2., 1.], filter, true);
            let nan = if filter == Filter::Nearest {
                [255, 0, 0, 255]
            } else {
                [0; 4]
            };
            assert_eq!(wrap.sample(f64::INFINITY, 0.5), nan);
            assert_eq!(wrap.sample(0.5, f64::NEG_INFINITY), nan);
            // 有限的越界坐标按整周期折回，结果与图块内的对应坐标相同。
            assert_eq!(wrap.sample(1e17, 0.5), wrap.sample(0., 0.5));
            assert_eq!(wrap.sample(-3.5, 0.5), wrap.sample(0.5, 0.5));
        }
    }

    #[test]
    fn plan_follows_cc_software_decode_cache() {
        let p = plan(Interpolation::Default, [100., 100.], [100., 100.]);
        assert_eq!(p.filter, Filter::Nearest);
        // 解码缓存只给出 None / Low：放大也是双线性。
        let p = plan(Interpolation::Default, [10., 10.], [40., 30.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 0));
        let p = plan(Interpolation::Default, [1000., 1000.], [300., 300.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 1));
        let p = plan(Interpolation::Default, [100., 100.], [80., 120.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 0));
        // -webkit-optimize-contrast（Low）同样走 mip 选层。
        let p = plan(Interpolation::Low, [1000., 1000.], [300., 300.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 1));
        let p = plan(Interpolation::None, [10., 10.], [40., 40.]);
        assert_eq!(p.filter, Filter::Nearest);
        // 目标尺寸四舍五入：100 × 0.2549 = 25.49 → 25，层 2 的尺寸 25 不小于目标，选层 2；
        // 若向上取整成 26 则只能选层 1。
        let p = plan(Interpolation::Default, [100., 100.], [25.49, 25.49]);
        assert_eq!(p.mip_level, 2);
    }

    #[test]
    fn mip_levels_use_cc_ceil_sizes() {
        assert_eq!(level_for_size([1000, 1000], [250, 250]), 2);
        assert_eq!(level_for_size([1000, 1000], [251, 251]), 1);
        // cc 各层尺寸向上取整：101 的第 1 层为 51（Skia 为 50）。
        assert_eq!(size_for_level([5, 3], 1), [3, 2]);
        assert_eq!(size_for_level([101, 1], 1), [51, 1]);
        assert_eq!(level_for_size([101, 101], [51, 51]), 1);
    }

    #[test]
    fn scale_pixels_exact_half_takes_the_skia_mip_level() {
        // 4×2 → 2×1：逆矩阵缩放 2，-log2(1/2) - 0.5 = 0.5 四舍五入到第 1 层（2×1，横向 (1, 1)、
        // 纵向 (1, 1) 盒式），层尺寸等于目标，4 位权重双线性在像素中心上退化为拷贝。
        let mut image = Pixmap::new(4, 2).unwrap();
        for (i, p) in image.data_mut().chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[(i * 30) as u8, 0, 0, 255]);
        }
        let scaled = scale_pixels(&image, [2, 1]).unwrap();
        // (0 + 30 + 120 + 150) >> 2 = 75，(60 + 90 + 180 + 210) >> 2 = 135。
        let red: Vec<u8> = scaled.data().chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(red, [75, 135]);
    }

    #[test]
    fn integer_translation_matches_nearest_sampling_and_clipping() {
        let mut source = Pixmap::new(17, 13).unwrap();
        for (i, p) in source.data_mut().chunks_exact_mut(4).enumerate() {
            let a = [0, 1, 63, 127, 196, 254, 255][i % 7];
            p.copy_from_slice(&[a, a / 2, (i as u8).min(a), a]);
        }
        let src = [0., 0., 17., 13.];
        let sampler = Sampler::new(&source, src, Filter::Nearest, false);
        for (dx, dy) in [(-19, -20), (-10, 0), (0, 0), (3, 5), (11, -7), (24, 22)] {
            let mut target = Pixmap::new(24, 22).unwrap();
            for p in target.data_mut().chunks_exact_mut(4) {
                p.copy_from_slice(&[49, 30, 96, 153]);
            }
            let mut expected = target.clone();
            for y in 0..22 {
                for x in 0..24 {
                    if (0..17).contains(&(x - dx)) && (0..13).contains(&(y - dy)) {
                        let s = sampler.sample(f64::from(x - dx) + 0.5, f64::from(y - dy) + 0.5);
                        let index = ((y * 24 + x) * 4) as usize;
                        for (d, v) in expected.data_mut()[index..index + 4].iter_mut().zip(s) {
                            *d = v + ((u32::from(*d) * (255 - u32::from(s[3])) + 127) / 255) as u8;
                        }
                    }
                }
            }
            draw(
                &mut target,
                &source,
                src,
                [f64::from(dx), f64::from(dy), 17., 13.],
                Filter::Nearest,
                None,
            );
            assert_eq!(target.data(), expected.data());
        }
    }

    #[test]
    fn linear_draw_uses_legacy_weights_and_src_over() {
        // 黑白两像素横向放大 2 倍：4 位权重 12/16 与 4/16，(255·64) >> 8 = 63（同 Skia 旧式着色器）。
        let mut image = Pixmap::new(2, 1).unwrap();
        image.data_mut()[..4].copy_from_slice(&[0, 0, 0, 255]);
        image.data_mut()[4..].copy_from_slice(&[255, 255, 255, 255]);
        let mut target = Pixmap::new(4, 1).unwrap();
        draw(
            &mut target,
            &image,
            [0., 0., 2., 1.],
            [0., 0., 4., 1.],
            Filter::Linear,
            None,
        );
        let red: Vec<u8> = target.data().chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(red, [0, 63, 191, 255]);
        // 半透明源在不透明底上：d' = s + (d·(256 − sa)) >> 8。
        let mut half = Pixmap::new(1, 1).unwrap();
        half.data_mut().copy_from_slice(&[64, 0, 0, 128]);
        let mut target = Pixmap::new(1, 1).unwrap();
        target.data_mut().copy_from_slice(&[0, 200, 0, 255]);
        draw(
            &mut target,
            &half,
            [0., 0., 1., 1.],
            [0., 0., 1., 1.],
            Filter::Linear,
            None,
        );
        assert_eq!(target.data(), [64, 100, 0, 255]);
    }

    #[test]
    fn nearest_tiling_wraps_and_leaves_gaps_transparent() {
        let mut image = Pixmap::new(2, 1).unwrap();
        image.data_mut()[..4].copy_from_slice(&[255, 0, 0, 255]);
        image.data_mut()[4..].copy_from_slice(&[0, 0, 255, 255]);
        let mut target = Pixmap::new(7, 1).unwrap();
        draw(
            &mut target,
            &image,
            [0., 0., 2., 1.],
            [0., 0., 7., 1.],
            Filter::Nearest,
            Some(Tiling {
                tile: [1., 0., 2., 1.],
                gap: [1., 0.],
            }),
        );
        let reds: Vec<u8> = target.data().chunks_exact(4).map(|p| p[0]).collect();
        let alphas: Vec<u8> = target.data().chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alphas, [0, 255, 255, 0, 255, 255, 0]);
        assert_eq!(reds, [0, 255, 0, 0, 255, 0, 0]);
    }

    /// 用真实 Skia（skia-safe，与 windows-skia 绘制端同一份预编译库）对同一位图做同样的
    /// 缩放与采样，逐字节对比。N32 像素按字节原样交给 Skia：所有运算逐通道独立，与通道顺序无关。
    ///
    /// skia-safe 的预编译包没有定义 `SK_ENABLE_LEGACY_SHADERCONTEXT`（`skia.lib` 里没有
    /// `SkImageShader::onMakeContext`），位图着色一律走光栅管线 lowp；Chrome 走旧式
    /// `SkBitmapProcState`。因此这里对照的是 [`Shading::Pipeline`] 档位：矩阵、mip 选层与
    /// HQ 下采样、填充取整、子图 / 越界源矩形的处理、精灵判定与两种混合都与 Chrome 档位共用同一份代码，
    /// 只有最内层的双线性核不同（旧式核由 `skia_bitmap` 的单测与位图字形像素对照覆盖）。
    #[cfg(all(windows, feature = "windows-skia"))]
    mod skia_exact {
        use super::*;
        use skia_safe::{
            canvas::SrcRectConstraint, images, surfaces, AlphaType, Data, FilterMode, ImageInfo,
            MipmapMode, Paint, Rect as SkRect, SamplingOptions,
        };

        /// 确定性的预乘像素：每 7 个像素有一个透明、每 3 个有一个不透明，其余半透明。
        fn pattern(w: u32, h: u32, seed: u32) -> Pixmap {
            let mut image = Pixmap::new(w, h).unwrap();
            let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
            for (i, p) in image.data_mut().chunks_exact_mut(4).enumerate() {
                let mut next = || {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (state >> 16) as u8
                };
                let a = match i % 7 {
                    0 => 0,
                    _ if i % 3 == 0 => 255,
                    _ => next() | 1,
                };
                for c in &mut p[..3] {
                    *c = (u32::from(next()) * u32::from(a) / 255) as u8;
                }
                p[3] = a;
            }
            image
        }

        fn info(w: u32, h: u32) -> ImageInfo {
            ImageInfo::new_n32((w as i32, h as i32), AlphaType::Premul, None)
        }

        fn skia_scale_pixels(base: &Pixmap, target: [u32; 2]) -> Vec<u8> {
            let src_info = info(base.width(), base.height());
            let mut src_bytes = base.data().to_vec();
            let src = skia_safe::Pixmap::new(&src_info, &mut src_bytes, src_info.min_row_bytes())
                .unwrap();
            let dst_info = info(target[0], target[1]);
            let mut out = vec![0_u8; (target[0] * target[1] * 4) as usize];
            let row_bytes = dst_info.min_row_bytes();
            let mut dst = skia_safe::Pixmap::new(&dst_info, &mut out, row_bytes).unwrap();
            let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Nearest);
            assert!(src.scale_pixels(&mut dst, sampling));
            drop(dst);
            out
        }

        #[test]
        fn scale_pixels_matches_skia_bit_for_bit() {
            let cases: [([u32; 2], [u32; 2]); 9] = [
                ([37, 23], [10, 7]),
                ([64, 64], [13, 13]),
                ([64, 64], [32, 32]),
                ([100, 1], [33, 1]),
                ([40, 40], [39, 21]),
                ([5, 3], [17, 11]),
                ([129, 77], [16, 9]),
                ([3, 300], [2, 41]),
                ([255, 256], [51, 64]),
            ];
            for (i, (size, target)) in cases.into_iter().enumerate() {
                let base = pattern(size[0], size[1], i as u32);
                let ours = scale_pixels_as(&base, target, Shading::Pipeline).unwrap();
                assert_eq!(
                    ours.data(),
                    skia_scale_pixels(&base, target).as_slice(),
                    "{size:?} → {target:?}"
                );
            }
        }

        fn skia_draw(background: &Pixmap, image: &Pixmap, src: [f64; 4], dst: [f64; 4]) -> Vec<u8> {
            let mut bytes = background.data().to_vec();
            let surface_info = info(background.width(), background.height());
            let mut surface = surfaces::wrap_pixels(&surface_info, &mut bytes, None, None).unwrap();
            let image_info = info(image.width(), image.height());
            let picture = images::raster_from_data(
                &image_info,
                Data::new_copy(image.data()),
                image_info.min_row_bytes(),
            )
            .unwrap();
            let rect =
                |r: [f64; 4]| SkRect::from_xywh(r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32);
            surface.canvas().draw_image_rect_with_sampling_options(
                &picture,
                Some((&rect(src), SrcRectConstraint::Fast)),
                rect(dst),
                SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
                &Paint::default(),
            );
            drop(surface);
            bytes
        }

        #[test]
        fn linear_draw_image_rect_matches_skia_bit_for_bit() {
            let image = pattern(13, 9, 7);
            let cases: [([f64; 4], [f64; 4]); 7] = [
                // 整图：放大、缩小、分数偏移、恰好半像素的边。
                ([0., 0., 13., 9.], [3.25, 2.5, 41.7, 30.1]),
                ([0., 0., 13., 9.], [10.5, 0.5, 7.3, 5.]),
                ([0., 0., 13., 9.], [4., 6., 13., 9.]),
                ([0., 0., 13., 9.], [4.4, 6.6, 13., 9.]),
                // 子图（快速约束 + 过滤 → 夹边的整图着色器）。
                ([2.5, 1., 6., 5.5], [1., 2., 30.5, 21.]),
                ([3., 2., 4., 4.], [0.75, 40.25, 9., 9.]),
                // 源矩形越出图片：先求交，再映射出新的目标矩形。
                ([-2., 4., 20., 8.], [5., 5., 40., 16.]),
            ];
            for (i, (src, dst)) in cases.into_iter().enumerate() {
                let background = pattern(64, 64, 100 + i as u32);
                let mut ours = background.clone();
                draw_image_rect(&mut ours, &image, src, dst, Shading::Pipeline);
                assert_eq!(
                    ours.data(),
                    skia_draw(&background, &image, src, dst).as_slice(),
                    "{src:?} → {dst:?}"
                );
            }
        }
    }
}
