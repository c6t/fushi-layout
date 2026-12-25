//! CSS Transforms 1/2 的矩阵代数：4×4 齐次矩阵、Blink 的展平规则、射影映射与命中区域。
//!
//! 约定与 Chromium `gfx::Transform` 一致：列向量右乘 `p' = M·p`，`pre_concat(B)` 即 `M = M·B`，
//! 所以变换函数列表按书写顺序依次 `pre_concat`。坐标是 y 向下的 CSS px。
//! 超越函数一律走 `libm`，保证各平台逐字节一致。
use crate::fragments::Rect;

#[path = "pointer_map.rs"]
mod pointer_map;
pub(crate) use pointer_map::Pointers;

/// 4×4 齐次矩阵，`m[行][列]`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix4 {
    pub m: [[f64; 4]; 4],
}

/// 展平到 z = 0 平面后的 3×3 射影矩阵，行主序：
/// `X = m[0]·x + m[1]·y + m[2]`，`Y = m[3]·x + m[4]·y + m[5]`，`W = m[6]·x + m[7]·y + m[8]`，
/// 结果点为 `(X/W, Y/W)`。`m[6] = m[7] = 0`、`m[8] = 1` 时退化为 2D 仿射。
pub type Projective = [f64; 9];

pub const PROJECTIVE_IDENTITY: Projective = [1., 0., 0., 0., 1., 0., 0., 0., 1.];

/// Blink `SinCosDegrees`：90° 的整数倍给出精确值，避免 `cos(90°)` 留下 6e-17 的残差，
/// 使 `rotate(90deg)` 后的包围盒与 Chromium 一样是精确的整数。
pub fn sin_cos_degrees(degrees: f64) -> (f64, f64) {
    let quarter = degrees / 90.;
    if quarter.fract() == 0. && quarter.is_finite() {
        // rem_euclid 让负角度也落在 0..4。
        return match (quarter as i64).rem_euclid(4) {
            0 => (0., 1.),
            1 => (1., 0.),
            2 => (0., -1.),
            _ => (-1., 0.),
        };
    }
    libm::sincos(degrees.to_radians())
}

/// Blink `TanDegrees` 同样在 45° 的整数倍上给出精确值（skew 常用 45°）。
fn tan_degrees(degrees: f64) -> f64 {
    let eighth = degrees / 45.;
    if eighth.fract() == 0. && eighth.is_finite() {
        match (eighth as i64).rem_euclid(4) {
            0 => return 0.,
            1 => return 1.,
            3 => return -1.,
            // 90° 的正切按 libm 求出极大有限值，与 Chromium 一样不特判为无穷。
            _ => {}
        }
    }
    libm::tan(degrees.to_radians())
}

impl Default for Matrix4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Matrix4 {
    pub const IDENTITY: Self = Self {
        m: [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ],
    };

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// 列主序 16 个数（`matrix3d()` 的参数顺序）。
    pub fn from_col_major(v: [f64; 16]) -> Self {
        let mut m = [[0.; 4]; 4];
        for (col, chunk) in v.chunks_exact(4).enumerate() {
            for (row, value) in chunk.iter().enumerate() {
                m[row][col] = *value;
            }
        }
        Self { m }
    }

    /// `matrix(a, b, c, d, e, f)`。
    pub fn affine(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        let mut r = Self::IDENTITY;
        r.m[0][0] = a;
        r.m[1][0] = b;
        r.m[0][1] = c;
        r.m[1][1] = d;
        r.m[0][3] = e;
        r.m[1][3] = f;
        r
    }

    pub fn translation(x: f64, y: f64, z: f64) -> Self {
        let mut r = Self::IDENTITY;
        r.m[0][3] = x;
        r.m[1][3] = y;
        r.m[2][3] = z;
        r
    }

    pub fn scaling(x: f64, y: f64, z: f64) -> Self {
        let mut r = Self::IDENTITY;
        r.m[0][0] = x;
        r.m[1][1] = y;
        r.m[2][2] = z;
        r
    }

    /// `skew(ax, ay)`（角度为度）：`m01 = tan(ax)`、`m10 = tan(ay)`。
    pub fn skew(ax: f64, ay: f64) -> Self {
        let mut r = Self::IDENTITY;
        r.m[0][1] = tan_degrees(ax);
        r.m[1][0] = tan_degrees(ay);
        r
    }

