//! 位图字形（sbix、CBDT/CBLC、EBDT/EBLC）的选取，逐项对应 Skia Fontations 后端
//! （`src/ports/fontations/src/bitmap.rs` 与 `SkTypeface_fontations.cpp` 的 `generateMetrics`）。
//!
//! 本模块只做与平台无关的数据部分：挑选字号最合适的 strike、取出 PNG 或解码后的 A8 蒙版，
//! 以及「轮廓与位图都有时用哪个」的判定。把位图缩放进字形图（Skia `drawImage` 的线性过滤、
//! 最近 mipmap）见 `bitmap_scale.rs`，tiny-skia 与 windows-skia 两端共用。

use skrifa::bitmap::MaskData;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::raw::tables::bitmap::{BitmapContent, BitmapData, BitmapDataFormat, BitmapMetrics};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId};

/// 位图像素：PNG 原始数据，或按位深解码成 0–255 的 A8 蒙版。
pub(crate) enum Pixels<'a> {
    Png(&'a [u8]),
    Alpha {
        data: Vec<u8>,
        width: u32,
        height: u32,
    },
}

/// `fontations_ffi::BitmapMetrics`。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Metrics {
    /// 外层偏移（字体单位）；sbix 取 glyf 左边距与 yMin，CBDT 为 0。
    pub(crate) bearing_x: f32,
    pub(crate) bearing_y: f32,
    /// 图内偏移（位图像素）。
    pub(crate) inner_bearing_x: f32,
    pub(crate) inner_bearing_y: f32,
    pub(crate) ppem_y: f32,
    /// sbix 的原点在图的左下角。
    pub(crate) origin_bottom_left: bool,
}

pub(crate) struct BitmapGlyph<'a> {
    pub(crate) pixels: Pixels<'a>,
    pub(crate) metrics: Metrics,
}

/// 字体是否带有任一位图表。没有时整段不必逐字查询。
pub(crate) fn has_bitmap_tables(font: &FontRef<'_>) -> bool {
    font.sbix().is_ok()
        || (font.cblc().is_ok() && font.cbdt().is_ok())
        || (font.eblc().is_ok() && font.ebdt().is_ok())
}

/// `best_strike_size`：优先取不小于请求字号的最小 strike，都比请求小时取最大的。
fn best_strike<T>(
    strikes: impl Iterator<Item = T>,
    size: f32,
    strike_size: impl Fn(&T) -> f32,
) -> Option<T> {
    strikes.reduce(|best, entry| {
        let entry_size = strike_size(&entry);
        let best_size = strike_size(&best);
        if (entry_size >= size && entry_size < best_size)
            || (best_size < size && entry_size > best_size)
        {
            entry
        } else {
            best
        }
    })
}

struct SbixGlyph<'a> {
    data: skrifa::raw::tables::sbix::GlyphData<'a>,
    ppem: u16,
}

/// 解析 `sbix` 字形数据，并按 OpenType `sbix` 规范追踪 `dupe` 重定向字形（最多 4 跳防环）。
fn resolve_sbix_data<'a>(
    strike: &skrifa::raw::tables::sbix::Strike<'a>,
    mut glyph: GlyphId,
) -> Option<skrifa::raw::tables::sbix::GlyphData<'a>> {
    let dupe = skrifa::Tag::new(b"dupe");
    for _ in 0..4 {
        let data = strike.glyph_data(glyph).ok()??;
        if data.graphic_type() != dupe {
            return Some(data);
        }
        let raw = data.data();
        if raw.len() < 2 {
            return None;
        }
        let target = u16::from_be_bytes([raw[0], raw[1]]);
        glyph = GlyphId::new(u32::from(target));
    }
    None
}

fn sbix_glyph<'a>(font: &FontRef<'a>, glyph: GlyphId, size: Option<f32>) -> Option<SbixGlyph<'a>> {
    let sbix = font.sbix().ok()?;
    let strikes = sbix.strikes();
    let iter = strikes.iter().filter_map(|s| s.ok()).filter_map(|s| {
        let data = resolve_sbix_data(&s, glyph)?;
        Some((s.ppem(), data))
    });
    let (ppem, data) = match size {
        Some(size) => best_strike(iter, size, |(ppem, _)| f32::from(*ppem)),
        None => iter.into_iter().next(),
    }?;
    Some(SbixGlyph { ppem, data })
}

