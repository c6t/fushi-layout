//! Skia 光栅化末端的「真实 blitter」：`SkBlitter` 的虚函数接口与默认实现、`SkRectClipBlitter`、
//! N32 目标上的纯色 `SkARGB32_Blitter` / `SkARGB32_Opaque_Blitter` / `SkARGB32_Black_Blitter`，
//! 以及矩形专用扫描器 `SkScan::AntiFillRect`。
//!
//! 对照源码同 `lib.rs`（Chrome 158 钉的 Skia `3279352f`）：
//! - `src/core/SkBlitter.cpp`、`src/core/SkBlitter.h`（`blitAntiRect`、`blitFatAntiRect`、`blitAntiH2`、
//!   `SkRectClipBlitter`）；
//! - `src/core/SkBlitter_ARGB32.cpp`、`src/core/SkColorData.h`、`src/opts/SkBlitRow_opts.h`
//!   （`blit_row_color32`）、`src/opts/SkBlitMask_opts.h`（x86 的 `Sk4px` 分支 `blit_mask_d32_a8`）；
//! - `src/core/SkScan_Antihair.cpp`（`antifilldot8`、`do_scanline`、`SkScan::AntiFillRect`、
//!   `SkScan::AntiFrameRect` 及其 `innerstrokedot8` / `inner_scanline` / `align_thin_stroke`）。
//!
//! 像素按 `SkPMColor` 打包（A 在 24 位、R 16、G 8、B 0，即 Linux 的 BGRA）后做与 C++ 相同的整数运算，
//! 跨通道进位也如实保留；写回 tiny-skia 的预乘 RGBA 字节。全部是整数 / 定点运算。

use super::{floor2int, IRect};

/// `MaskAdditiveBlitter` 的掩码：像素 `(x, y)` 位于 `buf[1 + (y - top)·row_bytes + (x - left)]`。
pub struct MaskRef<'a> {
    pub buf: &'a [u8],
    pub left: i32,
    pub top: i32,
    pub row_bytes: i32,
}

impl MaskRef<'_> {
    /// 像素 `(x, y)` 的覆盖率；越出掩码缓冲区时为 0。
    pub fn get(&self, x: i32, y: i32) -> u8 {
        let idx = 1_i64
            + i64::from(y.wrapping_sub(self.top)) * i64::from(self.row_bytes)
            + i64::from(x.wrapping_sub(self.left));
        usize::try_from(idx)
            .ok()
            .and_then(|i| self.buf.get(i).copied())
            .unwrap_or(0)
    }
}

/// `SkBlitter` 的虚函数接口。`blit_anti_h` 的游程按像素展开（所有实现都逐像素同样处理一个游程）。
pub trait Sink {
    fn blit_h(&mut self, x: i32, y: i32, width: i32);
    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]);
    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8);
    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32);
    fn blit_mask(&mut self, mask: &MaskRef, clip: &IRect);

    /// `SkBlitter::blitAntiRect` 默认实现。
    fn blit_anti_rect(&mut self, mut x: i32, y: i32, width: i32, height: i32, la: u8, ra: u8) {
        if la > 0 {
            self.blit_v(x, y, height, la);
        }
        x = x.wrapping_add(1);
        if width > 0 {
            self.blit_rect(x, y, width, height);
            x = x.wrapping_add(width);
        }
        if ra > 0 {
            self.blit_v(x, y, height, ra);
        }
    }

    /// `SkBlitter::blitAntiH2` 默认实现：两个单像素游程。
    fn blit_anti_h2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        self.blit_anti_h(x, y, &[a0, a1]);
    }

    /// `SkBlitter::blitAntiV2` 默认实现：(x, y) 与 (x, y + 1) 各一个单像素游程。
    fn blit_anti_v2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        self.blit_anti_h(x, y, &[a0]);
        self.blit_anti_h(x, y.wrapping_add(1), &[a1]);
    }

    /// `SkBlitter::blitFatAntiRect`（非虚函数，经由本对象的 `blitAntiH` / `blitAntiRect`）。
    fn blit_fat_anti_rect(&mut self, rect: [f32; 4]) {
        let bounds = IRect {
            l: floor2int(rect[0]),
            t: floor2int(rect[1]),
            r: super::ceil2int(rect[2]),
            b: super::ceil2int(rect[3]),
        };
        if bounds.height() == 0 {
            return;
        }
        // scalar_to_alpha：吸附到 0 / 255。
        let to_alpha = |a: f32| -> u8 {
            let alpha = (a * 255.) as i32 as u8;
            if alpha > 247 {
                0xFF
            } else if alpha < 8 {
                0
            } else {
                alpha
            }
        };
        let bw = bounds.width();
        let partial_l = bounds.l.wrapping_add(1) as f32 - rect[0];
        let partial_r = rect[2] - bounds.r.wrapping_sub(1) as f32;
        let mut partial_t = bounds.t.wrapping_add(1) as f32 - rect[1];
        let partial_b = rect[3] - bounds.b.wrapping_sub(1) as f32;
        if bounds.height() == 1 {
            partial_t = rect[3] - rect[1];
        }
        let row = |l: u8, m: u8, r: u8| -> Vec<u8> {
            let n = usize::try_from(bw).unwrap_or(0);
            let mut v = vec![m; n];
            if n > 0 {
                v[0] = l;
                v[n - 1] = r;
            }
            v
        };
        let top = row(
            to_alpha(partial_l * partial_t),
            to_alpha(partial_t),
            to_alpha(partial_r * partial_t),
        );
        self.blit_anti_h(bounds.l, bounds.t, &top);
        if bounds.height() > 2 {
            self.blit_anti_rect(
                bounds.l,
                bounds.t.wrapping_add(1),
                bw.wrapping_sub(2),
                bounds.height().wrapping_sub(2),
                to_alpha(partial_l),
                to_alpha(partial_r),
            );
        }
        if bounds.height() > 1 {
            let bot = row(
                to_alpha(partial_l * partial_b),
                to_alpha(partial_b),
                to_alpha(partial_r * partial_b),
            );
            self.blit_anti_h(bounds.l, bounds.b.wrapping_sub(1), &bot);
        }
    }
}