    /// `perspective(d)`：`w = 1 - z/d`。CSS Transforms 2 §6.1 把小于 1px 的深度按 1px 处理；
    /// `None` 表示 `perspective(none)`，即单位矩阵。
    pub fn perspective(depth: Option<f64>) -> Self {
        let mut r = Self::IDENTITY;
        if let Some(d) = depth {
            r.m[3][2] = -1. / d.max(1.);
        }
        r
    }

    /// `rotate3d(x, y, z, a)`（角度为度）。轴长为零时与 Blink 一样不旋转。
    /// 绕坐标轴的旋转走精确的正余弦，保证 `rotateX(90deg)` 这类退化矩阵准确为零。
    pub fn rotation(axis: [f64; 3], degrees: f64) -> Self {
        let [x, y, z] = axis;
        let len = (x * x + y * y + z * z).sqrt();
        let mut r = Self::IDENTITY;
        if len == 0. || !len.is_finite() {
            return r;
        }
        let (s, c) = sin_cos_degrees(degrees);
        let (x, y, z) = (x / len, y / len, z / len);
        if x == 0. && y == 0. {
            // 绕 z 轴：z 为负时角度取反。
            let s = s * z.signum();
            r.m[0][0] = c;
            r.m[0][1] = -s;
            r.m[1][0] = s;
            r.m[1][1] = c;
            return r;
        }
        if y == 0. && z == 0. {
            let s = s * x.signum();
            r.m[1][1] = c;
            r.m[1][2] = -s;
            r.m[2][1] = s;
            r.m[2][2] = c;
            return r;
        }
        if x == 0. && z == 0. {
            let s = s * y.signum();
            r.m[0][0] = c;
            r.m[0][2] = s;
            r.m[2][0] = -s;
            r.m[2][2] = c;
            return r;
        }
        let k = 1. - c;
        r.m[0][0] = c + x * x * k;
        r.m[0][1] = x * y * k - z * s;
        r.m[0][2] = x * z * k + y * s;
        r.m[1][0] = y * x * k + z * s;
        r.m[1][1] = c + y * y * k;
        r.m[1][2] = y * z * k - x * s;
        r.m[2][0] = z * x * k - y * s;
        r.m[2][1] = z * y * k + x * s;
        r.m[2][2] = c + z * z * k;
        r
    }

