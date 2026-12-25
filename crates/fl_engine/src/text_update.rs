//! 两幅纯文字画面的局部重绘。共同的字形命令不会产生差异，
//! 从第一次变化起取两侧实际蒙版的并集。并集内仍要重放全部图元，
//! 否则会漏掉相同前缀伸入此处的附标和半透明文字。
use crate::{
    fonts::{FontRegistry, LoadedFont},
    frame::{Command, Frame, SCHEMA},
    glyph_mask::{self, MaskSink, Outcome, Run},
    glyph_metrics::{backend, GlyphMetricsBackend},
};
use std::sync::Arc;
use tiny_skia::{Color, IntRect, Pixmap};

/// 相对原画面的重绘结果。矩形以整帧设备像素表示，可比实际色差略宽。
pub enum TextUpdate {
    Same,
    Patch(IntRect, Pixmap),
}

/// 两遍都向蒙版管线提供整帧的设备边界，保证屏外剔除、直立字形
/// 顶边修正与子像素相位和整幅绘制一致。只在混合时扣掉局部原点。
struct Canvas<'a> {
    size: [u32; 2],
    pass: Pass<'a>,
}

enum Pass<'a> {
    Bounds(&'a mut Option<IntRect>),
    Paint(IntRect, &'a mut Pixmap),
}

impl Canvas<'_> {
    fn mask(
        &mut self,
        x: i64,
        y: i64,
        width: usize,
        len: usize,
        paint: impl FnOnce(&mut Pixmap, i64, i64) -> Result<(), String>,
    ) -> Result<(), String> {
        if len == 0 {
            return Ok(());
        }
        if width == 0 || len % width != 0 {
            return Err("无效的字形蒙版尺寸".into());
        }
        let [w, h] = self.size.map(i64::from);
        // 原点可在屏外，先在 i64 内裁剪，不能把远端字形绕回视口。
        let Some(rect) = IntRect::from_ltrb(
            x.clamp(0, w) as i32,
            y.clamp(0, h) as i32,
            x.saturating_add(width as i64).clamp(0, w) as i32,
            y.saturating_add((len / width) as i64).clamp(0, h) as i32,
        ) else {
            return Ok(());
        };
        match &mut self.pass {
            Pass::Bounds(bounds) => {
                **bounds = match **bounds {
                    None => Some(rect),
                    Some(a) => IntRect::from_ltrb(
                        rect.left().min(a.left()),
                        rect.top().min(a.top()),
                        rect.right().max(a.right()),
                        rect.bottom().max(a.bottom()),
                    ),
                };
            }
            Pass::Paint(area, tile) if area.intersect(&rect).is_some() => {
                paint(tile, x - i64::from(area.x()), y - i64::from(area.y()))?;
            }
            Pass::Paint(..) => {}
        }
        Ok(())
    }
}

impl MaskSink for Canvas<'_> {
    fn pixel_extent(&self) -> Option<[u32; 2]> {
        Some(self.size)
    }
    fn lcd(
        &mut self,
        x: i64,
        y: i64,
        w: usize,
        masks: &[[u32; 3]],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.mask(x, y, w, masks.len(), |tile, l, t| {
            tile.lcd(l, t, w, masks, color)
        })
    }
    fn lcd_lut(
        &mut self,
        x: i64,
        y: i64,
        w: usize,
        masks: &[[u8; 3]],
        lut: [&[u8; 256]; 3],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.mask(x, y, w, masks.len(), |tile, l, t| {
            tile.lcd_lut(l, t, w, masks, lut, color)
        })
    }
    fn a8(&mut self, x: i64, y: i64, w: usize, masks: &[u8], color: [u8; 4]) -> Result<(), String> {
        self.mask(x, y, w, masks.len(), |tile, l, t| {
            tile.a8(l, t, w, masks, color)
        })
    }
    fn a8_lut(
        &mut self,
        x: i64,
        y: i64,
        w: usize,
        masks: &[u8],
        lut: &[u8; 256],
        color: [u8; 4],
    ) -> Result<(), String> {
        self.mask(x, y, w, masks.len(), |tile, l, t| {
            tile.a8_lut(l, t, w, masks, lut, color)
        })
    }
    fn argb(&mut self, _: &crate::colr::ColorImage, _: u8) -> Result<(), String> {
        Err("彩色字形使用完整绘制".into())
    }
}