// ───────────────────────────── SkRectClipBlitter ─────────────────────────────

/// `SkRectClipBlitter`：把所有输出裁到 `clip` 内再转给下层（未覆写的 `blitAntiH2` 走默认实现）。
pub(super) struct RectClip<'a> {
    pub(super) inner: &'a mut dyn Sink,
    pub(super) clip: IRect,
}

impl Sink for RectClip<'_> {
    fn blit_h(&mut self, left: i32, y: i32, width: i32) {
        if !(y >= self.clip.t && y < self.clip.b) {
            return;
        }
        let mut left = left;
        let mut right = left.wrapping_add(width);
        if left < self.clip.l {
            left = self.clip.l;
        }
        if right > self.clip.r {
            right = self.clip.r;
        }
        let width = right.wrapping_sub(left);
        if width > 0 {
            self.inner.blit_h(left, y, width);
        }
    }

    fn blit_anti_h(&mut self, left: i32, y: i32, aa: &[u8]) {
        if !(y >= self.clip.t && y < self.clip.b) || left >= self.clip.r {
            return;
        }
        let x0 = left;
        let x1 = left.wrapping_add(aa.len() as i32);
        if x1 <= self.clip.l {
            return;
        }
        let mut start = 0_usize;
        let mut nx0 = x0;
        if x0 < self.clip.l {
            start = self.clip.l.wrapping_sub(x0) as usize;
            nx0 = self.clip.l;
        }
        let mut nx1 = x1;
        if x1 > self.clip.r {
            nx1 = self.clip.r;
        }
        let len = nx1.wrapping_sub(nx0) as usize;
        self.inner.blit_anti_h(nx0, y, &aa[start..start + len]);
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if !(x >= self.clip.l && x < self.clip.r) {
            return;
        }
        let mut y0 = y;
        let mut y1 = y.wrapping_add(height);
        if y0 < self.clip.t {
            y0 = self.clip.t;
        }
        if y1 > self.clip.b {
            y1 = self.clip.b;
        }
        if y0 < y1 {
            self.inner.blit_v(x, y0, y1.wrapping_sub(y0), alpha);
        }
    }

    fn blit_rect(&mut self, left: i32, y: i32, width: i32, height: i32) {
        let r = IRect {
            l: left,
            t: y,
            r: left.wrapping_add(width),
            b: y.wrapping_add(height),
        };
        if let Some(r) = r.intersect(&self.clip) {
            self.inner.blit_rect(r.l, r.t, r.width(), r.height());
        }
    }

    fn blit_anti_rect(&mut self, left: i32, y: i32, width: i32, height: i32, la: u8, ra: u8) {
        // 真实宽度是 width + 2。
        let full_r = left.wrapping_add(width).wrapping_add(2);
        let r = IRect {
            l: left,
            t: y,
            r: full_r,
            b: y.wrapping_add(height),
        };
        let Some(r) = r.intersect(&self.clip) else {
            return;
        };
        let mut la = la;
        let mut ra = ra;
        if r.l != left {
            la = 255;
        }
        if r.r != full_r {
            ra = 255;
        }
        if la == 255 && ra == 255 {
            self.inner.blit_rect(r.l, r.t, r.width(), r.height());
        } else if r.width() == 1 {
            if r.l == left {
                self.inner.blit_v(r.l, r.t, r.height(), la);
            } else {
                self.inner.blit_v(r.l, r.t, r.height(), ra);
            }
        } else {
            self.inner
                .blit_anti_rect(r.l, r.t, r.width().wrapping_sub(2), r.height(), la, ra);
        }
    }

    fn blit_mask(&mut self, mask: &MaskRef, clip: &IRect) {
        if let Some(r) = clip.intersect(&self.clip) {
            self.inner.blit_mask(mask, &r);
        }
    }
}

// ───────────────────────────── N32 纯色 blitter（SkBlitter_ARGB32.cpp） ─────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// `SkARGB32_Blitter`（颜色半透明）。
    General,
    /// `SkARGB32_Opaque_Blitter`。
    Opaque,
    /// `SkARGB32_Black_Blitter`（`SK_ColorBLACK`）。
    Black,
}

