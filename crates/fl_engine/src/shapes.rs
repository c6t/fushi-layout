//! CSS Shapes 1 §3：浮动的 `shape-outside` 几何，以及给行盒用的逐行排除区间。
//!
//! 对应 Blink `ShapeOutsideInfo` + `Shape::GetExcludedInterval`：
//! - circle / ellipse / inset（含由 `rect()` / `xywh()` 计算而来的 inset）/ 盒关键字都化成
//!   圆角矩形（`BoxShape`，圆与椭圆是四角半径等于半轴的圆角矩形）；
//! - polygon 按边求投影（`PolygonShape`），shape-margin 用平移边加顶点圆近似外扩轮廓；
//! - 图片、渐变与 `path()` 先栅格化，再按 alpha 通道逐像素行取最左、最右的形状内像素
//!   （`RasterShape`），shape-margin 用整数圆在相邻行间外扩
//!   （`RasterShapeIntervals::ComputeShapeMarginIntervals`）。
//!
//! 形状本身以参照盒左上角为原点（Blink 的 shape 坐标）；[`ShapeExclusion`] 记录参照盒在
//! 外边距盒中的位置，对外的区间以外边距盒左上角为原点。浮动放置与新格式化上下文避让只看
//! 外边距盒，形状只影响行盒（CSS Shapes 1 §3.1）。

use super::{LayoutContext, NodeId};
use crate::style::gradient::Gradient;
use crate::style::shape_style::{BasicShape, ShapeBox, ShapeOutside, ShapeRadius};
use crate::style::{ComputedStyle, LengthPercentage};

/// 圆角矩形：位置、尺寸与左上、右上、右下、左下四角的（水平, 垂直）半径。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RoundedRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radii: [(f64, f64); 4],
}

impl RoundedRect {
    fn max_x(&self) -> f64 {
        self.x + self.w
    }
    fn max_y(&self) -> f64 {
        self.y + self.h
    }

    /// CSS Backgrounds 3 §5.5：相邻两角半径之和超过边长时等比缩小所有半径。
    fn constrain(mut self) -> Self {
        let [tl, tr, br, bl] = self.radii;
        let mut f: f64 = 1.;
        let mut fit = |sum: f64, side: f64| {
            if sum > side && sum > 0. {
                f = f.min(side / sum);
            }
        };
        fit(tl.0 + tr.0, self.w);
        fit(bl.0 + br.0, self.w);
        fit(tl.1 + bl.1, self.h);
        fit(tr.1 + br.1, self.h);
        if f < 1. {
            for r in &mut self.radii {
                *r = (r.0 * f, r.1 * f);
            }
        }
        self
    }

    fn is_rounded(&self) -> bool {
        self.radii.iter().any(|r| r.0 > 0. && r.1 > 0.)
    }

    /// Blink `FloatRoundedRect::Inflate` + `ExpandRadii`：shape-margin 外扩，各角半径同加。
    fn outset(&self, m: f64) -> Self {
        if m <= 0. {
            return self.clone();
        }
        let mut radii = self.radii;
        for r in &mut radii {
            *r = ((r.0 + m).max(0.), (r.1 + m).max(0.));
        }
        Self {
            x: self.x - m,
            y: self.y - m,
            w: self.w + 2. * m,
            h: self.h + 2. * m,
            radii,
        }
    }

    /// 四角的角矩形 (x, y, w, h)。
    fn corner(&self, i: usize) -> (f64, f64, f64, f64) {
        let (rw, rh) = self.radii[i];
        match i {
            0 => (self.x, self.y, rw, rh),
            1 => (self.max_x() - rw, self.y, rw, rh),
            2 => (self.max_x() - rw, self.max_y() - rh, rw, rh),
            _ => (self.x, self.max_y() - rh, rw, rh),
        }
    }

    /// Blink `FloatRoundedRect::XInterceptsAtY`。
    fn x_intercepts_at(&self, y: f64) -> Option<(f64, f64)> {
        if y < self.y || y > self.max_y() {
            return None;
        }
        if !self.is_rounded() {
            return Some((self.x, self.max_x()));
        }
        let intercept =
            |dy: f64, w: f64, h: f64| w * libm::sqrt((1. - (dy * dy) / (h * h)).max(0.));
        let tl = self.corner(0);
        let bl = self.corner(3);
        let min_x = if tl.2 > 0. && tl.3 > 0. && y >= tl.1 && y < tl.1 + tl.3 {
            tl.0 + tl.2 - intercept(tl.1 + tl.3 - y, tl.2, tl.3)
        } else if bl.2 > 0. && bl.3 > 0. && y >= bl.1 && y <= bl.1 + bl.3 {
            bl.0 + bl.2 - intercept(y - bl.1, bl.2, bl.3)
        } else {
            self.x
        };
        let tr = self.corner(1);
        let br = self.corner(2);
        let max_x = if tr.2 > 0. && tr.3 > 0. && y >= tr.1 && y < tr.1 + tr.3 {
            tr.0 + intercept(tr.1 + tr.3 - y, tr.2, tr.3)
        } else if br.2 > 0. && br.3 > 0. && y >= br.1 && y <= br.1 + br.3 {
            br.0 + intercept(y - br.1, br.2, br.3)
        } else {
            self.max_x()
        };
        Some((min_x, max_x))
    }

