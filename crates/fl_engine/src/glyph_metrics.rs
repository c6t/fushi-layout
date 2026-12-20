//! 字形前进宽度的度量后端模型。
//!
//! 引擎提供三种跨平台确定性的字形度量后端（均不依赖编译目标平台）：
//!
//! - `Exact`（[`GlyphMetricsBackend::DEFAULT`]，默认生产后端）：按设计单位 `units * font_size / upem`
//!   在 IEEE 754 双精度下精确线性缩放，不做 Blink 的 `1/100 px` 字号截断、单精度截断或 FreeType
//!   `26.6 → 16.16` 两次定点舍入，确保出版级多语种排版的几何精度与跨平台逐字节一致。
//! - `DirectWrite`（归档对照后端）：模拟 Windows Chromium，设计单位按 `字号 / upem` 以单精度缩放并截断为
//!   HarfBuzz 的 16.16 定点（见 `text::shape_script`）。
//! - `FreeType`（归档对照后端）：模拟 Linux Chromium（`--font-render-hinting=none`），按 Skia
//!   `SkScalerContext_FreeType` 的 `FT_Set_Char_Size` 26.6 字号、`FT_DivFix` 16.16 `x_scale` 与
//!   `FT_MulDiv` `linearHoriAdvance` 两次定点舍入计算标称前进。
//!
//! 后端是线程内的环境设置。初值取环境变量 `FL_GLYPH_METRICS`（`exact` / `directwrite` / `freetype`），
//! 未设置时固定取 [`GlyphMetricsBackend::DEFAULT`]（`Exact`）；命令行 `--glyph-metrics` 与
//! [`with_backend`] 可以再覆盖。排版本身单线程，测试线程之间互不影响。

use skrifa::raw::types::Tag;
use skrifa::raw::{FileRef, TableProvider};

use std::cell::Cell;
use std::sync::OnceLock;

/// 字形度量后端（与引擎编译平台无关）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlyphMetricsBackend {
    /// 规范精确度量（默认）：设计单位按双精度 `units * size / upem` 精确线性缩放。
    Exact,
    /// 归档对照后端（Windows DirectWrite）：设计单位按单精度线性缩放并截断至 16.16。
    DirectWrite,
    /// 归档对照后端（Linux FreeType）：26.6 字号、16.16 `x_scale` 与 `linearHoriAdvance` 的定点链。
    FreeType,
}

impl GlyphMetricsBackend {
    /// 未显式选择时的默认后端，不随编译目标变化。
    ///
    /// 默认固定取 [`Self::Exact`]；历史浏览器容器对照工具可显式指定 [`Self::DirectWrite`] 或 [`Self::FreeType`]。
    pub const DEFAULT: Self = Self::Exact;

    /// 解析命令行取值 `exact` / `directwrite` / `freetype`。
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "exact" => Some(Self::Exact),
            "directwrite" => Some(Self::DirectWrite),
            "freetype" => Some(Self::FreeType),
            _ => None,
        }
    }

    /// 命令行取值。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::DirectWrite => "directwrite",
            Self::FreeType => "freetype",
        }
    }
}

/// 新线程的初始后端：`FL_GLYPH_METRICS` 优先，未设置时取 [`GlyphMetricsBackend::DEFAULT`]。
/// 非法取值返回错误，避免静默按默认值对照；命令行入口据此报错并以非零码退出。
pub fn try_initial_backend() -> Result<GlyphMetricsBackend, String> {
    static INITIAL: OnceLock<Result<GlyphMetricsBackend, String>> = OnceLock::new();
    INITIAL
        .get_or_init(|| match std::env::var("FL_GLYPH_METRICS") {
            Ok(raw) => GlyphMetricsBackend::parse(&raw).ok_or_else(|| {
                format!("FL_GLYPH_METRICS 只接受 exact / directwrite / freetype：{raw}")
            }),
            Err(_) => Ok(GlyphMetricsBackend::DEFAULT),
        })
        .clone()
}

/// 同 [`try_initial_backend`]，供无法返回错误的库内线程初值使用：非法取值时 panic。
/// 命令行入口应先调用 [`try_initial_backend`] 报告错误。
pub fn initial_backend() -> GlyphMetricsBackend {
    try_initial_backend().unwrap_or_else(|msg| panic!("{msg}"))
}

thread_local! {
    static BACKEND: Cell<GlyphMetricsBackend> = Cell::new(initial_backend());
}