/// `SkMulDiv255Round`。
fn mul_div255_round(a: u32, b: u32) -> u32 {
    let prod = a.wrapping_mul(b).wrapping_add(128);
    prod.wrapping_add(prod >> 8) >> 8
}

/// `SkAlphaMulQ`：两条 16 位通道并行乘 `scale` 再右移 8 位。
fn alpha_mul_q(c: u32, scale: u32) -> u32 {
    const MASK: u32 = 0x00FF_00FF;
    let rb = ((c & MASK).wrapping_mul(scale)) >> 8;
    let ag = ((c >> 8) & MASK).wrapping_mul(scale);
    (rb & MASK) | (ag & !MASK)
}

/// `SkAlphaMulInv256`。
fn alpha_mul_inv256(value: u32, alpha256: u32) -> u32 {
    let prod = 0xFFFF_u32.wrapping_sub(value.wrapping_mul(alpha256));
    prod.wrapping_add(prod >> 8) >> 8
}

/// `SkBlendARGB32`（保留跨通道进位）。
fn blend_argb32(src: u32, dst: u32, aa: u32) -> u32 {
    const MASK: u32 = 0x00FF_00FF;
    let src_scale = aa.wrapping_add(1);
    let dst_scale = alpha_mul_inv256(src >> 24, src_scale);
    let src_rb = (src & MASK).wrapping_mul(src_scale);
    let src_ag = ((src >> 8) & MASK).wrapping_mul(src_scale);
    let dst_rb = (dst & MASK).wrapping_mul(dst_scale);
    let dst_ag = ((dst >> 8) & MASK).wrapping_mul(dst_scale);
    ((src_rb.wrapping_add(dst_rb) >> 8) & MASK) | (src_ag.wrapping_add(dst_ag) & !MASK)
}

/// 逐 8 位通道运算。
fn lanes(a: u32, b: u32, f: impl Fn(u32, u32) -> u32) -> u32 {
    let mut out = 0_u32;
    for shift in [0_u32, 8, 16, 24] {
        let v = f((a >> shift) & 0xFF, (b >> shift) & 0xFF) & 0xFF;
        out |= v << shift;
    }
    out
}

/// `SkFastFourByteInterp`（64 位 splay 版本：四条 16 位通道互不进位）。
fn fast_four_byte_interp(src: u32, dst: u32, weight: u32) -> u32 {
    let scale = weight.wrapping_add(weight >> 7);
    lanes(src, dst, |s, d| {
        s.wrapping_mul(scale)
            .wrapping_add(256_u32.wrapping_sub(scale).wrapping_mul(d))
            >> 8
    })
}

/// `SkBlitRow::Color32` 对单个像素：alpha 0 不变、255 直接覆盖，否则 `blit_row_color32`。
fn color32(dst: u32, color: u32) -> u32 {
    match color >> 24 {
        0 => dst,
        255 => color,
        a => {
            let inv_a = 256 - a;
            lanes(dst, color, |d, c| {
                ((d.wrapping_mul(inv_a)) >> 8).wrapping_add(c)
            })
        }
    }
}

/// `Sk4px::approxMulDiv255`：`(a·b + a) >> 8`。
fn approx_mul_div255(a: u32, b: u32) -> u32 {
    a.wrapping_mul(b).wrapping_add(a) >> 8
}

/// N32 目标（tiny-skia 的预乘 RGBA 字节）上的纯色 SrcOver blitter。
pub(super) struct Argb<'a> {
    px: &'a mut [u8],
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    pm: u32,
    src_a: u32,
    kind: Kind,
}

