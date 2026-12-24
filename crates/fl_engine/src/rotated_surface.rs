//! 无子内容的纯色盒可以作为独立矢量表面绘制。布局边界用原始 CSS 坐标；
//! 绘制只在局部坐标对齐边缘，不将斜边包围盒误当成新的水平边框。
//!
//! 变换序列里的旋转、斜切与一般 `matrix()` 都由这里接管（CSS Transforms 1 §9.1 的 2D 变换函数），
//! 轴对齐的平移与缩放仍由布局端对整棵子树处理。`<iframe>` 也是这样的整体表面：它的盒按矢量表面
//! 绘制，子文档按同一仿射嵌入内容盒（Blink 把子框架挂在 iframe 的变换节点下，内容盒裁剪随之变换）。
use crate::{
    dom::{DomTree, NodeId, NodeKind},
    fragments::Rect,
    frame::{self, Command, Scene},
    style::{ComputedStyle, TransformOp},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::fmt::Write;

pub(crate) fn angle(value: &str) -> Option<f64> {
    let s = value.trim().to_ascii_lowercase();
    for (unit, factor) in [
        ("deg", std::f64::consts::PI / 180.),
        ("grad", std::f64::consts::PI / 200.),
        ("rad", 1.),
        ("turn", std::f64::consts::TAU),
    ] {
        if let Some(raw) = s.strip_suffix(unit) {
            let v = raw.parse::<f64>().ok()? * factor;
            return v.is_finite().then_some(v);
        }
    }
    s.parse::<f64>().ok().filter(|v| *v == 0.)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sequence(Vec<Step>);
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Rotate(f64),
    Matrix([f64; 6]),
    Axis(TransformOp),
}

/// 不能交给轴对齐路径的变换函数。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Planar {
    /// `rotate()` 的弧度。
    Rotate(f64),
    /// `matrix()` / `skew()` 的 `[a, b, c, d, e, f]`（平移分量为 CSS px）。
    Matrix([f64; 6]),
}

#[derive(Clone, Copy)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    x: f64,
    y: f64,
}

pub(crate) struct Surface {
    m: Affine,
    w: f64,
    h: f64,
    /// 四边（上、右、下、左）的边框颜色。
    colors: [[u8; 4]; 4],
    /// iframe 的内容盒（盒局部坐标，原点为边框盒左上角，与 `m` 的输入一致）：子文档嵌入并按它裁剪。
    content: Option<Rect>,
}

impl Sequence {
    /// 旋转 / 矩阵的索引是它之前的轴对齐操作数，保留连续变换与两侧变换的顺序。
    pub(crate) fn new(ops: Vec<TransformOp>, planar: Vec<(usize, Planar)>) -> Self {
        let step = |p: Planar| match p {
            Planar::Rotate(v) => Step::Rotate(v),
            Planar::Matrix(m) => Step::Matrix(m),
        };
        let mut ordered = Vec::with_capacity(ops.len() + planar.len());
        let mut pending = planar.into_iter().peekable();
        for (i, op) in ops.into_iter().enumerate() {
            while pending.peek().is_some_and(|(at, _)| *at == i) {
                ordered.push(step(pending.next().unwrap().1));
            }
            ordered.push(Step::Axis(op));
        }
        ordered.extend(pending.map(|(_, p)| step(p)));
        Self(ordered)
    }
    fn matrix(&self, style: &ComputedStyle, r: Rect) -> Affine {
        let ox = style.transform_origin[0].resolve(Some(r.width));
        let oy = style.transform_origin[1].resolve(Some(r.height));
        let mut m = Affine {
            a: 1.,
            b: 0.,
            c: 0.,
            d: 1.,
            x: r.x + ox,
            y: r.y + oy,
        };
        for op in &self.0 {
            match op {
                Step::Rotate(v) => {
                    let (s, c) = libm::sincos(*v);
                    (m.a, m.b, m.c, m.d) = (
                        m.a * c + m.c * s,
                        m.b * c + m.d * s,
                        m.c * c - m.a * s,
                        m.d * c - m.b * s,
                    );
                }
                Step::Matrix([na, nb, nc, nd, ne, nf]) => {
                    let (a, b, c, d) = (m.a, m.b, m.c, m.d);
                    m.x += a * ne + c * nf;
                    m.y += b * ne + d * nf;
                    (m.a, m.b, m.c, m.d) = (
                        a * na + c * nb,
                        b * na + d * nb,
                        a * nc + c * nd,
                        b * nc + d * nd,
                    );
                }
                Step::Axis(TransformOp::Scale(x, y)) => {
                    m.a *= x;
                    m.b *= x;
                    m.c *= y;
                    m.d *= y;
                }
                Step::Axis(TransformOp::Translate(x, y)) => {
                    let dx = x.resolve(Some(r.width));
                    let dy = y.resolve(Some(r.height));
                    m.x += m.a * dx + m.c * dy;
                    m.y += m.b * dx + m.d * dy;
                }
            }
        }
        m.x -= m.a * ox + m.c * oy;
        m.y -= m.b * ox + m.d * oy;
        m
    }

