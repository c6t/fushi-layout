//! 带裁剪栈的绘制入口：`SkRasterClip`（BW 区域 / `SkAAClip` 覆盖率两种表示）、`SkAAClipBlitter`，
//! 以及 `SkCanvas::drawRect` / `drawRRect` / `drawOval` / `drawPath` 经 `skcpu::Draw` 落到
//! `SkScan` 的完整分派（填充、描边、hairline）。
//!
//! 对照源码同 `lib.rs`（Chrome 158 钉的 Skia `3279352f`）：
//! - `src/core/SkRasterClip.cpp` / `.h`：`op(rect)`（缩放平移下 `nearly_integral` 四边时按 BW 取整）、
//!   `op(rrect)` → `op(SkPath::RRect)`、`op(path)`（当前为矩形且求交时就地 `setPath`，否则先建临时
//!   裁剪再 `op(SkRasterClip)`）、`convertToAA`、`updateCacheAndReturnNonEmpty`（AA 裁剪实为硬边矩形
//!   时退回 BW）；
//! - `src/core/SkAAClip.cpp`：`setPath`（`SkScan::AntiFillPath(..., forceRLE = true)` 或非 AA 的
//!   `SkScan::FillPath`）、`op` 的逐像素合并（求交 `SkMulDiv255Round(a, b)`、求差
//!   `SkMulDiv255Round(a, 0xFF − b)`）、`SkAAClipBlitter` 的 `blitH` / `blitAntiH` / `blitV` /
//!   `blitRect` / `blitMask`；
//! - `src/core/SkCanvas.cpp`：`clipRect`（先 `makeSorted`）、`clipRRect`（矩形改走 `clipRect`）、
//!   `clipPath`（`rectStaysRect` 时矩形路径改走 `clipRect`）、`drawRect`（`makeSorted`）、
//!   `onDrawRRect`（矩形 → `drawRect`、椭圆 → `drawOval`）；
//! - `src/core/SkDraw.cpp`：`drawRect`（`ComputeRectType`、`easy_rect_join`、`compute_stroke_size`、
//!   `draw_rect_as_path`）、`drawRRect`、`drawOval`、`drawPath`、`drawDevPath`；
//! - `src/core/SkScan_AntiPath.cpp`：`AntiFillPath(raw, SkRasterClip)`——BW 裁剪不强制 RLE，AA 裁剪
//!   以 `SkAAClipBlitter` 包装真实 blitter 并 `forceRLE = true`；`SkScan_Antihair.cpp` 的
//!   `AntiFillRect` / `AntiFrameRect` 经 `SkAAClipBlitterWrapper`。
//!
//! BW 区域以 0 / 0xFF 掩码表示：区域裁剪 blitter（`SkRgnClipBlitter`）与以 0 / 0xFF 掩码合并的
//! `SkAAClipBlitter` 逐像素结果相同（`SkMulDiv255Round(a, 0xFF) = a`）。扫描裁剪矩形一律取裁剪的
//! 紧包围盒（`SkRegion::getBounds` 与 `SkAAClip::getBounds` 都是非零像素的包围盒）。

use super::{
    anti_fill_path, blit,
    blit::{MaskRef, Sink},
    check_pixmap,
    dash::{Dash, StrokeRec},
    fits_in_fixed, hair, rect_contour, round_out, scan,
    stroke::{
        fill_path_with_paint, hairline_alpha, res_scale_for_stroking, treat_as_hairline, Cap, Join,
        RecStyle, StrokeStyle,
    },
    too_big_for_math, FillType, IRect, Path, PixmapTooSmall, Pt, RRect, RRectType, RawPath,
};
use tiny_skia_path::Transform;

/// `SkClipOp`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipOp {
    Intersect,
    Difference,
}

/// `SkMulDiv255Round`。
fn mul_div255_round(a: u32, b: u32) -> u8 {
    let prod = a.wrapping_mul(b).wrapping_add(128);
    (prod.wrapping_add(prod >> 8) >> 8) as u8
}

/// `nearly_integral`（SkRasterClip.cpp）：距整数不足 1/8 视为整数。
fn nearly_integral(x: f32) -> bool {
    let domain = 1.0_f32 / 4.;
    let half = domain / 2.;
    let x = x + half;
    x - x.floor() < domain
}

/// `sk_float_round2int(x)` = `sk_float_saturate2int(sk_float_round(x))`：`sk_float_round` 先转
/// double 求 `floor(x + 0.5)` 再转回 float，饱和规则（含 NaN 落到 `SK_MaxS32FitsInFloat`）与
/// `sk_float_saturate2int` 共用一份。
fn round2int(x: f32) -> i32 {
    crate::saturate2int((f64::from(x) + 0.5).floor() as f32)
}

/// `SkMatrix::isScaleTranslate`（无透视仿射）。
fn is_scale_translate(ts: &Transform) -> bool {
    ts.kx == 0. && ts.ky == 0.
}

/// `SkMatrix::rectStaysRect`。
pub(super) fn rect_stays_rect(ts: &Transform) -> bool {
    if ts.kx == 0. && ts.ky == 0. {
        ts.sx != 0. && ts.sy != 0.
    } else {
        ts.sx == 0. && ts.sy == 0. && ts.kx != 0. && ts.ky != 0.
    }
}

/// `SkMatrix::mapRect`（缩放平移）：映射两角后排序。
fn map_rect_st(r: [f32; 4], ts: &Transform) -> [f32; 4] {
    let l = r[0] * ts.sx + ts.tx;
    let t = r[1] * ts.sy + ts.ty;
    let rr = r[2] * ts.sx + ts.tx;
    let b = r[3] * ts.sy + ts.ty;
    [l.min(rr), t.min(b), l.max(rr), t.max(b)]
}

/// `SkMatrix::invert`（无透视）：单位阵原样返回；只有平移时取反；缩放平移按 float 倒数；
/// 其余仿射按 double 行列式（`sk_inv_determinant`，行列式近零即不可逆）与 `ComputeInv`。
pub(super) fn invert_matrix(ts: &Transform) -> Option<Transform> {
    let translate = ts.tx != 0. || ts.ty != 0.;
    let scale = ts.sx != 1. || ts.sy != 1.;
    if is_scale_translate(ts) {
        if !translate && !scale {
            return Some(*ts);
        }
        if scale {
            let inv_sx = 1.0_f32 / ts.sx;
            let inv_sy = 1.0_f32 / ts.sy;
            if !(inv_sx.is_finite() && inv_sy.is_finite()) {
                return None;
            }
            let inv_tx = -ts.tx * inv_sx;
            let inv_ty = -ts.ty * inv_sy;
            if !(inv_tx.is_finite() && inv_ty.is_finite()) {
                return None;
            }
            return Some(Transform::from_row(inv_sx, 0., 0., inv_sy, inv_tx, inv_ty));
        }
        if !(ts.tx.is_finite() && ts.ty.is_finite()) {
            return None;
        }
        return Some(Transform::from_translate(-ts.tx, -ts.ty));
    }
    // dcross(a, b, c, d) = (double)a·b − (double)c·d。
    let dcross =
        |a: f32, b: f32, c: f32, d: f32| f64::from(a) * f64::from(b) - f64::from(c) * f64::from(d);
    let det = dcross(ts.sx, ts.sy, ts.kx, ts.ky);
    let tol = (1.0_f32 / 4096.) * (1.0 / 4096.) * (1.0 / 4096.);
    if (det as f32).abs() <= tol {
        return None;
    }
    let inv_det = 1.0 / det;
    let sx = (f64::from(ts.sy) * inv_det) as f32;
    let kx = (f64::from(-ts.kx) * inv_det) as f32;
    let tx = (dcross(ts.kx, ts.ty, ts.sy, ts.tx) * inv_det) as f32;
    let ky = (f64::from(-ts.ky) * inv_det) as f32;
    let sy = (f64::from(ts.sx) * inv_det) as f32;
    let ty = (dcross(ts.ky, ts.tx, ts.sx, ts.ty) * inv_det) as f32;
    if ![sx, kx, tx, ky, sy, ty].iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(Transform::from_row(sx, ky, kx, sy, tx, ty))
}

/// `SkMatrix::mapRect`（无透视）：缩放平移映射两角后排序，其余映射四角取包围盒。
pub(super) fn map_rect(ts: &Transform, r: [f32; 4]) -> [f32; 4] {
    if is_scale_translate(ts) {
        return map_rect_st(r, ts);
    }
    let map = |x: f32, y: f32| (x * ts.sx + y * ts.kx + ts.tx, x * ts.ky + y * ts.sy + ts.ty);
    let q = [
        map(r[0], r[1]),
        map(r[2], r[1]),
        map(r[2], r[3]),
        map(r[0], r[3]),
    ];
    let mut b = [q[0].0, q[0].1, q[0].0, q[0].1];
    for p in &q[1..] {
        b[0] = b[0].min(p.0);
        b[1] = b[1].min(p.1);
        b[2] = b[2].max(p.0);
        b[3] = b[3].max(p.1);
    }
    b
}