impl<'a> Argb<'a> {
    /// `SkARGB32_Blitter` 构造：`fPMColor = SkPreMultiplyColor(color)`；`color` 为非预乘 RGBA。
    #[cfg(test)]
    pub(super) fn new(px: &'a mut [u8], w: i32, h: i32, color: [u8; 4]) -> Argb<'a> {
        Self::new_at(px, 0, 0, w, h, color)
    }

    /// 带整数设备像素原点偏移 `(ox, oy)` 的 blitter：目标缓冲仅覆盖 `[ox..ox+w, oy..oy+h)`，
    /// 写入前在整数设备像素上减去原点，不改动上游几何或定点数运算。
    pub(super) fn new_at(
        px: &'a mut [u8],
        ox: i32,
        oy: i32,
        w: i32,
        h: i32,
        color: [u8; 4],
    ) -> Argb<'a> {
        let [r, g, b, a] = color.map(u32::from);
        let (r, g, b) = if a != 255 {
            (
                mul_div255_round(r, a),
                mul_div255_round(g, a),
                mul_div255_round(b, a),
            )
        } else {
            (r, g, b)
        };
        let kind = if color == [0, 0, 0, 255] {
            Kind::Black
        } else if a == 255 {
            Kind::Opaque
        } else {
            Kind::General
        };
        Argb {
            px,
            ox,
            oy,
            w,
            h,
            pm: (a << 24) | (r << 16) | (g << 8) | b,
            src_a: a,
            kind,
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let lx = x.checked_sub(self.ox)?;
        let ly = y.checked_sub(self.oy)?;
        if lx < 0 || ly < 0 || lx >= self.w || ly >= self.h {
            return None;
        }
        Some((ly as usize * self.w as usize + lx as usize) * 4)
    }

    /// 对一个像素施加 `f(SkPMColor) -> SkPMColor`。
    fn apply(&mut self, x: i32, y: i32, f: impl Fn(u32) -> u32) {
        let Some(i) = self.index(x, y) else {
            return;
        };
        let p = &mut self.px[i..i + 4];
        let d = (u32::from(p[3]) << 24)
            | (u32::from(p[0]) << 16)
            | (u32::from(p[1]) << 8)
            | u32::from(p[2]);
        let v = f(d);
        p[0] = (v >> 16) as u8;
        p[1] = (v >> 8) as u8;
        p[2] = v as u8;
        p[3] = (v >> 24) as u8;
    }
}

impl Sink for Argb<'_> {
    /// `SkARGB32_Blitter::blitH`。
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        if width <= 0 || self.src_a == 0 {
            return;
        }
        let Some(ly) = y.checked_sub(self.oy) else {
            return;
        };
        if ly < 0 || ly >= self.h {
            return;
        }
        let x0 = x.max(self.ox);
        let x1 = x.saturating_add(width).min(self.ox.saturating_add(self.w));
        if x0 >= x1 {
            return;
        }
        let start = (ly as usize * self.w as usize + (x0 - self.ox) as usize) * 4;
        let len = (x1 - x0) as usize * 4;
        let row = &mut self.px[start..start + len];
        let pm = self.pm;
        if self.src_a == 255 {
            let rgba = [(pm >> 16) as u8, (pm >> 8) as u8, pm as u8, 255];
            for p in row.chunks_exact_mut(4) {
                p.copy_from_slice(&rgba);
            }
        } else {
            for p in row.chunks_exact_mut(4) {
                let d = (u32::from(p[3]) << 24)
                    | (u32::from(p[0]) << 16)
                    | (u32::from(p[1]) << 8)
                    | u32::from(p[2]);
                let v = color32(d, pm);
                p[0] = (v >> 16) as u8;
                p[1] = (v >> 8) as u8;
                p[2] = v as u8;
                p[3] = (v >> 24) as u8;
            }
        }
    }

    /// `SkARGB32_Opaque_Blitter::blitAntiH` / `SkARGB32_Blitter::blitAntiH`
    /// （黑色版本与不透明版本逐位相同：`SkAlphaMulQ(黑, aa + 1)` 的 alpha 恰为 aa）。
    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        if (self.kind == Kind::General && self.src_a == 0) || aa.is_empty() {
            return;
        }
        let Some(ly) = y.checked_sub(self.oy) else {
            return;
        };
        if ly < 0 || ly >= self.h {
            return;
        }
        let x0 = x.max(self.ox);
        let x1 = x
            .saturating_add(i32::try_from(aa.len()).unwrap_or(i32::MAX))
            .min(self.ox.saturating_add(self.w));
        if x0 >= x1 {
            return;
        }
        let skip = (x0 - x) as usize;
        let count = (x1 - x0) as usize;
        let start = (ly as usize * self.w as usize + (x0 - self.ox) as usize) * 4;
        let row = &mut self.px[start..start + count * 4];
        let (pm, kind) = (self.pm, self.kind);
        let opaque_rgba = [(pm >> 16) as u8, (pm >> 8) as u8, pm as u8, 255];
        for (&a, p) in aa[skip..skip + count].iter().zip(row.chunks_exact_mut(4)) {
            let a = u32::from(a);
            if a == 0 {
                continue;
            }
            if a == 255 && kind != Kind::General {
                p.copy_from_slice(&opaque_rgba);
            } else {
                let sc = alpha_mul_q(pm, a + 1);
                let d = (u32::from(p[3]) << 24)
                    | (u32::from(p[0]) << 16)
                    | (u32::from(p[1]) << 8)
                    | u32::from(p[2]);
                let v = color32(d, sc);
                p[0] = (v >> 16) as u8;
                p[1] = (v >> 8) as u8;
                p[2] = v as u8;
                p[3] = (v >> 24) as u8;
            }
        }
    }

    /// `SkARGB32_Blitter::blitV`（三个变体共用）。
    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if alpha == 0 || self.src_a == 0 {
            return;
        }
        let mut color = self.pm;
        if alpha != 255 {
            color = alpha_mul_q(color, u32::from(alpha) + 1);
        }
        let dst_scale = 256 - (color >> 24);
        for j in 0..height.max(0) {
            self.apply(x, y.wrapping_add(j), |d| {
                color.wrapping_add(alpha_mul_q(d, dst_scale))
            });
        }
    }

    /// `SkARGB32_Blitter::blitRect`。
    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        if self.src_a == 0 || width <= 0 || height <= 0 {
            return;
        }
        let x0 = x.max(self.ox);
        let y0 = y.max(self.oy);
        let x1 = x.saturating_add(width).min(self.ox.saturating_add(self.w));
        let y1 = y.saturating_add(height).min(self.oy.saturating_add(self.h));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let row_px = (x1 - x0) as usize;
        let row_bytes = row_px * 4;
        let stride = self.w as usize * 4;
        let x_off = (x0 - self.ox) as usize * 4;
        let pm = self.pm;
        if self.src_a == 255 {
            let rgba = [(pm >> 16) as u8, (pm >> 8) as u8, pm as u8, 255];
            for py in y0..y1 {
                let start = (py - self.oy) as usize * stride + x_off;
                for p in self.px[start..start + row_bytes].chunks_exact_mut(4) {
                    p.copy_from_slice(&rgba);
                }
            }
        } else {
            for py in y0..y1 {
                let start = (py - self.oy) as usize * stride + x_off;
                for p in self.px[start..start + row_bytes].chunks_exact_mut(4) {
                    let d = (u32::from(p[3]) << 24)
                        | (u32::from(p[0]) << 16)
                        | (u32::from(p[1]) << 8)
                        | u32::from(p[2]);
                    let v = color32(d, pm);
                    p[0] = (v >> 16) as u8;
                    p[1] = (v >> 8) as u8;
                    p[2] = v as u8;
                    p[3] = (v >> 24) as u8;
                }
            }
        }
    }

    /// `blitMask` → `blit_color` → `SkOpts::blit_mask_d32_a8`（黑 / 不透明 / 一般三种核）。
    fn blit_mask(&mut self, mask: &MaskRef, clip: &IRect) {
        if self.kind == Kind::General && self.src_a == 0 {
            return;
        }
        let (pm, kind) = (self.pm, self.kind);
        for y in clip.t..clip.b {
            for x in clip.l..clip.r {
                let aa = u32::from(mask.get(x, y));
                self.apply(x, y, |d| match kind {
                    // (aa & 0xFF000000) + d·(1 − aa)
                    Kind::Black => (aa << 24)
                        .wrapping_add(lanes(d, 0, |dc, _| approx_mul_div255(dc, 255 - aa))),
                    // s·aa + d·(1 − aa)
                    Kind::Opaque => lanes(pm, d, |s, dc| {
                        approx_mul_div255(s, aa).wrapping_add(approx_mul_div255(dc, 255 - aa))
                    }),
                    // s·aa + d·(1 − s.a·aa)
                    Kind::General => {
                        let left = lanes(pm, 0, |s, _| approx_mul_div255(s, aa));
                        let inv = 255 - (left >> 24);
                        lanes(left, d, |l, dc| l.wrapping_add(approx_mul_div255(dc, inv)))
                    }
                });
            }
        }
    }

    /// `SkARGB32_Blitter::blitAntiH2`（`SkBlendARGB32`）/ 不透明版本（`SkFastFourByteInterp`）/
    /// 黑色版本（`(a << 24) + SkAlphaMulQ(d, 256 − a)`）。
    fn blit_anti_h2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        let (pm, kind) = (self.pm, self.kind);
        for (i, a) in [a0, a1].into_iter().enumerate() {
            let a = u32::from(a);
            self.apply(x.wrapping_add(i as i32), y, |d| match kind {
                Kind::General => blend_argb32(pm, d, a),
                Kind::Opaque => fast_four_byte_interp(pm, d, a),
                Kind::Black => (a << 24).wrapping_add(alpha_mul_q(d, 256 - a)),
            });
        }
    }

    /// `SkARGB32_Blitter::blitAntiV2` / 不透明版本 / 黑色版本：与 `blitAntiH2` 同核，
    /// 作用在 (x, y) 与 (x, y + 1)。
    fn blit_anti_v2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        let (pm, kind) = (self.pm, self.kind);
        for (j, a) in [a0, a1].into_iter().enumerate() {
            let a = u32::from(a);
            self.apply(x, y.wrapping_add(j as i32), |d| match kind {
                Kind::General => blend_argb32(pm, d, a),
                Kind::Opaque => fast_four_byte_interp(pm, d, a),
                Kind::Black => (a << 24).wrapping_add(alpha_mul_q(d, 256 - a)),
            });
        }
    }
}

