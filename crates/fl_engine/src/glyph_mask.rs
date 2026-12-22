//! 按 Chrome Linux（Blink + Skia + Fontations）的文字蒙版管线绘制字形。
//!
//! 参考端是 Linux 上的 Chrome for Testing 158。网页字体（@font-face）经 Skia 的 Fontations 后端
//! （skrifa）取轮廓，Skia 自己把路径光栅化成蒙版，再由 CPU 光栅混合进画布。逐段对应的上游实现：
//!
//! - 渲染参数：Blink `WebFontRenderStyle::ApplyToSkFont` 在非全 hinting 时强制次像素定位，
//!   hinting 取系统（fontconfig 默认 hintslight）；无头模式按 DPR 1 查询，hinting 不因模拟 DPR 关闭；
//! - 轮廓（`SkTypeface_fontations.cpp` + `src/ports/fontations/src/hinting.rs`）：slight 对 glyf 字体
//!   强制 skrifa 自动 hinting，`Target::Smooth { mode: Light, symmetric_rendering: true }`，
//!   字号取矩阵分解（kVertical）后的 y 向缩放，其余变换作为剩余矩阵作用在路径上；
//!   这里直接依赖与 Chrome 158 相同版本的 skrifa 0.48.0（read-fonts 0.45.0），轮廓逐位相同；
//! - 字形缓存相位（`SkGlyphPositionRoundingSpec`）：横排 x 取 1/4 像素相位（先加 1/8 再向下取整），
//!   y 四舍五入到整像素；侧转文字两轴互换；次像素平移在剩余矩阵之后以浮点加到路径上；
//! - 蒙版格式（`SkScalerContext::MakeRecAndEffects`）：设备字号面积不超过 48² 且画在不透明画布上时
//!   用 LCD16，否则用 A8（Fontations 清掉了 kGenA8FromLCD）；
//! - 光栅化（`SkScalerContext::GenerateImageFromPath`）：LCD 先以 4 倍横向采样抗锯齿填充路径，
//!   再经 `pack4xHToMask` 的高斯 FIR 得到每像素 R、G、B；A8 直接抗锯齿填充；
//! - gamma（`SkMaskGamma`，Linux 上 `SK_GAMMA_EXPONENT=1.2`、`SK_GAMMA_CONTRAST=0.2`）：LCD 每通道
//!   按文字颜色分档查表后打包成 RGB565，A8 按亮度取一张表；
//! - 混合：LCD 按 `blend_lcd16(_opaque)` 以 5 位精度逐通道混合，A8 按 `blit_mask_d32_a8` 的
//!   `approxMulDiv255` 混合。
//!
//! Windows Chrome 并不全走 DirectWrite：Blink `WebFontTypefaceFactory` 把 CBDT/CBLC、COLRv1、sbix、
//! CFF2 与 avar2 网页字体交给同一个 Fontations 后端（见 `fontations_routed`）。这些字体在 windows-skia
//! 绘制端也经本模块出蒙版，只换两处平台参数（`Platform`）：
//!
//! - hinting：Windows 的 `FontPlatformData::CreateSkFont` 不调用 `setHinting`，保持 SkFont 默认的
//!   `kNormal`；Fontations 据此取 `SmoothMode::Normal` + `Engine::AutoFallback`（不强制自动 hinting）；
//! - gamma：Chromium `skia/BUILD.gn` 在 Windows 上定义 `SK_GAMMA_SRGB`、`SK_GAMMA_CONTRAST=1.0`，
//!   `gfx::FontRenderParams` 在没有 ClearType 调校注册表项时原样交给 `SkSurfaceProps`，即 sRGB 亮度曲线、对比度 1。

use crate::bitmap_glyph::BitmapGlyph;
use crate::display_list::PositionedGlyph;
use crate::frame::Linear;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Engine, GlyphStyles, HintingInstance, HintingMode, HintingOptions,
    OutlineGlyphCollection, OutlinePen, SmoothMode, Target,
};
use skrifa::raw::types::F2Dot14;
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

/// 字形光栅化平台参数：决定 Fontations 字形的 hinting、蒙版格式与文字 gamma / 对比度。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Platform {
    /// 出版级高精灰阶渲染：无微调线性轮廓（仅强制解释器字体保留 Strong）、纯 A8 灰阶抗锯齿、
    /// sRGB 2.4 线性光传递曲线与适度字干对比度（0.45）。
    Publication,
    /// fontconfig 默认 hintslight；`SK_GAMMA_EXPONENT=1.2`、`SK_GAMMA_CONTRAST=0.2`。
    Linux,
    /// SkFont 默认 `kNormal` hinting；`SK_GAMMA_SRGB`、`SK_GAMMA_CONTRAST=1.0`。
    /// 只有 windows-skia 绘制端构造，所以只在该 feature 下编译。
    #[cfg(feature = "windows-skia")]
    Windows,
}

impl Platform {
    #[inline]
    fn as_u8(self) -> u8 {
        match self {
            Platform::Publication => 0,
            Platform::Linux => 1,
            #[cfg(feature = "windows-skia")]
            Platform::Windows => 2,
        }
    }
}

/// `FL_GLYPH_CACHE=0` 关闭字形蒙版缓存（供确定性逐字节比对）。
#[inline]
fn glyph_cache_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("FL_GLYPH_CACHE").is_none_or(|v| v != "0"))
}

/// 预 gamma 字形覆盖率蒙版（颜色无关，只依赖字体字节、轴坐标、平台、字号、剩余矩阵与次像素相位）。
#[derive(Debug)]
pub(crate) enum CachedGlyphMask {
    Empty,
    A8 {
        bounds: [i32; 4],
        width: usize,
        data: Vec<u8>,
    },
    Lcd {
        bounds: [i32; 4],
        width: usize,
        data: Vec<[u8; 3]>,
    },
}

impl CachedGlyphMask {
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::A8 { data, .. } => data.capacity(),
            Self::Lcd { data, .. } => data.capacity() * 3,
        }
    }
}

/// 跨帧字形蒙版缓存键（挂在 [`crate::fonts::FaceCaches`] 上，按字体字节共享）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct GlyphMaskKey {
    pub(crate) face_index: u32,
    pub(crate) coords: Arc<[i16]>,
    pub(crate) platform: u8,
    pub(crate) ppem_bits: u32,
    pub(crate) remaining_bits: [u32; 4],
    pub(crate) glyph_id: u16,
    pub(crate) subpixel: u8,
    pub(crate) lcd: bool,
}

impl GlyphMaskKey {
    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.coords.len() * std::mem::size_of::<i16>()
    }
}

/// 跨帧直立竖排字形顶边修正缓存键。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct VerticalInkKey {
    pub(crate) face_index: u32,
    pub(crate) coords: Arc<[i16]>,
    pub(crate) platform: u8,
    pub(crate) css_size_bits: u32,
    pub(crate) glyph_id: u16,
}

/// 帧内 L1 字形蒙版缓存键（同一 `FaceState` 内字体、轴坐标与平台已固定）。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct LocalMaskKey {
    ppem_bits: u32,
    remaining_bits: [u32; 4],
    glyph_id: u16,
    subpixel: u8,
    lcd: bool,
}

/// `SkColorSpaceLuminance`：gamma 为 0 时是 sRGB 传递函数，否则是幂函数。
#[derive(Clone, Copy)]
enum Luminance {
    Power(f32),
    Srgb,
}

impl Luminance {
    fn to_luma(self, v: f32) -> f32 {
        match self {
            Luminance::Power(g) => libm::powf(v, g),
            Luminance::Srgb => {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    libm::powf((v + 0.055) / 1.055, 2.4)
                }
            }
        }
    }

    fn luma_inverse(self, v: f32) -> f32 {
        match self {
            Luminance::Power(g) => libm::powf(v, 1. / g),
            Luminance::Srgb => {
                if v <= 0.0031308 {
                    v * 12.92
                } else {
                    1.055 * libm::powf(v, 1. / 2.4) - 0.055
                }
            }
        }
    }
}

/// `SkTMaskGamma<3,3,3>`：8 张按亮度分档的校正表（`SkTMaskGamma_build_correcting_lut`）。
fn mask_gamma(platform: Platform) -> &'static [[u8; 256]; 8] {
    static PUBLICATION: OnceLock<[[u8; 256]; 8]> = OnceLock::new();
    static LINUX: OnceLock<[[u8; 256]; 8]> = OnceLock::new();
    #[cfg(feature = "windows-skia")]
    static WINDOWS: OnceLock<[[u8; 256]; 8]> = OnceLock::new();
    // SkScalerContextRec 以内部定点保存：gamma 取 floor(g × 64) / 64（0 仍是 0，即 sRGB），
    // 对比度取 round(c × 255) / 255。
    let contrast_of = |c: f32| ((c * 255. + 0.5) as u8) as f32 / 255.;
    match platform {
        Platform::Publication => {
            PUBLICATION.get_or_init(|| build_mask_gamma(Luminance::Srgb, contrast_of(0.45)))
        }
        Platform::Linux => LINUX.get_or_init(|| {
            let gamma = ((1.2_f32 * 64.) as u8) as f32 / 64.;
            build_mask_gamma(Luminance::Power(gamma), contrast_of(0.2))
        }),
        #[cfg(feature = "windows-skia")]
        Platform::Windows => {
            WINDOWS.get_or_init(|| build_mask_gamma(Luminance::Srgb, contrast_of(1.0)))
        }
    }
}

/// 只在覆盖率中段改变字干，空白与实心像素保持不变。小字号反白字减轻光晕，
/// 电子纸提高暗色笔画覆盖率。使用原始蒙版缓存，设备参数不进入字形几何。
fn stem_lut(base: &[u8; 256], ppem: f32, luminance: u32, paper: bool) -> [u8; 256] {
    let small = ((36. - ppem) / 24.).clamp(0., 1.);
    let light = luminance as f32 / 255.;
    let gain = if paper {
        0.32 * (1. - light) - 0.08 * light
    } else {
        0.09 * (1. - light) - 0.18 * light
    };
    base.map(|value| {
        let a = f32::from(value) / 255.;
        ((a + small * gain * a * (1. - a)) * 255. + 0.5) as u8
    })
}