struct TableGlyph<'a> {
    data: BitmapData<'a>,
    ppem_y: u8,
    bit_depth: u8,
}

fn cblc_glyph<'a>(font: &FontRef<'a>, glyph: GlyphId, size: Option<f32>) -> Option<TableGlyph<'a>> {
    let cblc = font.cblc().ok()?;
    let cbdt = font.cbdt().ok()?;
    let strikes = cblc.bitmap_sizes();
    let available = strikes.iter().filter_map(|s| {
        let loc = s.location(cblc.offset_data(), glyph).ok()?;
        let data = cbdt.data(&loc).ok()?;
        Some(TableGlyph {
            data,
            ppem_y: s.ppem_y,
            bit_depth: s.bit_depth,
        })
    });
    match size {
        Some(size) => best_strike(available, size, |g| f32::from(g.ppem_y)),
        None => available.into_iter().next(),
    }
}

fn eblc_glyph<'a>(font: &FontRef<'a>, glyph: GlyphId, size: Option<f32>) -> Option<TableGlyph<'a>> {
    let eblc = font.eblc().ok()?;
    let ebdt = font.ebdt().ok()?;
    let strikes = eblc.bitmap_sizes();
    let available = strikes.iter().filter_map(|s| {
        let loc = s.location(eblc.offset_data(), glyph).ok()?;
        let data = ebdt.data(&loc).ok()?;
        Some(TableGlyph {
            data,
            ppem_y: s.ppem_y,
            bit_depth: s.bit_depth,
        })
    });
    match size {
        Some(size) => best_strike(available, size, |g| f32::from(g.ppem_y)),
        None => available.into_iter().next(),
    }
}

fn table_glyph<'a>(
    font: &FontRef<'a>,
    glyph: GlyphId,
    size: Option<f32>,
) -> Option<TableGlyph<'a>> {
    cblc_glyph(font, glyph, size).or_else(|| eblc_glyph(font, glyph, size))
}

/// `has_bitmap_glyph`：首个 strike 里有这个字形（不按字号挑选；Skia fontations
/// `bitmap.rs` 同样在未给字号时取 `strikes.get(0)` / `strikes.next()`，不遍历其余 strike）。
fn has_bitmap_glyph(font: &FontRef<'_>, glyph: GlyphId) -> bool {
    sbix_glyph(font, glyph, None).is_some() || table_glyph(font, glyph, None).is_some()
}

fn glyf_bounds(font: &FontRef<'_>, glyph: GlyphId) -> Option<(i16, i16)> {
    let glyf = font.glyf().ok()?;
    let g = font.loca(None).ok()?.get_glyf(glyph, &glyf).ok()??;
    Some((g.x_min(), g.y_min()))
}