// ───────────────────────────── SkAAClip::Builder::Blitter ─────────────────────────────

/// `SkAAClip::Builder::Blitter`：把扫描结果按游程原样记成覆盖率（不做混合），横向截到
/// `bounds`；未写到的像素为 0（`checkForYGap` 补的空行）。
pub(super) struct Coverage {
    pub(super) px: Vec<u8>,
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    /// `fBuilder->fBounds`。
    pub(super) bounds: IRect,
}

impl Coverage {
    /// `device` 为覆盖率缓冲对应的设备整数矩形（左上角为 `(device.l, device.t)`）。
    pub(super) fn new(device: IRect) -> Coverage {
        let (w, h) = (device.width().max(0), device.height().max(0));
        Coverage {
            px: vec![0; w as usize * h as usize],
            ox: device.l,
            oy: device.t,
            w,
            h,
            bounds: device,
        }
    }

    /// `addRun(x, y, alpha, count)`。
    fn run(&mut self, x: i32, y: i32, alpha: u8, count: i32) {
        let Some(ly) = y.checked_sub(self.oy) else {
            return;
        };
        if ly < 0 || ly >= self.h {
            return;
        }
        let row = ly as usize * self.w as usize;
        for i in 0..count.max(0) {
            let xi = x.wrapping_add(i);
            let Some(lx) = xi.checked_sub(self.ox) else {
                continue;
            };
            if lx < 0 || lx >= self.w {
                continue;
            }
            self.px[row + lx as usize] = alpha;
        }
    }
}