    /// Blink `BoxShape::GetExcludedInterval`（`self` 已含 shape-margin）。
    fn excluded_interval(&self, y1: f64, y2: f64) -> Option<(f64, f64)> {
        if self.w <= 0. && self.h <= 0. {
            return None;
        }
        if y2 < self.y || y1 >= self.max_y() {
            return None;
        }
        if !self.is_rounded() {
            return Some((self.x, self.max_x()));
        }
        let top_corner_max_y = (self.y + self.radii[0].1).max(self.y + self.radii[1].1);
        let bottom_corner_min_y =
            (self.max_y() - self.radii[3].1).min(self.max_y() - self.radii[2].1);
        if top_corner_max_y <= bottom_corner_min_y
            && y1 <= top_corner_max_y
            && y2 >= bottom_corner_min_y
        {
            return Some((self.x, self.max_x()));
        }
        let mut x1 = self.max_x();
        let mut x2 = self.x;
        if y1 <= self.y + self.radii[0].1 && y2 >= self.max_y() - self.radii[3].1 {
            x1 = self.x;
        }
        if y1 <= self.y + self.radii[1].1 && y2 >= self.max_y() - self.radii[2].1 {
            x2 = self.max_x();
        }
        for y in [y1, y2] {
            if let Some((a, b)) = self.x_intercepts_at(y) {
                x1 = x1.min(a);
                x2 = x2.max(b);
            }
        }
        (x1 <= x2).then_some((x1, x2))
    }
}

/// 椭圆在相对圆心高度 `y` 处的半宽（Blink `EllipseXIntercept`）。
fn ellipse_x_intercept(y: f64, rx: f64, ry: f64) -> f64 {
    if ry <= 0. {
        return 0.;
    }
    rx * libm::sqrt((1. - (y * y) / (ry * ry)).max(0.))
}

/// 线段在水平带 [y1, y2] 内的水平投影。
fn clipped_segment_x_range(a: (f64, f64), b: (f64, f64), y1: f64, y2: f64) -> Option<(f64, f64)> {
    let (min_y, max_y) = (a.1.min(b.1), a.1.max(b.1));
    if max_y < y1 || min_y > y2 {
        return None;
    }
    if (b.1 - a.1).abs() < 1e-12 {
        return Some((a.0.min(b.0), a.0.max(b.0)));
    }
    let x_at = |y: f64| a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1);
    let (lo, hi) = (min_y.max(y1), max_y.min(y2));
    let (xa, xb) = (x_at(lo), x_at(hi));
    Some((xa.min(xb), xa.max(xb)))
}

/// 以 `c` 为圆心、半径 `r` 的圆在水平带内的投影（Blink `ClippedCircleXRange`）。
fn clipped_circle_x_range(c: (f64, f64), r: f64, y1: f64, y2: f64) -> Option<(f64, f64)> {
    if y1 >= c.1 + r || y2 <= c.1 - r {
        return None;
    }
    if c.1 >= y1 && c.1 <= y2 {
        return Some((c.0 - r, c.0 + r));
    }
    let yi = if c.1 < y1 { y1 } else { y2 };
    let xi = ellipse_x_intercept(yi - c.1, r, r);
    Some((c.0 - xi, c.0 + xi))
}

fn unite(acc: Option<(f64, f64)>, v: Option<(f64, f64)>) -> Option<(f64, f64)> {
    match (acc, v) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
        (a, b) => a.or(b),
    }
}

/// Blink `PolygonShape::GetExcludedInterval`。
fn polygon_interval(points: &[(f64, f64)], m: f64, y1: f64, y2: f64) -> Option<(f64, f64)> {
    let n = points.len();
    if n == 0 {
        return None;
    }
    let mut out = None;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        if a.1.max(b.1) < y1 - m || a.1.min(b.1) > y2 + m {
            continue;
        }
        if m <= 0. {
            out = unite(out, clipped_segment_x_range(a, b, y1, y2));
            continue;
        }
        // 边沿法线两侧各平移 shape-margin，再加两端顶点的圆，覆盖外扩后的轮廓。
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = libm::sqrt(dx * dx + dy * dy);
        if len > 0. {
            let (nx, ny) = (-dy / len * m, dx / len * m);
            for s in [1., -1.] {
                let pa = (a.0 + nx * s, a.1 + ny * s);
                let pb = (b.0 + nx * s, b.1 + ny * s);
                out = unite(out, clipped_segment_x_range(pa, pb, y1, y2));
            }
        }
        out = unite(out, clipped_circle_x_range(a, m, y1, y2));
        out = unite(out, clipped_circle_x_range(b, m, y1, y2));
    }
    out
}