fn build_mask_gamma(space: Luminance, contrast: f32) -> [[u8; 256]; 8] {
    let to_luma = |v: f32| space.to_luma(v);
    let from_luma = |v: f32| space.luma_inverse(v);
    let round = |v: f32| libm::floorf(v + 0.5) as i32;
    let mut tables = [[0_u8; 256]; 8];
    for (i, table) in tables.iter_mut().enumerate() {
        let i = i as u32;
        let lum = (i << 5) | (i << 2) | (i >> 1);
        let src = lum as f32 / 255.;
        let lin_src = to_luma(src);
        let dst = 1. - src;
        let lin_dst = to_luma(dst);
        let adjusted = contrast * lin_dst;
        for (j, slot) in table.iter_mut().enumerate() {
            let raw = j as f32 / 255.;
            let srca = raw + (1. - raw) * adjusted * raw;
            let value = if (src - dst).abs() < 1. / 256. {
                round(255. * srca)
            } else {
                let dsta = 1. - srca;
                let lin_out = lin_src * srca + dsta * lin_dst;
                let out = from_luma(lin_out);
                round(255. * ((out - dst) / (src - dst)))
            };
            *slot = value.clamp(0, 255) as u8;
        }
    }
    tables
}

/// `approxMulDiv255`：`(a·b + a) >> 8`。
#[inline]
fn mul_div255(a: u32, b: u32) -> u32 {
    (a * b + a) >> 8
}

/// `SkMulDiv255Round`。
#[inline]
pub(crate) fn mul_div255_round(a: u32, b: u32) -> u32 {
    let p = a * b + 128;
    (p + (p >> 8)) >> 8
}

/// 字形在设备空间的整数原点与 26.6 次像素偏移。
struct Placement {
    origin: [i64; 2],
    /// 设备像素中的次像素平移（1/4 像素的倍数）。
    offset: [f32; 2],
    /// 次像素相位紧凑编码：0 = (0,0)，1..=3 = X 轴 1/4..3/4，4..=6 = Y 轴 1/4..3/4。
    subpixel: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    /// 横排：x 取 1/4 像素相位。
    X,
    /// 侧转：y 取 1/4 像素相位。
    Y,
}

fn place(x: f64, y: f64, axis: Axis) -> Placement {
    let round = |v: f64| libm::floor(v + 0.5) as i64;
    let phase = |v: f64| {
        let v = v + 0.125;
        let whole = libm::floor(v);
        let idx = (libm::floor((v - whole) * 4.) as i64).clamp(0, 3) as u8;
        (whole as i64, idx, f32::from(idx) * 0.25)
    };
    match axis {
        Axis::X => {
            let (ix, idx, sub) = phase(x);
            Placement {
                origin: [ix, round(y)],
                offset: [sub, 0.],
                subpixel: idx,
            }
        }
        Axis::Y => {
            let (iy, idx, sub) = phase(y);
            Placement {
                origin: [round(x), iy],
                offset: [0., sub],
                subpixel: if idx == 0 { 0 } else { 3 + idx },
            }
        }
    }
}

/// Skia `VerbsPointsPen`：y 取反，丢掉与当前点重合的退化段，空轮廓不落 MoveTo。
pub(crate) struct Pen {
    builder: tiny_skia::PathBuilder,
    started: bool,
    current: (f32, f32),
}

impl Pen {
    pub(crate) fn new() -> Pen {
        Pen {
            builder: tiny_skia::PathBuilder::new(),
            started: false,
            current: (0., 0.),
        }
    }

    /// 收尾成路径；空轮廓返回 `None`。
    pub(crate) fn finish(self) -> Option<tiny_skia::Path> {
        self.builder.finish()
    }

    fn going_to(&mut self, to: (f32, f32)) {
        if !self.started {
            self.started = true;
            self.builder.move_to(self.current.0, self.current.1);
        }
        self.current = to;
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.started {
            self.builder.close();
            self.started = false;
        }
        self.current = (x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = (x, -y);
        if self.current != p {
            self.going_to(p);
            self.builder.line_to(p.0, p.1);
        }
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (c, p) = ((cx, -cy), (x, -y));
        if self.current != c || self.current != p {
            self.going_to(p);
            self.builder.quad_to(c.0, c.1, p.0, p.1);
        }
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, p) = ((ax, -ay), (bx, -by), (x, -y));
        if self.current != a || self.current != b || self.current != p {
            self.going_to(p);
            self.builder.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
        }
    }
    fn close(&mut self) {
        if self.started {
            self.builder.close();
        }
    }
}

/// 一个字体（含字重对应的可变轴坐标）在本帧内复用的 skrifa 状态与表探测结果。
struct FaceState<'a> {
    font: FontRef<'a>,
    outlines: OutlineGlyphCollection<'a>,
    coords: Vec<F2Dot14>,
    coords_bits: Arc<[i16]>,
    upem: u16,
    num_glyphs: u16,
    /// `head` 表全局字形包围盒最大绝对坐标，用于屏外字形保守早退裁剪。
    head_max_extent: i32,
    bitmaps: bool,
    has_outlines: bool,
    has_colr: bool,
    has_upright_vertical_tables: bool,
    styles: OnceLock<GlyphStyles>,
    instances: HashMap<u32, Option<HintingInstance>>,
    /// 直立竖排 `glyf+vmtx` 无 `VORG` 时按需构建的轻量 `ttf_parser::Face`（避免解析 GSUB/GPOS）。
    design_face: OnceLock<Option<rustybuzz::ttf_parser::Face<'a>>>,
    /// 帧内无锁 L1 预 gamma 字形蒙版缓存。
    l1_masks: HashMap<LocalMaskKey, Arc<CachedGlyphMask>>,
    /// 帧内无锁 L1 竖排顶边修正缓存 `(css_size_bits, glyph_id) -> shift`。
    l1_ink_shifts: HashMap<(u32, u16), f64>,
}

/// 一帧内按 (字体下标, 字重) 缓存的 skrifa 状态。平台在一帧内固定。
pub(crate) struct Cache<'a> {
    faces: HashMap<(usize, u16), Option<FaceState<'a>>>,
    platform: Platform,
}

impl Cache<'_> {
    pub(crate) fn new(platform: Platform) -> Self {
        Cache {
            faces: HashMap::new(),
            platform,
        }
    }
}

/// `make_hinting_instance`（Linux slight / Windows normal）或依赖指令的字体的 `make_mono_hinting_instance`。
/// `Platform::Publication` 保持无微调线性轮廓（`DrawSettings::unhinted`），仅在字体强制要求解释器时保留 `HintingMode::Strong`。
fn hinting_instance<'i>(
    outlines: &OutlineGlyphCollection<'_>,
    coords: &[F2Dot14],
    styles: &OnceLock<GlyphStyles>,
    instances: &'i mut HashMap<u32, Option<HintingInstance>>,
    size: f32,
    platform: Platform,
) -> Option<&'i HintingInstance> {
    if platform == Platform::Publication && !outlines.require_interpreter() {
        return None;
    }
    let coords = LocationRef::new(coords);
    instances
        .entry(size.to_bits())
        .or_insert_with(|| {
            if outlines.require_interpreter() {
                return HintingInstance::new(
                    outlines,
                    Size::new(size),
                    coords,
                    HintingMode::Strong,
                )
                .ok();
            }
            // kSlight 对 glyf 强制自动 hinting（`AutoHintingControl::ForceForGlyf`）；
            // kNormal 保持 `Fallback`：有 fpgm / prep 指令的 TrueType 走解释器，否则自动 hinting。
            let (engine, mode) = match platform {
                Platform::Publication => unreachable!("出版模式非强制解释器字体已提前返回"),
                Platform::Linux => (
                    match outlines.format() {
                        Some(skrifa::outline::OutlineGlyphFormat::Glyf) => Engine::Auto(Some(
                            styles.get_or_init(|| GlyphStyles::new(outlines)).clone(),
                        )),
                        _ => Engine::AutoFallback,
                    },
                    SmoothMode::Light,
                ),
                #[cfg(feature = "windows-skia")]
                Platform::Windows => (Engine::AutoFallback, SmoothMode::Normal),
            };
            let options = HintingOptions {
                engine,
                target: Target::Smooth {
                    mode,
                    symmetric_rendering: true,
                    preserve_linear_metrics: false,
                },
            };
            HintingInstance::new(outlines, Size::new(size), coords, options).ok()
        })
        .as_ref()
}

impl<'a> FaceState<'a> {
    fn new(
        data: &'a [u8],
        index: u32,
        weight: u16,
        instance: Option<&crate::fonts::font_match::FontInstance>,
    ) -> Option<FaceState<'a>> {
        let font = FontRef::from_index(data, index).ok()?;
        // 字体匹配得到实例时取实例的全部轴坐标（fl-display/2 字体条目的 `variations`），
        // 否则 Blink 对可变字体按 font-weight 设置 wght 轴；坐标都经 avar 归一化。
        let location = match instance {
            Some(instance) => font.axes().location(
                instance
                    .resolved_variations()
                    .into_iter()
                    .map(|(tag, value)| (skrifa::Tag::new(&tag), value)),
            ),
            None => font.axes().location([("wght", f32::from(weight))]),
        };
        let outlines = font.outline_glyphs();
        let coords = location.coords().to_vec();
        let coords_bits: Arc<[i16]> = coords.iter().map(|c| c.to_bits()).collect();
        let upem = font.head().map(|h| h.units_per_em()).unwrap_or(0);
        let num_glyphs = font.maxp().map(|m| m.num_glyphs()).unwrap_or(0);
        let head_max_extent = font
            .head()
            .map(|h| {
                i32::from(h.x_min())
                    .abs()
                    .max(i32::from(h.x_max()).abs())
                    .max(i32::from(h.y_min()).abs())
                    .max(i32::from(h.y_max()).abs())
            })
            .unwrap_or(0);
        let bitmaps = crate::bitmap_glyph::has_bitmap_tables(&font);
        let has_outlines = outlines.format().is_some();
        let has_colr = font
            .table_data(skrifa::raw::types::Tag::new(b"COLR"))
            .is_some();
        let has_upright_vertical_tables = font
            .table_data(skrifa::raw::types::Tag::new(b"glyf"))
            .is_some()
            && font
                .table_data(skrifa::raw::types::Tag::new(b"vmtx"))
                .is_some()
            && font
                .table_data(skrifa::raw::types::Tag::new(b"VORG"))
                .is_none();
        Some(FaceState {
            font,
            outlines,
            coords,
            coords_bits,
            upem,
            num_glyphs,
            head_max_extent,
            bitmaps,
            has_outlines,
            has_colr,
            has_upright_vertical_tables,
            styles: OnceLock::new(),
            instances: HashMap::new(),
            design_face: OnceLock::new(),
            l1_masks: HashMap::new(),
            l1_ink_shifts: HashMap::new(),
        })
    }
}