    pub fn mul(&self, other: &Self) -> Self {
        let mut m = [[0.; 4]; 4];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..4).map(|k| self.m[i][k] * other.m[k][j]).sum();
            }
        }
        Self { m }
    }

    /// `self = self · other`（Blink `PreConcat`）。
    pub fn pre_concat(&mut self, other: &Self) {
        *self = self.mul(other);
    }

    /// `self = other · self`（Blink `PostConcat`）。
    pub fn post_concat(&mut self, other: &Self) {
        *self = other.mul(self);
    }

    pub(crate) fn planar_translation(&self) -> Option<[f64; 2]> {
        let (x, y) = (self.m[0][3], self.m[1][3]);
        (x.is_finite() && y.is_finite() && *self == Self::translation(x, y, 0.)).then_some([x, y])
    }

    /// 围绕 `origin` 施加 `inner`：`T(origin) · inner · T(-origin)`。
    pub fn about(inner: &Self, origin: [f64; 3]) -> Self {
        // 平移不依赖变换原点。先加再减位于远处的原点会丢失小数位。
        if inner.planar_translation().is_some() {
            return *inner;
        }
        let [x, y, z] = origin;
        Self::translation(x, y, z)
            .mul(inner)
            .mul(&Self::translation(-x, -y, -z))
    }

    /// Blink `Matrix44::Flatten`：丢掉 z 的输入列与输出行，结果只描述 z = 0 平面上的映射。
    /// 非 `preserve-3d` 的元素把继承来的变换在自身处展平。
    pub fn flatten(&self) -> Self {
        let mut r = *self;
        for i in [0, 1, 3] {
            r.m[i][2] = 0.;
            r.m[2][i] = 0.;
        }
        r.m[2][2] = 1.;
        r
    }

    /// z = 0 平面上的 3×3 射影矩阵（取第 0、1、3 行与列）。
    pub fn projective(&self) -> Projective {
        let m = &self.m;
        [
            m[0][0], m[0][1], m[0][3], m[1][0], m[1][1], m[1][3], m[3][0], m[3][1], m[3][3],
        ]
    }

    /// 只含 2D 平移与轴向缩放时返回 `(sx, sy, tx, ty)`；旋转、斜切、z 分量或透视都会返回 `None`。
    pub fn axis_aligned(&self) -> Option<(f64, f64, f64, f64)> {
        let m = &self.m;
        let flat = m[0][1] == 0.
            && m[1][0] == 0.
            && m[0][2] == 0.
            && m[1][2] == 0.
            && m[2][0] == 0.
            && m[2][1] == 0.
            && m[2][2] == 1.
            && m[2][3] == 0.
            && m[3] == [0., 0., 0., 1.];
        flat.then_some((m[0][0], m[1][1], m[0][3], m[1][3]))
    }

    /// 只在 z = 0 平面上的 2D 仿射（含旋转、斜切），且不引入 z 分量。
    pub fn is_flat_affine(&self) -> bool {
        let m = &self.m;
        m[0][2] == 0.
            && m[1][2] == 0.
            && m[2][0] == 0.
            && m[2][1] == 0.
            && m[2][2] == 1.
            && m[2][3] == 0.
            && m[3] == [0., 0., 0., 1.]
    }

    pub fn determinant(&self) -> f64 {
        let m = &self.m;
        let minor = |r: [usize; 3], c: [usize; 3]| -> f64 {
            m[r[0]][c[0]] * (m[r[1]][c[1]] * m[r[2]][c[2]] - m[r[1]][c[2]] * m[r[2]][c[1]])
                - m[r[0]][c[1]] * (m[r[1]][c[0]] * m[r[2]][c[2]] - m[r[1]][c[2]] * m[r[2]][c[0]])
                + m[r[0]][c[2]] * (m[r[1]][c[0]] * m[r[2]][c[1]] - m[r[1]][c[1]] * m[r[2]][c[0]])
        };
        let rows = [1, 2, 3];
        m[0][0] * minor(rows, [1, 2, 3]) - m[0][1] * minor(rows, [0, 2, 3])
            + m[0][2] * minor(rows, [0, 1, 3])
            - m[0][3] * minor(rows, [0, 1, 2])
    }

    /// 高斯–约当消元求逆（部分主元）。不可逆或出现非有限值时返回 `None`。
    pub fn inverse(&self) -> Option<Self> {
        let mut a = self.m;
        let mut inv = Self::IDENTITY.m;
        for col in 0..4 {
            let pivot = (col..4).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
            if a[pivot][col] == 0. || !a[pivot][col].is_finite() {
                return None;
            }
            a.swap(col, pivot);
            inv.swap(col, pivot);
            let p = a[col][col];
            for k in 0..4 {
                a[col][k] /= p;
                inv[col][k] /= p;
            }
            for row in 0..4 {
                if row != col {
                    let f = a[row][col];
                    if f != 0. {
                        for k in 0..4 {
                            a[row][k] -= f * a[col][k];
                            inv[row][k] -= f * inv[col][k];
                        }
                    }
                }
            }
        }
        inv.iter()
            .flatten()
            .all(|v| v.is_finite())
            .then_some(Self { m: inv })
    }

    /// Blink `Transform::IsBackFaceVisible`：法向 (0,0,1) 经逆转置变换后 z 为负即背面朝向观察者。
    /// 等价于逆矩阵的 `[2][2]` 为负；不可逆时视为正面。
    pub fn is_back_face_visible(&self) -> bool {
        self.inverse().is_some_and(|inv| inv.m[2][2] < 0.)
    }

    /// 映射 z = 0 平面上的一点，返回齐次坐标 `(X, Y, W)`。
    pub fn map_homogeneous(&self, x: f64, y: f64) -> [f64; 3] {
        let m = &self.m;
        [
            m[0][0] * x + m[0][1] * y + m[0][3],
            m[1][0] * x + m[1][1] * y + m[1][3],
            m[3][0] * x + m[3][1] * y + m[3][3],
        ]
    }

    /// 纯平移时从文档坐标投到视口，盒尺寸不受浮点减法的精度损失影响。
    pub(crate) fn map_client_rect(&self, mut r: Rect, [sx, sy]: [f64; 2]) -> Option<Rect> {
        if let Some([dx, dy]) = self.planar_translation() {
            r.x = ((r.x + sx) + dx) - sx;
            r.y = ((r.y + sy) + dy) - sy;
            Some(r)
        } else {
            self.map_rect_bounds(r)
        }
    }

    /// 矩形四角映射后的包围盒（getBoundingClientRect 语义）。
    pub fn map_rect_bounds(&self, r: Rect) -> Option<Rect> {
        projective_rect_bounds(&self.projective(), r)
    }
}