/// 设备上的光栅裁剪（`SkRasterClip`）。`mask` 仅覆盖当前紧包围盒 `bounds`
/// （大小为 `bounds.width() × bounds.height()`），`None` 表示 `bounds` 内部全为 0xFF。
/// `bw` 区分 `fBW`（区域）与 `fAA`（覆盖率）两种表示。
#[derive(Clone, Debug)]
pub struct RasterClip {
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    mask: Option<Vec<u8>>,
    bounds: IRect,
    bw: bool,
    grid: Option<[u32; 2]>,
}

impl RasterClip {
    /// 设备整幅的矩形裁剪（`SkRasterClip(SkIRect)`）。
    pub fn device(width: u32, height: u32) -> RasterClip {
        Self::device_at(0, 0, width, height)
    }

    /// 以整数设备像素 `(ox, oy)` 为左上角的子设备矩形裁剪：所有几何与裁剪仍在整帧设备坐标系
    /// 中运算，仅在读写 `width × height` 缓冲时减去 `(ox, oy)`。
    pub fn device_at(ox: i32, oy: i32, width: u32, height: u32) -> RasterClip {
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);
        // 保留真实缓冲行跨距 `w`/`h`，仅对整帧裁剪边界 `bounds.r`/`bounds.b` 做饱和钳制，
        // 避免原点接近 `i32::MAX` 时把行跨距改小导致逐行写错缓冲偏移。
        let r = ox.saturating_add(w);
        let b = oy.saturating_add(h);
        RasterClip {
            ox,
            oy,
            w,
            h,
            mask: None,
            bounds: IRect { l: ox, t: oy, r, b },
            bw: true,
            grid: None,
        }
    }

    /// 可分片绘制的矩形和闭合路径以首帧视口为扫描网格。补片只裁切输出。
    pub fn crop_coverage(mut self, viewport: [u32; 2]) -> Self {
        self.grid = (!viewport.contains(&0)).then_some(viewport);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    /// `SkRasterClip::isBW`。
    pub fn is_bw(&self) -> bool {
        self.bw
    }

    /// 当前裁剪的设备整数紧包围盒。
    pub fn bounds(&self) -> IRect {
        self.bounds
    }

    /// 紧包围盒相对缓冲区首像素的坐标。掩码和图层按这个偏移对齐。
    pub fn buffer_bounds(&self) -> IRect {
        let b = self.bounds;
        IRect {
            l: b.l - self.ox,
            r: b.r - self.ox,
            t: b.t - self.oy,
            b: b.b - self.oy,
        }
    }

    /// 紧包围盒 `bounds()` 内的逐像素覆盖率切片（行优先，行宽 `bounds.width()`）；
    /// `None` 表示 `bounds()` 内处处为 `0xFF`。
    pub fn mask_slice(&self) -> Option<&[u8]> {
        self.mask.as_deref()
    }

    /// 整幅覆盖率；裁剪恰为整个设备时为 `None`，裁剪为空时为全零。
    pub fn coverage(&self) -> Option<Vec<u8>> {
        if self.mask.is_none() && self.bounds == self.device_rect() {
            return None;
        }
        if self.is_empty() {
            return Some(vec![0; self.w.max(0) as usize * self.h.max(0) as usize]);
        }
        Some(self.expanded())
    }

    fn clear(&mut self) {
        self.bounds = IRect {
            l: self.ox,
            t: self.oy,
            r: self.ox,
            b: self.oy,
        };
        self.mask = None;
    }

    /// `SkRasterClip::quickContains(SkIRect)`：矩形非空、在裁剪包围盒内且处处 0xFF。
    fn quick_contains(&self, r: IRect) -> bool {
        let c = &self.bounds;
        if !(r.l < r.r && r.t < r.b) || r.l < c.l || r.t < c.t || r.r > c.r || r.b > c.b {
            return false;
        }
        if self.mask.is_none() {
            return true;
        }
        (r.t..r.b).all(|y| (r.l..r.r).all(|x| self.at(x, y) == 0xFF))
    }

    /// `skcpu::Draw::computeConservativeLocalClipBounds`：裁剪包围盒外扩 1 像素（给抗锯齿与
    /// hairline 留余量），再经 CTM 的逆映射回本地坐标；不可逆时没有。
    fn local_bounds(&self, ts: &Transform) -> Option<[f32; 4]> {
        if self.is_empty() {
            return None;
        }
        let inv = invert_matrix(ts)?;
        let b = self.bounds;
        let dev = [
            b.l.wrapping_sub(1) as f32,
            b.t.wrapping_sub(1) as f32,
            b.r.wrapping_add(1) as f32,
            b.b.wrapping_add(1) as f32,
        ];
        Some(map_rect(&inv, dev))
    }

    /// `SkRasterClip::isRect`。
    fn is_rect(&self) -> bool {
        !self.is_empty() && self.mask.is_none()
    }

    fn device_rect(&self) -> IRect {
        IRect {
            l: self.ox,
            t: self.oy,
            r: self.ox.saturating_add(self.w),
            b: self.oy.saturating_add(self.h),
        }
    }

    /// 像素 (x, y) 的裁剪覆盖率。
    #[inline]
    fn at(&self, x: i32, y: i32) -> u8 {
        if x < self.bounds.l || x >= self.bounds.r || y < self.bounds.t || y >= self.bounds.b {
            return 0;
        }
        match &self.mask {
            None => 0xFF,
            Some(m) => {
                let bw = self.bounds.width() as usize;
                m[(y - self.bounds.t) as usize * bw + (x - self.bounds.l) as usize]
            }
        }
    }

    /// 仅覆盖 `self.bounds` 的掩码副本。
    fn bounded_mask(&self) -> Vec<u8> {
        if let Some(m) = &self.mask {
            return m.clone();
        }
        let bw = self.bounds.width().max(0) as usize;
        let bh = self.bounds.height().max(0) as usize;
        vec![0xFF; bw * bh]
    }

    /// 当前裁剪展开成整个设备缓冲范围的掩码。
    fn expanded(&self) -> Vec<u8> {
        let mut out = vec![0_u8; self.w.max(0) as usize * self.h.max(0) as usize];
        let b = self.bounds;
        if b.is_empty() {
            return out;
        }
        let dw = self.w as usize;
        let bw = b.width() as usize;
        match &self.mask {
            None => {
                for y in b.t..b.b {
                    let dst = (y - self.oy) as usize * dw + (b.l - self.ox) as usize;
                    out[dst..dst + bw].fill(0xFF);
                }
            }
            Some(m) => {
                for y in b.t..b.b {
                    let dst = (y - self.oy) as usize * dw + (b.l - self.ox) as usize;
                    let src = (y - b.t) as usize * bw;
                    out[dst..dst + bw].copy_from_slice(&m[src..src + bw]);
                }
            }
        }
        out
    }

    /// 以仅覆盖 `domain` 的新掩码更新：重算紧包围盒（`trimBounds` / 区域包围盒），
    /// 整块 0xFF 的矩形退回无掩码表示；AA 表示下这正是 `updateCacheAndReturnNonEmpty` 的退回 BW。
    fn set_mask_bounded(&mut self, domain: IRect, m: Vec<u8>, detect_aa_rect: bool) {
        if domain.is_empty() || m.is_empty() {
            self.clear();
            return;
        }
        let dw = domain.width() as usize;
        let dh = domain.height() as usize;
        let mut b = IRect {
            l: i32::MAX,
            t: i32::MAX,
            r: i32::MIN,
            b: i32::MIN,
        };
        for ly in 0..dh {
            let row = &m[ly * dw..(ly + 1) * dw];
            let Some(first) = row.iter().position(|&v| v != 0) else {
                continue;
            };
            let last = row.iter().rposition(|&v| v != 0).unwrap_or(first);
            let y = domain.t + ly as i32;
            b.l = b.l.min(domain.l + first as i32);
            b.r = b.r.max(domain.l + last as i32 + 1);
            b.t = b.t.min(y);
            b.b = b.b.max(y + 1);
        }
        if b.l > b.r {
            self.clear();
            return;
        }
        let bw = b.width() as usize;
        let bh = b.height() as usize;
        let x_off = (b.l - domain.l) as usize;
        let y_off = (b.t - domain.t) as usize;
        let full = (0..bh).all(|ly| {
            let start = (y_off + ly) * dw + x_off;
            m[start..start + bw].iter().all(|&v| v == 0xFF)
        });
        self.bounds = b;
        if full && (self.bw || detect_aa_rect) {
            self.mask = None;
            self.bw = true;
        } else if b == domain {
            self.mask = Some(m);
        } else {
            let mut compact = Vec::with_capacity(bw * bh);
            for ly in 0..bh {
                let start = (y_off + ly) * dw + x_off;
                compact.extend_from_slice(&m[start..start + bw]);
            }
            self.mask = Some(compact);
        }
    }

    /// `SkRasterClip::convertToAA`：表示改为覆盖率，不再退回 BW。
    fn convert_to_aa(&mut self) {
        self.bw = false;
    }

    /// 两个紧包围掩码逐像素合并（`SkRegion::op` / `SkAAClip::op`）。
    fn op_mask_bounded(&mut self, other_bounds: IRect, other: &[u8], other_bw: bool, op: ClipOp) {
        if self.bw && !other_bw {
            self.convert_to_aa();
        }
        let ow = other_bounds.width().max(0) as usize;
        match op {
            ClipOp::Intersect => {
                let Some(inter) = self.bounds.intersect(&other_bounds) else {
                    self.clear();
                    return;
                };
                let iw = inter.width() as usize;
                let ih = inter.height() as usize;
                let mut out = vec![0_u8; iw * ih];
                match &self.mask {
                    None => {
                        for ly in 0..ih {
                            let y = inter.t + ly as i32;
                            let o_row = (y - other_bounds.t) as usize * ow
                                + (inter.l - other_bounds.l) as usize;
                            out[ly * iw..(ly + 1) * iw].copy_from_slice(&other[o_row..o_row + iw]);
                        }
                    }
                    Some(m) => {
                        let sw = self.bounds.width() as usize;
                        for ly in 0..ih {
                            let y = inter.t + ly as i32;
                            let s_row = (y - self.bounds.t) as usize * sw
                                + (inter.l - self.bounds.l) as usize;
                            let o_row = (y - other_bounds.t) as usize * ow
                                + (inter.l - other_bounds.l) as usize;
                            let dst = &mut out[ly * iw..(ly + 1) * iw];
                            for lx in 0..iw {
                                dst[lx] = mul_div255_round(
                                    u32::from(m[s_row + lx]),
                                    u32::from(other[o_row + lx]),
                                );
                            }
                        }
                    }
                }
                self.set_mask_bounded(inter, out, true);
            }
            ClipOp::Difference => {
                let Some(overlap) = self.bounds.intersect(&other_bounds) else {
                    return;
                };
                let dom = self.bounds;
                let sw = dom.width() as usize;
                let mut m = self.bounded_mask();
                let vw = overlap.width() as usize;
                for y in overlap.t..overlap.b {
                    let s_row = (y - dom.t) as usize * sw + (overlap.l - dom.l) as usize;
                    let o_row =
                        (y - other_bounds.t) as usize * ow + (overlap.l - other_bounds.l) as usize;
                    for lx in 0..vw {
                        m[s_row + lx] = mul_div255_round(
                            u32::from(m[s_row + lx]),
                            255 - u32::from(other[o_row + lx]),
                        );
                    }
                }
                self.set_mask_bounded(dom, m, true);
            }
        }
    }

    /// 设备路径的紧包围裁剪掩码：AA 时 `SkAAClip::setPath`（`forceRLE`），否则 `SkRegion::setPath`
    /// （非 AA 扫描）。只为 `ibounds` 分配掩码缓冲，避免全视口分配。
    fn path_mask(
        &self,
        path: &Path,
        fill: FillType,
        ts: Transform,
        aa: bool,
        limit: IRect,
    ) -> (IRect, Vec<u8>) {
        let empty = IRect {
            l: self.ox,
            t: self.oy,
            r: self.ox,
            b: self.oy,
        };
        let Some(raw) = RawPath::new(path, ts, fill) else {
            return (empty, Vec::new());
        };
        // 反向填充时 `ibounds` 取整个裁剪（`SkAAClip::setPath` / `SkRegion::setPath`）。
        let ibounds = if fill.inverse {
            Some(limit).filter(|c| !c.is_empty())
        } else {
            round_out(raw.bounds).intersect(&limit)
        };
        let Some(ibounds) = ibounds else {
            return (empty, Vec::new());
        };
        let mut cov = blit::Coverage::new(ibounds);
        if aa {
            self.fill_aa(&raw, ibounds, &mut cov, true);
        } else {
            scan::fill_path(&raw, ibounds, &mut cov);
        }
        (ibounds, cov.px)
    }

    /// `SkCanvas::clipRect` → `SkRasterClip::op(rect, ctm, op, doAA)`。`rect` 为本地坐标。
    pub fn clip_rect(&mut self, rect: [f32; 4], ts: Transform, op: ClipOp, aa: bool) {
        if !rect.iter().all(|v| v.is_finite()) {
            return;
        }
        let rect = [
            rect[0].min(rect[2]),
            rect[1].min(rect[3]),
            rect[0].max(rect[2]),
            rect[1].max(rect[3]),
        ];
        self.op_rect(rect, ts, op, aa);
    }

    fn op_rect(&mut self, rect: [f32; 4], ts: Transform, op: ClipOp, mut aa: bool) {
        if self.is_empty() {
            return;
        }
        if !is_scale_translate(&ts) {
            self.op_path(&Path::rect(rect), FillType::WINDING, ts, op, aa);
            return;
        }
        let dev = map_rect_st(rect, &ts);
        if self.bw && aa && dev.iter().all(|&v| nearly_integral(v)) {
            aa = false;
        }
        if !aa {
            // `devRect.round()`，BW 区域或 `SkAAClip::op(SkIRect)`。
            let r = IRect {
                l: round2int(dev[0]),
                t: round2int(dev[1]),
                r: round2int(dev[2]),
                b: round2int(dev[3]),
            };
            match op {
                ClipOp::Intersect => {
                    let Some(inter) = self.bounds.intersect(&r) else {
                        self.clear();
                        return;
                    };
                    if self.mask.is_none() {
                        self.bounds = inter;
                        return;
                    }
                    let dom = self.bounds;
                    let sw = dom.width() as usize;
                    let iw = inter.width() as usize;
                    let ih = inter.height() as usize;
                    let mut sub = Vec::with_capacity(iw * ih);
                    if let Some(m) = &self.mask {
                        for y in inter.t..inter.b {
                            let s_row = (y - dom.t) as usize * sw + (inter.l - dom.l) as usize;
                            sub.extend_from_slice(&m[s_row..s_row + iw]);
                        }
                    }
                    self.set_mask_bounded(inter, sub, true);
                }
                ClipOp::Difference => {
                    let Some(overlap) = self.bounds.intersect(&r) else {
                        return;
                    };
                    if overlap == self.bounds {
                        self.clear();
                        return;
                    }
                    let dom = self.bounds;
                    let sw = dom.width() as usize;
                    let mut m = self.bounded_mask();
                    let vw = overlap.width() as usize;
                    for y in overlap.t..overlap.b {
                        let s_row = (y - dom.t) as usize * sw + (overlap.l - dom.l) as usize;
                        m[s_row..s_row + vw].fill(0);
                    }
                    self.set_mask_bounded(dom, m, true);
                }
            }
            return;
        }
        // `SkAAClip::op(rect, op, true)`：`setPath(SkPath::Rect(rect), …, true)` 后合并。
        self.convert_to_aa();
        let limit = self.bounds;
        let (mb, m) = self.path_mask(
            &Path::rect(dev),
            FillType::WINDING,
            Transform::identity(),
            true,
            limit,
        );
        self.op_mask_bounded(mb, &m, false, op);
    }

    /// `SkCanvas::clipRRect`：矩形改走 `clipRect`，否则 `SkRasterClip::op(SkPath::RRect(rr))`。
    pub fn clip_rrect(&mut self, rr: &RRect, ts: Transform, op: ClipOp, aa: bool) {
        if rr.kind == RRectType::Rect {
            self.op_rect(rr.rect, ts, op, aa);
            return;
        }
        self.op_path(&Path::rrect(rr), FillType::WINDING, ts, op, aa);
    }

    /// `SkCanvas::clipPath`：`rectStaysRect` 时矩形路径改走 `clipRect`。
    pub fn clip_path(&mut self, path: &Path, ts: Transform, op: ClipOp, aa: bool) {
        self.clip_path_fill(path, FillType::WINDING, ts, op, aa);
    }

    /// `SkCanvas::clipPath`，路径带填充规则（`SkPath::setFillType`）。非反向填充且
    /// `rectStaysRect` 时矩形路径改走 `clipRect`。
    pub fn clip_path_fill(
        &mut self,
        path: &Path,
        fill: FillType,
        ts: Transform,
        op: ClipOp,
        aa: bool,
    ) {
        if !fill.inverse && rect_stays_rect(&ts) {
            let lines_only = path.verbs.contains(&super::Verb::Line)
                && path.verbs.iter().all(|v| {
                    matches!(
                        v,
                        super::Verb::Move | super::Verb::Line | super::Verb::Close
                    )
                });
            if let Some(rc) = rect_contour(&path.pts, &path.verbs, lines_only) {
                self.op_rect(rc.rect, ts, op, aa);
                return;
            }
        }
        self.op_path(path, fill, ts, op, aa);
    }

    /// `SkRasterClip::op(path, matrix, op, doAA)`。
    fn op_path(&mut self, path: &Path, fill: FillType, ts: Transform, op: ClipOp, aa: bool) {
        if self.is_empty() {
            return;
        }
        let limit = self.bounds;
        if self.is_rect() && op == ClipOp::Intersect {
            if aa && self.bw {
                self.convert_to_aa();
            }
            // BW 时 `SkRegion::setPath`（非 AA），否则 `SkAAClip::setPath(devPath, bounds, doAA)`。
            let (mb, m) = self.path_mask(path, fill, ts, aa && !self.bw, limit);
            self.set_mask_bounded(mb, m, true);
            return;
        }
        let (mb, m) = self.path_mask(path, fill, ts, aa, limit);
        self.op_mask_bounded(mb, &m, !aa, op);
    }
}