/// 一次文字绘制的参数。字体与缓存同寿命（`'a`）；字形列表只在本次绘制里借用（`'g`），
/// 变换分组按轴改写坐标时传入的是临时映射的字形。
pub(crate) struct Run<'a, 'g> {
    pub(crate) font: &'a crate::fonts::LoadedFont,
    /// 帧内字体下标，用作缓存键。
    pub(crate) font_index: usize,
    pub(crate) font_weight: u16,
    pub(crate) font_size: f64,
    pub(crate) dpr: f64,
    pub(crate) linear: Linear,
    pub(crate) glyphs: &'g [PositionedGlyph],
    pub(crate) color: [u8; 4],
    /// 画布不透明且未进入透明度分组时，Skia 才保留 LCD 文字。
    pub(crate) opaque_target: bool,
}

/// `pack4xHToMask` 的高斯 FIR 系数（R、G、B 三个次像素各一组，作用于 4 倍横向采样）。
const LCD_FIR: [[u32; 12]; 3] = [
    [
        0x03, 0x0b, 0x1c, 0x33, 0x40, 0x39, 0x24, 0x10, 0x05, 0x01, 0x00, 0x00,
    ],
    [
        0x00, 0x02, 0x08, 0x16, 0x2b, 0x3d, 0x3d, 0x2b, 0x16, 0x08, 0x02, 0x00,
    ],
    [
        0x00, 0x00, 0x01, 0x05, 0x10, 0x24, 0x39, 0x40, 0x33, 0x1c, 0x0b, 0x03,
    ],
];

/// Skia `SkStrikeSpec::ShouldDrawAsPath`：字形矩阵（字号 × 剩余线性部分）任一列的长度超过
/// `memoryLimit`（256 设备像素，即 [`crate::transform_raster::GLYPH_PATH_THRESHOLD`]）时不进
/// 字形缓存，改由 `SkFont::setupForAsPaths`（关 hinting、关 LCD）取路径绘制。
/// `remaining` 按 `x' = m0·x + m2·y`、`y' = m1·x + m3·y` 作用，两列分别是 (m0, m1) 与 (m2, m3)。
fn draws_as_path(ppem: f32, [m0, m1, m2, m3]: [f32; 4]) -> bool {
    let limit = crate::transform_raster::GLYPH_PATH_THRESHOLD;
    let column = |p: f32, q: f32| {
        let (p, q) = (f64::from(p * ppem), f64::from(q * ppem));
        p * p + q * q
    };
    column(m0, m1) > limit * limit || column(m2, m3) > limit * limit
}

/// 字形路径（设备像素，y 轴向下，相对整数原点）及其 `roundOut` 后的整数包围盒。
struct DevicePath {
    path: tiny_skia::Path,
    bounds: [i32; 4],
}

/// 使用实际变换和次像素相位处理后的轮廓界限，LCD 滤波会在水平方向多覆盖两侧各一列。
fn mask_visible(bounds: [i32; 4], origin: [i64; 2], target: [i64; 4], lcd: bool) -> bool {
    let [l, t, r, b] = bounds.map(i64::from);
    let [x, y] = origin;
    let [tl, tt, tr, tb] = target;
    let pad = i64::from(lcd);
    x.saturating_add(l - pad) < tr
        && x.saturating_add(r + pad) > tl
        && y.saturating_add(t) < tb
        && y.saturating_add(b) > tt
}

fn device_path(path: tiny_skia::Path) -> Option<DevicePath> {
    let b = path.bounds();
    let bounds = [
        libm::floorf(b.left()) as i32,
        libm::floorf(b.top()) as i32,
        libm::ceilf(b.right()) as i32,
        libm::ceilf(b.bottom()) as i32,
    ];
    if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
        return None;
    }
    Some(DevicePath { path, bounds })
}

/// Skia `SkGlyph::kMaxGlyphWidth`。
const MAX_GLYPH_WIDTH: i64 = 1 << 13;

/// Skia 以抗锯齿填充路径得到的 A8 覆盖率（`skcpu::Draw::drawPath` + `SkA8Blitter`）。
/// `scale_x` 为 LCD 时的横向采样倍数。返回行优先的覆盖率与宽度。
fn coverage(path: &DevicePath, scale_x: i32) -> (Vec<u8>, usize) {
    let [l, t, r, b] = path.bounds.map(i64::from);
    let scale = i64::from(scale_x);
    // `SkGlyph::imageTooLarge`：蒙版宽（LCD16 左右各外扩 1 像素）达到 `kMaxGlyphWidth`（1 << 13）
    // 的字形 `imageSize()` 为 0，不画。宽高与横向采样倍数在 i64 里求，不会溢出。
    let mask_width = r - l + if scale_x > 1 { 2 } else { 0 };
    if mask_width >= MAX_GLYPH_WIDTH {
        return (Vec::new(), 0);
    }
    let (Ok(width), Ok(height)) = (u32::try_from((r - l) * scale), u32::try_from(b - t)) else {
        return (Vec::new(), 0);
    };
    if width == 0 || height == 0 {
        return (Vec::new(), 0);
    }
    let Some(left) = l.checked_mul(scale).and_then(|v| i32::try_from(v).ok()) else {
        return (Vec::new(), 0);
    };
    let transform =
        tiny_skia::Transform::from_row(scale_x as f32, 0., 0., 1., -left as f32, -t as f32);
    (
        fl_aaa::fill_path(&path.path, transform, width, height),
        width as usize,
    )
}

/// 直立竖排字形的竖向修正（CSS px）：Blink 实际顶边 `-bounds.top` 与布局估计 `ceil(yMax · 字号 / upem)` 之差。
/// `top` 是 CSS 字号、次像素偏移 0 时 `SkGlyph` 的整数顶边（轮廓、COLR 字形图或位图各自的 roundOut）。
/// windows-skia 的 DirectWrite 字体走 `skia_painter::align_vertical_ink`，两处共用同一公式。
fn ink_shift_from_top(
    design: &rustybuzz::ttf_parser::Face<'_>,
    glyph_id: u16,
    css_size: f32,
    top: f32,
) -> Option<f64> {
    let bbox = design.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(glyph_id))?;
    let scale = f64::from(css_size) / f64::from(design.units_per_em());
    Some(-f64::from(top) - libm::ceil(f64::from(bbox.y_max) * scale))
}

/// 轮廓字形在 CSS 字号下的整数顶边：与绘制同一平台的 hinting，路径包围盒 roundOut 的上沿。
fn outline_top(
    outlines: &OutlineGlyphCollection<'_>,
    coords: &[F2Dot14],
    styles: &OnceLock<GlyphStyles>,
    instances: &mut HashMap<u32, Option<HintingInstance>>,
    glyph_id: u16,
    css_size: f32,
    platform: Platform,
) -> Option<f32> {
    let outline = outlines.get(GlyphId::new(u32::from(glyph_id)))?;
    let settings = match hinting_instance(outlines, coords, styles, instances, css_size, platform) {
        Some(instance) => DrawSettings::hinted(instance, false),
        None => DrawSettings::unhinted(Size::new(css_size), LocationRef::new(coords)),
    };
    let mut pen = Pen::new();
    outline.draw(settings, &mut pen).ok()?;
    let path = pen.finish()?;
    Some(libm::floorf(path.bounds().top()))
}

/// 字形局部坐标里的竖向修正映射到视口：字形原点已含变换，局部 (0, s) 经线性部分成为 (c·s, d·s)。
pub(crate) fn shift_in_viewport(linear: Linear, shift: f64) -> [f64; 2] {
    [linear[2] * shift, linear[3] * shift]
}

/// `pack4xHToMask`：四倍横向采样经三组 FIR 得到每像素 R、G、B 覆盖率；输出宽度为采样宽 / 4 + 2。
fn pack_4x(samples: &[u8], sample_width: usize) -> Vec<[u8; 3]> {
    let rows = samples.len().checked_div(sample_width).unwrap_or(0);
    let out_width = sample_width / 4 + 2;
    let mut out = Vec::with_capacity(out_width * rows);
    for row in samples.chunks_exact(sample_width.max(1)).take(rows) {
        let mut sample_x: isize = -4;
        while sample_x < sample_width as isize + 4 {
            let mut fir = [0_u32; 3];
            let start = (sample_x - 4).max(0);
            let end = (sample_x + 8).min(sample_width as isize);
            for index in start..end {
                let coeff = (index - (sample_x - 4)) as usize;
                let value = u32::from(row[index as usize]);
                for (sub, f) in fir.iter_mut().enumerate() {
                    *f += LCD_FIR[sub][coeff] * value;
                }
            }
            out.push(fir.map(|f| (f / 0x100).min(255) as u8));
            sample_x += 4;
        }
    }
    out
}