/// `bitmap_glyph(font, glyph, fScale.y())`。
fn bitmap_glyph<'a>(font: &FontRef<'a>, glyph: GlyphId, size: f32) -> Option<BitmapGlyph<'a>> {
    if let Some(sbix) = sbix_glyph(font, glyph, Some(size)) {
        // sbix：有轮廓时图的设计原点放在字形包围盒左下角 (xMin, yMin)。
        let y_min = glyf_bounds(font, glyph).map(|(_, y)| y).unwrap_or(0);
        let lsb = GlyphMetrics::new(font, Size::unscaled(), LocationRef::default())
            .left_side_bearing(glyph)
            .unwrap_or(0.);
        return Some(BitmapGlyph {
            pixels: Pixels::Png(sbix.data.data()),
            metrics: Metrics {
                bearing_x: lsb,
                bearing_y: f32::from(y_min),
                inner_bearing_x: f32::from(sbix.data.origin_offset_x()),
                inner_bearing_y: f32::from(sbix.data.origin_offset_y()),
                ppem_y: f32::from(sbix.ppem),
                origin_bottom_left: true,
            },
        });
    }
    let table = table_glyph(font, glyph, Some(size))?;
    let (bearing_x, bearing_y, width, height) = match &table.data.metrics {
        BitmapMetrics::Small(m) => (m.bearing_x(), m.bearing_y(), m.width, m.height),
        BitmapMetrics::Big(m) => (m.hori_bearing_x(), m.hori_bearing_y(), m.width, m.height),
    };
    let metrics = Metrics {
        bearing_x: 0.,
        bearing_y: 0.,
        inner_bearing_x: f32::from(bearing_x),
        inner_bearing_y: f32::from(bearing_y),
        ppem_y: f32::from(table.ppem_y),
        origin_bottom_left: false,
    };
    match table.data.content {
        BitmapContent::Data(BitmapDataFormat::Png, png) => Some(BitmapGlyph {
            pixels: Pixels::Png(png),
            metrics,
        }),
        BitmapContent::Data(format, raw) => {
            let (width, height) = (u32::from(width), u32::from(height));
            if width == 0 || height == 0 {
                return None;
            }
            let mask = MaskData {
                bpp: table.bit_depth,
                is_packed: matches!(format, BitmapDataFormat::BitAligned),
                data: raw,
            };
            let data = mask.decode(width, height).ok()?;
            Some(BitmapGlyph {
                pixels: Pixels::Alpha {
                    data,
                    width,
                    height,
                },
                metrics,
            })
        }
        BitmapContent::Composite(_) => None,
    }
}

/// `embeddedBitmapStrikeCloseEnough`：单色 strike 只在四舍五入后的原生字号上使用。
fn strike_close_enough(strike: f32, requested: f32) -> bool {
    if strike <= 0. || requested <= 0. {
        return false;
    }
    libm::roundf(strike) == libm::roundf(requested)
}

/// 读取嵌入字形自己的水平前进，不为度量分配或解码像素。
/// sbix 没有前进字段。灰度字形和绘制端一样只在原生档位使用。
pub(crate) fn horizontal_advance(font: &FontRef<'_>, glyph: GlyphId, size: f32) -> Option<f32> {
    if sbix_glyph(font, glyph, None).is_some() || table_glyph(font, glyph, None).is_none() {
        return None;
    }
    let table = table_glyph(font, glyph, Some(size))?;
    let ppem = f32::from(table.ppem_y);
    if ppem == 0. {
        return None;
    }
    match table.data.content {
        BitmapContent::Data(BitmapDataFormat::Png, data) if !data.is_empty() => {}
        BitmapContent::Data(BitmapDataFormat::ByteAligned | BitmapDataFormat::BitAligned, data)
            if !data.is_empty() && strike_close_enough(ppem, size) => {}
        _ => return None,
    }
    let advance = match table.data.metrics {
        BitmapMetrics::Small(m) => m.advance(),
        BitmapMetrics::Big(m) => m.hori_advance(),
    };
    Some(f32::from(advance) * size / ppem)
}

/// `generateMetrics` 的取舍：字形在 `ppem`（`fScale.y()`）下按位图绘制时返回位图。
/// `has_outlines` 为字体是否有 glyf / CFF / CFF2 轮廓；`embedded_bitmaps` 对应 `kEmbeddedBitmapText_Flag`。
pub(crate) fn select<'a>(
    font: &FontRef<'a>,
    glyph: GlyphId,
    ppem: f32,
    has_outlines: bool,
    embedded_bitmaps: bool,
) -> Option<BitmapGlyph<'a>> {
    if !has_bitmap_glyph(font, glyph) {
        return None;
    }
    let bitmap = bitmap_glyph(font, glyph, ppem)?;
    let alpha = matches!(bitmap.pixels, Pixels::Alpha { .. });
    let png = matches!(bitmap.pixels, Pixels::Png(data) if !data.is_empty());
    // 有轮廓时位图只在可用时接手：灰度位图要求启用内嵌位图且档位足够接近，彩色位图要求 PNG 非空。
    let usable = if alpha {
        embedded_bitmaps && strike_close_enough(bitmap.metrics.ppem_y, ppem)
    } else {
        png
    };
    if has_outlines && !usable {
        return None;
    }
    Some(bitmap)
}