/// `SkAAClipBlitter`：把真实 blitter 的输出按裁剪覆盖率调制。
struct ClipSink<'a> {
    inner: &'a mut dyn Sink,
    clip: &'a RasterClip,
}

impl ClipSink<'_> {
    /// `quickContains`：矩形完全在裁剪内且处处 0xFF。
    fn quick_contains(&self, l: i32, t: i32, r: i32, b: i32) -> bool {
        let c = &self.clip.bounds;
        if !(l < r && t < b) || l < c.l || t < c.t || r > c.r || b > c.b {
            return false;
        }
        (t..b).all(|y| (l..r).all(|x| self.clip.at(x, y) == 0xFF))
    }
}

impl Sink for ClipSink<'_> {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        if width <= 0 {
            return;
        }
        let first = self.clip.at(x, y);
        let uniform = (0..width).all(|i| self.clip.at(x.wrapping_add(i), y) == first);
        if uniform {
            if first == 0 {
                return;
            }
            if first == 0xFF {
                self.inner.blit_h(x, y, width);
                return;
            }
        }
        let w = width as usize;
        if w <= 256 {
            let mut buf = [0_u8; 256];
            for (i, slot) in buf[..w].iter_mut().enumerate() {
                *slot = self.clip.at(x.wrapping_add(i as i32), y);
            }
            self.inner.blit_anti_h(x, y, &buf[..w]);
        } else {
            let aa: Vec<u8> = (0..width)
                .map(|i| self.clip.at(x.wrapping_add(i), y))
                .collect();
            self.inner.blit_anti_h(x, y, &aa);
        }
    }

    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        if aa.len() <= 256 {
            let mut buf = [0_u8; 256];
            for (i, (&a, slot)) in aa.iter().zip(buf[..aa.len()].iter_mut()).enumerate() {
                *slot = mul_div255_round(
                    u32::from(a),
                    u32::from(self.clip.at(x.wrapping_add(i as i32), y)),
                );
            }
            self.inner.blit_anti_h(x, y, &buf[..aa.len()]);
        } else {
            let merged: Vec<u8> = aa
                .iter()
                .enumerate()
                .map(|(i, &a)| {
                    mul_div255_round(
                        u32::from(a),
                        u32::from(self.clip.at(x.wrapping_add(i as i32), y)),
                    )
                })
                .collect();
            self.inner.blit_anti_h(x, y, &merged);
        }
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if self.quick_contains(x, y, x.wrapping_add(1), y.wrapping_add(height)) {
            self.inner.blit_v(x, y, height, alpha);
            return;
        }
        for j in 0..height.max(0) {
            let yj = y.wrapping_add(j);
            let a = mul_div255_round(u32::from(alpha), u32::from(self.clip.at(x, yj)));
            if a != 0 {
                self.inner.blit_v(x, yj, 1, a);
            }
        }
    }

    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        if self.quick_contains(x, y, x.wrapping_add(width), y.wrapping_add(height)) {
            self.inner.blit_rect(x, y, width, height);
            return;
        }
        for j in 0..height.max(0) {
            self.blit_h(x, y.wrapping_add(j), width);
        }
    }

    fn blit_mask(&mut self, mask: &MaskRef, clip: &IRect) {
        if self.quick_contains(clip.l, clip.t, clip.r, clip.b) {
            self.inner.blit_mask(mask, clip);
            return;
        }
        let Some(r) = clip.intersect(&self.clip.bounds) else {
            return;
        };
        // mergeT：0xFF 拷贝、0 清零、其余 `SkMulDiv255Round`（三者都等于逐像素 MulDiv255Round）。
        let rb = r.width();
        let mut buf = vec![0_u8; 1 + rb as usize * r.height() as usize];
        for y in r.t..r.b {
            for x in r.l..r.r {
                let v = mul_div255_round(u32::from(mask.get(x, y)), u32::from(self.clip.at(x, y)));
                buf[1 + (y - r.t) as usize * rb as usize + (x - r.l) as usize] = v;
            }
        }
        let merged = MaskRef {
            buf: &buf,
            left: r.l,
            top: r.t,
            row_bytes: rb,
        };
        self.inner.blit_mask(&merged, &r);
    }
}

