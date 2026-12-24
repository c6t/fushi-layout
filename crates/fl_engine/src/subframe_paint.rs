//! 子文档（嵌套浏览上下文）的帧嵌入。
//!
//! 对齐 Blink：`LayoutEmbeddedContent` 把子框架的根图层放在内容盒原点，并始终按内容盒（含内圆角）
//! 裁剪；祖先或 iframe 自身的变换作用在整个嵌入内容上（子框架整体挂在变换节点下）。子帧坐标先按
//! 内容盒与子视口之比放进内容盒（`placement`），再经外层仿射 `outer` 映射到本帧视口；内容盒裁剪
//! 位于 `outer` 的局部坐标，随之变换。
//!
//! 帧命令只能直接表达轴对齐的盒、图片与裁剪，所以按复合仿射的形状选择表达方式：
//! - 轴对齐（`b = c = 0`，含镜像）：盒、裁剪、图片的矩形直接映射，镜像时交换对应的边与角；
//! - 其余（旋转、斜切、任意矩阵）：字形原点与线性变换照常复合（字形命令本身带线性变换）；
//!   连续的盒合成一张矢量表面（SVG 图片，与 `rotated_surface` 绘制旋转盒的机制相同）；
//!   裁剪保留局部圆角矩形并附带仿射（[`Clip::transform`]）。
//!
//! fl-display/2 的图层命令：投影（`push_shadow`）偏移经仿射的线性部分映射，模糊半径按线性部分
//! 行列式绝对值的平方根缩放——平移、等比缩放、旋转、镜像下精确，非等比缩放与斜切下实际模糊是
//! 各向异性的，帧格式只有标量半径，按面积等效的各向同性半径表达；路径裁剪（`push_path`）逐控制点
//! 映射，任意仿射下精确；`push_outside` 的圆角矩形与 `push` 的裁剪同样映射（非轴对齐时带
//! [`Clip::transform`]）；描边（`stroke`）的线宽是标量，只在两轴等比的轴对齐仿射下输出。
//! 变换分组（`push_transform`）的矩阵 `M` 作用在子帧坐标上，分组内的命令照常经复合仿射 `m`
//! 映射，所以分组矩阵换成共轭 `m·M·m⁻¹`（射影矩阵也精确），合成层标记 `layer` 原样保留；
//! `m` 不可逆时子帧内容退化，分组矩阵取线性部分为零的仿射，按 CSS Transforms 1 §6 不绘制，
//! 但仍与 `pop` 配对保持图层栈平衡。
//! 效果图层（`push_effect`）的透明度与混合模式不随坐标变化；裁剪与 `push` 的裁剪同样映射；
//! 滤镜函数中颜色矩阵不变，`blur()` 的两轴标准差在轴对齐仿射下按两轴缩放、否则同投影按面积
//! 等效半径，`drop-shadow()` 同投影；`url(#id)` 的 SVG 滤镜换到本帧的图片表，用户空间原点经
//! 仿射映射——滤镜图本身按 DPR 栅格化，不随子帧缩放、旋转变形，只在平移下精确。
//! 字形描边（`glyph_stroke`）与 `glyph_run` 同样映射原点并复合线性变换；笔宽在字形线性变换之前
//! 给出，随线性变换一起缩放，任意仿射下精确。
//!
//! 子帧里的图片在镜像或非轴对齐仿射下无法表达：图片命令只有轴对齐矩形，矢量表面里的嵌套
//! `<image>` 又不解析（`images.rs` 关闭了 usvg 的 href 解析），这类图片不绘制。
use super::{
    Affine, BoxBleed, Clip, Command, DropShadow, FilterOp, Linear, PathVerb, Radii, Scene,
    AFFINE_IDENTITY,
};
use crate::{
    display_list::{DisplayItem, PositionedGlyph},
    fonts::{FontRegistry, LoadedFont},
    fragments::Rect,
    subframe::Subframe,
    transform3d::{projective_inverse, projective_mul, Projective},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::fmt::Write;

/// 子帧变换分组的矩阵换到本帧坐标：`m·M·m⁻¹`（见模块说明）。`m` 不可逆时为不可逆的零仿射。
fn conjugate(m: &Affine, matrix: &Projective) -> Projective {
    let [a, b, c, d, e, f] = *m;
    let outer: Projective = [a, c, e, b, d, f, 0., 0., 1.];
    match projective_inverse(&outer) {
        Some(inverse) => projective_mul(&projective_mul(&outer, matrix), &inverse),
        None => [0., 0., 0., 0., 0., 0., 0., 0., 1.],
    }
}

/// 先作用 `inner` 再作用 `outer`。
pub(crate) fn compose(outer: Affine, inner: Affine) -> Affine {
    let [a, b, c, d, e, f] = outer;
    let [p, q, r, s, t, u] = inner;
    [
        a * p + c * q,
        b * p + d * q,
        a * r + c * s,
        b * r + d * s,
        a * t + c * u + e,
        b * t + d * u + f,
    ]
}

pub fn axis_aligned(m: &Affine) -> bool {
    m[1] == 0. && m[2] == 0.
}

pub fn point(m: &Affine, x: f64, y: f64) -> [f64; 2] {
    [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
}

/// 字形原点经复合仿射映射，线性变换与仿射的线性部分复合（轴对齐时逐轴缩放）。
pub fn map_glyphs(
    m: &Affine,
    linear: Linear,
    glyphs: &[PositionedGlyph],
) -> (Linear, Vec<PositionedGlyph>) {
    let [ma, mb, mc, md, me, mf] = *m;
    let [a, b, c, d] = linear;
    if axis_aligned(m) {
        (
            [a * ma, b * md, c * ma, d * md],
            glyphs
                .iter()
                .map(|g| PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: me + g.x * ma,
                    y: mf + g.y * md,
                    x_advance: g.x_advance * ma,
                    y_advance: g.y_advance * md,
                })
                .collect(),
        )
    } else {
        (
            [
                ma * a + mc * b,
                mb * a + md * b,
                ma * c + mc * d,
                mb * c + md * d,
            ],
            glyphs
                .iter()
                .map(|g| {
                    let [x, y] = point(m, g.x, g.y);
                    PositionedGlyph {
                        glyph_id: g.glyph_id,
                        x,
                        y,
                        x_advance: ma * g.x_advance + mc * g.y_advance,
                        y_advance: mb * g.x_advance + md * g.y_advance,
                    }
                })
                .collect(),
        )
    }
}

/// 镜像时交换四角（依次为左上、右上、右下、左下）：水平镜像左右互换，垂直镜像上下互换。
/// 两种交换可交换、各自对合，所以同一调用也能把物理方位翻回局部方位。
pub(crate) fn mirror_corners(mut radii: Radii, [x, y]: [bool; 2]) -> Radii {
    if x {
        radii.swap(0, 1);
        radii.swap(2, 3);
    }
    if y {
        radii.swap(0, 3);
        radii.swap(1, 2);
    }
    radii
}

/// 轴对齐仿射下的矩形；镜像后仍取正宽高。不镜像时与逐项 `e + x*a`、`w*a` 的旧映射逐位相同。
pub fn axis_rect(m: &Affine, r: &Rect) -> Rect {
    let [a, _, _, d, e, f] = *m;
    let (x, width) = if a < 0. {
        (e + (r.x + r.width) * a, r.width * -a)
    } else {
        (e + r.x * a, r.width * a)
    };
    let (y, height) = if d < 0. {
        (f + (r.y + r.height) * d, r.height * -d)
    } else {
        (f + r.y * d, r.height * d)
    };
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub fn axis_radii(m: &Affine, radii: &Radii) -> Radii {
    let (a, d) = (m[0], m[3]);
    let (sx, sy) = (a.abs(), d.abs());
    mirror_corners(radii.map(|[x, y]| [x * sx, y * sy]), [a < 0., d < 0.])
}

/// 边宽依次为上、右、下、左；镜像时对边互换。
pub fn axis_widths(m: &Affine, [t, r, b, l]: [f64; 4]) -> [f64; 4] {
    let (a, d) = (m[0], m[3]);
    let (sx, sy) = (a.abs(), d.abs());
    let mut widths = [t * sy, r * sx, b * sy, l * sx];
    if a < 0. {
        widths.swap(1, 3);
    }
    if d < 0. {
        widths.swap(0, 2);
    }
    widths
}

/// 裁剪映射：轴对齐仿射且裁剪不带自身仿射时直接映射矩形与圆角，否则把仿射复合进裁剪。
pub fn map_clip(m: &Affine, clip: &Clip) -> Clip {
    match clip.transform {
        None if axis_aligned(m) => Clip {
            rect: axis_rect(m, &clip.rect),
            radii: axis_radii(m, &clip.radii),
            transform: None,
        },
        inner => Clip {
            rect: clip.rect,
            radii: clip.radii,
            transform: Some(compose(*m, inner.unwrap_or(AFFINE_IDENTITY))),
        },
    }
}

/// 投影映射：偏移是向量，经仿射的线性部分映射；模糊半径是标量，按线性部分行列式绝对值的
/// 平方根缩放（见模块说明）。
pub fn map_shadow(m: &Affine, shadow: &DropShadow) -> DropShadow {
    let [ma, mb, mc, md, ..] = *m;
    let scale = (ma * md - mb * mc).abs().sqrt();
    let [dx, dy] = shadow.offset;
    DropShadow {
        offset: [ma * dx + mc * dy, mb * dx + md * dy],
        blur: shadow.blur * scale,
        color: shadow.color,
    }
}

/// 滤镜函数的几何映射：颜色矩阵不变；`blur()` 两轴标准差在轴对齐仿射下按两轴缩放、否则按
/// [`map_shadow`] 的面积等效半径；`drop-shadow()` 同投影；SVG 滤镜的用户空间原点按完整仿射
/// 映射（资源下标原样保留，换图片表由调用方负责）。
pub fn map_filter(m: &Affine, op: &FilterOp) -> FilterOp {
    let [ma, mb, mc, md, ..] = *m;
    match op {
        FilterOp::Matrix { values } => FilterOp::Matrix {
            values: values.clone(),
        },
        FilterOp::Blur { std_dev: [x, y] } => FilterOp::Blur {
            std_dev: if axis_aligned(m) {
                [x * ma.abs(), y * md.abs()]
            } else {
                let scale = (ma * md - mb * mc).abs().sqrt();
                [x * scale, y * scale]
            },
        },
        FilterOp::DropShadow { shadow } => FilterOp::DropShadow {
            shadow: map_shadow(m, shadow),
        },
        FilterOp::Svg {
            resource,
            origin: [x, y],
        } => FilterOp::Svg {
            resource: *resource,
            origin: point(m, *x, *y),
        },
    }
}

/// 路径（直线、二次与三次曲线）在仿射下逐控制点映射即精确。
pub fn map_path(m: &Affine, path: &[PathVerb]) -> Vec<PathVerb> {
    let map = |[x, y]: [f64; 2]| point(m, x, y);
    path.iter()
        .map(|verb| match *verb {
            PathVerb::Move { to } => PathVerb::Move { to: map(to) },
            PathVerb::Line { to } => PathVerb::Line { to: map(to) },
            PathVerb::Quad { ctrl, to } => PathVerb::Quad {
                ctrl: map(ctrl),
                to: map(to),
            },
            PathVerb::Cubic { ctrl, to } => PathVerb::Cubic {
                ctrl: ctrl.map(map),
                to: map(to),
            },
            PathVerb::Close => PathVerb::Close,
        })
        .collect()
}

/// 仿射下的绘制命令几何映射：子帧嵌入与绘制端的轴对齐空间（`transform_raster::map_axis`）
/// 共用同一份公式。
pub mod affine {
    pub use super::{
        axis_aligned, axis_radii, axis_rect, axis_widths, map_clip, map_filter, map_glyphs,
        map_path, map_shadow, point,
    };
}

/// 圆角矩形轮廓（SVG 路径，顺时针）。任一分量为零的角按直角处理（CSS Backgrounds 3 §5.1）。
fn rrect_path(r: &Rect, radii: &Radii) -> String {
    let fix = |[x, y]: [f64; 2]| if x > 0. && y > 0. { [x, y] } else { [0., 0.] };
    let [tl, tr, br, bl] = radii.map(fix);
    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
    format!(
        "M{} {}H{}A{} {} 0 0 1 {} {}V{}A{} {} 0 0 1 {} {}H{}A{} {} 0 0 1 {} {}V{}A{} {} 0 0 1 {} {}Z",
        x0 + tl[0],
        y0,
        x1 - tr[0],
        tr[0],
        tr[1],
        x1,
        y0 + tr[1],
        y1 - br[1],
        br[0],
        br[1],
        x1 - br[0],
        y1,
        x0 + bl[0],
        bl[0],
        bl[1],
        x0,
        y1 - bl[1],
        y0 + tl[1],
        tl[0],
        tl[1],
        x0 + tl[0],
        y0,
    )
}

/// 非轴对齐仿射下连续的盒命令合成一张矢量表面，按原顺序叠画，避免相邻盒各成一张图片。
/// 遇到字形、图层或裁剪时先输出，保持与其它命令的先后次序。
#[derive(Default)]
struct VectorRun {
    body: String,
    /// 映射到视口后的外接范围 `[x0, y0, x1, y1]`。
    extent: Option<[f64; 4]>,
}

impl VectorRun {
    fn include(&mut self, m: &Affine, r: &Rect) {
        for (x, y) in [
            (r.x, r.y),
            (r.x + r.width, r.y),
            (r.x, r.y + r.height),
            (r.x + r.width, r.y + r.height),
        ] {
            let [px, py] = point(m, x, y);
            let e = self.extent.get_or_insert([px, py, px, py]);
            e[0] = e[0].min(px);
            e[1] = e[1].min(py);
            e[2] = e[2].max(px);
            e[3] = e[3].max(py);
        }
    }

    fn add_box(
        &mut self,
        m: &Affine,
        rect: &Rect,
        radii: &Radii,
        widths: Option<[f64; 4]>,
        [red, green, blue, alpha]: [u8; 4],
    ) {
        if alpha == 0 || !(rect.width > 0. && rect.height > 0.) {
            return;
        }
        let mut d = rrect_path(rect, radii);
        if let Some([t, r, b, l]) = widths {
            let inner = Rect {
                x: rect.x + l,
                y: rect.y + t,
                width: rect.width - l - r,
                height: rect.height - t - b,
            };
            // 内缘为空时整盒都是边框。
            if inner.width > 0. && inner.height > 0. {
                d.push_str(&rrect_path(
                    &inner,
                    &crate::style::inset_radii(*radii, [t, r, b, l]),
                ));
            }
        }
        self.include(m, rect);
        let _ = write!(
            self.body,
            r#"<path fill="rgb({red},{green},{blue})" fill-opacity="{}" fill-rule="evenodd" d="{d}"/>"#,
            f64::from(alpha) / 255.
        );
    }

    /// 与 `rotated_surface` 相同：图片矩形取外接范围向外取整再各留 1 px，SVG 用户单位即 CSS px。
    fn flush(&mut self, scene: &mut Scene, m: &Affine) {
        let body = std::mem::take(&mut self.body);
        let Some([x0, y0, x1, y1]) = self.extent.take() else {
            return;
        };
        if body.is_empty() || ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
            return;
        }
        let x = x0.floor() - 1.;
        let y = y0.floor() - 1.;
        let width = x1.ceil() - x + 1.;
        let height = y1.ceil() - y + 1.;
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><g transform="matrix({} {} {} {} {} {})">{body}</g></svg>"#,
            m[0],
            m[1],
            m[2],
            m[3],
            m[4] - x,
            m[5] - y
        );
        scene.image(
            &format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
            Rect {
                x,
                y,
                width,
                height,
            },
        );
    }
}