/// 栅格形状：每个整数像素行一个区间（参照盒坐标，整数 CSS px），`y0` 为首行的行号。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RasterIntervals {
    y0: i32,
    rows: Vec<Option<(i32, i32)>>,
    /// shape-margin 的上限：外边距矩形较长边 × √2（Blink `RasterShape::MarginIntervals`）。
    margin_cap: i32,
}

impl RasterIntervals {
    /// Blink `CreateEmptyRasterShape`：没有任何非空行。
    fn empty() -> Self {
        RasterIntervals {
            y0: 0,
            rows: Vec::new(),
            margin_cap: 0,
        }
    }

    fn row(&self, y: i32) -> Option<(i32, i32)> {
        let i = y.checked_sub(self.y0)?;
        usize::try_from(i)
            .ok()
            .and_then(|i| self.rows.get(i).copied().flatten())
    }

    /// 非空行的范围 [首行, 末行 + 1)（Blink `RasterShapeIntervals::Bounds` 的块向部分）。
    fn bounds(&self) -> Option<(i32, i32)> {
        let first = self.rows.iter().position(Option::is_some)?;
        let last = self.rows.iter().rposition(Option::is_some)?;
        Some((self.y0 + first as i32, self.y0 + last as i32 + 1))
    }

    /// 非空行的水平范围（`ShapeMarginLogicalBoundingBox` 的行内部分只用于判空，这里不需要）。
    ///
    /// Blink `RasterShapeIntervals::ComputeShapeMarginIntervals`：每个非空行按整数圆
    /// （`x_intercepts[d] = ⌊sqrt(m² − d²)⌋`）把区间扩到上下各 `m` 行，再求并。
    /// Blink 遇到「相邻行已包含本行」时提前停止，只是省去不会改变结果的并集。
    fn with_margin(&self, margin: f64) -> Self {
        let m = libm::ceil(margin)
            .max(0.)
            .min(f64::from(self.margin_cap.max(0))) as i32;
        if m == 0 || self.rows.is_empty() {
            return self.clone();
        }
        let len = self.rows.len() as i32;
        let mut rows: Vec<Option<(i32, i32)>> = vec![None; (len + 2 * m) as usize];
        let intercepts: Vec<i32> = (0..=m)
            .map(|d| libm::sqrt(f64::from(m * m - d * d)) as i32)
            .collect();
        for (y, row) in self.rows.iter().enumerate() {
            let Some((x1, x2)) = *row else { continue };
            for d in -m..=m {
                let dx = intercepts[d.unsigned_abs() as usize];
                let target = (y as i32 + d + m) as usize;
                rows[target] = Some(match rows[target] {
                    Some((a, b)) => (a.min(x1 - dx), b.max(x2 + dx)),
                    None => (x1 - dx, x2 + dx),
                });
            }
        }
        Self {
            y0: self.y0 - m,
            rows,
            margin_cap: self.margin_cap,
        }
    }

    /// Blink `RasterShape::GetExcludedInterval`：行顶与行底先截断成整数（`LayoutUnit::ToInt`），
    /// 夹到非空行范围后取各行区间的并；行高为 0 时只看所在的一行。
    fn excluded_interval(&self, top: f64, height: f64) -> Option<(f64, f64)> {
        let (b0, b1) = self.bounds()?;
        let mut y1 = top.trunc() as i32;
        let mut y2 = (top + height).trunc() as i32;
        if y2 < b0 || y1 >= b1 {
            return None;
        }
        y1 = y1.max(b0);
        y2 = y2.min(b1);
        let out = if y1 == y2 {
            self.row(y1)
        } else {
            (y1..y2)
                .filter_map(|y| self.row(y))
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
        };
        out.map(|(x1, x2)| (f64::from(x1), f64::from(x2)))
    }
}