// 只接受从第一条命令起完全覆盖视口的同色实心底。其余背景若有
// 圆角、边框、非整数边缘或合成来源，交给完整绘制端处理。
fn solid(cmd: &Command, dpr: f64) -> Option<([u8; 4], [f64; 4])> {
    let Command::Box {
        rect,
        radii,
        widths: None,
        color,
        bleed: None,
        transformed: false,
        source: None,
    } = cmd
    else {
        return None;
    };
    if *radii != [[0.; 2]; 4] || color[3] != 255 || rect.width <= 0. || rect.height <= 0. {
        return None;
    }
    let edges = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
    edges
        .iter()
        .all(|n| n.fract() == 0. && (n * dpr).fract() == 0. && (n * dpr).abs() < 32767.)
        .then_some((*color, edges))
}
fn text_only(frame: &Frame) -> Option<([u8; 4], &[Command])> {
    let (first, rest) = frame.commands.split_first()?;
    let (canvas, [l, t, r, b]) = solid(first, frame.dpr)?;
    if l > 0. || t > 0. || r < frame.viewport[0] || b < frame.viewport[1] {
        return None;
    }
    // 原生分页在画布底色之后包一层页盒平移。这里仅消去恒等变换。
    let content = match rest {
        [Command::PushTransform {
            matrix,
            layer: false,
        }, inner @ .., Command::Pop]
            if *matrix == [1., 0., 0., 0., 1., 0., 0., 0., 1.] =>
        {
            inner
        }
        _ => rest,
    };
    let mut ink = content;
    while let Some((head @ Command::Box { .. }, more)) = ink.split_first() {
        if solid(head, frame.dpr)?.0 != canvas {
            return None;
        }
        ink = more;
    }
    ink.iter()
        .all(|cmd| matches!(cmd, Command::GlyphRun { source: None, .. }))
        .then_some((canvas, ink))
}

// 只有两次资源检查都得到同一份只读字节、字面和轴实例时，才能把
// 原画面的命令交给本次字体。合成粗体可能走轮廓描边，留给整幅绘制。
fn faces<'a>(
    old: &FontRegistry,
    page: &'a FontRegistry,
    frame: &Frame,
) -> Option<Vec<&'a LoadedFont>> {
    frame
        .fonts
        .iter()
        .map(|key| {
            let a = old.get(&key.family)?;
            let b = page.get(&key.family)?;
            (Arc::ptr_eq(&a.data, &b.data)
                && a.instance == b.instance
                && a.face_index == b.face_index
                && key.verify(b)
                && !key.synthetic_bold)
                .then_some(b)
        })
        .collect()
}
struct TextDraw<'a> {
    cache: glyph_mask::Cache<'a>,
    faces: Vec<&'a LoadedFont>,
    dpr: f64,
}
impl TextDraw<'_> {
    fn paint(&mut self, target: &mut Canvas<'_>, commands: &[Command]) -> Option<()> {
        for cmd in commands {
            let Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
                source: None,
            } = cmd
            else {
                return None;
            };
            let loaded = self.faces.get(*font)?;
            if color[3] == 0 {
                continue;
            }
            let item = Run {
                font: loaded,
                font_index: *font,
                font_weight: *font_weight,
                font_size: *font_size,
                dpr: self.dpr,
                linear: *linear,
                glyphs,
                color: *color,
                opaque_target: true,
            };
            if !matches!(
                glyph_mask::draw_into(target, &mut self.cache, &item).ok()?,
                Outcome::Drawn
            ) {
                return None;
            }
        }
        Some(())
    }
}

fn shared_view(old: &Frame, page: &Frame) -> Option<[u32; 2]> {
    if backend() != GlyphMetricsBackend::Exact
        || old.dpr != page.dpr
        || page.viewport != old.viewport
        || old.schema != SCHEMA
        || page.schema != SCHEMA
        || old.fonts != page.fonts
        || !old.images.is_empty()
        || !page.images.is_empty()
        || !page.dpr.is_finite()
        || page.dpr <= 0.
    {
        return None;
    }
    let size = page.viewport.map(|v| (v * page.dpr).round() as u32);
    // 宿主只保留不超过 8 MiB 的原点图。两次裁剪始终使用同一设备范围。
    (!size.contains(&0) && u64::from(size[0]) * u64::from(size[1]) <= 2 * 1024 * 1024)
        .then_some(size)
}
impl TextUpdate {
    /// 原图必须来自同一宿主已成功绘制的静态帧。无法证明局部重绘
    /// 与整幅绘制等价、或所需区域大于半屏时，返回 None 让调用方整幅绘制。
    pub fn between(
        old: &Frame,
        old_fonts: &FontRegistry,
        page: &Frame,
        fonts: &FontRegistry,
    ) -> Option<Self> {
        let size = shared_view(old, page)?;
        let (before, a) = text_only(old)?;
        let (color, b) = text_only(page)?;
        if before != color {
            return None;
        }
        let mut draw = TextDraw {
            cache: glyph_mask::Cache::new(glyph_mask::Platform::Publication),
            faces: faces(old_fonts, fonts, page)?,
            dpr: page.dpr,
        };
        let count = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let mut ink = None;
        let mut canvas = Canvas {
            size,
            pass: Pass::Bounds(&mut ink),
        };
        draw.paint(&mut canvas, &a[count..])?;
        draw.paint(&mut canvas, &b[count..])?;
        let Some(rect) = ink else {
            return Some(Self::Same);
        };
        if u64::from(rect.width()) * u64::from(rect.height()) * 2
            > u64::from(size[0]) * u64::from(size[1])
        {
            return None;
        }
        let mut tile = Pixmap::new(rect.width(), rect.height())?;
        tile.fill(Color::from_rgba8(color[0], color[1], color[2], color[3]));
        draw.paint(
            &mut Canvas {
                size,
                pass: Pass::Paint(rect, &mut tile),
            },
            b,
        )?;
        Some(Self::Patch(rect, tile))
    }
}

#[cfg(test)]
mod tests;