impl Sink for Coverage {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        self.run(x, y, 0xFF, width);
    }

    /// 游程越出 `[fLeft, fRight)` 的部分被截掉。
    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        for (i, &a) in aa.iter().enumerate() {
            let xi = x.wrapping_add(i as i32);
            if xi >= self.bounds.l && xi < self.bounds.r {
                self.run(xi, y, a, 1);
            }
        }
    }

    /// 高度 1 时走 `blitAntiH`，否则 `addColumn`。
    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if height == 1 {
            self.blit_anti_h(x, y, &[alpha]);
        } else {
            for j in 0..height.max(0) {
                self.run(x, y.wrapping_add(j), alpha, 1);
            }
        }
    }

    /// `addRectRun`。
    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        for j in 0..height.max(0) {
            self.run(x, y.wrapping_add(j), 0xFF, width);
        }
    }

    /// `addAntiRectRun`：左列 `la`、中间 `width` 列 0xFF、右列 `ra`。
    fn blit_anti_rect(&mut self, x: i32, y: i32, width: i32, height: i32, la: u8, ra: u8) {
        for j in 0..height.max(0) {
            let yj = y.wrapping_add(j);
            self.run(x, yj, la, 1);
            self.run(x.wrapping_add(1), yj, 0xFF, width);
            self.run(x.wrapping_add(1).wrapping_add(width), yj, ra, 1);
        }
    }

    /// `forceRLE` 下不会产生掩码（Skia 此处为 `unexpected()`）。
    fn blit_mask(&mut self, _mask: &MaskRef, _clip: &IRect) {}
}

// ───────────────────────────── SkScan::AntiFillRect（SkScan_Antihair.cpp） ─────────────────────────────

/// `SkAlphaMul(value, alpha256)`。
fn alpha_mul(value: i32, alpha256: i32) -> i32 {
    value.wrapping_mul(alpha256) >> 8
}

/// `call_hline_blitter`：一个 `count` 宽、alpha 恒定的游程。
fn call_hline_blitter(sink: &mut dyn Sink, x: i32, y: i32, count: i32, alpha: i32) {
    let n = usize::try_from(count).unwrap_or(0);
    sink.blit_anti_h(x, y, &vec![alpha as u8; n]);
}

/// `do_scanline`（24.8 定点）。
fn do_scanline(l: i32, top: i32, r: i32, alpha: i32, sink: &mut dyn Sink) {
    if (l >> 8) == (r.wrapping_sub(1) >> 8) {
        // 1×1 像素
        sink.blit_v(l >> 8, top, 1, alpha_mul(alpha, r.wrapping_sub(l)) as u8);
        return;
    }
    let mut left = l >> 8;
    if l & 0xFF != 0 {
        sink.blit_v(left, top, 1, alpha_mul(alpha, 256 - (l & 0xFF)) as u8);
        left = left.wrapping_add(1);
    }
    let rite = r >> 8;
    let width = rite.wrapping_sub(left);
    if width > 0 {
        call_hline_blitter(sink, left, top, width, alpha);
    }
    if r & 0xFF != 0 {
        sink.blit_v(rite, top, 1, alpha_mul(alpha, r & 0xFF) as u8);
    }
}

/// `antifilldot8`：`fill_inner` 为 false 时只画外圈（`SkScan::AntiFrameRect` 的外沿）。
fn antifilldot8(l: i32, t: i32, r: i32, b: i32, sink: &mut dyn Sink, fill_inner: bool) {
    if l >= r || t >= b {
        return;
    }
    let mut top = t >> 8;
    if top == (b.wrapping_sub(1) >> 8) {
        // 只有一条扫描线
        do_scanline(l, top, r, b.wrapping_sub(t).wrapping_sub(1), sink);
        return;
    }
    if t & 0xFF != 0 {
        do_scanline(l, top, r, 256 - (t & 0xFF), sink);
        top = top.wrapping_add(1);
    }
    let bot = b >> 8;
    let height = bot.wrapping_sub(top);
    if height > 0 {
        let mut left = l >> 8;
        if left == (r.wrapping_sub(1) >> 8) {
            // 只有一个像素宽
            sink.blit_v(left, top, height, r.wrapping_sub(l).wrapping_sub(1) as u8);
        } else {
            if l & 0xFF != 0 {
                sink.blit_v(left, top, height, (256 - (l & 0xFF)) as u8);
                left = left.wrapping_add(1);
            }
            let rite = r >> 8;
            let width = rite.wrapping_sub(left);
            if width > 0 && fill_inner {
                sink.blit_rect(left, top, width, height);
            }
            if r & 0xFF != 0 {
                sink.blit_v(rite, top, height, (r & 0xFF) as u8);
            }
        }
    }
    if b & 0xFF != 0 {
        do_scanline(l, bot, r, b & 0xFF, sink);
    }
}