/// 字形蒙版的去处：Linux 绘制端的 tiny-skia 画布，或 windows-skia 绘制端的 Skia 画布。
/// 坐标都是设备像素的左上角；路径蒙版已按平台的预混表校正。
pub(crate) trait MaskSink {
    /// 只有坐标直接对应目标设备的绘制端提供尺寸，带外部变换的画布仍由其自身裁剪。
    fn pixel_extent(&self) -> Option<[u32; 2]> {
        None
    }

    /// 目标设备在整帧设备像素中的范围 `[left, top, right, bottom]`；默认原点为 `(0, 0)`。
    fn pixel_bounds(&self) -> Option<[i64; 4]> {
        self.pixel_extent()
            .map(|[w, h]| [0, 0, i64::from(w), i64::from(h)])
    }

    /// LCD16：每像素 R、G、B 三个 5 位覆盖率（`blend_lcd16` 的输入），`width` 为每行像素数。
    fn lcd(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        masks: &[[u32; 3]],
        color: [u8; 4],
    ) -> Result<(), String>;
    /// LCD16：直接从预 gamma 的 `[u8; 3]` 覆盖率查表混合（默认实现退回到 [`Self::lcd`]）。
    fn lcd_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_rgb: &[[u8; 3]],
        luts: [&[u8; 256]; 3],
        color: [u8; 4],
    ) -> Result<(), String> {
        let [lut_r, lut_g, lut_b] = luts;
        let masks: Vec<[u32; 3]> = raw_rgb
            .iter()
            .map(|rgb| {
                [
                    u32::from(lut_r[usize::from(rgb[0])] >> 3),
                    u32::from(lut_g[usize::from(rgb[1])] >> 2) >> 1,
                    u32::from(lut_b[usize::from(rgb[2])] >> 3),
                ]
            })
            .collect();
        self.lcd(left, top, width, &masks, color)
    }
    /// A8 覆盖率，以文字颜色经 `blit_mask_d32_a8` 混合。
    fn a8(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        coverage: &[u8],
        color: [u8; 4],
    ) -> Result<(), String>;
    /// A8：直接从预 gamma 的覆盖率查表混合（默认实现退回到 [`Self::a8`]）。
    fn a8_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_coverage: &[u8],
        lut: &[u8; 256],
        color: [u8; 4],
    ) -> Result<(), String> {
        let cover: Vec<u8> = raw_coverage
            .iter()
            .map(|&aa| lut[usize::from(aa)])
            .collect();
        self.a8(left, top, width, &cover, color)
    }
    /// 预乘 RGBA 字形图（COLR、PNG 位图），整张以 paint alpha 调制后 SrcOver。
    fn argb(&mut self, image: &crate::colr::ColorImage, paint_alpha: u8) -> Result<(), String>;
    /// 画一枚位图字形：按 Skia 的 `generateBitmapImage` 缩放进字形图（`bitmap_scale`，两端共用），
    /// PNG 出 ARGB 字形图，单色 strike 出 A8 蒙版。位图 A8 不经预混表（`SkScalerContext` 只对
    /// 路径蒙版做 gamma 预混）。
    fn bitmap(&mut self, glyph: &BitmapGlyph<'_>, place: &BitmapPlace) -> Result<(), String> {
        let Some(image) = crate::bitmap_scale::render(
            glyph,
            place.ppem,
            place.upem,
            place.remaining,
            place.offset,
        ) else {
            return Ok(());
        };
        let left = place.origin[0] + i64::from(image.left);
        let top = place.origin[1] + i64::from(image.top);
        if image.argb {
            self.argb(
                &crate::colr::ColorImage {
                    left,
                    top,
                    width: image.width,
                    pixels: image.pixels,
                },
                place.color[3],
            )
        } else {
            self.a8(left, top, image.width, &image.pixels, place.color)
        }
    }
    /// 位图字形在字号 `ppem`、恒等剩余矩阵、无次像素偏移时的整数顶边（竖排原点用）。
    fn bitmap_top(&mut self, glyph: &BitmapGlyph<'_>, ppem: f32, upem: u16) -> Option<f32> {
        crate::bitmap_scale::top(glyph, ppem, upem)
    }
}

/// 一枚位图字形的设备空间参数（`SkFontationsScalerContext` 的 `fScale.y()`、`fRemainingMatrix`
/// 与字形缓存的整数原点、次像素相位）。
pub(crate) struct BitmapPlace {
    pub(crate) ppem: f32,
    pub(crate) upem: u16,
    pub(crate) remaining: [f32; 4],
    pub(crate) origin: [i64; 2],
    pub(crate) offset: [f32; 2],
    pub(crate) color: [u8; 4],
}

/// 把一维源区间 `[origin, origin + len)` 裁剪到目标 `[0, limit)`，返回 `(src_start, dst_start, count)`。
#[inline]
fn clip_span(origin: i64, len: usize, limit: i64) -> Option<(usize, usize, usize)> {
    if len == 0 || limit <= 0 {
        return None;
    }
    let end = origin.saturating_add(len as i64);
    let dst_start = origin.max(0);
    let dst_end = end.min(limit);
    if dst_start >= dst_end {
        return None;
    }
    Some((
        (dst_start - origin) as usize,
        dst_start as usize,
        (dst_end - dst_start) as usize,
    ))
}

#[inline]
fn blend_a8_premul(dst: &mut [u8], src: [u32; 4], opaque: bool, aa: u32) {
    if opaque {
        if aa == 255 {
            dst[0] = src[0] as u8;
            dst[1] = src[1] as u8;
            dst[2] = src[2] as u8;
            dst[3] = 255;
        } else {
            let inv = 255 - aa;
            dst[0] = (mul_div255(src[0], aa) + mul_div255(u32::from(dst[0]), inv)) as u8;
            dst[1] = (mul_div255(src[1], aa) + mul_div255(u32::from(dst[1]), inv)) as u8;
            dst[2] = (mul_div255(src[2], aa) + mul_div255(u32::from(dst[2]), inv)) as u8;
            dst[3] = (mul_div255(255, aa) + mul_div255(u32::from(dst[3]), inv)) as u8;
        }
    } else {
        let l0 = mul_div255(src[0], aa);
        let l1 = mul_div255(src[1], aa);
        let l2 = mul_div255(src[2], aa);
        let l3 = mul_div255(src[3], aa);
        let inv = 255 - l3;
        dst[0] = (l0 + mul_div255(u32::from(dst[0]), inv)) as u8;
        dst[1] = (l1 + mul_div255(u32::from(dst[1]), inv)) as u8;
        dst[2] = (l2 + mul_div255(u32::from(dst[2]), inv)) as u8;
        dst[3] = (l3 + mul_div255(u32::from(dst[3]), inv)) as u8;
    }
}

#[inline]
fn premul_color(color: [u8; 4]) -> ([u32; 4], bool) {
    let alpha = u32::from(color[3]);
    if alpha == 255 {
        (
            [
                u32::from(color[0]),
                u32::from(color[1]),
                u32::from(color[2]),
                255,
            ],
            true,
        )
    } else {
        (
            [
                mul_div255_round(u32::from(color[0]), alpha),
                mul_div255_round(u32::from(color[1]), alpha),
                mul_div255_round(u32::from(color[2]), alpha),
                alpha,
            ],
            false,
        )
    }
}

impl MaskSink for Pixmap {
    fn pixel_extent(&self) -> Option<[u32; 2]> {
        Some([self.width(), self.height()])
    }

    fn lcd(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        masks: &[[u32; 3]],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 {
            return Ok(());
        }
        let w = i64::from(self.width());
        let h = i64::from(self.height());
        let rows = masks.len() / width;
        let Some((src_r0, dst_r0, r_cnt)) = clip_span(top, rows, h) else {
            return Ok(());
        };
        let Some((src_c0, dst_c0, c_cnt)) = clip_span(left, width, w) else {
            return Ok(());
        };
        let dst_w = self.width() as usize;
        let dst_data = self.data_mut();
        for r in 0..r_cnt {
            let src_off = (src_r0 + r) * width + src_c0;
            let dst_off = ((dst_r0 + r) * dst_w + dst_c0) * 4;
            let src_line = &masks[src_off..src_off + c_cnt];
            let dst_line = &mut dst_data[dst_off..dst_off + c_cnt * 4];
            for (&mask, dst) in src_line.iter().zip(dst_line.chunks_exact_mut(4)) {
                if mask != [0; 3] {
                    blend_lcd(dst, color, mask);
                }
            }
        }
        Ok(())
    }