/// 逐像素行扫描 alpha：`alpha(x, y)` 大于 `threshold` 的像素算在形状内，每行取最左的
/// 起点与最右的终点（Blink `ExtractIntervalsFromImageData`）。`image` 是图像在参照盒中的
/// 像素对齐矩形，只扫描块向 [`row_start`, `row_end`) 内的行。
fn scan_rows(
    image: (i32, i32, i32, i32),
    rows: (i32, i32),
    threshold: u8,
    margin_cap: i32,
    alpha: impl Fn(u32, u32) -> u8,
) -> RasterIntervals {
    let (ix, iy, iw, _) = image;
    let (row_start, row_end) = rows;
    let mut out = Vec::new();
    for y in row_start..row_end.max(row_start) {
        let py = (y - iy) as u32;
        let mut row: Option<(i32, i32)> = None;
        for px in 0..iw.max(0) as u32 {
            if alpha(px, py) > threshold {
                let x = ix + px as i32;
                row = Some(match row {
                    Some((a, _)) => (a, x + 1),
                    None => (x, x + 1),
                });
            }
        }
        out.push(row);
    }
    RasterIntervals {
        y0: row_start,
        rows: out,
        margin_cap,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Shape {
    Rounded(RoundedRect),
    Polygon(Vec<(f64, f64)>),
    Raster(RasterIntervals),
}

/// 一个浮动的形状（已含 shape-margin 的外扩信息）与它的参照盒。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShapeExclusion {
    shape: Shape,
    margin: f64,
    /// 参照盒左上角在外边距盒中的位置（Blink `ExclusionShapeData` 的 margins + shape_insets）。
    origin: (f64, f64),
    /// 参照盒的块向尺寸：行高超过它时按它截断（Blink `ExcludedSegment` 的
    /// `clamped_line_block_size`）。
    block_size: f64,
}

impl ShapeExclusion {
    fn new(shape: Shape, margin: f64, origin: (f64, f64), block_size: f64) -> Self {
        // 圆角矩形与栅格在构造时就把 shape-margin 并进几何，多边形在求区间时处理。
        let shape = match shape {
            Shape::Rounded(r) => Shape::Rounded(r.constrain().outset(margin)),
            Shape::Raster(r) => Shape::Raster(r.with_margin(margin)),
            other => other,
        };
        Self {
            shape,
            margin,
            origin,
            block_size: block_size.max(0.),
        }
    }

    /// Blink `Shape::ShapeMarginLogicalBoundingBox` 的块向范围（取外接整数矩形）；
    /// 形状为空时返回 `None`。
    fn bounding_block_range(&self) -> Option<(f64, f64)> {
        match &self.shape {
            Shape::Rounded(r) => {
                (r.w > 0. && r.h > 0.).then(|| (libm::floor(r.y), libm::ceil(r.max_y())))
            }
            Shape::Polygon(p) => {
                let top = p.iter().map(|v| v.1).reduce(f64::min)? - self.margin;
                let bottom = p.iter().map(|v| v.1).reduce(f64::max)? + self.margin;
                (bottom > top).then(|| (libm::floor(top), libm::ceil(bottom)))
            }
            Shape::Raster(r) => r.bounds().map(|(a, b)| (f64::from(a), f64::from(b))),
        }
    }

    /// 行带 [top, bottom)（外边距盒坐标）内被形状占据的水平区间（外边距盒坐标）；
    /// `None` 表示本行不受影响。对应 Blink `ExcludedSegment`：先换算到参照盒坐标，
    /// 刚好擦边的行不算相交（`LineOverlapsShapeMarginBounds`），行高截断到参照盒块向尺寸。
    pub(super) fn excluded_interval(&self, top: f64, bottom: f64) -> Option<(f64, f64)> {
        let rel = top - self.origin.1;
        let line = (bottom - top).max(0.);
        let (b0, b1) = self.bounding_block_range()?;
        let overlaps = (rel < b1 && rel + line > b0) || (line == 0. && rel == b0);
        if !overlaps {
            return None;
        }
        let height = line.min(self.block_size);
        let (x1, x2) = match &self.shape {
            Shape::Rounded(r) => r.excluded_interval(rel, rel + height),
            Shape::Polygon(p) => polygon_interval(p, self.margin, rel, rel + height),
            Shape::Raster(r) => r.excluded_interval(rel, height),
        }?;
        Some((x1 + self.origin.0, x2 + self.origin.0))
    }
}

/// 参照盒在外边距盒坐标中的矩形 (x, y, w, h)，尺寸不小于 0（Blink
/// `ShapeOutsideInfo::SetReferenceBoxLogicalSize` + `LogicalStartOffset`）。
fn reference_rect(style: &ComputedStyle, which: ShapeBox, margin_box: (f64, f64)) -> [f64; 4] {
    let [mt, mr, mb, ml] = style.margin;
    let [bt, br, bb, bl] = style.border_width;
    let [pt, pr, pb, pl] = style.padding;
    let (l, t, r, b) = match which {
        ShapeBox::Margin => (0., 0., 0., 0.),
        ShapeBox::Border => (ml, mt, mr, mb),
        ShapeBox::Padding => (ml + bl, mt + bt, mr + br, mb + bb),
        ShapeBox::Content => (ml + bl + pl, mt + bt + pt, mr + br + pr, mb + bb + pb),
    };
    [
        l,
        t,
        (margin_box.0 - l - r).max(0.),
        (margin_box.1 - t - b).max(0.),
    ]
}

/// 盒关键字形状：参照盒大小的矩形，圆角取元素自身的 `border-radius`，百分比相对
/// 参照盒尺寸求值后按 CSS Backgrounds 3 §5.5 等比约束（Blink `ShapeValue::kBox` 分支调用
/// `ContouredBorderGeometry::ContouredBorder(style, 参照盒矩形)`）。
///
/// 注意 Blink 不按外边距外扩、也不按边框 / 内边距内缩这些圆角：外边距盒的圆角就是
/// `border-radius` 相对外边距盒尺寸的值，直角保持直角。
fn box_shape(border_radius: &[[LengthPercentage; 2]; 4], w: f64, h: f64) -> RoundedRect {
    let mut radii = [(0., 0.); 4];
    for (i, r) in border_radius.iter().enumerate() {
        radii[i] = (r[0].resolve(Some(w)).max(0.), r[1].resolve(Some(h)).max(0.));
    }
    RoundedRect {
        x: 0.,
        y: 0.,
        w,
        h,
        radii,
    }
    .constrain()
}

/// 圆心到参照盒最近 / 最远角的距离（Blink `RadiusToCorner`）。
fn radius_to_corner(cx: f64, cy: f64, w: f64, h: f64, closest: bool) -> f64 {
    let pick = |a: f64, b: f64| if closest { a.min(b) } else { a.max(b) };
    libm::hypot(pick(cx, w - cx), pick(cy, h - cy))
}

/// 椭圆一个半轴的长度（Blink `BasicShapeEllipse::ResolveRadii`）。`farthest-side` 的圆心
/// 一侧不取绝对值，与 Blink 一致。
fn ellipse_radius(r: &ShapeRadius, c: f64, size: f64, corner: impl Fn(bool) -> f64) -> f64 {
    match r {
        ShapeRadius::Length(l) => l.resolve(Some(size)).max(0.),
        ShapeRadius::ClosestSide => c.abs().min((size - c).abs()),
        ShapeRadius::FarthestSide => c.max((size - c).abs()),
        ShapeRadius::ClosestCorner => corner(true),
        ShapeRadius::FarthestCorner => corner(false),
    }
}

/// XML 属性值转义（路径数据放进 SVG 文档栅格化）。
fn xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Blink `Shape::CreateRasterShapeFromPath`：路径按参照盒坐标抗锯齿填充到从原点到路径外接
/// 矩形右下角的位图（负坐标部分被裁掉），阈值为 0，逐行取区间。路径无效时为空形状。
fn path_shape(evenodd: bool, data: &str) -> RasterIntervals {
    let empty = RasterIntervals {
        y0: 0,
        rows: Vec::new(),
        margin_cap: 0,
    };
    let rule = if evenodd { "evenodd" } else { "nonzero" };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><path d="{}" fill-rule="{rule}"/></svg>"#,
        xml_attr(data)
    );
    let Ok(tree) = crate::images::svg_tree(&svg) else {
        return empty;
    };
    let b = tree.root().abs_bounding_box();
    let rw = libm::ceil(f64::from(b.right())).max(0.);
    let rh = libm::ceil(f64::from(b.bottom())).max(0.);
    if rw < 1. || rh < 1. || rw * rh > crate::images::MAX_PIXELS as f64 {
        return empty;
    }
    let (rw, rh) = (rw as u32, rh as u32);
    let Some(mut pixmap) = tiny_skia::Pixmap::new(rw, rh) else {
        return empty;
    };
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    // 外边距矩形就是位图本身（Blink 以 logical_rect 同时作为图像与外边距矩形）。
    let cap = (f64::from(rw.max(rh)) * core::f64::consts::SQRT_2) as i32;
    scan_rows(
        (0, 0, rw as i32, rh as i32),
        (0, rh as i32),
        0,
        cap,
        |x, y| pixmap.pixel(x, y).map_or(0, |p| p.alpha()),
    )
}