/// 在裁剪下运行一次扫描：传入扫描裁剪矩形、（可能包装过的）blitter 与 `forceRLE`。
fn with_clip(clip: &RasterClip, sink: &mut dyn Sink, f: impl FnOnce(&IRect, &mut dyn Sink, bool)) {
    if clip.is_empty() {
        return;
    }
    let bounds = clip.bounds;
    if clip.mask.is_none() {
        f(&bounds, sink, false);
        return;
    }
    let force_rle = !clip.bw;
    let mut wrapped = ClipSink { inner: sink, clip };
    f(&bounds, &mut wrapped, force_rle);
}

/// 画笔：纯色 SrcOver、抗锯齿；`stroke` 为 `None` 时是填充；`path_effect` 为
/// `SkDashPathEffect`（Blink 的虚线 / 点线描边）。
#[derive(Clone, Debug)]
pub struct Paint {
    pub color: [u8; 4],
    pub stroke: Option<StrokeStyle>,
    pub path_effect: Option<Dash>,
}

impl Paint {
    /// 无路径效果的纯色画笔。
    pub fn solid(color: [u8; 4], stroke: Option<StrokeStyle>) -> Paint {
        Paint {
            color,
            stroke,
            path_effect: None,
        }
    }
}

impl RasterClip {
    fn fill_aa(&self, raw: &RawPath, device: IRect, sink: &mut dyn Sink, rle: bool) {
        self.scan_tiles(device, sink, |tile, output| {
            anti_fill_path(raw, tile, output, rle)
        });
    }

    /// 矩形和曲线共用同一片区。先裁几何会改变单列覆盖率或曲线分割点。
    fn scan_tiles(
        &self,
        device: IRect,
        sink: &mut dyn Sink,
        mut scan: impl FnMut(IRect, &mut dyn Sink),
    ) {
        let Some([width, height]) = self.grid else {
            return scan(device, sink);
        };
        // 用整帧的设备空间确定裁剪边，不能用当前补片或可见部分的包围盒
        // 平移曲线。反向路径同样按瓦片裁剪，包围盒外的像素只混合一次。
        // 设备和掩码本身已限制写入范围。只有显式的整数裁剪还要截短扫描线。
        // 多套一层矩形裁剪会改走通用混色，破坏 Skia 的双像素混合舍入。
        let mut crop;
        let output = if device != self.device_rect() && self.mask.is_none() {
            crop = blit::RectClip {
                inner: sink,
                clip: device,
            };
            &mut crop as &mut dyn Sink
        } else {
            sink
        };
        for (t, b) in tiles(device.t, device.b, height) {
            for (l, r) in tiles(device.l, device.r, width) {
                scan(IRect { l, t, r, b }, output);
            }
        }
    }
}

/// 负向滚动从前一格开始。用 i64 求边界，避免首尾瓦片越过设备坐标范围。
fn tiles(lo: i32, hi: i32, extent: u32) -> impl Iterator<Item = (i32, i32)> {
    let span = i64::from(extent);
    let start = i64::from(lo).div_euclid(span) * span;
    (start..i64::from(hi))
        .step_by(extent as usize)
        .map(move |a| {
            (
                a.max(i64::from(i32::MIN)) as i32,
                (a + span).min(i64::from(i32::MAX)) as i32,
            )
        })
}

/// `skcpu::Draw::drawPath`（无遮罩滤镜、抗锯齿）。
fn draw_path_impl(
    pixmap: &mut [u8],
    clip: &RasterClip,
    path: &Path,
    fill: FillType,
    paint: &Paint,
    ts: Transform,
) {
    draw_path_pre(pixmap, clip, path, fill, paint, ts, None);
}

/// `skcpu::Draw::drawPath(path, paint, prePathMatrix)`：`pre` 为平移的 `prePathMatrix`
/// （`drawDevicePoints` 画圆点时使用），在路径效果与描边之前作用到路径上。
fn draw_path_pre(
    pixmap: &mut [u8],
    clip: &RasterClip,
    path: &Path,
    fill: FillType,
    paint: &Paint,
    ts: Transform,
    pre: Option<(f32, f32)>,
) {
    if clip.is_empty() || paint.color[3] == 0 {
        return;
    }
    // SkCanvas::onDrawPath：非有限路径不画。
    if !path.pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        return;
    }
    let mut color = paint.color;
    let mut stroke = paint.stroke;
    // modifyPaintForHairlines：细于 1 像素的描边改为 hairline，覆盖率折进透明度。
    if let Some(s) = stroke.as_mut() {
        if let Some(coverage) = treat_as_hairline(s, &ts) {
            if coverage != 1. {
                color[3] = hairline_alpha(color[3], coverage);
            }
            s.width = 0.;
        }
    }
    let translated;
    let path = match pre {
        Some((dx, dy)) => {
            // SkPath::tryMakeTransform(SkMatrix::Translate(dx, dy))：x + dx、y + dy。
            let mut p = path.clone();
            for q in &mut p.pts {
                q.x += dx;
                q.y += dy;
            }
            translated = p;
            &translated
        }
        None => path,
    };
    // needsFillPath = 有路径效果或不是填充。
    let needs_fill_path = paint.path_effect.is_some() || stroke.is_some();
    let (raw, do_fill) = if needs_fill_path {
        let cull = clip.local_bounds(&ts);
        let res_scale = res_scale_for_stroking(ts.sx, ts.ky, ts.kx, ts.sy);
        let (out, do_fill, fresh) = fill_path_with_paint(
            path,
            stroke.as_ref(),
            res_scale,
            paint.path_effect.as_ref(),
            cull,
        );
        let Some(out) = out else {
            return;
        };
        // 路径效果与描边器的结果按非零环绕填充；否则沿用源路径的填充规则。
        let ft = if fresh { FillType::WINDING } else { fill };
        (RawPath::new(&out, ts, ft), do_fill)
    } else {
        (RawPath::new(path, ts, fill), true)
    };
    let Some(raw) = raw else {
        return;
    };
    if too_big_for_math(raw.bounds) {
        return;
    }
    if color[3] == 0 {
        return;
    }
    let (w, h) = (clip.w, clip.h);
    let mut argb = blit::Argb::new_at(pixmap, clip.ox, clip.oy, w, h, color);
    if do_fill {
        with_clip(clip, &mut argb, |c, s, rle| clip.fill_aa(&raw, *c, s, rle));
    } else {
        let cap = match stroke.map(|s| s.cap).unwrap_or(Cap::Butt) {
            Cap::Butt => hair::HairCap::Butt,
            Cap::Square => hair::HairCap::Square,
            Cap::Round => hair::HairCap::Round,
        };
        with_clip(clip, &mut argb, |c, s, _| {
            hair::anti_hair_path(&raw, c, s, cap)
        });
    }
}