/// `SkFloatToFixed`：`sk_float_saturate2int(x · 65536)`。
fn float_to_fixed(x: f32) -> i32 {
    super::saturate2int(x * 65536.)
}

/// `SkFixedToFDot8`。
fn fixed_to_fdot8(x: i32) -> i32 {
    x.wrapping_add(0x80) >> 8
}

/// `SkScan::AntiFillRect(rect, BW 矩形裁剪, blitter)`：先与裁剪矩形求交（保留小数边），再 `antifillrect`。
pub(super) fn anti_fill_rect(r: [f32; 4], clip: &IRect, sink: &mut dyn Sink) {
    // SkRect::intersect
    let c = [clip.l as f32, clip.t as f32, clip.r as f32, clip.b as f32];
    let l = if c[0] < r[0] { r[0] } else { c[0] };
    let t = if c[1] < r[1] { r[1] } else { c[1] };
    let rr = if r[2] < c[2] { r[2] } else { c[2] };
    let b = if r[3] < c[3] { r[3] } else { c[3] };
    if !(l < rr && t < b) {
        return;
    }
    antifilldot8(
        fixed_to_fdot8(float_to_fixed(l)),
        fixed_to_fdot8(float_to_fixed(t)),
        fixed_to_fdot8(float_to_fixed(rr)),
        fixed_to_fdot8(float_to_fixed(b)),
        sink,
        true,
    );
}

// ───────────────────────────── SkScan::AntiFrameRect（SkScan_Antihair.cpp） ─────────────────────────────

/// `fillcheckrect`：非空时 `blitRect`。
fn fillcheckrect(l: i32, t: i32, r: i32, b: i32, sink: &mut dyn Sink) {
    if l < r && t < b {
        sink.blit_rect(l, t, r.wrapping_sub(l), b.wrapping_sub(t));
    }
}

/// `SkScalarToFDot8`：`(int)(x * 256)`。
fn scalar_to_fdot8(x: f32) -> i32 {
    (x * 256.) as i32
}

fn fdot8_floor(x: i32) -> i32 {
    x >> 8
}

fn fdot8_ceil(x: i32) -> i32 {
    x.wrapping_add(0xFF) >> 8
}

/// `InvAlphaMul`：`1 − (1 − a)(1 − b)`，用 `SkMulDiv255Round` 精确舍入。
fn inv_alpha_mul(a: i32, b: i32) -> u8 {
    (a + b - mul_div255_round(a as u32, b as u32) as i32) as u8
}

/// `inner_scanline`：内沿的一条扫描线，小数部分按反向偏置。
fn inner_scanline(l: i32, top: i32, r: i32, alpha: i32, sink: &mut dyn Sink) {
    if (l >> 8) == (r.wrapping_sub(1) >> 8) {
        // 1×1 像素；256 钳到 255（skbug/4406）。
        let mut wid_clamp = r.wrapping_sub(l);
        wid_clamp -= wid_clamp >> 8;
        sink.blit_v(l >> 8, top, 1, inv_alpha_mul(alpha, wid_clamp));
        return;
    }
    let mut left = l >> 8;
    if l & 0xFF != 0 {
        sink.blit_v(left, top, 1, inv_alpha_mul(alpha, l & 0xFF));
        left = left.wrapping_add(1);
    }
    let rite = r >> 8;
    let width = rite.wrapping_sub(left);
    if width > 0 {
        call_hline_blitter(sink, left, top, width, alpha);
    }
    if r & 0xFF != 0 {
        sink.blit_v(rite, top, 1, inv_alpha_mul(alpha, !r & 0xFF));
    }
}

/// `innerstrokedot8`：与 `antifilldot8` 相似，但小数坐标取反向偏置（这是内沿）。
fn innerstrokedot8(l: i32, t: i32, r: i32, b: i32, sink: &mut dyn Sink) {
    let mut top = t >> 8;
    if top == (b.wrapping_sub(1) >> 8) {
        // 只有一条扫描线：取 B − T 的补
        let alpha = 256 - b.wrapping_sub(t);
        if alpha != 0 {
            inner_scanline(l, top, r, alpha, sink);
        }
        return;
    }
    if t & 0xFF != 0 {
        inner_scanline(l, top, r, t & 0xFF, sink);
        top = top.wrapping_add(1);
    }
    let bot = b >> 8;
    let height = bot.wrapping_sub(top);
    if height > 0 {
        if l & 0xFF != 0 {
            sink.blit_v(l >> 8, top, height, (l & 0xFF) as u8);
        }
        if r & 0xFF != 0 {
            sink.blit_v(r >> 8, top, height, (!r & 0xFF) as u8);
        }
    }
    if b & 0xFF != 0 {
        inner_scanline(l, bot, r, !b & 0xFF, sink);
    }
}