/// `WebFontTypefaceFactory::CreateTypeface` 在 Windows 上是否把这份字体文件交给 Fontations。
pub(crate) fn fontations_routed(data: &[u8]) -> bool {
    let font = match FileRef::new(data) {
        Ok(FileRef::Font(font)) => font,
        Ok(FileRef::Collection(collection)) => match collection.get(0) {
            Ok(font) => font,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    let has = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).is_some();
    let colr_version = font.colr().ok().map(|c| c.version());
    // `FontFormatAvar2` 在 Chrome 158 为 stable。
    let avar2 = font.avar().ok().is_some_and(|a| a.version().major >= 2);
    (has(b"CBDT") && has(b"CBLC"))
        || colr_version == Some(1)
        || has(b"sbix")
        || has(b"CFF2")
        || avar2
}

/// Windows 上经 Fontations 的彩色字体需要逐字选择度量。
/// COLR 保留设计前进；嵌入位图可以自带前进；普通轮廓使用取整后的标称宽度。
pub(crate) fn color_advance(font: &skrifa::FontRef<'_>, id: u32, size: f32, design: f32) -> f32 {
    let glyph = skrifa::GlyphId::new(id);
    if crate::colr::has_color_glyph(font, glyph) {
        return design;
    }
    crate::bitmap_glyph::horizontal_advance(font, glyph, size)
        .unwrap_or_else(|| libm::roundf(design))
}

/// 当前线程的字形度量后端。
pub fn backend() -> GlyphMetricsBackend {
    BACKEND.with(Cell::get)
}

/// 设置当前线程的字形度量后端，返回原值。
pub fn set_backend(backend: GlyphMetricsBackend) -> GlyphMetricsBackend {
    BACKEND.with(|cell| cell.replace(backend))
}

/// 在指定后端下执行 `f`，结束后（含提前返回）恢复原后端。
pub fn with_backend<R>(backend: GlyphMetricsBackend, f: impl FnOnce() -> R) -> R {
    struct Restore(GlyphMetricsBackend);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_backend(self.0);
        }
    }
    let _restore = Restore(set_backend(backend));
    f()
}

/// FreeType `FT_DivFix`：`(a << 16) / b`，商四舍五入，符号单独处理。
fn ft_div_fix(a: i64, b: i64) -> i64 {
    if b == 0 {
        return 0x7FFF_FFFF;
    }
    let sign = (a < 0) != (b < 0);
    let (a, b) = (a.abs(), b.abs());
    let q = ((a << 16) + (b >> 1)) / b;
    if sign {
        -q
    } else {
        q
    }
}

/// FreeType `FT_MulDiv`：`a * b / c`，四舍五入，符号单独处理。
fn ft_mul_div(a: i64, b: i64, c: i64) -> i64 {
    if c == 0 {
        return 0x7FFF_FFFF;
    }
    let sign = ((a < 0) != (b < 0)) != (c < 0);
    let (a, b, c) = (a.abs(), b.abs(), c.abs());
    let d = (a * b + (c >> 1)) / c;
    if sign {
        -d
    } else {
        d
    }
}

/// Skia 传给 `FT_Set_Char_Size` 的 26.6 字号：`SkScalarToFDot6` 是单精度乘 64 后
/// 向零截断（`src/core/SkFDot6.h`）。小于 1/64 的正字号按 Skia 的保护取 1。
fn ft_char_size_26_6(size: f64) -> i64 {
    let s = size as f32;
    let fdot6 = (s * 64.0) as i64;
    if fdot6 == 0 && s > 0.0 {
        1
    } else {
        fdot6
    }
}

/// FreeType 线性水平前进：`FT_MulDiv(units, FT_DivFix(字号26.6, upem), 64)`，单位 16.16 像素。
///
/// `size` 是 Skia 字体的文本字号（已按 Blink 字体缓存截断到百分之一像素）。
pub fn freetype_linear_advance(units: i32, upem: i32, size: f64) -> i64 {
    let x_scale = ft_div_fix(ft_char_size_26_6(size), i64::from(upem.max(1)));
    ft_mul_div(i64::from(units), x_scale, 64)
}

/// 规范精确度量（CSS 像素）：按 IEEE 754 双精度精确计算 `units * size / upem`。
pub fn exact_advance_px(units: i32, upem: u16, size: f64) -> f64 {
    f64::from(units) * size / f64::from(upem).max(1.0)
}