/// `Draw::RectType`。
#[derive(Clone, Copy)]
enum RectType {
    Fill,
    Stroke([f32; 2]),
    Hair,
    Path,
}

/// `SkCanvas::drawRect` → `skcpu::Draw::drawRect`。`rect` 为本地坐标。
fn draw_rect_impl(
    pixmap: &mut [u8],
    clip: &RasterClip,
    rect: [f32; 4],
    paint: &Paint,
    ts: Transform,
) {
    if clip.is_empty() || paint.color[3] == 0 {
        return;
    }
    let rect = [
        rect[0].min(rect[2]),
        rect[1].min(rect[3]),
        rect[0].max(rect[2]),
        rect[1].max(rect[3]),
    ];
    // ComputeRectType。
    let mut style = paint.stroke;
    if let Some(s) = style {
        if s.and_fill && s.width == 0. {
            style = None;
        }
    }
    let rtype = if paint.path_effect.is_some()
        || !rect_stays_rect(&ts)
        || style.is_some_and(|s| s.and_fill)
    {
        RectType::Path
    } else {
        match style {
            None => RectType::Fill,
            Some(s) if s.width == 0. => RectType::Hair,
            Some(s) => {
                let empty = !(rect[0] < rect[2] && rect[1] < rect[3]);
                if empty || s.join != Join::Miter || s.miter < std::f32::consts::SQRT_2 {
                    RectType::Path
                } else {
                    // compute_stroke_size：mapVector(w, w) 取绝对值。
                    let w = s.width;
                    RectType::Stroke([(w * ts.sx + w * ts.kx).abs(), (w * ts.ky + w * ts.sy).abs()])
                }
            }
        }
    };
    let as_path = |pixmap: &mut [u8]| {
        draw_path_impl(
            pixmap,
            clip,
            &Path::rect(rect),
            FillType::WINDING,
            paint,
            ts,
        );
    };
    if matches!(rtype, RectType::Path) {
        as_path(pixmap);
        return;
    }
    // fCTM->mapPoints(rect_points) 后排序。
    let map = |x: f32, y: f32| -> (f32, f32) {
        if is_scale_translate(&ts) {
            (x * ts.sx + ts.tx, y * ts.sy + ts.ty)
        } else {
            (x * ts.sx + y * ts.kx + ts.tx, x * ts.ky + y * ts.sy + ts.ty)
        }
    };
    let (x0, y0) = map(rect[0], rect[1]);
    let (x1, y1) = map(rect[2], rect[3]);
    let dev = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
    let mut bbox = dev;
    match rtype {
        RectType::Stroke(ss) => {
            bbox = [
                dev[0] - ss[0] / 2.,
                dev[1] - ss[1] / 2.,
                dev[2] + ss[0] / 2.,
                dev[3] + ss[1] / 2.,
            ];
        }
        // hairline 额外留 1 像素。
        RectType::Hair => bbox = [dev[0] - 1., dev[1] - 1., dev[2] + 1., dev[3] + 1.],
        RectType::Fill | RectType::Path => {}
    }
    if too_big_for_math(bbox) {
        return;
    }
    // hairline 矩形不受 FitsInFixed 限制（AntiHairLine 自己会按定点范围裁线）。
    if !fits_in_fixed(bbox) && !matches!(rtype, RectType::Hair) {
        as_path(pixmap);
        return;
    }
    let ir = round_out(bbox);
    if ir.is_empty() || clip.bounds.intersect(&ir).is_none() {
        return;
    }
    let (w, h) = (clip.w, clip.h);
    let mut argb = blit::Argb::new_at(pixmap, clip.ox, clip.oy, w, h, paint.color);
    match rtype {
        RectType::Fill => with_clip(clip, &mut argb, |c, s, _| {
            clip.scan_tiles(*c, s, |tile, output| {
                blit::anti_fill_rect(dev, &tile, output)
            })
        }),
        RectType::Stroke(ss) => {
            with_clip(clip, &mut argb, |c, s, _| {
                clip.scan_tiles(*c, s, |tile, output| {
                    blit::anti_frame_rect(dev, ss, &tile, output)
                })
            });
        }
        RectType::Hair => anti_hair_lines(clip, &mut argb, &hair::rect_polyline(dev)),
        RectType::Path => {}
    }
}

/// `SkScan::AntiHairLine(pts, SkRasterClip, blitter)`：BW 裁剪直接交给 `AntiHairLineRgn`；
/// AA 裁剪若不能 `quickContains(roundOut(点的包围盒).outset(1, 1))`，就以
/// `SkAAClipBlitterWrapper` 包装并以裁剪包围盒为区域，否则不裁剪。
fn anti_hair_lines(clip: &RasterClip, sink: &mut dyn Sink, pts: &[Pt]) {
    if clip.is_empty() {
        return;
    }
    if clip.bw {
        with_clip(clip, sink, |c, s, _| {
            hair::anti_hair_line_rgn(pts, Some(*c), s)
        });
        return;
    }
    // SkRect::BoundsOrEmpty
    let mut b = [pts[0].x, pts[0].y, pts[0].x, pts[0].y];
    for p in &pts[1..] {
        b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
    }
    if !b.iter().all(|v| v.is_finite()) {
        b = [0.; 4];
    }
    let r = round_out(b);
    let outset = IRect {
        l: r.l.wrapping_sub(1),
        t: r.t.wrapping_sub(1),
        r: r.r.wrapping_add(1),
        b: r.b.wrapping_add(1),
    };
    if clip.quick_contains(outset) {
        hair::anti_hair_line_rgn(pts, None, sink);
    } else {
        with_clip(clip, sink, |c, s, _| {
            hair::anti_hair_line_rgn(pts, Some(*c), s)
        });
    }
}