/// `align_thin_stroke`：两条边落在同一像素时，让其中一条与像素边重合。
fn align_thin_stroke(edge1: &mut i32, edge2: &mut i32) {
    if fdot8_floor(*edge1) == fdot8_floor(*edge2) {
        *edge2 = edge2.wrapping_sub(*edge1 & 0xFF);
        *edge1 &= !0xFF;
    }
}

/// `SkScan::AntiFrameRect(r, strokeSize, BW 矩形裁剪, blitter)`：斜接、无路径效果的矩形描边。
/// `r` 为排序后的设备坐标中线矩形，`stroke` 为设备空间的描边宽高。
pub(super) fn anti_frame_rect(r: [f32; 4], stroke: [f32; 2], clip: &IRect, sink: &mut dyn Sink) {
    let mut rx = stroke[0] / 2.;
    let mut ry = stroke[1] / 2.;
    // 某一轴为空时去掉外扩量，与多边形描边一致（看成一条线，不延伸斜接）。
    if r[2] - r[0] == 0. {
        ry = 0.;
    }
    if r[3] - r[1] == 0. {
        rx = 0.;
    }
    let mut outer_l = scalar_to_fdot8(r[0] - rx);
    let mut outer_t = scalar_to_fdot8(r[1] - ry);
    let mut outer_r = scalar_to_fdot8(r[2] + rx);
    let mut outer_b = scalar_to_fdot8(r[3] + ry);
    let outer = IRect {
        l: fdot8_floor(outer_l),
        t: fdot8_floor(outer_t),
        r: fdot8_ceil(outer_r),
        b: fdot8_ceil(outer_b),
    };
    // SkRegion::quickReject / contains → SkBlitterClipper::apply（矩形裁剪包 SkRectClipBlitter）
    if outer.is_empty() || clip.intersect(&outer).is_none() {
        return;
    }
    let mut rect_clip;
    let s: &mut dyn Sink = if !clip.contains(&outer) {
        rect_clip = RectClip {
            inner: sink,
            clip: *clip,
        };
        &mut rect_clip
    } else {
        sink
    };
    // 弥补 diameter / 2 可能丢掉的一位
    let rx = stroke[0] - rx;
    let ry = stroke[1] - ry;
    let mut inner_l = scalar_to_fdot8(r[0] + rx);
    let mut inner_t = scalar_to_fdot8(r[1] + ry);
    let mut inner_r = scalar_to_fdot8(r[2] - rx);
    let mut inner_b = scalar_to_fdot8(r[3] - ry);
    // 不足一像素的描边：避免同一扫描线画两次、同像素两条边的覆盖率算错。
    if stroke[0] < 1. || stroke[1] < 1. {
        align_thin_stroke(&mut outer_l, &mut inner_l);
        align_thin_stroke(&mut outer_t, &mut inner_t);
        align_thin_stroke(&mut inner_r, &mut outer_r);
        align_thin_stroke(&mut inner_b, &mut outer_b);
    }
    // 外圈
    antifilldot8(outer_l, outer_t, outer_r, outer_b, s, false);
    // 中段的外框
    let outer = IRect {
        l: fdot8_ceil(outer_l),
        t: fdot8_ceil(outer_t),
        r: fdot8_floor(outer_r),
        b: fdot8_floor(outer_b),
    };
    if inner_l >= inner_r || inner_t >= inner_b {
        fillcheckrect(outer.l, outer.t, outer.r, outer.b, s);
    } else {
        let inner = IRect {
            l: fdot8_floor(inner_l),
            t: fdot8_floor(inner_t),
            r: fdot8_ceil(inner_r),
            b: fdot8_ceil(inner_b),
        };
        // 四块
        fillcheckrect(outer.l, outer.t, outer.r, inner.t, s);
        fillcheckrect(outer.l, inner.t, inner.l, inner.b, s);
        fillcheckrect(inner.r, inner.t, outer.r, inner.b, s);
        fillcheckrect(outer.l, inner.b, outer.r, outer.b, s);
        // 内沿
        innerstrokedot8(inner_l, inner_t, inner_r, inner_b, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color32_matches_skia_kernel() {
        // 半透明黑（预乘 0x80000000）叠在不透明白上：(255·128) >> 8 = 127。
        assert_eq!(color32(0xFFFF_FFFF, 0x8000_0000), 0xFF7F_7F7F);
        assert_eq!(color32(0x1234_5678, 0), 0x1234_5678);
    }

    #[test]
    fn opaque_rect_fill_has_fractional_edges() {
        let mut px = vec![255_u8; 4 * 4 * 4];
        let mut sink = Argb::new(&mut px, 4, 4, [0, 0, 0, 255]);
        let clip = IRect {
            l: 0,
            t: 0,
            r: 4,
            b: 4,
        };
        anti_fill_rect([0.5, 1., 3., 3.], &clip, &mut sink);
        // 左列只覆盖一半，内部全覆盖，上下两行之外不动。
        assert_eq!(px[(4 + 1) * 4], 0);
        assert!(px[4 * 4] > 0 && px[4 * 4] < 255);
        assert_eq!(px[0], 255);
    }
}