    /// 把页面坐标矩形 `rect` 经作用在边框盒 `border` 上的完整变换映射，返回轴对齐包围盒
    /// （CSSOM View：`getClientRects()` 对每个片段的 quad 取包围盒）。
    pub(crate) fn map_rect(&self, style: &ComputedStyle, border: Rect, rect: Rect) -> Option<Rect> {
        let m = self.matrix(style, border);
        let (lx, ly) = (rect.x - border.x, rect.y - border.y);
        Affine {
            x: m.x + m.a * lx + m.c * ly,
            y: m.y + m.b * lx + m.d * ly,
            ..m
        }
        .bounds(rect.width, rect.height)
    }

    pub(crate) fn resolve(
        &self,
        dom: &DomTree,
        id: NodeId,
        style: &ComputedStyle,
        r: Rect,
    ) -> Option<(Rect, Surface)> {
        let is_frame = dom.tag_name(id) == Some("iframe");
        if matches!(
            dom.tag_name(id),
            Some(
                "html"
                    | "body"
                    | "img"
                    | "svg"
                    | "canvas"
                    | "input"
                    | "button"
                    | "video"
                    | "br"
                    | "hr"
                    | "details"
                    | "summary"
            )
        ) || crate::style::gradient::has_image(style)
            || !style.shadows.is_empty()
            // 滤镜、背景滤镜与混合模式要作用在整组像素上，矢量表面无法携带 push_effect。
            || style.has_effect_layer()
            || style.button.is_some()
            || style.display == crate::style::Display::ListItem
            || style.resolved_border_radii(r.width, r.height) != [[0.; 2]; 4]
            // iframe 元素里的文本不渲染（子文档取代它的内容）。
            || (!is_frame
                && dom
                    .node(id)
                    .children
                    .iter()
                    .any(|&c| !matches!(dom.node(c).kind, NodeKind::Comment)))
        {
            return None;
        }
        let bounds = self.matrix(style, r).bounds(r.width, r.height)?;
        let local = frame::snapped(r, 1.);
        // 内容盒与排版时求子文档视口的相同（layout_subframes），换到矩阵的盒局部坐标（原点为盒左上角）。
        let content = is_frame.then(|| {
            let c = frame::snapped(crate::inline_svg::content_box(r, style), 1.);
            Rect {
                x: c.x - local.x,
                y: c.y - local.y,
                ..c
            }
        });
        Some((
            bounds,
            Surface {
                m: self.matrix(style, local),
                w: local.width,
                h: local.height,
                colors: style.border_colors(),
                content,
            },
        ))
    }
}

impl Affine {
    fn bounds(self, w: f64, h: f64) -> Option<Rect> {
        let x0 = self.x + (self.a * w).min(0.) + (self.c * h).min(0.);
        let y0 = self.y + (self.b * w).min(0.) + (self.d * h).min(0.);
        let width = self.a.abs() * w + self.c.abs() * h;
        let height = self.b.abs() * w + self.d.abs() * h;
        [x0, y0, width, height]
            .iter()
            .all(|v| v.is_finite())
            .then_some(Rect {
                x: x0,
                y: y0,
                width,
                height,
            })
    }
}

impl Surface {
    /// 命中区域：局部矩形 `(0, 0, w, h)` 与它到页面坐标的仿射（射影矩阵形式）。
    pub(crate) fn hit_shape(&self) -> (Rect, crate::transform3d::Projective) {
        let m = self.m;
        (
            Rect {
                x: 0.,
                y: 0.,
                width: self.w,
                height: self.h,
            },
            [m.a, m.c, m.x, m.b, m.d, m.y, 0., 0., 1.],
        )
    }