/// `SkCanvas::drawLine` → `drawPoints(kLines, 2)` → `skcpu::Draw::drawPoints`（抗锯齿）。
///
/// - 无路径效果、宽度为 0（`PtProcRec` 半径 0.5）：映射到设备后 `aa_line_hair_proc` →
///   `SkScan::AntiHairLine`；AA 裁剪时 `chooseProc` 已先包了一层 `SkAAClipBlitterWrapper`，
///   `AntiHairLine` 不能 quickContains 时会再包一层（Skia 原样如此）。
/// - 其余情形走 `drawDevicePoints`：有路径效果时先试 `asPoints`（首尾不完整段画成填充矩形
///   路径，中间的点在 `fSize` 为正方形时按 `kPoints` 画成填充矩形，否则逐个画矩形）；
///   不行就回退为 `drawPath(SkPath::Line, 描边画笔)`。
fn draw_line_impl(
    pixmap: &mut [u8],
    clip: &RasterClip,
    p0: (f32, f32),
    p1: (f32, f32),
    paint: &Paint,
    ts: Transform,
) {
    if clip.is_empty() || paint.color[3] == 0 {
        return;
    }
    let width = paint.stroke.map_or(0., |s| s.width);
    if paint.path_effect.is_none() && width == 0. {
        // PtProcRec::init：裁剪包围盒必须放得进 SkFixed。
        let cb = clip.bounds;
        let cbf = [cb.l as f32, cb.t as f32, cb.r as f32, cb.b as f32];
        if fits_in_fixed(cbf) {
            let map = |x: f32, y: f32| {
                if is_scale_translate(&ts) {
                    Pt {
                        x: x * ts.sx + ts.tx,
                        y: y * ts.sy + ts.ty,
                    }
                } else {
                    Pt {
                        x: x * ts.sx + y * ts.kx + ts.tx,
                        y: x * ts.ky + y * ts.sy + ts.ty,
                    }
                }
            };
            let dev = [map(p0.0, p0.1), map(p1.0, p1.1)];
            if !dev.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
                return;
            }
            let (w, h) = (clip.w, clip.h);
            let mut argb = blit::Argb::new_at(pixmap, clip.ox, clip.oy, w, h, paint.color);
            if clip.bw {
                anti_hair_lines(clip, &mut argb, &dev);
            } else {
                let mut wrapped = ClipSink {
                    inner: &mut argb,
                    clip,
                };
                anti_hair_lines(clip, &mut wrapped, &dev);
            }
            return;
        }
    }
    // drawDevicePoints(kLines)
    if ![p0.0, p0.1, p1.0, p1.1].iter().all(|v| v.is_finite()) {
        return;
    }
    let src = [Pt { x: p0.0, y: p0.1 }, Pt { x: p1.0, y: p1.1 }];
    if let (Some(pe), Some(s)) = (&paint.path_effect, paint.stroke) {
        // SkStrokeRec(paint)：resScale 为 1。
        let style = super::stroke::rec_style(Some(&s));
        let rec = StrokeRec {
            style,
            width: if style == RecStyle::Fill {
                -1.
            } else {
                s.width
            },
            cap: s.cap,
            join: s.join,
            miter: s.miter,
            res_scale: 1.,
        };
        let cb = clip.bounds;
        let cull = [cb.l as f32, cb.t as f32, cb.r as f32, cb.b as f32];
        if let Some(pd) = pe.as_points(src, &rec, &ts, cull) {
            let fill = Paint::solid(paint.color, None);
            for r in [pd.first, pd.last].into_iter().flatten() {
                draw_path_impl(pixmap, clip, &Path::rect(r), FillType::WINDING, &fill, ts);
            }
            if pd.size.x == pd.size.y {
                // 余下的实段画成点：drawDevicePoints(kPoints)，平头按正方形填充矩形。
                let radius = s.width / 2.;
                for p in &pd.points {
                    if pd.circles {
                        let mut circle = Path::new();
                        circle.add_oval([-radius, -radius, radius, radius], 1);
                        draw_path_pre(
                            pixmap,
                            clip,
                            &circle,
                            FillType::WINDING,
                            &fill,
                            ts,
                            Some((p.x, p.y)),
                        );
                    } else {
                        let l = p.x - radius;
                        let t = p.y - radius;
                        draw_rect_impl(pixmap, clip, [l, t, l + s.width, t + s.width], &fill, ts);
                    }
                }
            } else {
                for p in &pd.points {
                    let r = [
                        p.x - pd.size.x,
                        p.y - pd.size.y,
                        p.x + pd.size.x,
                        p.y + pd.size.y,
                    ];
                    draw_rect_impl(pixmap, clip, r, &fill, ts);
                }
            }
            return;
        }
    }
    // 走不了快路径：SkPath::Line 按描边画笔画。
    let mut line = Path::new();
    line.move_to(p0.0, p0.1);
    line.line_to(p1.0, p1.1);
    let mut stroked = paint.clone();
    if stroked.stroke.is_none() {
        stroked.stroke = Some(StrokeStyle::new(0.));
    }
    draw_path_impl(pixmap, clip, &line, FillType::WINDING, &stroked, ts);
}

/// `SkCanvas::drawOval` → `skcpu::Draw::drawOval` → `drawPath(SkPath::Oval)`。
fn draw_oval_impl(
    pixmap: &mut [u8],
    clip: &RasterClip,
    oval: [f32; 4],
    paint: &Paint,
    ts: Transform,
) {
    let r = [
        oval[0].min(oval[2]),
        oval[1].min(oval[3]),
        oval[0].max(oval[2]),
        oval[1].max(oval[3]),
    ];
    draw_path_impl(pixmap, clip, &Path::oval(r), FillType::WINDING, paint, ts);
}

/// `SkCanvas::drawRRect`：矩形改走 `drawRect`、椭圆改走 `drawOval`，否则
/// `skcpu::Draw::drawRRect` → `drawPath(SkPath::RRect)`。
fn draw_rrect_impl(pixmap: &mut [u8], clip: &RasterClip, rr: &RRect, paint: &Paint, ts: Transform) {
    match rr.kind {
        RRectType::Rect => draw_rect_impl(pixmap, clip, rr.rect, paint, ts),
        RRectType::Oval => draw_oval_impl(pixmap, clip, rr.rect, paint, ts),
        RRectType::Empty => {
            // SkRRect 为空时 isRect / isOval 都不成立：走 drawRRect → drawPath(SkPath::RRect)，
            // 后者退化为 SkPath::Rect（空矩形描边仍可能有面积）。
            draw_path_impl(pixmap, clip, &Path::rrect(rr), FillType::WINDING, paint, ts);
        }
        _ => draw_path_impl(pixmap, clip, &Path::rrect(rr), FillType::WINDING, paint, ts),
    }
}

/// `skcpu::Draw::drawPath`（无遮罩滤镜、抗锯齿）。`pixmap` 放不下 `clip` 的设备尺寸时返回
/// [`PixmapTooSmall`]，不画。
pub fn draw_path(
    pixmap: &mut [u8],
    clip: &RasterClip,
    path: &Path,
    fill: FillType,
    paint: &Paint,
    ts: Transform,
) -> Result<(), PixmapTooSmall> {
    check_pixmap(pixmap, clip.w, clip.h)?;
    draw_path_impl(pixmap, clip, path, fill, paint, ts);
    Ok(())
}

/// `SkCanvas::drawRect`（`rect` 为本地坐标）。`pixmap` 放不下 `clip` 的设备尺寸时返回
/// [`PixmapTooSmall`]，不画。
pub fn draw_rect(
    pixmap: &mut [u8],
    clip: &RasterClip,
    rect: [f32; 4],
    paint: &Paint,
    ts: Transform,
) -> Result<(), PixmapTooSmall> {
    check_pixmap(pixmap, clip.w, clip.h)?;
    draw_rect_impl(pixmap, clip, rect, paint, ts);
    Ok(())
}

/// `SkCanvas::drawLine`。`pixmap` 放不下 `clip` 的设备尺寸时返回 [`PixmapTooSmall`]，不画。
pub fn draw_line(
    pixmap: &mut [u8],
    clip: &RasterClip,
    p0: (f32, f32),
    p1: (f32, f32),
    paint: &Paint,
    ts: Transform,
) -> Result<(), PixmapTooSmall> {
    check_pixmap(pixmap, clip.w, clip.h)?;
    draw_line_impl(pixmap, clip, p0, p1, paint, ts);
    Ok(())
}

/// `SkCanvas::drawOval`。`pixmap` 放不下 `clip` 的设备尺寸时返回 [`PixmapTooSmall`]，不画。
pub fn draw_oval(
    pixmap: &mut [u8],
    clip: &RasterClip,
    oval: [f32; 4],
    paint: &Paint,
    ts: Transform,
) -> Result<(), PixmapTooSmall> {
    check_pixmap(pixmap, clip.w, clip.h)?;
    draw_oval_impl(pixmap, clip, oval, paint, ts);
    Ok(())
}