    fn lcd_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_rgb: &[[u8; 3]],
        luts: [&[u8; 256]; 3],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 {
            return Ok(());
        }
        let w = i64::from(self.width());
        let h = i64::from(self.height());
        let rows = raw_rgb.len() / width;
        let Some((src_r0, dst_r0, r_cnt)) = clip_span(top, rows, h) else {
            return Ok(());
        };
        let Some((src_c0, dst_c0, c_cnt)) = clip_span(left, width, w) else {
            return Ok(());
        };
        let [lut_r, lut_g, lut_b] = luts;
        let dst_w = self.width() as usize;
        let dst_data = self.data_mut();
        for r in 0..r_cnt {
            let src_off = (src_r0 + r) * width + src_c0;
            let dst_off = ((dst_r0 + r) * dst_w + dst_c0) * 4;
            let src_line = &raw_rgb[src_off..src_off + c_cnt];
            let dst_line = &mut dst_data[dst_off..dst_off + c_cnt * 4];
            for (&rgb, dst) in src_line.iter().zip(dst_line.chunks_exact_mut(4)) {
                if rgb == [0; 3] {
                    continue;
                }
                let mask = [
                    u32::from(lut_r[usize::from(rgb[0])] >> 3),
                    u32::from(lut_g[usize::from(rgb[1])] >> 2) >> 1,
                    u32::from(lut_b[usize::from(rgb[2])] >> 3),
                ];
                if mask != [0; 3] {
                    blend_lcd(dst, color, mask);
                }
            }
        }
        Ok(())
    }

    fn a8(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        coverage: &[u8],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 {
            return Ok(());
        }
        let w = i64::from(self.width());
        let h = i64::from(self.height());
        let rows = coverage.len() / width;
        let Some((src_r0, dst_r0, r_cnt)) = clip_span(top, rows, h) else {
            return Ok(());
        };
        let Some((src_c0, dst_c0, c_cnt)) = clip_span(left, width, w) else {
            return Ok(());
        };
        let (src, opaque) = premul_color(color);
        let dst_w = self.width() as usize;
        let dst_data = self.data_mut();
        for r in 0..r_cnt {
            let src_off = (src_r0 + r) * width + src_c0;
            let dst_off = ((dst_r0 + r) * dst_w + dst_c0) * 4;
            let src_line = &coverage[src_off..src_off + c_cnt];
            let dst_line = &mut dst_data[dst_off..dst_off + c_cnt * 4];
            for (&aa, dst) in src_line.iter().zip(dst_line.chunks_exact_mut(4)) {
                if aa != 0 {
                    blend_a8_premul(dst, src, opaque, u32::from(aa));
                }
            }
        }
        Ok(())
    }

    fn a8_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_coverage: &[u8],
        lut: &[u8; 256],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 {
            return Ok(());
        }
        let w = i64::from(self.width());
        let h = i64::from(self.height());
        let rows = raw_coverage.len() / width;
        let Some((src_r0, dst_r0, r_cnt)) = clip_span(top, rows, h) else {
            return Ok(());
        };
        let Some((src_c0, dst_c0, c_cnt)) = clip_span(left, width, w) else {
            return Ok(());
        };
        let (src, opaque) = premul_color(color);
        let dst_w = self.width() as usize;
        let dst_data = self.data_mut();
        for r in 0..r_cnt {
            let src_off = (src_r0 + r) * width + src_c0;
            let dst_off = ((dst_r0 + r) * dst_w + dst_c0) * 4;
            let src_line = &raw_coverage[src_off..src_off + c_cnt];
            let dst_line = &mut dst_data[dst_off..dst_off + c_cnt * 4];
            for (&raw_aa, dst) in src_line.iter().zip(dst_line.chunks_exact_mut(4)) {
                if raw_aa == 0 {
                    continue;
                }
                let aa = u32::from(lut[usize::from(raw_aa)]);
                if aa != 0 {
                    blend_a8_premul(dst, src, opaque, aa);
                }
            }
        }
        Ok(())
    }

    fn argb(&mut self, image: &crate::colr::ColorImage, paint_alpha: u8) -> Result<(), String> {
        crate::colr::blit_argb(
            self,
            &image.pixels,
            image.width,
            [image.left, image.top],
            paint_alpha,
        );
        Ok(())
    }
}

/// 字形蒙版管线对一段字形的处理结果。
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    /// 全部画完。
    Drawn,
    /// 该字体或变换不在本管线覆盖范围内，调用方应整段改用通用路径。
    Unsupported,
    /// 彩色与位图字形已画；这些轮廓字形在设备中过大（[`draws_as_path`]），由调用方按路径绘制。
    Paths(Vec<PositionedGlyph>),
}

/// 按 Chrome Linux 的管线把一段字形画进 tiny-skia 画布。
#[cfg(test)]
pub(crate) fn draw<'a>(
    surface: &mut Pixmap,
    cache: &mut Cache<'a>,
    run: &Run<'a, '_>,
) -> Result<Outcome, String> {
    draw_into(surface, cache, run)
}

/// 带整数设备像素原点偏移的目标画布包装：字形蒙版与彩色字形在整数设备坐标上平移，
/// 不改动字形次像素相位或轮廓。
struct OffsetPixmap<'a> {
    surface: &'a mut Pixmap,
    origin: [i32; 2],
}

impl MaskSink for OffsetPixmap<'_> {
    fn pixel_bounds(&self) -> Option<[i64; 4]> {
        let [ox, oy] = self.origin.map(i64::from);
        Some([
            ox,
            oy,
            ox + i64::from(self.surface.width()),
            oy + i64::from(self.surface.height()),
        ])
    }

    fn lcd(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        masks: &[[u32; 3]],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.surface.lcd(
            left - i64::from(self.origin[0]),
            top - i64::from(self.origin[1]),
            width,
            masks,
            color,
        )
    }

    fn lcd_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_rgb: &[[u8; 3]],
        luts: [&[u8; 256]; 3],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.surface.lcd_lut(
            left - i64::from(self.origin[0]),
            top - i64::from(self.origin[1]),
            width,
            raw_rgb,
            luts,
            color,
        )
    }

    fn a8(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        coverage: &[u8],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.surface.a8(
            left - i64::from(self.origin[0]),
            top - i64::from(self.origin[1]),
            width,
            coverage,
            color,
        )
    }

    fn a8_lut(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        raw_coverage: &[u8],
        lut: &[u8; 256],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.surface.a8_lut(
            left - i64::from(self.origin[0]),
            top - i64::from(self.origin[1]),
            width,
            raw_coverage,
            lut,
            color,
        )
    }

    fn argb(&mut self, image: &crate::colr::ColorImage, paint_alpha: u8) -> Result<(), String> {
        crate::colr::blit_argb(
            self.surface,
            &image.pixels,
            image.width,
            [
                image.left - i64::from(self.origin[0]),
                image.top - i64::from(self.origin[1]),
            ],
            paint_alpha,
        );
        Ok(())
    }
}

/// 按 Chrome Linux 的管线把一段字形画进以整帧设备像素 `origin` 为左上角的 tiny-skia 画布。
pub(crate) fn draw_at<'a>(
    surface: &mut Pixmap,
    origin: [i32; 2],
    cache: &mut Cache<'a>,
    run: &Run<'a, '_>,
) -> Result<Outcome, String> {
    if origin == [0, 0] {
        return draw_into(surface, cache, run);
    }
    let mut sink = OffsetPixmap { surface, origin };
    draw_into(&mut sink, cache, run)
}