/// 射影矩阵乘法 `a · b`。
pub fn projective_mul(a: &Projective, b: &Projective) -> Projective {
    let mut r = [0.; 9];
    for i in 0..3 {
        for j in 0..3 {
            r[i * 3 + j] = (0..3).map(|k| a[i * 3 + k] * b[k * 3 + j]).sum();
        }
    }
    r
}

/// 3×3 射影矩阵求逆（伴随矩阵除以行列式）。
pub fn projective_inverse(m: &Projective) -> Option<Projective> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let co = [
        e * i - f * h,
        c * h - b * i,
        b * f - c * e,
        f * g - d * i,
        a * i - c * g,
        c * d - a * f,
        d * h - e * g,
        b * g - a * h,
        a * e - b * d,
    ];
    let det = a * co[0] + b * co[3] + c * co[6];
    if det == 0. || !det.is_finite() {
        return None;
    }
    let inv = co.map(|v| v / det);
    inv.iter().all(|v| v.is_finite()).then_some(inv)
}

pub fn projective_is_identity(m: &Projective) -> bool {
    *m == PROJECTIVE_IDENTITY
}

fn apply(m: &Projective, x: f64, y: f64) -> [f64; 3] {
    [
        m[0] * x + m[1] * y + m[2],
        m[3] * x + m[4] * y + m[5],
        m[6] * x + m[7] * y + m[8],
    ]
}

/// 映射一点；落在投影中心后方（w ≤ 0）时返回 `None`。
pub fn projective_map_point(m: &Projective, x: f64, y: f64) -> Option<[f64; 2]> {
    let [px, py, w] = apply(m, x, y);
    if w > 0. {
        Some([px / w, py / w])
    } else {
        None
    }
}

/// 与 cc 的 `MathUtil` 相同，先在齐次空间里把多边形裁到 w ≥ ε 一侧，再做透视除法。
/// 这样跨过投影中心的平面只保留观察者前方的部分，包围盒不会因 w 变号而翻到另一侧。
const W_EPSILON: f64 = 1e-5;