fn contains(outer: &Rect, r: &Rect) -> bool {
    r.x >= outer.x
        && r.y >= outer.y
        && r.x + r.width <= outer.x + outer.width
        && r.y + r.height <= outer.y + outer.height
}

fn intersect(a: &Rect, b: &Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// 完全落在裁剪内的矩形原样保留（不经交集重算，避免浮点误差改写坐标）。
fn clipped(r: &Rect, clip: &Rect) -> Option<Rect> {
    if contains(clip, r) {
        Some(*r)
    } else {
        intersect(r, clip)
    }
}

impl Scene {
    /// 帧内字体键：按字节回查本文档注册表，同一个锁定字体文件沿用本文档的键；本文档没有的
    /// 字体以新键记入 `foreign_fonts`，排版结束后由流水线并入注册表。
    fn adopt_font(&mut self, font: &LoadedFont, registry: &FontRegistry) -> String {
        if let Some(key) = registry.key_of(font) {
            return key.to_owned();
        }
        if let Some((key, _)) = self.foreign_fonts.iter().find(|(_, f)| {
            f.face_index == font.face_index
                && (std::sync::Arc::ptr_eq(&f.data, &font.data) || f.data == font.data)
                && f.instance == font.instance
        }) {
            return key.clone();
        }
        let key = format!("\u{1}frame-font-{}", self.foreign_fonts.len());
        self.foreign_fonts.push((key.clone(), font.clone()));
        key
    }

    fn family_index(&mut self, key: String) -> usize {
        self.families
            .iter()
            .position(|f| *f == key)
            .unwrap_or_else(|| {
                self.families.push(key);
                self.families.len() - 1
            })
    }

    /// 把子文档已物化的帧画进替换元素的内容盒。`content` 与 `radii`（内容盒与内圆角）位于
    /// `outer` 的局部坐标；未变换时 `outer` 为恒等。子帧的不透明底色只来自它自己的画布背景，
    /// 没有背景的部分透出父文档（子框架默认透明）。
    ///
    /// 复合仿射轴对齐时，子文档的旧显示列表按同一映射并入本文档（见 [`Self::embed_legacy`]）；
    /// 旧显示列表不能表达旋转与斜切（与旋转盒一样不输出）。
    /// 子帧的滤镜函数换到本帧坐标与图片表（见模块说明）。
    fn map_filters(&mut self, images: &[String], m: &Affine, ops: &[FilterOp]) -> Vec<FilterOp> {
        ops.iter()
            .filter_map(|op| {
                Some(match map_filter(m, op) {
                    FilterOp::Svg { resource, origin } => {
                        let src = images.get(resource)?;
                        let resource = match self.images.iter().position(|s| s == src) {
                            Some(i) => i,
                            None => {
                                self.images.push(src.clone());
                                self.images.len() - 1
                            }
                        };
                        FilterOp::Svg { resource, origin }
                    }
                    mapped => mapped,
                })
            })
            .collect()
    }

    pub(crate) fn embed(
        &mut self,
        child: &Subframe,
        content: Rect,
        radii: Radii,
        registry: &FontRegistry,
        outer: Affine,
    ) {
        let [vw, vh] = child.frame.viewport;
        if !(vw > 0. && vh > 0.) {
            return;
        }
        let placement = [
            content.width / vw,
            0.,
            0.,
            content.height / vh,
            content.x,
            content.y,
        ];
        let m = compose(outer, placement);
        if !m.iter().chain(outer.iter()).all(|v| v.is_finite()) {
            return;
        }
        if child.input.is_some() {
            child
                .placement
                .set(Some(crate::transform3d::FramePlacement::new(
                    m,
                    child.frame.viewport,
                    radii,
                )));
        }
        let fonts: Vec<usize> = child
            .fonts
            .iter()
            .map(|font| {
                let key = self.adopt_font(font, registry);
                self.family_index(key)
            })
            .collect();
        let clip = if axis_aligned(&outer) {
            Clip {
                rect: axis_rect(&outer, &content),
                radii: axis_radii(&outer, &radii),
                transform: None,
            }
        } else {
            Clip {
                rect: content,
                radii,
                transform: Some(outer),
            }
        };
        let viewport_clip = clip.transform.is_none().then_some(clip.rect);
        self.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(clip),
            fold: false,
            transformed: false,
        });
        let axis = axis_aligned(&m);
        // 非平移的仿射（缩放、镜像）：子帧的盒与裁剪不再在 Blink 的局部像素网格上，
        // 绘制端不做像素吸附（fl-display/2 的 `transformed`）。
        let scaled = !(m[0] == 1. && m[1] == 0. && m[2] == 0. && m[3] == 1.);
        let [ma, _, _, md, ..] = m;
        let mut run = VectorRun::default();
        // 子帧命令 o 处理完后本帧命令表的长度，用来重算 ClipLayer 的命令数（镜像时丢弃的图片等
        // 会让子帧与本帧的命令不再一一对应）。
        let mut ends = Vec::with_capacity(child.frame.commands.len());
        let mut clip_layers = Vec::new();
        for (o, command) in child.frame.commands.iter().enumerate() {
            ends.push(self.commands.len());
            if let (
                true,
                Command::Box {
                    bleed: Some(BoxBleed::ClipLayer { commands }),
                    ..
                },
            ) = (axis, command)
            {
                clip_layers.push((self.commands.len(), o, *commands));
            }
            match command {
                Command::Push {
                    opacity,
                    clip,
                    fold,
                    transformed,
                } => {
                    run.flush(self, &m);
                    // `fold` 原样带过（父帧在 `Scene::frame` 里按最终命令表重新标注）。
                    self.commands.push(Command::Push {
                        opacity: *opacity,
                        clip: clip.as_ref().map(|c| map_clip(&m, c)),
                        fold: *fold,
                        transformed: *transformed || (scaled && clip.is_some()),
                    });
                }
                Command::Pop => {
                    run.flush(self, &m);
                    self.commands.push(Command::Pop);
                }
                Command::PushTransform { matrix, layer } => {
                    run.flush(self, &m);
                    self.commands.push(Command::PushTransform {
                        matrix: conjugate(&m, matrix),
                        layer: *layer,
                    });
                }
                Command::PushEffect {
                    opacity,
                    blend,
                    filter,
                    backdrop,
                    clip,
                } => {
                    run.flush(self, &m);
                    let filter = self.map_filters(&child.frame.images, &m, filter);
                    let backdrop = self.map_filters(&child.frame.images, &m, backdrop);
                    self.commands.push(Command::PushEffect {
                        opacity: *opacity,
                        blend: *blend,
                        filter,
                        backdrop,
                        clip: clip.as_ref().map(|c| map_clip(&m, c)),
                    });
                }
                Command::PushShadow { shadows } => {
                    run.flush(self, &m);
                    self.commands.push(Command::PushShadow {
                        shadows: shadows.iter().map(|s| map_shadow(&m, s)).collect(),
                    });
                }
                Command::PushPath {
                    fill_rule,
                    path,
                    antialias,
                } => {
                    run.flush(self, &m);
                    self.commands.push(Command::PushPath {
                        fill_rule: *fill_rule,
                        path: map_path(&m, path),
                        antialias: *antialias,
                    });
                }
                Command::PushOutside { clip } => {
                    run.flush(self, &m);
                    self.commands.push(Command::PushOutside {
                        clip: map_clip(&m, clip),
                    });
                }
                Command::Stroke {
                    rect,
                    radii,
                    width,
                    color,
                    dash,
                    round_cap,
                    source,
                } => {
                    // 描边线宽与虚线段长是标量：只在两轴等比的轴对齐仿射下能精确表达，
                    // 其余仿射下不绘制（与图片相同，见模块说明）。
                    if axis && ma.abs() == md.abs() {
                        let k = ma.abs();
                        self.commands.push(Command::Stroke {
                            rect: axis_rect(&m, rect),
                            radii: axis_radii(&m, radii),
                            width: width * k,
                            color: *color,
                            dash: dash.map(|d| d.map(|v| v * k)),
                            round_cap: *round_cap,
                            source: *source,
                        });
                    }
                }
                Command::Box {
                    rect,
                    radii,
                    widths,
                    color,
                    bleed,
                    transformed,
                    source,
                } => {
                    if axis {
                        // 渗色规避原样带过，内缩宽度同边框宽度一样映射；ClipLayer 的命令数不变
                        // （轴对齐时其后的命令一一对应地映射）。
                        let bleed = bleed.map(|b| match b {
                            BoxBleed::ShrinkBackground { widths, fraction } => {
                                BoxBleed::ShrinkBackground {
                                    widths: axis_widths(&m, widths),
                                    fraction,
                                }
                            }
                            other => other,
                        });
                        self.commands.push(Command::Box {
                            rect: axis_rect(&m, rect),
                            radii: axis_radii(&m, radii),
                            widths: widths.map(|w| axis_widths(&m, w)),
                            color: *color,
                            bleed,
                            transformed: *transformed || scaled,
                            source: *source,
                        });
                    } else {
                        run.add_box(&m, rect, radii, *widths, *color);
                    }
                }
                Command::Image { resource, rect } => {
                    let Some(src) = child.frame.images.get(*resource) else {
                        continue;
                    };
                    // 镜像或非轴对齐时无法表达（见模块说明）。
                    if axis && ma > 0. && md > 0. {
                        self.image(src, axis_rect(&m, rect));
                    }
                }
                // 源矩形在图片自然坐标里，不随嵌入变换；目标矩形、图块与间隔按轴映射。
                Command::ImageRect {
                    resource,
                    rect,
                    source,
                    interpolation,
                } => {
                    let Some(src) = child.frame.images.get(*resource) else {
                        continue;
                    };
                    if axis && ma > 0. && md > 0. {
                        self.image_rect(src, axis_rect(&m, rect), *source, *interpolation);
                    }
                }
                Command::ImagePattern {
                    resource,
                    area,
                    tile,
                    gap,
                    source,
                    interpolation,
                } => {
                    let Some(src) = child.frame.images.get(*resource) else {
                        continue;
                    };
                    if axis && ma > 0. && md > 0. {
                        self.image_pattern(
                            src,
                            axis_rect(&m, area),
                            axis_rect(&m, tile),
                            [gap[0] * ma, gap[1] * md],
                            *source,
                            *interpolation,
                        );
                    }
                }
                Command::GlyphRun {
                    font,
                    font_size,
                    font_weight,
                    color,
                    linear,
                    glyphs,
                    source,
                } => {
                    run.flush(self, &m);
                    let Some(&font) = fonts.get(*font) else {
                        continue;
                    };
                    let (linear, glyphs) = map_glyphs(&m, *linear, glyphs);
                    self.commands.push(Command::GlyphRun {
                        font,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: *color,
                        linear,
                        glyphs,
                        source: *source,
                    });
                }
                // 笔宽在字形线性变换之前给出，随复合后的 linear 一起变换，原样保留。
                Command::GlyphStroke {
                    font,
                    font_size,
                    font_weight,
                    color,
                    width,
                    linear,
                    glyphs,
                    source,
                } => {
                    run.flush(self, &m);
                    let Some(&font) = fonts.get(*font) else {
                        continue;
                    };
                    let (linear, glyphs) = map_glyphs(&m, *linear, glyphs);
                    self.commands.push(Command::GlyphStroke {
                        font,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: *color,
                        width: *width,
                        linear,
                        glyphs,
                        source: *source,
                    });
                }
            }
        }
        ends.push(self.commands.len());
        ends.remove(0);
        for (p, o, n) in clip_layers {
            if let (
                Some(&end),
                Some(Command::Box {
                    bleed: Some(BoxBleed::ClipLayer { commands }),
                    ..
                }),
            ) = (ends.get(o + n), self.commands.get_mut(p))
            {
                *commands = end.saturating_sub(p + 1);
            }
        }
        run.flush(self, &m);
        self.commands.push(Command::Pop);
        if let (true, Some(clip)) = (axis, viewport_clip) {
            self.embed_legacy(child, &m, &clip, registry);
        }
    }

    /// 旧显示列表（`--display-list-out`）没有图层、裁剪与变换条目，子文档的条目按与帧相同的
    /// 轴对齐映射平移、缩放（镜像），再按内容盒矩形在几何上裁剪：
    /// - 填充矩形、装饰线取与内容盒的交集，完全在外的丢弃；
    /// - 边框矩形完全在内时原样保留，否则拆成四条边带再各取交集（输出为填充矩形）；
    /// - 字形不能部分裁剪，原点落在内容盒（闭区间）内的字形保留，其余丢弃。
    ///
    /// 内圆角不能用矩形表达，按内容盒的外接矩形裁剪。
    fn embed_legacy(&mut self, child: &Subframe, m: &Affine, clip: &Rect, registry: &FontRegistry) {
        let inside = |x: f64, y: f64| {
            x >= clip.x && x <= clip.x + clip.width && y >= clip.y && y <= clip.y + clip.height
        };
        for item in &child.legacy {
            match item {
                DisplayItem::FillRect { rect, color } => {
                    if let Some(r) = clipped(&axis_rect(m, rect), clip) {
                        self.legacy.push(DisplayItem::FillRect {
                            rect: r,
                            color: *color,
                        });
                    }
                }
                DisplayItem::BorderRect {
                    rect,
                    widths,
                    color,
                } => {
                    let r = axis_rect(m, rect);
                    let [t, right, b, l] = axis_widths(m, *widths);
                    if contains(clip, &r) {
                        self.legacy.push(DisplayItem::BorderRect {
                            rect: r,
                            widths: [t, right, b, l],
                            color: *color,
                        });
                        continue;
                    }
                    let bands = [
                        [r.x, r.y, r.width, t],
                        [r.x + r.width - right, r.y + t, right, r.height - t - b],
                        [r.x, r.y + r.height - b, r.width, b],
                        [r.x, r.y + t, l, r.height - t - b],
                    ];
                    for [x, y, width, height] in bands {
                        let band = Rect {
                            x,
                            y,
                            width,
                            height,
                        };
                        if let Some(part) = intersect(&band, clip) {
                            self.legacy.push(DisplayItem::FillRect {
                                rect: part,
                                color: *color,
                            });
                        }
                    }
                }
                DisplayItem::GlyphRun {
                    font_family,
                    font_size,
                    font_weight,
                    color,
                    baseline_y,
                    glyphs,
                    source,
                } => {
                    let Some((_, font)) = child.legacy_fonts.iter().find(|(f, _)| f == font_family)
                    else {
                        continue;
                    };
                    let glyphs: Vec<PositionedGlyph> = glyphs
                        .iter()
                        .map(|g| PositionedGlyph {
                            glyph_id: g.glyph_id,
                            x: m[4] + g.x * m[0],
                            y: m[5] + g.y * m[3],
                            x_advance: g.x_advance * m[0],
                            y_advance: g.y_advance * m[3],
                        })
                        .filter(|g| inside(g.x, g.y))
                        .collect();
                    if glyphs.is_empty() {
                        continue;
                    }
                    let font_family = self.adopt_font(font, registry);
                    self.legacy.push(DisplayItem::GlyphRun {
                        font_family,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: *color,
                        baseline_y: m[5] + baseline_y * m[3],
                        glyphs,
                        source: *source,
                    });
                }
                DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                    source,
                } => {
                    let line = axis_rect(
                        m,
                        &Rect {
                            x: *x,
                            y: *y,
                            width: *width,
                            height: *thickness,
                        },
                    );
                    if let Some(r) = clipped(&line, clip) {
                        self.legacy.push(DisplayItem::TextDecoration {
                            x: r.x,
                            y: r.y,
                            width: r.width,
                            thickness: r.height,
                            color: *color,
                            source: *source,
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn compose_applies_inner_first() {
        // 先平移 (3, 4) 再旋转 90°：(1, 0) → (4, 4) → (-4, 4)。
        let m = compose([0., 1., -1., 0., 0., 0.], [1., 0., 0., 1., 3., 4.]);
        assert_eq!(point(&m, 1., 0.), [-4., 4.]);
        assert_eq!(compose(AFFINE_IDENTITY, m), m);
    }

    #[test]
    fn mirrored_axis_mapping_swaps_edges_and_corners() {
        // 绕 x = 10 水平镜像：x' = 20 - x。
        let m = [-1., 0., 0., 1., 20., 0.];
        assert_eq!(axis_rect(&m, &rect(2., 3., 5., 6.)), rect(13., 3., 5., 6.));
        assert_eq!(axis_widths(&m, [1., 2., 3., 4.]), [1., 4., 3., 2.]);
        let radii = [[1.; 2], [2.; 2], [3.; 2], [4.; 2]];
        assert_eq!(axis_radii(&m, &radii), [[2.; 2], [1.; 2], [4.; 2], [3.; 2]]);
        assert_eq!(
            mirror_corners(mirror_corners(radii, [true, true]), [true, true]),
            radii
        );
    }

    #[test]
    fn transformed_clips_compose_and_axis_clips_stay_rectangles() {
        let clip = Clip {
            rect: rect(1., 2., 3., 4.),
            radii: [[0.; 2]; 4],
            transform: None,
        };
        let scale = [2., 0., 0., 3., 10., 20.];
        assert_eq!(
            map_clip(&scale, &clip),
            Clip {
                rect: rect(12., 26., 6., 12.),
                radii: [[0.; 2]; 4],
                transform: None,
            }
        );
        let skew = [1., 0., 0.5, 1., 0., 0.];
        let mapped = map_clip(&skew, &clip);
        assert_eq!(mapped.rect, clip.rect);
        assert_eq!(mapped.transform, Some(skew));
        // 已带仿射的裁剪在轴对齐映射下也保留局部矩形，仿射相乘。
        let nested = map_clip(&scale, &mapped);
        assert_eq!(nested.transform, Some(compose(scale, skew)));
    }

    #[test]
    fn partially_clipped_rectangles_keep_only_the_visible_part() {
        let clip = rect(0., 0., 10., 10.);
        assert_eq!(
            clipped(&rect(2., 2., 3., 3.), &clip),
            Some(rect(2., 2., 3., 3.))
        );
        assert_eq!(
            clipped(&rect(8., -2., 6., 4.), &clip),
            Some(rect(8., 0., 2., 2.))
        );
        assert_eq!(clipped(&rect(12., 0., 3., 3.), &clip), None);
    }

    #[test]
    fn child_display_list_joins_the_parent_clipped_to_the_content_box() {
        use crate::{dom::DomTree, pipeline::Axes, style::MatrixInjection, RenderOptions};
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let opts = RenderOptions {
            case_id: "unit/frame-legacy.html".into(),
            viewport_width: 200.,
            viewport_height: 100.,
            device_pixel_ratio: 2.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = "<!doctype html><style>body{margin:0}iframe{margin:5px;width:60px;height:30px;\
                    border:3px solid #000;padding:2px}</style>\
                    <iframe srcdoc=\"<style>body{margin:4px}div{width:500px;height:6px;background:#a0b0c0}</style><div></div>\"></iframe>";
        let (out, _) = crate::pipeline::render_parsed_dom(
            DomTree::parse_document(html),
            &repo,
            &opts,
            &Axes::default(),
        )
        .unwrap();
        // 内容盒 (10, 10, 60, 30)；子文档的 div 在子视口 (4, 4, 500, 6)，平移后按内容盒裁掉右侧溢出。
        let fills: Vec<Rect> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::FillRect {
                    rect,
                    color: [160, 176, 192, 255],
                } => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(fills, [rect(14., 14., 56., 6.)]);
    }
}