    pub(crate) fn transform(&mut self, sx: f64, sy: f64, tx: f64, ty: f64) {
        let m = &mut self.m;
        m.a *= sx;
        m.c *= sx;
        m.x = m.x * sx + tx;
        m.b *= sy;
        m.d *= sy;
        m.y = m.y * sy + ty;
    }

    /// 盒按矢量表面绘制；iframe 再把子文档按同一仿射嵌入内容盒（内容盒裁剪随之变换），
    /// 整体透明度包住盒与子文档。
    pub(crate) fn paint(
        &self,
        scene: &mut Scene,
        style: &ComputedStyle,
        frame: Option<(&crate::subframe::Subframe, &crate::fonts::FontRegistry)>,
    ) {
        let Self {
            m,
            w,
            h,
            colors,
            content,
        } = *self;
        if m.a * m.d == m.b * m.c || w <= 0. || h <= 0. || style.opacity <= 0. {
            return;
        }
        // 有宽度的边同色时沿用单色画法（没有边框时为全透明）；否则逐边分色。
        let drawn: Vec<[u8; 4]> = style
            .border_width
            .iter()
            .zip(colors)
            .filter(|(width, _)| **width > 0.)
            .map(|(_, color)| color)
            .collect();
        let single = match drawn.first() {
            None => Some([0; 4]),
            Some(&first) => drawn.iter().all(|c| *c == first).then_some(first),
        };
        let visible = single.is_none_or(|c| c[3] != 0 || style.background_color[3] != 0);
        let embed = frame.zip(content);
        if !visible && embed.is_none() {
            return;
        }
        let Some(r) = m.bounds(w, h) else {
            return;
        };
        if style.opacity < 1. {
            scene.commands.push(Command::Push {
                opacity: style.opacity,
                clip: None,
                fold: false,
                transformed: false,
            });
        }
        if visible {
            let x = r.x.floor() - 1.;
            let y = r.y.floor() - 1.;
            let width = (r.x + r.width).ceil() - x + 1.;
            let height = (r.y + r.height).ceil() - y + 1.;
            let mut svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><g transform="matrix({} {} {} {} {} {})">"#,
                m.a,
                m.b,
                m.c,
                m.d,
                m.x - x,
                m.y - y
            );
            let outer = format!("M0 0H{w}V{h}H0Z");
            let mut add = |path: &str, [red, green, blue, alpha]: [u8; 4]| {
                if alpha != 0 {
                    write!(svg,r#"<path fill="rgb({red},{green},{blue})" fill-opacity="{}" fill-rule="evenodd" d="{path}"/>"#,f64::from(alpha)/255.).unwrap();
                }
            };
            add(&outer, style.background_color);
            let [t, right, b, l] = style.border_width;
            let inner_right = w - right;
            let inner_bottom = h - b;
            match single {
                Some(color) if color[3] == 255 && style.border_width.contains(&0.) => {
                    // 部分边框不能由相接的两条闭合路径相减，抗锯齿边缘会出现接缝。
                    // 不透明同色边框先画水平边，再画垂直边，整体透明度由外层统一合成。
                    let [red, green, blue, _] = color;
                    for (x, y, width, height) in [
                        (0., 0., w, t),
                        (0., inner_bottom, w, b),
                        (0., 0., l, h),
                        (inner_right, 0., right, h),
                    ] {
                        if width > 0. && height > 0. {
                            write!(svg, r#"<rect x="{x}" y="{y}" width="{width}" height="{height}" fill="rgb({red},{green},{blue})"/>"#).unwrap();
                        }
                    }
                }
                Some(color) if inner_right > l && inner_bottom > t => {
                    add(
                        &format!("{outer}M{l} {t}H{inner_right}V{inner_bottom}H{l}Z"),
                        color,
                    );
                }
                Some(color) => add(&outer, color),
                None => {
                    // 分色边框（如 iframe 默认的 inset）：与 Blink 逐边绘制相同，每条边是外缘到内缘的
                    // 梯形，相邻两边在外角与内角的连线处斜接。
                    let (il, it) = (l.min(w), t.min(h));
                    let (ir, ib) = (inner_right.max(il), inner_bottom.max(it));
                    let sides = [
                        [(0., 0.), (w, 0.), (ir, it), (il, it)],
                        [(w, 0.), (w, h), (ir, ib), (ir, it)],
                        [(w, h), (0., h), (il, ib), (ir, ib)],
                        [(0., h), (0., 0.), (il, it), (il, ib)],
                    ];
                    for (i, side) in sides.into_iter().enumerate() {
                        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = side;
                        if style.border_width[i] > 0. {
                            add(
                                &format!("M{x0} {y0}L{x1} {y1}L{x2} {y2}L{x3} {y3}Z"),
                                colors[i],
                            );
                        }
                    }
                }
            }
            svg.push_str("</g></svg>");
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
        if let Some(((child, registry), rect)) = embed {
            scene.embed(
                child,
                rect,
                [[0.; 2]; 4],
                registry,
                [m.a, m.b, m.c, m.d, m.x, m.y],
            );
        }
        if style.opacity < 1. {
            scene.commands.push(Command::Pop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;

    fn bounds(css: &str, content: &str) -> Rect {
        let html = format!("<!doctype html><style>body{{margin:0}}div{{width:40px;height:20px;transform-origin:0 0;{css}}}</style><div>{content}</div>");
        let opts = RenderOptions {
            case_id: "unit/rotated.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let out = render_html(&html, Path::new("."), &opts).unwrap();
        out.layout_dump.root.children[1].children[0].rect.into()
    }

    #[test]
    fn validates_angles_and_preserves_order() {
        for token in ["90deg", "  100grad ", ".25turn", "1.5707963267948966rad"] {
            assert!((angle(token).unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        }
        for invalid in ["", "45", "45px", "12 deg", "NaNdeg", "infrad"] {
            assert_eq!(angle(invalid), None);
        }
        let shift_first = bounds("transform:rotate(90deg) translateX(50%)", "");
        let rotate_first = bounds("transform:translateX(50%) rotateZ(.25turn)", "");
        for (r, x, y) in [(shift_first, -20., 20.), (rotate_first, 0., 0.)] {
            assert!((r.x - x).abs() < 1e-10 && (r.y - y).abs() < 1e-10);
            assert!((r.width - 20.).abs() < 1e-10 && (r.height - 40.).abs() < 1e-10);
        }
    }

    #[test]
    fn boxes_with_content_rotate_through_the_general_matrix() {
        // 有内容的盒不走旋转矢量表面，交给一般变换分组；后一条合法声明照常胜出（CSS Cascade），
        // getBoundingClientRect 是整条变换序列作用后的四边形包围盒（CSSOM View §6.1），
        // 不能退回上一条 translate。transform-origin 为 0 0，盒 40×20。
        let close = |r: Rect, e: [f64; 4]| {
            [r.x, r.y, r.width, r.height]
                .iter()
                .zip(e)
                .all(|(a, b)| (a - b).abs() < 1e-9)
        };
        let initial = "transform:translate(3px, 5px)";
        // rotate(10deg) translateX(31px)：原点平移到 (31cos, 31sin)，再旋转 40×20。
        let (s, c) = libm::sincos(10f64.to_radians());
        let rect = bounds(
            &format!("{initial};transform:rotate(10deg) translateX(31px)"),
            "<span></span>",
        );
        let expected = [
            31. * c - 20. * s,
            31. * s,
            40. * c + 20. * s,
            40. * s + 20. * c,
        ];
        assert!(close(rect, expected), "{rect:?} vs {expected:?}");
        // scale(3) rotate(44deg)：矩阵 [3cos, 3sin, -3sin, 3cos]。
        let (s, c) = libm::sincos(44f64.to_radians());
        let rect = bounds(
            &format!("{initial};transform:scale(3) rotate(44deg)"),
            "<span></span>",
        );
        let expected = [-60. * s, 0., 120. * c + 60. * s, 120. * s + 60. * c];
        assert!(close(rect, expected), "{rect:?} vs {expected:?}");
    }

    #[test]
    fn invalid_transform_keeps_entire_previous_transform() {
        let initial = "transform:translate(3px, 5px)";
        // rotate(12px) 不是 <angle>：整条声明无效，沿用上一条合法声明。
        for tail in ["rotate(12px) scale(2)", "rotate(10deg) translateX(31deg)"] {
            let css = format!("{initial};transform:{tail}");
            let rect = bounds(&css, "<span></span>");
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (3., 5., 40., 20.)
            );
        }
        let rect = bounds("transform:rotate(25deg);transform:none", "");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (0., 0., 40., 20.)
        );
    }

    #[test]
    fn skew_and_matrix_follow_css_transforms() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // skewX(45deg) = matrix(1, 0, 1, 1, 0, 0)：底边右移一个高度。
        let skewed = bounds("transform:skewX(45deg)", "");
        assert!(close(skewed.x, 0.) && close(skewed.width, 60.) && close(skewed.height, 20.));
        let skewed = bounds("transform:skew(0, 45deg)", "");
        assert!(close(skewed.y, 0.) && close(skewed.width, 40.) && close(skewed.height, 60.));
        // 轴对齐的 matrix() 走平移 + 缩放路径，带子内容的盒也照常变换。
        let axis = bounds("transform:matrix(2, 0, 0, 1, 5, 3)", "<span></span>");
        assert_eq!(
            (axis.x, axis.y, axis.width, axis.height),
            (5., 3., 80., 20.)
        );
        // 参数个数或单位不对时整条声明无效。
        for invalid in [
            "matrix(1, 0, 0, 1, 5)",
            "matrix(1, 0, 0, 1, 5px, 0)",
            "skewX(10px)",
        ] {
            let rect = bounds(&format!("transform:{invalid}"), "");
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (0., 0., 40., 20.)
            );
        }
    }

    #[test]
    fn rotated_iframe_embeds_its_document_inside_the_transform_group() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let opts = RenderOptions {
            case_id: "unit/rotated-frame.html".into(),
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
        let html = "<!doctype html><style>body{margin:0}iframe{display:block;margin:10px;width:40px;\
                    height:20px;border:2px solid #000;transform:rotate(90deg);transform-origin:0 0}</style>\
                    <iframe srcdoc=\"<style>body{margin:0;background:#0a0b0c}</style>\"></iframe>";
        let (_, _, frame) = crate::pipeline::render_parsed_frame(
            crate::dom::DomTree::parse_document(html),
            &repo,
            &opts,
            &crate::pipeline::Axes::default(),
        )
        .unwrap();
        // 旋转的 iframe 与其他 2D 变换一样整组 `push_transform` 就地绘制（docs/display.md「变换」，
        // Blink 在变换属性节点下绘制子文档）：子文档在分组的局部坐标里嵌入，内容盒裁剪不再带仿射。
        let group = frame
            .commands
            .iter()
            .position(|c| matches!(c, Command::PushTransform { .. }))
            .expect("旋转的 iframe 走变换分组");
        let Command::PushTransform { matrix: m, layer } = &frame.commands[group] else {
            unreachable!();
        };
        assert!(!layer, "2D 旋转不是直接合成原因");
        // rotate(90deg) 绕边框盒左上角 (10, 10)：(x, y) → (20 − y, x)。
        let want = [0., -1., 20., 1., 0., 0., 0., 0., 1.];
        assert!(
            m.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
            "{m:?}"
        );
        let inner = &frame.commands[group + 1..];
        let clip = inner
            .iter()
            .find_map(|c| match c {
                Command::Push {
                    clip: Some(clip), ..
                } => Some(clip.clone()),
                _ => None,
            })
            .expect("内容盒裁剪");
        // 内容盒在局部坐标里距边框盒左上角 2 px，即 (12, 12)；经分组矩阵映射后与旧表面的
        // 仿射 [0, 1, −1, 0, 10, 10] 作用于盒局部 (2, 2) 的结果 (8, 12) 相同。
        assert_eq!(clip.transform, None);
        assert_eq!(
            clip.rect,
            Rect {
                x: 12.,
                y: 12.,
                width: 40.,
                height: 20.,
            }
        );
        // 子文档的画布背景在分组局部坐标里按矩形绘制，由分组矩阵带到旋转后的位置。
        assert!(inner.iter().any(|c| matches!(
            c,
            Command::Box {
                color: [10, 11, 12, 255],
                ..
            }
        )));
    }
}