pub fn projective_rect_bounds(m: &Projective, r: Rect) -> Option<Rect> {
    let corners = [
        [r.x, r.y],
        [r.x + r.width, r.y],
        [r.x + r.width, r.y + r.height],
        [r.x, r.y + r.height],
    ];
    let mapped: Vec<[f64; 3]> = corners.iter().map(|&[x, y]| apply(m, x, y)).collect();
    let mut points: Vec<[f64; 2]> = Vec::with_capacity(8);
    for i in 0..4 {
        let a = mapped[i];
        let b = mapped[(i + 1) % 4];
        if a[2] >= W_EPSILON {
            points.push([a[0] / a[2], a[1] / a[2]]);
        }
        if (a[2] >= W_EPSILON) != (b[2] >= W_EPSILON) {
            let t = (W_EPSILON - a[2]) / (b[2] - a[2]);
            let p = [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
            points.push([p[0] / p[2], p[1] / p[2]]);
        }
    }
    point_bounds(&points)
}

fn point_bounds(points: &[[f64; 2]]) -> Option<Rect> {
    let first = points.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
    for p in &points[1..] {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    [x0, y0, x1, y1]
        .iter()
        .all(|v| v.is_finite())
        .then_some(Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
}

/// 视口点反映射到局部平面：逆矩阵映射后 w 必须为正，否则点落在平面的背后（不命中）。
fn unproject(inverse: &Projective, x: f64, y: f64) -> Option<[f64; 2]> {
    projective_map_point(inverse, x, y)
}

fn contains(r: &Rect, [x, y]: [f64; 2]) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height
}

#[path = "text_geometry.rs"]
mod text_geometry;

/// 一个可命中的盒：局部（变换前）边框盒、局部到视口的逆矩阵，以及所有祖先裁剪。
#[derive(Debug, Clone)]
pub struct HitRegion {
    pub node: crate::dom::NodeId,
    pub rect: Rect,
    child: Option<std::sync::Arc<(FramePlacement, crate::export::EmbeddedDocument)>>,
    inverse: Projective,
    clips: Vec<(Projective, Rect)>,
}

/// CSS Transforms 1 §6：命中测试必须用变换后的实际形状，而不是 getBoundingClientRect 的轴对齐包围盒。
/// 条目按绘制顺序排列，后绘制的在上层。
#[derive(Debug, Clone, Default)]
pub struct HitMap {
    pub(crate) pointers: Pointers,
    regions: Vec<HitRegion>,
    pub(crate) mirrors: std::collections::BTreeMap<crate::dom::NodeId, [bool; 2]>,
    pub(crate) directions: std::collections::BTreeMap<(crate::dom::NodeId, u32), bool>,
    text_planes: std::collections::BTreeMap<crate::dom::NodeId, TextPlane>,
    masks: text_geometry::Masks,
}

#[derive(Debug, Clone)]
struct TextPlane {
    inverse: Option<Projective>,
    fragments: std::collections::BTreeMap<u32, Vec<Rect>>,
}

/// 宿主从转储中定位的源字素片段。方向是没有独立视觉段时的级联值。
#[derive(Clone, Copy, Debug)]
pub struct CaretFragment {
    pub node: crate::dom::NodeId,
    pub offset: u32,
    pub fragment: usize,
    pub viewport: Rect,
    pub vertical: bool,
    pub reversed: bool,
}

impl HitMap {
    pub(crate) fn retain_plane(
        &mut self,
        node: crate::dom::NodeId,
        m: &Projective,
        text: &crate::fragments::TextNodeClusters,
    ) {
        let fragments = text
            .slices
            .iter()
            .zip(&text.rects)
            .filter(|(_, rs)| !rs.is_empty())
            .map(|(s, rs)| (s.utf16_offset, rs.clone()))
            .collect();
        self.text_planes.insert(
            node,
            TextPlane {
                inverse: projective_inverse(m),
                fragments,
            },
        );
    }

    /// 给定源文本节点、UTF-16 字素起点和片段序号，在局部平面判断点击的是哪一半。
    /// 普通文本复用视口矩形。不可逆变换和只命中包围盒空角的点均无结果。
    pub fn caret_after(&self, target: CaretFragment, point: [f64; 2]) -> Option<bool> {
        if !contains(&target.viewport, point) || !self.masks.contains(target.node, point) {
            return None;
        }
        let rect = self.text_rect(target)?;
        let local = self.text_point(target.node, point)?;
        contains(&rect, local).then(|| self.after(target, rect, local))
    }

    /// `to_viewport` 把局部平面映射到视口；`clips` 是祖先 `overflow` 裁剪（各自的局部到视口矩阵与内边距盒）。
    pub(crate) fn push(
        &mut self,
        node: crate::dom::NodeId,
        rect: Rect,
        to_viewport: &Projective,
        clips: &[(Projective, Rect)],
    ) {
        let Some(inverse) = projective_inverse(to_viewport) else {
            // 不可逆的变换不产生可见内容，也不可命中。
            return;
        };
        let clips = clips
            .iter()
            .filter_map(|(m, r)| projective_inverse(m).map(|inv| (inv, *r)))
            .collect();
        self.regions.push(HitRegion {
            node,
            rect,
            child: None,
            inverse,
            clips,
        });
    }

    pub(crate) fn attach_frame(
        &mut self,
        node: crate::dom::NodeId,
        frame: &mut crate::subframe::Subframe,
    ) {
        let Some(region) = self.regions.last_mut().filter(|r| r.node == node) else {
            return;
        };
        if let (Some(place), Some(child)) = (frame.placement.get(), frame.input.take()) {
            region.child = Some(std::sync::Arc::new((place, child)));
        }
    }

    /// 按实际绘制的嵌入变换进入子视口，返回树序路径和子文档命中。边框不属于子视口。
    pub fn embedded_hit(&self, x: f64, y: f64) -> Option<FrameHit<'_>> {
        let mut map = self;
        let mut point = [x, y];
        let mut route = Vec::new();
        let mut dom = None;
        loop {
            let (region, local) = map.region_at(point)?;
            let next = region
                .child
                .as_deref()
                .and_then(|(placement, input)| Some((placement.local(local)?, input)));
            let Some((p, input)) = next else {
                return Some(FrameHit {
                    route,
                    dom: dom?,
                    node: region.node,
                });
            };
            route.push(input.ordinal);
            point = p;
            map = &input.layout.hit_map;
            dom = Some(&input.dom);
        }
    }

    /// 先把新视口坐标映回保留帧，再沿用原来的局部矩阵与裁剪。
    pub(crate) fn translate_viewport(&mut self, dx: f64, dy: f64) {
        let back = [1., 0., -dx, 0., 1., -dy, 0., 0., 1.];
        self.masks.translate(dx, dy);
        for plane in self.text_planes.values_mut() {
            if let Some(inv) = &mut plane.inverse {
                *inv = projective_mul(inv, &back);
            }
        }
        for hit in &mut self.regions {
            hit.inverse = projective_mul(&hit.inverse, &back);
            for (inverse, _) in &mut hit.clips {
                *inverse = projective_mul(inverse, &back);
            }
        }
        self.pointers.translate(&back);
    }

    pub fn regions(&self) -> &[HitRegion] {
        &self.regions
    }

    /// 视口点命中的最上层源元素。排版生成的内部盒指向所属源元素。
    pub fn hit_test(&self, x: f64, y: f64) -> Option<crate::dom::NodeId> {
        self.region_at([x, y]).map(|(region, _)| region.node)
    }

    fn region_at(&self, point: [f64; 2]) -> Option<(&HitRegion, [f64; 2])> {
        self.regions_at(point).next()
    }

    /// 宿主点击和 CSSOM View 使用相同的绘制顺序、局部逆变换和祖先裁剪。
    pub(crate) fn regions_at(
        &self,
        [x, y]: [f64; 2],
    ) -> impl Iterator<Item = (&HitRegion, [f64; 2])> {
        self.regions.iter().rev().filter_map(move |region| {
            let local = unproject(&region.inverse, x, y)?;
            if !contains(&region.rect, local) || !self.masks.contains(region.node, [x, y]) {
                return None;
            }
            region
                .clips
                .iter()
                .all(|(inv, clip)| unproject(inv, x, y).is_some_and(|p| contains(clip, p)))
                .then_some((region, local))
        })
    }
}

/// 宿主可从已绘制的框架提取阅读语义。与命中图共用布局、裁剪和变换，
/// 仅借用原始字素，不把子文档的文字接入主文档的 UTF-16 流。
pub struct EmbeddedView<'a> {
    pub document: &'a crate::export::EmbeddedDocument,
    placement: &'a FramePlacement,
    forward: Projective,
    clips: &'a [(Projective, Rect)],
}