/// 在参照盒里求基本形状的几何（Blink `Shape::CreateShape`），坐标以参照盒左上角为原点。
fn basic_shape_geometry(shape: &BasicShape, w: f64, h: f64) -> Shape {
    match shape {
        BasicShape::Circle { radius, center } => {
            let cx = center[0].resolve(w);
            let cy = center[1].resolve(h);
            // Blink `BasicShapeCircle::FloatValueForRadiusInBox`：百分比相对 hypot(w, h) / √2；
            // `farthest-side` 的圆心一侧不取绝对值。
            let r = match radius {
                ShapeRadius::Length(l) => l
                    .resolve(Some(libm::hypot(w, h) / core::f64::consts::SQRT_2))
                    .max(0.),
                ShapeRadius::ClosestSide => cx
                    .abs()
                    .min((w - cx).abs())
                    .min(cy.abs().min((h - cy).abs())),
                ShapeRadius::FarthestSide => cx.max((w - cx).abs()).max(cy.max((h - cy).abs())),
                ShapeRadius::ClosestCorner => radius_to_corner(cx, cy, w, h, true),
                ShapeRadius::FarthestCorner => radius_to_corner(cx, cy, w, h, false),
            };
            Shape::Rounded(RoundedRect {
                x: cx - r,
                y: cy - r,
                w: 2. * r,
                h: 2. * r,
                radii: [(r, r); 4],
            })
        }
        BasicShape::Ellipse { radii, center } => {
            let cx = center[0].resolve(w);
            let cy = center[1].resolve(h);
            let corner = |closest: bool| radius_to_corner(cx, cy, w, h, closest);
            let rx = ellipse_radius(&radii[0], cx, w, corner);
            let ry = ellipse_radius(&radii[1], cy, h, corner);
            Shape::Rounded(RoundedRect {
                x: cx - rx,
                y: cy - ry,
                w: 2. * rx,
                h: 2. * ry,
                radii: [(rx, ry); 4],
            })
        }
        BasicShape::Inset { insets, radii } => {
            let t = insets[0].resolve(h);
            let r = insets[1].resolve(w);
            let b = insets[2].resolve(h);
            let l = insets[3].resolve(w);
            let mut out = [(0., 0.); 4];
            for (i, rr) in radii.iter().enumerate() {
                // Blink `SizeForLengthSize(radius, box_size)`：圆角百分比相对参照盒，
                // 而不是内缩后的矩形；之后由 `ConstrainRadii` 约束。
                out[i] = (
                    rr[0].resolve(Some(w)).max(0.),
                    rr[1].resolve(Some(h)).max(0.),
                );
            }
            Shape::Rounded(RoundedRect {
                x: l,
                y: t,
                w: (w - l - r).max(0.),
                h: (h - t - b).max(0.),
                radii: out,
            })
        }
        BasicShape::Polygon { points } => Shape::Polygon(
            points
                .iter()
                .map(|[x, y]| (x.resolve(Some(w)), y.resolve(Some(h))))
                .collect(),
        ),
        BasicShape::Path { evenodd, data } => Shape::Raster(path_shape(*evenodd, data)),
    }
}