/// 按 Fontations + Skia 的管线绘制一段字形，蒙版交给 `sink`。平台参数取自 `cache`。
pub(crate) fn draw_into<'a, S: MaskSink>(
    sink: &mut S,
    cache: &mut Cache<'a>,
    run: &Run<'a, '_>,
) -> Result<Outcome, String> {
    let platform = cache.platform;
    let [a, b, c, d] = run.linear;
    let horizontal = b == 0. && run.glyphs.iter().all(|g| g.y_advance == 0.);
    // Blink 字体缓存把字号截断到 1/100 CSS px；竖排直立的字形由画布逆旋转，不经过这一步。
    // 出版级渲染直接使用精确字号（仅钳制到合法范围，不经 1/100 px 截断）。
    let size = if platform == Platform::Publication {
        if run.font_size.is_nan() || run.font_size <= 0.0 {
            0.0
        } else {
            run.font_size
                .min(f64::from(crate::fonts::MAXIMUM_ALLOWED_FONT_SIZE))
        }
    } else if horizontal {
        crate::fonts::cached_font_size(run.font_size)
    } else {
        run.font_size
    } as f32;
    let dpr = run.dpr as f32;
    // computeMatrices(kVertical)：y 向缩放作字号，剩余矩阵 (m0, m1, m2, m3) 作用在 y 轴向下的路径上：
    // x' = m0·x + m2·y，y' = m1·x + m3·y。
    let (sy, remaining, axis) = if b == 0. && c == 0. && a > 0. && d > 0. {
        (d as f32, [(a / d) as f32, 0., 0., 1.], Axis::X)
    } else if a == 0. && d == 0. && b > 0. && b == -c {
        (b as f32, [0., 1., -1., 0.], Axis::Y)
    } else if a == 0. && d == 0. && b < 0. && b == -c {
        ((-b) as f32, [0., -1., 1., 0.], Axis::Y)
    } else {
        return Ok(Outcome::Unsupported);
    };
    let Some(state) = cache
        .faces
        .entry((run.font_index, run.font_weight))
        .or_insert_with(|| {
            FaceState::new(
                &run.font.data,
                run.font.face_index,
                run.font_weight,
                run.font.instance.as_deref(),
            )
        })
    else {
        return Ok(Outcome::Unsupported);
    };
    let font = state.font.clone();
    // 位图字形（CBDT / sbix / EBDT）按 Fontations 的取舍逐个走 `bitmap_scale`；COLR 字形逐个走 colr 模块。
    let bitmaps = state.bitmaps;
    let has_outlines = state.has_outlines;
    let upem = state.upem;
    let has_colr = state.has_colr;
    let ppem = size * dpr * sy;
    if ppem <= 0. {
        return Ok(Outcome::Drawn);
    }
    // 字形在设备中过大时 Skia（`SkGlyphRunListPainterCPU::drawForBitmapDevice`）把能取路径的
    // 轮廓字形改画路径（`prepare_for_path_drawing`：不 hinting、原点不量化、无 LCD），不再按整张
    // 蒙版分配内存；彩色与位图字形被路径拒收，仍走下面的字形图。
    let as_path = draws_as_path(ppem, remaining);
    let mut paths = Vec::new();
    // 出版级灰阶模式始终走纯 A8 解析式抗锯齿蒙版，禁用横向 RGB565 LCD 蒙版以消除彩边。
    let lcd = platform != Platform::Publication
        && run.opaque_target
        && (ppem * remaining[0]) * ppem <= 48. * 48.;
    let color = run.color;
    let tables = mask_gamma(platform);
    let [lut_r, lut_g, lut_b] =
        [color[0], color[1], color[2]].map(|v| &tables[usize::from(v >> 5)]);
    // A8 的预混表按亮度（SkComputeLuminance）取一张。
    let luminance =
        (u32::from(color[0]) * 54 + u32::from(color[1]) * 183 + u32::from(color[2]) * 19) >> 8;
    let base_lut = &tables[(luminance >> 5) as usize];
    let tuned;
    let lut_a8 = if platform == Platform::Publication && ppem < 36. {
        static PAPER: OnceLock<bool> = OnceLock::new();
        let paper = *PAPER
            .get_or_init(|| std::env::var_os("FL_DISPLAY_PROFILE").is_some_and(|v| v == "epaper"));
        tuned = stem_lut(base_lut, ppem, luminance, paper);
        &tuned
    } else {
        base_lut
    };
    // 直立竖排：Blink 的竖排原点（`OpenTypeVerticalData::GetVerticalTranslationsForGlyphs`，无 VORG 时）
    // 取 `SkFontGetBoundsForGlyph` 的顶边，即 CSS 字号下 `SkGlyph` 的整数边界；布局只能按设计轮廓
    // yMax 估计整数顶边（仅 glyf 字体），这里换成 Fontations 的实际顶边。
    let upright_vertical = state.has_upright_vertical_tables
        && run.glyphs.iter().all(|g| g.x_advance == 0.)
        && run.glyphs.iter().any(|g| g.y_advance < 0.);
    let css_size = if platform == Platform::Publication {
        size
    } else {
        libm::floorf(run.font_size as f32 * 100.) / 100.
    };
    let css_size_bits = css_size.to_bits();
    let ppem_bits = ppem.to_bits();
    let remaining_bits = remaining.map(f32::to_bits);
    let platform_id = platform.as_u8();
    let cache_on = glyph_cache_enabled();
    let sink_bounds = sink.pixel_bounds();
    let num_glyphs = state.num_glyphs;
    // 保守屏外字形早退范围：按字体 head 全局包围盒加充裕安全余量（含竖排修正、次像素与 LCD
    // 滤波外扩），在查缓存与轮廓光栅化之前直接跳过完全不可见的屏外字形，同时保留越界编号报错。
    let cull_bounds = if !as_path && !has_colr && !bitmaps && has_outlines {
        sink_bounds.map(|[tl, tt, tr, tb]| {
            let scale_factor = f64::from(
                remaining[0]
                    .abs()
                    .max(remaining[1].abs())
                    .max(remaining[2].abs())
                    .max(remaining[3].abs()),
            );
            let font_pad = if upem > 0 {
                f64::from(state.head_max_extent) * f64::from(ppem) / f64::from(upem)
            } else {
                0.0
            };
            let vertical_pad = if upright_vertical {
                f64::from(ppem) * 2.0 + 4.0
            } else {
                0.0
            };
            let margin =
                (font_pad * scale_factor + f64::from(ppem) * 2.0 + vertical_pad + 16.0).ceil();
            [
                tl as f64 - margin,
                tt as f64 - margin,
                tr as f64 + margin,
                tb as f64 + margin,
            ]
        })
    } else {
        None
    };
    for glyph in run.glyphs {
        if let Some([cl, ct, cr, cb]) = cull_bounds {
            let gx = glyph.x * run.dpr;
            let gy = glyph.y * run.dpr;
            if gx < cl || gx > cr || gy < ct || gy > cb {
                if glyph.glyph_id >= num_glyphs {
                    return Err("字形编号越界".into());
                }
                continue;
            }
        }
        let glyph_id = GlyphId::new(u32::from(glyph.glyph_id));
        // 竖排修正（CSS px，字形局部 y 向）换成设备像素中的字形原点。
        let at = |shift: f64, axis: Axis| {
            let [sx, sy] = shift_in_viewport(run.linear, shift);
            place((glyph.x + sx) * run.dpr, (glyph.y + sy) * run.dpr, axis)
        };
        if has_colr && crate::colr::has_color_glyph(&font, glyph_id) {
            let design = upright_vertical
                .then(|| {
                    state
                        .design_face
                        .get_or_init(|| run.font.ttf_face(run.font_weight))
                        .as_ref()
                })
                .flatten();
            let ink_shift = design
                .and_then(|design| {
                    let top = crate::colr::ink_top(
                        &font,
                        LocationRef::new(&state.coords),
                        glyph_id,
                        css_size,
                    )?;
                    ink_shift_from_top(design, glyph.glyph_id, css_size, top)
                })
                .unwrap_or(0.);
            // 彩色字形图不带次像素平移，只取字形原点的整数部分。
            let placement = at(ink_shift, axis);
            let color_run = crate::colr::ColorGlyphRun {
                font: &font,
                outlines: &state.outlines,
                coords: LocationRef::new(&state.coords),
                glyph: glyph_id,
                ppem,
                remaining,
                origin: placement.origin,
                color,
            };
            match crate::colr::render(&color_run) {
                Some(Some(image)) => {
                    sink.argb(&image, color[3])?;
                    continue;
                }
                Some(None) => continue,
                None => {}
            }
        }
        if bitmaps {
            if let Some(bitmap) =
                crate::bitmap_glyph::select(&font, glyph_id, ppem, has_outlines, true)
            {
                let design = upright_vertical
                    .then(|| {
                        state
                            .design_face
                            .get_or_init(|| run.font.ttf_face(run.font_weight))
                            .as_ref()
                    })
                    .flatten();
                let ink_shift = design
                    .and_then(|design| {
                        let at_css = crate::bitmap_glyph::select(
                            &font,
                            glyph_id,
                            css_size,
                            has_outlines,
                            true,
                        )?;
                        let top = sink.bitmap_top(&at_css, css_size, upem)?;
                        ink_shift_from_top(design, glyph.glyph_id, css_size, top)
                    })
                    .unwrap_or(0.);
                let placement = at(ink_shift, axis);
                sink.bitmap(
                    &bitmap,
                    &BitmapPlace {
                        ppem,
                        upem,
                        remaining,
                        origin: placement.origin,
                        offset: placement.offset,
                        color,
                    },
                )?;
                continue;
            }
        }
        if glyph.glyph_id >= num_glyphs {
            return Err("字形编号越界".into());
        }
        if as_path {
            if state.outlines.get(glyph_id).is_none() {
                continue;
            }
            paths.push(glyph.clone());
            continue;
        }
        let ink_shift = if upright_vertical {
            if cache_on {
                if let Some(&cached) = state.l1_ink_shifts.get(&(css_size_bits, glyph.glyph_id)) {
                    cached
                } else {
                    let l2_key = VerticalInkKey {
                        face_index: run.font.face_index,
                        coords: Arc::clone(&state.coords_bits),
                        platform: platform_id,
                        css_size_bits,
                        glyph_id: glyph.glyph_id,
                    };
                    let shift = if let Some(hit) = run.font.cached_vertical_ink_shift(&l2_key) {
                        hit
                    } else {
                        let design = state
                            .design_face
                            .get_or_init(|| run.font.ttf_face(run.font_weight))
                            .as_ref();
                        let computed = design
                            .and_then(|design| {
                                let top = outline_top(
                                    &state.outlines,
                                    &state.coords,
                                    &state.styles,
                                    &mut state.instances,
                                    glyph.glyph_id,
                                    css_size,
                                    platform,
                                )?;
                                ink_shift_from_top(design, glyph.glyph_id, css_size, top)
                            })
                            .unwrap_or(0.);
                        run.font.store_vertical_ink_shift(l2_key, computed);
                        computed
                    };
                    state
                        .l1_ink_shifts
                        .insert((css_size_bits, glyph.glyph_id), shift);
                    shift
                }
            } else {
                let design = state
                    .design_face
                    .get_or_init(|| run.font.ttf_face(run.font_weight))
                    .as_ref();
                design
                    .and_then(|design| {
                        let top = outline_top(
                            &state.outlines,
                            &state.coords,
                            &state.styles,
                            &mut state.instances,
                            glyph.glyph_id,
                            css_size,
                            platform,
                        )?;
                        ink_shift_from_top(design, glyph.glyph_id, css_size, top)
                    })
                    .unwrap_or(0.)
            }
        } else {
            0.
        };
        let placement = at(ink_shift, axis);
        let [ox, oy] = placement.origin;
        let local_key = LocalMaskKey {
            ppem_bits,
            remaining_bits,
            glyph_id: glyph.glyph_id,
            subpixel: placement.subpixel,
            lcd,
        };
        let cached = if cache_on {
            if let Some(hit) = state.l1_masks.get(&local_key) {
                Some(Arc::clone(hit))
            } else {
                let l2_key = GlyphMaskKey {
                    face_index: run.font.face_index,
                    coords: Arc::clone(&state.coords_bits),
                    platform: platform_id,
                    ppem_bits,
                    remaining_bits,
                    glyph_id: glyph.glyph_id,
                    subpixel: placement.subpixel,
                    lcd,
                };
                if let Some(hit) = run.font.cached_glyph_mask(&l2_key) {
                    state.l1_masks.insert(local_key, Arc::clone(&hit));
                    Some(hit)
                } else {
                    None
                }
            }
        } else {
            None
        };
        if let Some(mask) = cached {
            match mask.as_ref() {
                CachedGlyphMask::Empty => {}
                CachedGlyphMask::A8 {
                    bounds,
                    width,
                    data,
                } => {
                    if sink_bounds.is_none_or(|b| mask_visible(*bounds, placement.origin, b, false))
                    {
                        sink.a8_lut(
                            ox + i64::from(bounds[0]),
                            oy + i64::from(bounds[1]),
                            *width,
                            data,
                            lut_a8,
                            color,
                        )?;
                    }
                }
                CachedGlyphMask::Lcd {
                    bounds,
                    width,
                    data,
                } => {
                    if sink_bounds.is_none_or(|b| mask_visible(*bounds, placement.origin, b, true))
                    {
                        sink.lcd_lut(
                            ox + i64::from(bounds[0]) - 1,
                            oy + i64::from(bounds[1]),
                            *width,
                            data,
                            [lut_r, lut_g, lut_b],
                            color,
                        )?;
                    }
                }
            }
            continue;
        }
        let Some(outline) = state.outlines.get(glyph_id) else {
            continue;
        };
        let settings = match hinting_instance(
            &state.outlines,
            &state.coords,
            &state.styles,
            &mut state.instances,
            ppem,
            platform,
        ) {
            Some(instance) => DrawSettings::hinted(instance, false),
            None => DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&state.coords)),
        };
        let mut pen = Pen::new();
        let store_empty = |state: &mut FaceState<'_>| {
            if cache_on {
                let empty = Arc::new(CachedGlyphMask::Empty);
                let l2_key = GlyphMaskKey {
                    face_index: run.font.face_index,
                    coords: Arc::clone(&state.coords_bits),
                    platform: platform_id,
                    ppem_bits,
                    remaining_bits,
                    glyph_id: glyph.glyph_id,
                    subpixel: placement.subpixel,
                    lcd,
                };
                run.font.store_glyph_mask(l2_key, Arc::clone(&empty));
                state.l1_masks.insert(local_key, empty);
            }
        };
        if outline.draw(settings, &mut pen).is_err() {
            store_empty(state);
            continue;
        }
        let Some(path) = pen.finish() else {
            store_empty(state);
            continue;
        };
        let [m0, m1, m2, m3] = remaining;
        let [dx, dy] = placement.offset;
        let path = if remaining == [1., 0., 0., 1.] {
            path
        } else {
            match path.transform(tiny_skia::Transform::from_row(m0, m1, m2, m3, 0., 0.)) {
                Some(p) => p,
                None => {
                    store_empty(state);
                    continue;
                }
            }
        };
        let path = if dx == 0. && dy == 0. {
            path
        } else {
            match path.transform(tiny_skia::Transform::from_translate(dx, dy)) {
                Some(p) => p,
                None => {
                    store_empty(state);
                    continue;
                }
            }
        };
        let Some(path) = device_path(path) else {
            store_empty(state);
            continue;
        };
        if sink_bounds
            .is_some_and(|bounds| !mask_visible(path.bounds, placement.origin, bounds, lcd))
        {
            continue;
        }
        let [l, top, _, _] = path.bounds;
        if lcd {
            let (samples, sample_width) = coverage(&path, 4);
            if sample_width == 0 {
                store_empty(state);
                continue;
            }
            let packed = pack_4x(&samples, sample_width);
            let cols = sample_width / 4 + 2;
            sink.lcd_lut(
                ox + i64::from(l) - 1,
                oy + i64::from(top),
                cols,
                &packed,
                [lut_r, lut_g, lut_b],
                color,
            )?;
            if cache_on {
                let entry = Arc::new(CachedGlyphMask::Lcd {
                    bounds: path.bounds,
                    width: cols,
                    data: packed,
                });
                let l2_key = GlyphMaskKey {
                    face_index: run.font.face_index,
                    coords: Arc::clone(&state.coords_bits),
                    platform: platform_id,
                    ppem_bits,
                    remaining_bits,
                    glyph_id: glyph.glyph_id,
                    subpixel: placement.subpixel,
                    lcd,
                };
                run.font.store_glyph_mask(l2_key, Arc::clone(&entry));
                state.l1_masks.insert(local_key, entry);
            }
        } else {
            let (cover, cols) = coverage(&path, 1);
            if cols == 0 {
                store_empty(state);
                continue;
            }
            sink.a8_lut(
                ox + i64::from(l),
                oy + i64::from(top),
                cols,
                &cover,
                lut_a8,
                color,
            )?;
            if cache_on {
                let entry = Arc::new(CachedGlyphMask::A8 {
                    bounds: path.bounds,
                    width: cols,
                    data: cover,
                });
                let l2_key = GlyphMaskKey {
                    face_index: run.font.face_index,
                    coords: Arc::clone(&state.coords_bits),
                    platform: platform_id,
                    ppem_bits,
                    remaining_bits,
                    glyph_id: glyph.glyph_id,
                    subpixel: placement.subpixel,
                    lcd,
                };
                run.font.store_glyph_mask(l2_key, Arc::clone(&entry));
                state.l1_masks.insert(local_key, entry);
            }
        }
    }
    Ok(if paths.is_empty() {
        Outcome::Drawn
    } else {
        Outcome::Paths(paths)
    })
}