impl HitRegion {
    pub fn embedded_view(&self) -> Option<EmbeddedView<'_>> {
        let (placement, child) = self.child.as_deref()?;
        let forward = projective_mul(
            &projective_inverse(&self.inverse)?,
            &projective_inverse(placement.inverse.as_ref()?)?,
        );
        Some(EmbeddedView {
            document: child,
            placement,
            forward,
            clips: &self.clips,
        })
    }
}

impl EmbeddedView<'_> {
    /// 先在子视口裁去不可见字素，再在齐次坐标中应用每个祖先的裁剪平面。
    /// 变换后的包围盒可能跨过裁剪边界，必须对真实四边形裁剪后再取外接矩形。
    pub fn visible_bounds(&self, r: Rect) -> Option<Rect> {
        let [w, h] = self.placement.viewport;
        let (x, y) = (r.x.max(0.), r.y.max(0.));
        let (right, bottom) = ((r.x + r.width).min(w), (r.y + r.height).min(h));
        if right <= x || bottom <= y || !self.placement.intersects([x, y, right, bottom]) {
            return None;
        }
        let mut polygon = [[x, y], [right, y], [right, bottom], [x, bottom]]
            .into_iter()
            .map(|[u, v]| apply(&self.forward, u, v))
            .collect();
        clip_plane(&mut polygon, |p| p[2] - W_EPSILON);
        for (inverse, rect) in self.clips {
            clip_local(&mut polygon, inverse, *rect);
        }
        let points: Vec<_> = polygon.iter().map(|[a, b, c]| [a / c, b / c]).collect();
        let bounds = point_bounds(&points)?;
        (bounds.width > 0. && bounds.height > 0.).then_some(bounds)
    }
}