/// 像素对齐矩形（Blink `ToPixelSnappedRect`）：起点四舍五入，尺寸取对齐后的终点差。
fn snapped(x: f64, y: f64, w: f64, h: f64) -> (i32, i32, i32, i32) {
    let (x0, y0) = (x.round(), y.round());
    (
        x0 as i32,
        y0 as i32,
        ((x + w).round() - x0) as i32,
        ((y + h).round() - y0) as i32,
    )
}

impl LayoutContext<'_> {
    /// 按浮动排版后的外边距盒尺寸求 `shape-outside` 几何；没有形状或图片无法解码时返回 `None`，
    /// 此时行盒按外边距盒避让。`percent_base` 是 shape-margin 百分比的参照（包含块行内尺寸，
    /// Blink `SetPercentageResolutionInlineSize`）。
    pub(super) fn float_shape(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        margin_box: (f64, f64),
        percent_base: f64,
    ) -> Option<ShapeExclusion> {
        let outside = style.shape.outside.as_deref()?;
        // 图片与渐变的参照盒是内容盒（Blink 为 `ShapeValue(image)` 固定 `kContentBox`）。
        let which = match outside {
            ShapeOutside::Box(which) => *which,
            ShapeOutside::Basic { reference, .. } => *reference,
            ShapeOutside::Image(_) | ShapeOutside::Gradient(_) => ShapeBox::Content,
        };
        let [ox, oy, w, h] = reference_rect(style, which, margin_box);
        let shape = match outside {
            ShapeOutside::Box(_) => Shape::Rounded(box_shape(&style.border_radius, w, h)),
            ShapeOutside::Basic { shape, .. } => basic_shape_geometry(shape, w, h),
            ShapeOutside::Image(image) => {
                let reference = [ox, oy, w, h];
                Shape::Raster(if let Some(g) = image.gradient(self.dpr) {
                    gradient_shape(g, style, reference, margin_box)?
                } else {
                    self.image_shape(id, style, image.pick(self.dpr)?, reference, margin_box)?
                })
            }
            ShapeOutside::Gradient(g) => {
                Shape::Raster(gradient_shape(g, style, [ox, oy, w, h], margin_box)?)
            }
        };
        let margin = style.shape.margin.resolve(Some(percent_base)).max(0.);
        Some(ShapeExclusion::new(shape, margin, (ox, oy), h))
    }

    /// 图片形状（Blink `ShapeOutsideInfo::CreateShapeForImage`）。参照盒为内容盒：
    /// - 非替换元素：图像按默认尺寸算法以内容盒为默认对象尺寸取大小，放在内容盒原点；
    /// - 替换元素：取 `ReplacedContentRect`。Blink 的这个矩形以边框盒为原点，却又放进以
    ///   内容盒为原点的形状坐标，因此有边框或内边距时图像会再偏移一次（这里照样保留）。
    ///
    /// 只扫描同时落在外边距盒、图像和 [0, ⌊内容盒高⌋) 内的像素行。
    fn image_shape(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        (url, density): (&str, f64),
        reference: [f64; 4],
        margin_box: (f64, f64),
    ) -> Option<RasterIntervals> {
        let [ox, oy, w, h] = reference;
        let image = crate::images::Image::from_data_url(url).ok()?;
        let rect = if crate::images::is_replaced(self.dom.tag_name(id)) {
            let [mt, _, _, ml] = style.margin;
            // 边框盒原点到内容盒原点的偏移 = 参照盒原点 − 外边距。
            snapped(ox - ml, oy - mt, w, h)
        } else {
            let (iw, ih) = crate::images::Intrinsic::of_url(url)?
                .scaled(density)
                .default_sized((w, h));
            snapped(0., 0., iw.round(), ih.round())
        };
        let (_, _, iw, ih) = rect;
        if iw < 1 || ih < 1 {
            return None;
        }
        // Blink `IsValidRasterShapeSize` 不成立时 `CreateEmptyRasterShape`（与渐变形状同一机制）；
        // 像素预算取图片解码的 `MAX_PIXELS`，超出时 `rasterize` 本就不能分配。
        if u64::from(iw.unsigned_abs()) * u64::from(ih.unsigned_abs()) > crate::images::MAX_PIXELS {
            return Some(RasterIntervals::empty());
        }
        let pixmap = image.rasterize(iw as u32, ih as u32).ok()?;
        let threshold = (style.shape.threshold.clamp(0., 1.) * 255.) as u8;
        Some(raster_in_reference(
            rect,
            reference,
            margin_box,
            threshold,
            |x, y| pixmap.pixel(x, y).map_or(0, |p| p.alpha()),
        ))
    }
}