/// 在合成粗体、合成斜体、旋转/缩放/斜切等回退路径中绘制 COLR 彩色字形或位图字形（CBDT/sbix/EBDT），
/// 避免这些无矢量轮廓的字形在回退到 `face.outline_glyph` 时静默消失。
/// `em_matrix_y_down = [m0, m1, m2, m3]` 将 1-em y-down 坐标映射到设备像素：
/// `x' = m0·x + m2·y`、`y' = m1·x + m3·y`。已绘制返回 `Ok(true)`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_color_or_bitmap_glyph_at<'a>(
    surface: &mut Pixmap,
    origin: [i32; 2],
    cache: &mut Cache<'a>,
    font: &'a crate::fonts::LoadedFont,
    font_index: usize,
    font_weight: u16,
    glyph_id: u16,
    color: [u8; 4],
    em_matrix_y_down: [f32; 4],
    dev_pos: [f64; 2],
) -> Result<bool, String> {
    let Ok(skrifa_font) = FontRef::from_index(&font.data, font.face_index) else {
        return Ok(false);
    };
    let has_colr = skrifa_font
        .table_data(skrifa::raw::types::Tag::new(b"COLR"))
        .is_some();
    let bitmaps = crate::bitmap_glyph::has_bitmap_tables(&skrifa_font);
    if !has_colr && !bitmaps {
        return Ok(false);
    }
    let [m0, m1, m2, m3] = em_matrix_y_down;
    let ppem = libm::hypotf(m0, m1).max(libm::hypotf(m2, m3));
    if !ppem.is_finite() || ppem <= 0. || !dev_pos[0].is_finite() || !dev_pos[1].is_finite() {
        return Ok(false);
    }
    let remaining = [m0 / ppem, m1 / ppem, m2 / ppem, m3 / ppem];
    let Some(state) = cache
        .faces
        .entry((font_index, font_weight))
        .or_insert_with(|| {
            FaceState::new(
                &font.data,
                font.face_index,
                font_weight,
                font.instance.as_deref(),
            )
        })
    else {
        return Ok(false);
    };
    let gid = GlyphId::new(u32::from(glyph_id));
    let mut sink = OffsetPixmap { surface, origin };
    if has_colr && crate::colr::has_color_glyph(&skrifa_font, gid) {
        let pos = [dev_pos[0].round() as i64, dev_pos[1].round() as i64];
        let color_run = crate::colr::ColorGlyphRun {
            font: &skrifa_font,
            outlines: &state.outlines,
            coords: LocationRef::new(&state.coords),
            glyph: gid,
            ppem,
            remaining,
            origin: pos,
            color,
        };
        match crate::colr::render(&color_run) {
            Some(Some(image)) => {
                sink.argb(&image, color[3])?;
                return Ok(true);
            }
            Some(None) => return Ok(true),
            None => {}
        }
    }
    if bitmaps {
        let has_outlines = state.outlines.format().is_some();
        let upem = skrifa_font.head().map(|h| h.units_per_em()).unwrap_or(0);
        if let Some(bitmap) =
            crate::bitmap_glyph::select(&skrifa_font, gid, ppem, has_outlines, true)
        {
            let ix = dev_pos[0].floor() as i64;
            let iy = dev_pos[1].floor() as i64;
            let offset = [
                (dev_pos[0] - ix as f64) as f32,
                (dev_pos[1] - iy as f64) as f32,
            ];
            sink.bitmap(
                &bitmap,
                &BitmapPlace {
                    ppem,
                    upem,
                    remaining,
                    origin: [ix, iy],
                    offset,
                    color,
                },
            )?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// 需要 TrueType 字节码解释器拼合笔画的特殊中文字体（细明体 MingLiU、标楷体 DFKai-SB 等），
/// 在轮廓回退路径（粗体、斜体、描边、变换）中返回经 `HintingMode::Strong` 拼合后的 y-down
/// 缩放像素路径；非特殊字体返回 `None`，走原有轮廓提取零开销。
pub(crate) fn tricky_hinted_outline<'a>(
    cache: &mut Cache<'a>,
    font: &'a crate::fonts::LoadedFont,
    font_index: usize,
    font_weight: u16,
    glyph_id: u16,
    ppem: f32,
) -> Option<Option<tiny_skia::Path>> {
    if !ppem.is_finite() || ppem <= 0. {
        return None;
    }
    let state = cache
        .faces
        .entry((font_index, font_weight))
        .or_insert_with(|| {
            FaceState::new(
                &font.data,
                font.face_index,
                font_weight,
                font.instance.as_deref(),
            )
        })
        .as_mut()?;
    if !state.outlines.require_interpreter() {
        return None;
    }
    let gid = GlyphId::new(u32::from(glyph_id));
    let outline = state.outlines.get(gid)?;
    let settings = match hinting_instance(
        &state.outlines,
        &state.coords,
        &state.styles,
        &mut state.instances,
        ppem,
        Platform::Publication,
    ) {
        Some(instance) => DrawSettings::hinted(instance, false),
        None => DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&state.coords)),
    };
    let mut pen = Pen::new();
    if outline.draw(settings, &mut pen).is_err() {
        return Some(None);
    }
    Some(pen.finish())
}