/// FreeType 线性水平前进（CSS 像素），恰为一个 16.16 定点值。
pub fn freetype_advance_px(units: i32, upem: i32, size: f64) -> f64 {
    freetype_linear_advance(units, upem, size) as f64 / 65536.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ahem_12px_is_slightly_wider_than_12() {
        // x_scale = FT_DivFix(768, 1000) = 50332；1000 × 50332 / 64 = 786437.5 → 786438。
        assert_eq!(freetype_linear_advance(1000, 1000, 12.0), 786_438);
        let px = freetype_advance_px(1000, 1000, 12.0);
        assert!(px > 12.0);
        // 盒宽按 LayoutUnit 上取整即 Linux 参考端的 12.015625。
        assert_eq!((px * 64.0).ceil() / 64.0, 12.015625);
    }

    #[test]
    fn ahem_20px_ch_is_slightly_narrower_than_20() {
        // x_scale = FT_DivFix(1280, 1000) = 83886；1000 × 83886 / 64 = 1310718.75 → 1310719。
        assert_eq!(freetype_linear_advance(1000, 1000, 20.0), 1_310_719);
        let px = freetype_advance_px(1000, 1000, 20.0);
        // `1ch` 换算为 LayoutUnit 时截断：19.984375。
        assert_eq!((px * 64.0).floor() / 64.0, 19.984375);
    }

    #[test]
    fn noto_jp_16px_full_width() {
        // x_scale = FT_DivFix(1024, 1000) = 67109；1000 × 67109 / 64 = 1048578.125 → 1048578。
        assert_eq!(freetype_linear_advance(1000, 1000, 16.0), 1_048_578);
        assert_eq!(
            (freetype_advance_px(1000, 1000, 16.0) * 64.0).ceil() / 64.0,
            16.015625
        );
        // 15px 全角标点：983047 / 65536，盒宽 15.015625。
        assert_eq!(freetype_linear_advance(1000, 1000, 15.0), 983_047);
    }

    #[test]
    fn fractional_size_truncates_to_26_6() {
        // 20.12px × 64 = 1287.68 → 1287（20.109375px），x_scale = FT_DivFix(1287, 1000)。
        let x_scale = ft_div_fix(1287, 1000);
        assert_eq!(x_scale, 84_345);
        assert_eq!(
            freetype_linear_advance(500, 1000, 20.12),
            ft_mul_div(500, x_scale, 64)
        );
        // 2048 upem 的整数字号同样经过两次舍入。
        assert_eq!(
            freetype_linear_advance(1229, 2048, 16.0),
            ft_mul_div(1229, ft_div_fix(1024, 2048), 64)
        );
    }

    #[test]
    fn negative_units_round_symmetrically() {
        assert_eq!(
            freetype_linear_advance(-1000, 1000, 12.0),
            -freetype_linear_advance(1000, 1000, 12.0)
        );
    }

    #[test]
    fn default_does_not_depend_on_target() {
        // 默认后端是常量，任何编译目标上都固定为 Exact，跨平台转储才能逐字节一致。
        assert_eq!(GlyphMetricsBackend::DEFAULT, GlyphMetricsBackend::Exact);
        assert_eq!(exact_advance_px(1000, 1000, 12.0), 12.0);
        assert_eq!(exact_advance_px(1000, 1000, 20.0), 20.0);
        assert_eq!(exact_advance_px(1000, 1000, 16.4), 16.4);
        assert_eq!(exact_advance_px(500, 1000, 17.5), 8.75);
    }

    #[test]
    fn windows_color_metrics_follow_glyph_source() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let html = include_str!("../../../conformance/corpus/features/emoji/bitmap-glyphs.html");
        let fonts: Vec<_> = html
            .split("base64,")
            .skip(1)
            .map(|s| {
                let bytes = STANDARD.decode(s.split('"').next().unwrap()).unwrap();
                crate::fonts::LoadedFont::device_face(std::sync::Arc::new(bytes), 0).unwrap()
            })
            .collect();
        let width = |index: usize, c: char, size: f32, design: f32| {
            let f = &fonts[index];
            let glyph = f.rustybuzz_face(400).unwrap().glyph_index(c).unwrap().0;
            super::color_advance(
                &f.windows_color_face().unwrap(),
                u32::from(glyph),
                size,
                design,
            )
        };
        assert_eq!(width(0, ' ', 16.4, 4.1), 4.);
        assert_eq!(width(1, ' ', 30., 7.5), 8.);
        assert_eq!(width(1, 'A', 30., 21.66), 22.);
        assert_eq!(width(0, 'A', 30., 21.66), 30.);
        assert_eq!(width(2, 'A', 16., 11.552), 16.);
        assert_eq!(width(2, 'A', 20., 14.44), 14.);
    }

    #[test]
    fn backend_override_is_scoped() {
        let before = backend();
        let inside = with_backend(GlyphMetricsBackend::FreeType, backend);
        assert_eq!(inside, GlyphMetricsBackend::FreeType);
        assert_eq!(backend(), before);
        assert_eq!(
            GlyphMetricsBackend::parse("exact"),
            Some(GlyphMetricsBackend::Exact)
        );
        assert_eq!(
            GlyphMetricsBackend::parse("directwrite"),
            Some(GlyphMetricsBackend::DirectWrite)
        );
        assert_eq!(
            GlyphMetricsBackend::parse(GlyphMetricsBackend::FreeType.name()),
            Some(GlyphMetricsBackend::FreeType)
        );
        assert_eq!(GlyphMetricsBackend::parse("coretext"), None);
    }
}