/// `SkCanvas::drawRRect`。`pixmap` 放不下 `clip` 的设备尺寸时返回 [`PixmapTooSmall`]，不画。
pub fn draw_rrect(
    pixmap: &mut [u8],
    clip: &RasterClip,
    rr: &RRect,
    paint: &Paint,
    ts: Transform,
) -> Result<(), PixmapTooSmall> {
    check_pixmap(pixmap, clip.w, clip.h)?;
    draw_rrect_impl(pixmap, clip, rr, paint, ts);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round2int_saturates_nan_like_skia() {
        // sk_float_saturate2int：NaN 与超出范围的值落到 ±SK_MaxS32FitsInFloat。
        assert_eq!(round2int(f32::NAN), 2_147_483_520);
        assert_eq!(round2int(f32::INFINITY), 2_147_483_520);
        assert_eq!(round2int(f32::NEG_INFINITY), -2_147_483_520);
        assert_eq!(round2int(2.5), 3);
        assert_eq!(round2int(-2.5), -2);
    }

    #[test]
    fn public_entries_reject_short_buffer() {
        let c = RasterClip::device(3, 3);
        let paint = Paint::solid([0, 0, 0, 255], None);
        let ts = Transform::identity();
        let mut buf = [0u8; 35];
        let err = Err(PixmapTooSmall {
            required: Some(36),
            actual: 35,
        });
        let path = Path::rect([0., 0., 3., 3.]);
        assert_eq!(
            draw_path(&mut buf, &c, &path, FillType::WINDING, &paint, ts),
            err
        );
        assert_eq!(draw_rect(&mut buf, &c, [0., 0., 3., 3.], &paint, ts), err);
        assert_eq!(draw_line(&mut buf, &c, (0., 0.), (3., 3.), &paint, ts), err);
        assert_eq!(draw_oval(&mut buf, &c, [0., 0., 3., 3.], &paint, ts), err);
        let rr = RRect::new([0., 0., 3., 3.], [[1.; 2]; 4]);
        assert_eq!(draw_rrect(&mut buf, &c, &rr, &paint, ts), err);
        assert_eq!(buf, [0; 35]);
        let mut ok = [0u8; 36];
        assert_eq!(draw_rect(&mut ok, &c, [0., 0., 3., 3.], &paint, ts), Ok(()));
        assert_eq!(ok[3], 255);
    }

    fn px(p: &crate::test_pixmap::Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * p.width() + x) * 4) as usize;
        let d = p.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn integral_aa_rect_clip_stays_bw() {
        // 四边都是整数：AA 请求按 BW 区域处理，仍是矩形。
        let mut c = RasterClip::device(10, 10);
        c.clip_rect(
            [2., 2., 6., 7.],
            Transform::identity(),
            ClipOp::Intersect,
            true,
        );
        assert!(c.is_rect());
        assert!(c.bw);
        assert_eq!(
            c.bounds,
            IRect {
                l: 2,
                t: 2,
                r: 6,
                b: 7
            }
        );
    }

    #[test]
    fn fractional_rect_clip_becomes_aa_coverage() {
        let mut c = RasterClip::device(10, 10);
        c.clip_rect(
            [2.5, 2., 6., 7.],
            Transform::identity(),
            ClipOp::Intersect,
            true,
        );
        assert!(!c.bw);
        // 半像素覆盖：AAA 的定点覆盖率约为 0x80。
        assert!((126..=129).contains(&c.at(2, 3)));
        assert_eq!(c.at(3, 3), 255);
        assert_eq!(c.at(6, 3), 0);
    }

    #[test]
    fn difference_clip_cuts_a_hole() {
        let mut c = RasterClip::device(10, 10);
        c.clip_rect(
            [3., 3., 5., 5.],
            Transform::identity(),
            ClipOp::Difference,
            false,
        );
        assert_eq!(c.at(3, 3), 0);
        assert_eq!(c.at(2, 3), 255);
        assert!(!c.is_rect());
    }

    #[test]
    fn fill_rect_under_clip_is_masked() {
        let mut p = crate::test_pixmap::Pixmap::new(10, 10).unwrap();
        let mut c = RasterClip::device(10, 10);
        c.clip_rect(
            [0., 0., 5., 10.],
            Transform::identity(),
            ClipOp::Intersect,
            false,
        );
        let paint = Paint::solid([0, 0, 0, 255], None);
        draw_rect(
            p.data_mut(),
            &c,
            [2., 2., 8., 8.],
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 4, 4), [0, 0, 0, 255]);
        assert_eq!(px(&p, 5, 4), [0, 0, 0, 0]);
    }

    #[test]
    fn stroked_rect_uses_frame_rect() {
        // 宽 2 的描边：中线 (2, 2)–(8, 8)，外框 1..9，内框 3..7 不画。
        let mut p = crate::test_pixmap::Pixmap::new(10, 10).unwrap();
        let c = RasterClip::device(10, 10);
        let paint = Paint::solid([0, 0, 0, 255], Some(StrokeStyle::new(2.)));
        draw_rect(
            p.data_mut(),
            &c,
            [2., 2., 8., 8.],
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 1, 1), [0, 0, 0, 255]);
        assert_eq!(px(&p, 4, 4), [0, 0, 0, 0]);
        assert_eq!(px(&p, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn stroked_rrect_covers_the_ring_only() {
        // 圆角矩形描边宽 2：环带内的像素被画，中心不画。
        let mut p = crate::test_pixmap::Pixmap::new(24, 24).unwrap();
        let c = RasterClip::device(24, 24);
        let rr = RRect::new([2., 2., 22., 22.], [[6., 6.]; 4]);
        let paint = Paint::solid([0, 0, 0, 255], Some(StrokeStyle::new(2.)));
        draw_rrect(p.data_mut(), &c, &rr, &paint, Transform::identity()).unwrap();
        assert_eq!(px(&p, 12, 2), [0, 0, 0, 255]);
        assert_eq!(px(&p, 12, 12), [0, 0, 0, 0]);
        assert_eq!(px(&p, 2, 12)[3], 255);
    }

    #[test]
    fn zero_width_stroke_rect_is_an_anti_hair_rect() {
        // kHair：SkScan::AntiHairRect 的五点闭合折线。中线在像素中心时四条边各落在一整列 / 行上。
        let mut p = crate::test_pixmap::Pixmap::new(12, 12).unwrap();
        let c = RasterClip::device(12, 12);
        let paint = Paint::solid([0, 0, 0, 255], Some(StrokeStyle::new(0.)));
        draw_rect(
            p.data_mut(),
            &c,
            [2.5, 2.5, 8.5, 6.5],
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 5, 2)[3], 255);
        assert_eq!(px(&p, 2, 4)[3], 255);
        assert_eq!(px(&p, 8, 4)[3], 255);
        assert_eq!(px(&p, 5, 6)[3], 255);
        assert_eq!(px(&p, 5, 4)[3], 0);
        assert_eq!(px(&p, 5, 1)[3], 0);
    }

    #[test]
    fn hair_rect_under_an_aa_clip_is_wrapped() {
        // AA 裁剪不包含 roundOut(bounds).outset(1)：经 SkAAClipBlitterWrapper，半覆盖的裁剪列减半。
        let mut p = crate::test_pixmap::Pixmap::new(12, 12).unwrap();
        let mut c = RasterClip::device(12, 12);
        c.clip_rect(
            [0., 0., 5.5, 12.],
            Transform::identity(),
            ClipOp::Intersect,
            true,
        );
        let paint = Paint::solid([0, 0, 0, 255], Some(StrokeStyle::new(0.)));
        draw_rect(
            p.data_mut(),
            &c,
            [2.5, 2.5, 8.5, 6.5],
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 4, 2)[3], 255);
        assert!((120..=135).contains(&px(&p, 5, 2)[3]));
        assert_eq!(px(&p, 6, 2)[3], 0);
    }

    #[test]
    fn dotted_line_takes_the_as_points_fast_path() {
        // 间隔 (2, 2)、宽 2、平头：asPoints 成立，点画成 2×2 的填充矩形。
        let mut p = crate::test_pixmap::Pixmap::new(16, 4).unwrap();
        let c = RasterClip::device(16, 4);
        let paint = Paint {
            color: [0, 0, 0, 255],
            stroke: Some(StrokeStyle::new(2.)),
            path_effect: Dash::new(&[2., 2.], 0.),
        };
        draw_line(
            p.data_mut(),
            &c,
            (0., 2.),
            (12., 2.),
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 0, 1)[3], 255);
        assert_eq!(px(&p, 1, 2)[3], 255);
        assert_eq!(px(&p, 2, 2)[3], 0);
        assert_eq!(px(&p, 4, 2)[3], 255);
        assert_eq!(px(&p, 0, 0)[3], 0);
    }

    #[test]
    fn uneven_dash_falls_back_to_a_stroked_path() {
        // 间隔 (3, 1)：asPoints 不成立，走 drawPath(Line) + 虚线效果（平头直线改画四边形）。
        let mut p = crate::test_pixmap::Pixmap::new(16, 4).unwrap();
        let c = RasterClip::device(16, 4);
        let paint = Paint {
            color: [0, 0, 0, 255],
            stroke: Some(StrokeStyle::new(2.)),
            path_effect: Dash::new(&[3., 1.], 0.),
        };
        draw_line(
            p.data_mut(),
            &c,
            (0., 2.),
            (12., 2.),
            &paint,
            Transform::identity(),
        )
        .unwrap();
        assert_eq!(px(&p, 2, 2)[3], 255);
        assert_eq!(px(&p, 3, 2)[3], 0);
        assert_eq!(px(&p, 4, 2)[3], 255);
    }

    /// 与真实 Skia 对照：圆头的点线（Blink 点线边框的 `drawLine`）。`onAsPoints` 要求平头，圆头时
    /// 不论水平、竖直还是斜线都回退为 `drawPath(Line)` + 虚线 + 描边，圆点的 `kCircles` 分支不会用到。
    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn round_dotted_line_matches_skia() {
        use skia_safe::{
            paint::Cap as SkCap, surfaces, AlphaType, ColorType, ImageInfo, Paint as SkPaint,
            PathEffect,
        };
        for (p0, p1) in [
            ((3., 4.5), (37., 4.5)),
            ((4.5, 3.), (4.5, 27.)),
            ((3., 3.), (30., 24.)),
        ] {
            let (w, h) = (40, 30);
            let mut p = crate::test_pixmap::Pixmap::new(w, h).unwrap();
            let c = RasterClip::device(w, h);
            let mut stroke = StrokeStyle::new(5.);
            stroke.cap = Cap::Round;
            let paint = Paint {
                color: [0, 0, 0, 255],
                stroke: Some(stroke),
                path_effect: Dash::new(&[0., 10.], 0.),
            };
            draw_line(p.data_mut(), &c, p0, p1, &paint, Transform::identity()).unwrap();

            let info = ImageInfo::new(
                (w as i32, h as i32),
                ColorType::RGBA8888,
                AlphaType::Premul,
                None,
            );
            let mut surface = surfaces::raster(&info, None, None).unwrap();
            let canvas = surface.canvas();
            let mut sk = SkPaint::default();
            sk.set_anti_alias(true)
                .set_style(skia_safe::paint::Style::Stroke)
                .set_stroke_width(5.)
                .set_stroke_cap(SkCap::Round)
                .set_path_effect(PathEffect::dash(&[0., 10.], 0.));
            canvas.draw_line(p0, p1, &sk);
            let mut skia = vec![0_u8; (w * h * 4) as usize];
            assert!(canvas.read_pixels(&info, &mut skia, w as usize * 4, (0, 0)));
            assert_eq!(p.data(), skia.as_slice(), "{p0:?} → {p1:?}");
        }
    }

    #[test]
    fn local_clip_bounds_invert_the_ctm() {
        let c = RasterClip::device(20, 10);
        let b = c
            .local_bounds(&Transform::from_row(2., 0., 0., 2., 4., 0.))
            .unwrap();
        // 设备 (−1, −1, 21, 11) → 本地 ((−1 − 4)/2, −0.5, (21 − 4)/2, 5.5)。
        assert_eq!(b, [-2.5, -0.5, 8.5, 5.5]);
        // 90° 旋转：一般仿射的 double 行列式求逆。
        let inv = invert_matrix(&Transform::from_row(0., 1., -1., 0., 0., 0.)).unwrap();
        assert_eq!((inv.sx, inv.ky, inv.kx, inv.sy), (0., -1., 1., 0.));
    }

    #[test]
    fn device_at_matches_full_canvas_slice() {
        // 整帧 80×60，旋转斜切后的图元位于 [36..64, 31..56)；子画布只分配 36×34，原点 (31, 23)。
        let (fw, fh) = (80_u32, 60_u32);
        let (ox, oy, sw, sh) = (31_i32, 23_i32, 36_u32, 34_u32);
        let ts = Transform::from_row(1.5, 0.2, -0.15, 1.5, 10.25, 6.75);
        let rr = RRect::new([20.3, 14.7, 36.1, 26.4], [[3.5, 2.5]; 4]);
        let mut stroke = StrokeStyle::new(2.25);
        stroke.cap = Cap::Round;
        let dashed = Paint {
            color: [255, 255, 255, 255],
            stroke: Some(stroke),
            path_effect: Dash::new(&[4.0, 2.5], 0.0),
        };
        let fill = Paint::solid([255, 255, 255, 255], None);

        let mut full = crate::test_pixmap::Pixmap::new(fw, fh).unwrap();
        let mut sub = crate::test_pixmap::Pixmap::new(sw, sh).unwrap();

        let mut fc = RasterClip::device(fw, fh);
        let mut sc = RasterClip::device_at(ox, oy, sw, sh);
        fc.clip_rrect(&rr, ts, ClipOp::Intersect, true);
        sc.clip_rrect(&rr, ts, ClipOp::Intersect, true);
        draw_rect(full.data_mut(), &fc, [18.0, 12.0, 40.0, 30.0], &fill, ts).unwrap();
        draw_rect(sub.data_mut(), &sc, [18.0, 12.0, 40.0, 30.0], &fill, ts).unwrap();

        let fc_open = RasterClip::device(fw, fh);
        let sc_open = RasterClip::device_at(ox, oy, sw, sh);
        let path = Path::rrect(&rr);
        draw_path(
            full.data_mut(),
            &fc_open,
            &path,
            FillType::WINDING,
            &dashed,
            ts,
        )
        .unwrap();
        draw_path(
            sub.data_mut(),
            &sc_open,
            &path,
            FillType::WINDING,
            &dashed,
            ts,
        )
        .unwrap();

        crate::fill_path_rgba(
            full.data_mut(),
            fw,
            fh,
            &path,
            FillType::WINDING,
            ts,
            [200, 100, 50, 180],
        )
        .unwrap();
        crate::fill_path_rgba_at(
            sub.data_mut(),
            [ox, oy],
            sw,
            sh,
            &path,
            FillType::WINDING,
            ts,
            [200, 100, 50, 180],
        )
        .unwrap();

        for y in 0..sh {
            let fy = oy as u32 + y;
            for x in 0..sw {
                let fx = ox as u32 + x;
                let fi = (fy * fw + fx) as usize * 4;
                let si = (y * sw + x) as usize * 4;
                assert_eq!(
                    &sub.data()[si..si + 4],
                    &full.data()[fi..fi + 4],
                    "pixel ({fx}, {fy}) mismatch"
                );
            }
        }
    }

    #[test]
    fn retained_half_pixel_edges_keep_the_original_rectangle_width() {
        // 先按补片切窄会把宽矩形误判为单列，覆盖率从 128 变成 127。
        let draw = |x, width| {
            let clip = RasterClip::device_at(x, 0, width, 8).crop_coverage([16, 8]);
            let mut pixels = vec![0; width as usize * 8 * 4];
            draw_rect(
                &mut pixels,
                &clip,
                [3.5, 0.25, 11.5, 7.5],
                &Paint::solid([21, 18, 44, 255], None),
                Transform::identity(),
            )
            .unwrap();
            pixels
        };
        let frame = draw(0, 16);
        for x in [3, 11] {
            let column = draw(x, 1);
            for y in 0..8 {
                let i = (y * 16 + x as usize) * 4;
                assert_eq!(&frame[i..i + 4], &column[y * 4..y * 4 + 4], "{x}, {y}");
            }
        }
    }

    fn rounded_tile(
        ox: i32,
        oy: i32,
        width: u32,
        height: u32,
        inverse: bool,
        mask: bool,
    ) -> Vec<u8> {
        let mut clip = RasterClip::device_at(ox, oy, width, height).crop_coverage([1024, 64]);
        let mut pixels = vec![0; width as usize * height as usize * 4];
        let rr = RRect::new([2.25, 3.5, 17021.75, 65.25], [[23.75, 21.]; 4]);
        let mut path = Path::new();
        path.add_rrect(&rr, 6);
        let ts = Transform::identity();
        if mask {
            clip.clip_rrect(&rr, ts, ClipOp::Intersect, true);
        }
        let fill = FillType {
            even_odd: false,
            inverse,
        };
        draw_path(
            &mut pixels,
            &clip,
            &path,
            fill,
            &Paint::solid([12, 34, 56, 187], None),
            ts,
        )
        .unwrap();
        pixels
    }

    #[test]
    fn translated_crop_preserves_coverage_across_devices_and_scan_tiles() {
        // 超过定点扫描的范围，含左右越界、瓦片接缝和仅能看到反向填充的区域。
        let width = 17044;
        let height = 84;
        for (inverse, mask) in [(false, false), (true, false), (false, true)] {
            let full = rounded_tile(-8, -8, width, height, inverse, mask);
            let alpha = |x: usize, y: usize| full[4 * ((y + 8) * width as usize + x + 8) + 3];
            for x in [128, 1025, 1026, 1027, 8192, 16384, 16990] {
                assert_eq!(alpha(x, 30), if inverse { 0 } else { 187 });
                assert_eq!(alpha(x, 68), if inverse { 187 } else { 0 });
            }
            for (x, y, w, h) in [
                (-8, -8, 35, 24),
                (1, 12, 20, 48),
                (1017, 1, 27, 75),
                (16371, 4, 44, 58),
                (16990, 53, 34, 20),
                (17023, 1, 10, 24),
                (16, 66, 20, 10),
            ] {
                let part = rounded_tile(x, y, w, h, inverse, mask);
                for (i, row) in part.chunks_exact(4 * w as usize).enumerate() {
                    let start =
                        4 * ((y + 8 + i as i32) as usize * width as usize + (x + 8) as usize);
                    assert_eq!(
                        row,
                        &full[start..start + row.len()],
                        "{x} {y} 行 {i} inverse={inverse} mask={mask}"
                    );
                }
            }
        }
    }

    #[test]
    fn device_at_preserves_buffer_stride_near_i32_max() {
        let ox = i32::MAX - 2;
        let oy = 0_i32;
        let (w, h) = (8_u32, 4_u32);
        let clip = RasterClip::device_at(ox, oy, w, h);
        assert_eq!(clip.w, 8);
        assert_eq!(clip.h, 4);
        assert_eq!(
            clip.bounds,
            IRect {
                l: ox,
                t: oy,
                r: i32::MAX,
                b: 4,
            }
        );
        // 缓冲尺寸按真实跨距 w=8 校验：过小缓冲应拒绝，正常 8×4 缓冲按真实行跨距落盘且不串行。
        let mut too_small = vec![0_u8; 2 * 4 * 4];
        let fill = Paint::solid([10, 20, 30, 255], None);
        assert!(draw_rect(
            &mut too_small,
            &clip,
            [ox as f32, 0.0, i32::MAX as f32, 2.0],
            &fill,
            Transform::identity()
        )
        .is_err());

        let mut pix = crate::test_pixmap::Pixmap::new(w, h).unwrap();
        // 只在像素行 y=1、列 [ox, ox+2) 内绘制（使用平移把本地 [0,2)×[1,2) 映射到 (ox, 1)）。
        draw_rect(
            pix.data_mut(),
            &clip,
            [0.0, 1.0, 2.0, 2.0],
            &fill,
            Transform::from_translate(ox as f32, 0.0),
        )
        .unwrap();
        // 第 0 行应全透明（若行跨距误缩成 2，第 1 行像素会串写到第 0 行列 2..4）。
        for x in 0..w as usize {
            assert_eq!(&pix.data()[x * 4..x * 4 + 4], &[0, 0, 0, 0]);
        }
    }
}