/// `blend_lcd16_opaque` / `blend_lcd16`：目标为预乘 RGBA8。
pub(crate) fn blend_lcd(dst: &mut [u8], color: [u8; 4], mask: [u32; 3]) {
    let upscale = |v: u32| v + (v >> 4);
    let blend = |src: i32, dst: i32, scale: u32| (dst + (((src - dst) * scale as i32) >> 5)) as u8;
    let mut m = mask.map(upscale);
    let alpha = color[3];
    let mask_a = if alpha == 255 {
        m[0].max(m[1]).max(m[2])
    } else {
        let src_a = u32::from(alpha) + 1;
        m = m.map(|v| (v * src_a) >> 8);
        if u32::from(alpha) < u32::from(dst[3]) {
            m[0].min(m[1]).min(m[2])
        } else {
            m[0].max(m[1]).max(m[2])
        }
    };
    for ch in 0..3 {
        dst[ch] = blend(i32::from(color[ch]), i32::from(dst[ch]), m[ch]);
    }
    dst[3] = blend(255, i32::from(dst[3]), mask_a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_clip_preserves_lcd_fringe_and_excludes_offscreen_rows() {
        let bounds = [-2, -4, 6, 8];
        let target = [0, 0, 40, 30];
        for x in [-6, 42] {
            assert!(mask_visible(bounds, [x, 0], target, true));
            assert!(!mask_visible(bounds, [x, 0], target, false));
        }
        for y in [-8, 34, i64::MIN, i64::MAX] {
            assert!(!mask_visible(bounds, [1, y], target, true));
        }
        assert!(mask_visible(bounds, [41, 33], target, false));
        // 带整数原点偏移的子画布 [10..50, 20..50)
        let shifted = [10, 20, 50, 50];
        assert!(mask_visible(bounds, [4, 20], shifted, true));
        assert!(!mask_visible(bounds, [4, 20], shifted, false));
        assert!(mask_visible(bounds, [51, 53], shifted, false));
        assert!(!mask_visible(bounds, [52, 53], shifted, false));
    }

    #[test]
    fn lcd_blend_reproduces_skia_five_bit_steps() {
        // 文字色 #111 在白底上，5 位覆盖 1、2、3 级分别得到 247、240、232。
        for (level, want) in [(1, 247), (2, 240), (3, 232)] {
            let mut px = [255, 255, 255, 255];
            blend_lcd(&mut px, [17, 17, 17, 255], [level, 0, 0]);
            assert_eq!(px, [want, 255, 255, 255]);
        }
    }

    #[test]
    fn oversized_glyphs_draw_as_paths_like_skia() {
        // font-size 4000px、DPR 3：每列 12000 设备像素，远超 256，不分配蒙版。
        assert!(draws_as_path(12000., [1., 0., 0., 1.]));
        // 恰为 256 仍进缓存（Skia 比较的是严格大于）。
        assert!(!draws_as_path(256., [1., 0., 0., 1.]));
        // 斜切让 y 列变长：200 × √(0.9² + 1) ≈ 269 > 256。
        assert!(draws_as_path(200., [1., 0., 0.9, 1.]));
        // 侧转：两列长度不变。
        assert!(!draws_as_path(200., [0., 1., -1., 0.]));
    }

    #[test]
    fn coverage_skips_masks_wider_than_skia_allows() {
        let rect = |w: f32| {
            let path = tiny_skia::PathBuilder::from_rect(
                tiny_skia::Rect::from_xywh(0., 0., w, 1.).unwrap(),
            );
            device_path(path).unwrap()
        };
        // 宽 8191 的 A8 蒙版照常生成；8192 达到 kMaxGlyphWidth，不分配。
        assert_eq!(coverage(&rect(8191.), 1).1, 8191);
        assert_eq!(coverage(&rect(8192.), 1), (Vec::new(), 0));
        // LCD16 左右各外扩 1 像素：设备宽 8190 已到上限。
        assert_eq!(coverage(&rect(8190.), 4), (Vec::new(), 0));
        // 远超 i32 乘法范围的包围盒不会溢出。
        assert_eq!(coverage(&rect(1.0e9), 4), (Vec::new(), 0));
    }

    #[test]
    fn gamma_tables_keep_endpoints_for_linux() {
        for table in mask_gamma(Platform::Linux) {
            assert_eq!(table[0], 0);
            assert_eq!(table[255], 255);
        }
    }

    #[cfg(feature = "windows-skia")]
    #[test]
    fn gamma_tables_keep_endpoints_for_both_platforms() {
        for platform in [Platform::Linux, Platform::Windows] {
            for table in mask_gamma(platform) {
                assert_eq!(table[0], 0);
                assert_eq!(table[255], 255);
            }
        }
        // 黑字半覆盖：Linux 幂 1.2、对比度 0.2 约 125；Windows sRGB 曲线、对比度 1 约 119，
        // 两张表确实按平台参数分开生成。
        assert!(mask_gamma(Platform::Linux)[0][128] > mask_gamma(Platform::Windows)[0][128]);
    }

    #[test]
    fn vertical_shift_follows_the_glyph_transform() {
        assert_eq!(shift_in_viewport([1., 0., 0., 1.], 2.), [0., 2.]);
        assert_eq!(shift_in_viewport([2., 0., 0., 2.], 1.5), [0., 3.]);
        assert_eq!(shift_in_viewport([0., 1., -1., 0.], 1.), [-1., 0.]);
    }

    #[test]
    fn subpixel_phase_rounds_to_quarter_pixel() {
        let p = place(10.12, 5.5, Axis::X);
        assert_eq!(p.origin, [10, 6]);
        assert_eq!(p.offset, [0., 0.]);
        let p = place(10.13, 5.49, Axis::X);
        assert_eq!(p.origin, [10, 5]);
        assert_eq!(p.offset, [0.25, 0.]);
        let p = place(10.9, 0., Axis::X);
        assert_eq!(p.origin, [11, 0]);
        assert_eq!(p.offset, [0., 0.]);
    }

    #[test]
    fn lcd_fir_spreads_a_full_sample_block() {
        // 一个像素宽的满覆盖（4 个采样）经三组 FIR 后向两侧扩散。12 抽头的核横跨三个像素，
        // 中间像素只取到第 4–7 抽头：R、B 为 0x40+0x39+0x24+0x10 = 173，G 为 0x2b+0x3d+0x3d+0x2b
        // = 208，各乘 255 再除以 256 得 172、207，不会饱和（每组系数合计 256，要相邻像素也满覆盖才饱和）。
        let samples = [255_u8; 4];
        let out = pack_4x(&samples, 4);
        assert_eq!(out.len(), 3);
        assert_eq!(out[1], [172, 207, 172]);
        assert_eq!(pack_4x(&[255_u8; 12], 12)[2], [255, 255, 255]);
        assert!(out[0][2] > out[0][0] && out[2][0] > out[2][2]);
    }

    #[test]
    fn stem_tuning_preserves_endpoints_and_tracks_polarity_and_ppem() {
        let t = mask_gamma(Platform::Publication);
        let paper = stem_lut(&t[0], 14., 0, true);
        let dark = stem_lut(&t[7], 14., 255, false);
        assert!(paper[128] > stem_lut(&t[0], 14., 0, false)[128]);
        assert!(dark[128] < t[7][128]);
        assert_eq!(stem_lut(&t[0], 48., 0, true), t[0]);
        for table in [paper, dark] {
            assert_eq!((table[0], table[255]), (0, 255));
            assert!(table.windows(2).all(|w| w[0] <= w[1]));
        }
    }

    #[test]
    fn publication_gamma_tables_are_monotonic_and_non_degenerate() {
        let tables = mask_gamma(Platform::Publication);
        for table in tables {
            assert_eq!(table[0], 0);
            assert_eq!(table[255], 255);
            assert!(table.windows(2).all(|w| w[0] <= w[1]));
            assert!(table[64] < table[128] && table[128] < table[192]);
        }
        // sRGB 2.4 线性光校正表非恒等映射：暗色字（桶 0）半覆盖压低，浅色字（桶 7）半覆盖抬高，
        // 平衡浅色纸面细笔画对比度并消除深色模式下白字发粗发糊。
        assert!(tables[0][128] < 128);
        assert!(tables[7][128] > 128);
        assert!(tables[0][128] < mask_gamma(Platform::Linux)[0][128]);
    }

    #[test]
    fn publication_renders_pure_grayscale_without_lcd_fringing() {
        let mut fonts = crate::fonts::FontRegistry::new();
        fonts
            .load_bytes(
                "Ahem",
                include_bytes!("../tests/corpus/assets/ahem.woff").to_vec(),
            )
            .unwrap();
        let font = fonts.get("Ahem").unwrap();
        let glyph_id = font
            .rustybuzz_face(400)
            .unwrap()
            .glyph_index('X')
            .unwrap()
            .0;
        let glyphs = [PositionedGlyph {
            glyph_id,
            x: 4.25,
            y: 20.0,
            x_advance: 16.0,
            y_advance: 0.0,
        }];
        let run = Run {
            font,
            font_index: 0,
            font_weight: 400,
            font_size: 16.0,
            dpr: 1.0,
            linear: [1., 0., 0., 1.],
            glyphs: &glyphs,
            color: [0, 0, 0, 255],
            opaque_target: true,
        };

        let mut pub_surface = Pixmap::new(32, 32).unwrap();
        pub_surface.fill(tiny_skia::Color::WHITE);
        let mut pub_cache = Cache::new(Platform::Publication);
        assert_eq!(
            draw(&mut pub_surface, &mut pub_cache, &run).unwrap(),
            Outcome::Drawn
        );
        // 出版级灰阶模式：全部像素保持纯灰（R == G == B），无红蓝彩边，
        // 同时存在实心墨水像素与抗锯齿过渡灰阶像素。
        assert!(pub_surface
            .pixels()
            .iter()
            .all(|p| p.red() == p.green() && p.green() == p.blue()));
        assert!(pub_surface.pixels().iter().any(|p| p.red() == 0));
        assert!(pub_surface
            .pixels()
            .iter()
            .any(|p| p.red() > 0 && p.red() < 255));

        // 对照 Linux 平台：同条件下启用横向 RGB565 LCD 蒙版，边缘出现分通道彩边。
        let mut linux_surface = Pixmap::new(32, 32).unwrap();
        linux_surface.fill(tiny_skia::Color::WHITE);
        let mut linux_cache = Cache::new(Platform::Linux);
        assert_eq!(
            draw(&mut linux_surface, &mut linux_cache, &run).unwrap(),
            Outcome::Drawn
        );
        assert!(linux_surface
            .pixels()
            .iter()
            .any(|p| p.red() != p.green() || p.green() != p.blue()));
    }
}