/// 渐变形状：生成图片没有固有尺寸，按默认尺寸算法取内容盒大小，放在内容盒原点。
fn gradient_shape(
    g: &Gradient,
    style: &ComputedStyle,
    reference: [f64; 4],
    margin_box: (f64, f64),
) -> Option<RasterIntervals> {
    let [_, _, w, h] = reference;
    let rect = snapped(0., 0., w.round(), h.round());
    let (_, _, iw, ih) = rect;
    if iw < 1 || ih < 1 {
        return None;
    }
    // 图像过大：Blink `IsValidRasterShapeSize` 不成立时 `CreateEmptyRasterShape`，形状为空
    // （浮动不再挤占行盒），不是退回外边距盒。
    let Some(alpha) = g.alpha_raster(style.current_color(), iw as u32, ih as u32) else {
        return Some(RasterIntervals::empty());
    };
    let threshold = (style.shape.threshold.clamp(0., 1.) * 255.) as u8;
    Some(raster_in_reference(
        rect,
        reference,
        margin_box,
        threshold,
        |x, y| alpha[y as usize * iw as usize + x as usize],
    ))
}

/// 把参照盒坐标中的图像矩形 `image` 扫描成区间：行范围为图像、像素对齐的外边距矩形与
/// [0, ⌊参照盒块向尺寸⌋) 三者之交（Blink `ExtractIntervalsFromImageData` 的 min/max_buffer_y）。
fn raster_in_reference(
    image: (i32, i32, i32, i32),
    reference: [f64; 4],
    margin_box: (f64, f64),
    threshold: u8,
    alpha: impl Fn(u32, u32) -> u8,
) -> RasterIntervals {
    let [ox, oy, _, h] = reference;
    let (_, my, mw, mh) = snapped(-ox, -oy, margin_box.0.max(0.), margin_box.1.max(0.));
    let (_, iy, _, ih) = image;
    let content_block = libm::floor(h) as i32;
    let start = 0.max(my).max(iy);
    let end = content_block.min(iy + ih).min(my + mh);
    let cap = (f64::from(mw.max(mh)) * core::f64::consts::SQRT_2) as i32;
    scan_rows(image, (start, end), threshold, cap, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rounded(w: f64, h: f64, r: f64) -> Shape {
        Shape::Rounded(RoundedRect {
            x: 0.,
            y: 0.,
            w,
            h,
            radii: [(r, r); 4],
        })
    }

    #[test]
    fn empty_raster_shape_excludes_nothing() {
        // Blink CreateEmptyRasterShape：过大的图像 / 渐变得到空形状，带 shape-margin 也不挤占行盒。
        for margin in [0., 20.] {
            let s = ShapeExclusion::new(
                Shape::Raster(RasterIntervals::empty()),
                margin,
                (0., 0.),
                5000.,
            );
            assert_eq!(s.excluded_interval(0., 5000.), None);
        }
    }

    #[test]
    fn circle_band_uses_nearest_chord() {
        // 半径 50 的圆，圆心 (50, 50)。
        let s = ShapeExclusion::new(rounded(100., 100., 50.), 0., (0., 0.), 100.);
        assert_eq!(s.excluded_interval(40., 60.), Some((0., 100.)));
        let (a, b) = s.excluded_interval(0., 10.).unwrap();
        assert!((b - a - 60.).abs() < 1e-9, "y=10 处弦长 60，得到 {a}..{b}");
        assert_eq!(s.excluded_interval(100., 110.), None);
    }

    #[test]
    fn reference_origin_offsets_intervals_and_clamps_line_height() {
        // 参照盒在外边距盒 (10, 20) 处，高 30：行带按参照盒坐标求交，结果加回偏移。
        let s = ShapeExclusion::new(rounded(40., 30., 0.), 0., (10., 20.), 30.);
        assert_eq!(s.excluded_interval(0., 20.), None, "刚好擦边不算相交");
        assert_eq!(s.excluded_interval(25., 35.), Some((10., 50.)));
        assert_eq!(s.excluded_interval(50., 60.), None);
    }

    #[test]
    fn polygon_projection_and_margin() {
        let tri = vec![(0., 0.), (100., 0.), (0., 100.)];
        let s = ShapeExclusion::new(Shape::Polygon(tri.clone()), 0., (0., 0.), 100.);
        assert_eq!(s.excluded_interval(50., 60.), Some((0., 50.)));
        let m = ShapeExclusion::new(Shape::Polygon(tri), 10., (0., 0.), 100.);
        let (_, right) = m.excluded_interval(50., 60.).unwrap();
        assert!(right > 50. + 7., "外扩后右缘应向外移动，得到 {right}");
    }

    #[test]
    fn raster_rows_union_and_margin() {
        let r = RasterIntervals {
            y0: 0,
            rows: vec![Some((0, 10)), None, Some((5, 20))],
            margin_cap: 100,
        };
        assert_eq!(r.excluded_interval(0., 3.), Some((0., 20.)));
        assert_eq!(r.excluded_interval(1., 1.), None);
        // shape-margin 1.5 向上取整为 2（Blink `ceil(ShapeMargin())`）。
        let m = r.with_margin(1.5);
        assert_eq!(m.excluded_interval(-2., 0.), Some((0., 10.)));
        // 原第 1 行为空，由上下相邻行按 ⌊sqrt(2² − 1²)⌋ = 1 外扩后并入。
        assert_eq!(m.excluded_interval(1., 0.), Some((-1., 21.)));
    }

    #[test]
    fn box_keyword_radii_resolve_against_the_reference_box_without_margin_growth() {
        // 50% 圆角在 100×40 的外边距盒上是 (50, 20)：不按外边距外扩，也不按边框内缩。
        let half = [const {
            [
                LengthPercentage::Percent(50.),
                LengthPercentage::Percent(50.),
            ]
        }; 4];
        let r = box_shape(&half, 100., 40.);
        assert_eq!(r.radii[0], (50., 20.));
        let square = [const { [LengthPercentage::ZERO; 2] }; 4];
        let r = box_shape(&square, 100., 40.);
        assert!(!r.is_rounded(), "直角保持直角");
    }

    #[test]
    fn inset_radii_percentages_use_the_reference_box() {
        let Shape::Rounded(r) = basic_shape_geometry(
            &BasicShape::Inset {
                insets: [const {
                    crate::style::shape_style::InsetLength::Plain(LengthPercentage::Px(10.))
                }; 4],
                radii: Box::new(
                    [const {
                        [
                            LengthPercentage::Percent(10.),
                            LengthPercentage::Percent(10.),
                        ]
                    }; 4],
                ),
            },
            200.,
            100.,
        ) else {
            panic!("inset 应为圆角矩形")
        };
        assert_eq!((r.x, r.w), (10., 180.));
        assert_eq!(r.radii[0], (20., 10.));
    }
}