fn clip_local(poly: &mut Vec<[f64; 3]>, inv: &Projective, r: Rect) {
    let row = |i: usize, p: [f64; 3]| inv[i] * p[0] + inv[i + 1] * p[1] + inv[i + 2] * p[2];
    clip_plane(poly, |p| row(6, p) - W_EPSILON);
    clip_plane(poly, |p| row(0, p) - r.x * row(6, p));
    clip_plane(poly, |p| (r.x + r.width) * row(6, p) - row(0, p));
    clip_plane(poly, |p| row(3, p) - r.y * row(6, p));
    clip_plane(poly, |p| (r.y + r.height) * row(6, p) - row(3, p));
}

fn clip_plane(poly: &mut Vec<[f64; 3]>, distance: impl Fn([f64; 3]) -> f64) {
    let Some(&last) = poly.last() else {
        return;
    };
    let mut start = last;
    let mut d = distance(start);
    let mut kept = Vec::with_capacity(poly.len() + 1);
    for &end in &*poly {
        let e = distance(end);
        if (d >= 0.) != (e >= 0.) {
            let t = d / (d - e);
            kept.push(std::array::from_fn(|i| start[i] + t * (end[i] - start[i])));
        }
        if e >= 0. {
            kept.push(end);
        }
        start = end;
        d = e;
    }
    *poly = kept;
}

/// 仅向持有文档的 Rust 宿主返回子文档引用，协议调用者不能指定节点或脚本。
pub struct FrameHit<'a> {
    pub route: Vec<usize>,
    pub dom: &'a crate::dom::DomTree,
    pub node: crate::dom::NodeId,
}
impl FrameHit<'_> {
    pub fn path(&self) -> Option<String> {
        crate::script_layout::element_paths(self.dom)
            .into_iter()
            .find_map(|(path, id)| (id == self.node).then_some(path))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FramePlacement {
    inverse: Option<Projective>,
    viewport: [f64; 2],
    radii: crate::frame::Radii,
}
impl FramePlacement {
    pub(crate) fn new(
        [a, b, c, d, x, y]: [f64; 6],
        viewport: [f64; 2],
        mut radii: crate::frame::Radii,
    ) -> Self {
        let inverse = projective_inverse(&[a, c, x, b, d, y, 0., 0., 1.]);
        let sx = libm::sqrt(a * a + b * b);
        let sy = libm::sqrt(c * c + d * d);
        if sx > 0. && sy > 0. {
            for r in &mut radii {
                r[0] /= sx;
                r[1] /= sy;
            }
        }
        Self {
            inverse,
            viewport,
            radii,
        }
    }
    fn local(&self, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
        let [u, v] = unproject(self.inverse.as_ref()?, x, y)?;
        let [w, h] = self.viewport;
        if !(0. ..w).contains(&u) || !(0. ..h).contains(&v) {
            return None;
        }
        self.intersects([u, v, u, v]).then_some([u, v])
    }

    // 矩形与圆角相交当且仅当每个角最靠近椭圆中心的点均未被该角剔除。
    fn intersects(&self, [left, top, right, bottom]: [f64; 4]) -> bool {
        let [w, h] = self.viewport;
        [
            [right, bottom],
            [w - left, bottom],
            [w - left, h - top],
            [right, h - top],
        ]
        .into_iter()
        .zip(self.radii)
        .all(|([dx, dy], [rx, ry])| {
            if dx >= rx || dy >= ry {
                return true;
            }
            let (a, b) = (1. - dx / rx, 1. - dy / ry);
            a * a + b * b <= 1.
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_requires_a_point_in_front_of_the_center() {
        let project = |w| {
            let m = [1., 0., 0., 0., 1., 0., 0., 0., w];
            projective_map_point(&m, 6., 4.)
        };
        assert_eq!(project(2.), Some([3., 2.]));
        for w in [0., -0., -1., f64::NAN] {
            assert_eq!(project(w), None);
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn right_angles_are_exact() {
        let m = Matrix4::about(&Matrix4::rotation([0., 0., 1.], 90.), [20., 10., 0.]);
        let b = m.map_rect_bounds(rect(0., 0., 40., 20.)).unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (10., -10., 20., 40.));
        // rotateX(90deg) 把平面压成一条线，包围盒高度准确为零。
        let edge = Matrix4::rotation([1., 0., 0.], 90.)
            .map_rect_bounds(rect(0., 0., 10., 10.))
            .unwrap();
        assert_eq!(edge.height, 0.);
    }

    #[test]
    fn skew_and_matrix_compose_in_order() {
        let mut m = Matrix4::affine(1., 0., 0., 1., 5., 7.);
        m.pre_concat(&Matrix4::skew(45., 0.));
        let b = m.map_rect_bounds(rect(0., 0., 10., 10.)).unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (5., 7., 20., 10.));
    }

    #[test]
    fn flatten_drops_depth_but_keeps_projection() {
        let mut m = Matrix4::perspective(Some(100.));
        m.pre_concat(&Matrix4::translation(0., 0., 50.));
        // z = 50 在 d = 100 下放大两倍。
        let p = m.projective();
        assert_eq!(projective_map_point(&p, 10., 4.), Some([20., 8.]));
        let flat = m.flatten();
        assert_eq!(flat.m[2], [0., 0., 1., 0.]);
        assert_eq!(flat.projective(), p);
    }

    #[test]
    fn rotate_y_beyond_90_shows_back_face() {
        assert!(!Matrix4::rotation([0., 1., 0.], 45.).is_back_face_visible());
        assert!(Matrix4::rotation([0., 1., 0.], 135.).is_back_face_visible());
        assert!(Matrix4::scaling(-1., 1., 1.).flatten().inverse().is_some());
    }

    #[test]
    fn plane_behind_viewer_is_clipped_before_division() {
        // 平面一半越过投影中心：裁剪后包围盒仍是有限值，只包含观察者前方的部分。
        let mut m = Matrix4::perspective(Some(10.));
        m.pre_concat(&Matrix4::rotation([0., 1., 0.], 80.));
        let b = m.map_rect_bounds(rect(-50., -5., 100., 10.)).unwrap();
        assert!(b.width.is_finite() && b.height.is_finite());
    }

    #[test]
    fn inverse_round_trips() {
        let mut m = Matrix4::about(&Matrix4::rotation([1., 2., 3.], 33.), [4., 5., 6.]);
        m.post_concat(&Matrix4::perspective(Some(300.)));
        let id = m.mul(&m.inverse().unwrap());
        for (i, row) in id.m.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                let want = if i == j { 1. } else { 0. };
                assert!((v - want).abs() < 1e-12);
            }
        }
        let p = m.flatten().projective();
        let back = projective_mul(&p, &projective_inverse(&p).unwrap());
        for (k, v) in back.iter().enumerate() {
            assert!((v - PROJECTIVE_IDENTITY[k]).abs() < 1e-12);
        }
    }

    #[test]
    fn hit_test_uses_rotated_shape_not_bounds() {
        let m = Matrix4::about(&Matrix4::rotation([0., 0., 1.], 45.), [50., 50., 0.]);
        let mut map = HitMap::default();
        map.push(7, rect(0., 0., 100., 100.), &m.projective(), &[]);
        assert_eq!(map.hit_test(50., 50.), Some(7));
        // 包围盒的角落（菱形之外）不命中。
        assert_eq!(map.hit_test(2., 2.), None);
        // 裁剪按各自的局部坐标判断。
        let mut clipped = HitMap::default();
        clipped.push(
            7,
            rect(0., 0., 100., 100.),
            &m.projective(),
            &[(PROJECTIVE_IDENTITY, rect(0., 0., 50., 100.))],
        );
        assert_eq!(clipped.hit_test(60., 50.), None);
        assert_eq!(clipped.hit_test(40., 50.), Some(7));
    }
}
