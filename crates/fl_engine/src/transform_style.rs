//! CSS Transforms 1/2 的完整计算值：全部变换函数（含 skew、matrix、3D 与 perspective()）、
//! 独立属性 `translate` / `rotate` / `scale`、`transform-origin` 的 z 分量、`transform-box`、
//! `perspective`、`perspective-origin`、`transform-style` 与 `backface-visibility`。
//!
//! 只含 2D 平移与缩放的 `transform` 仍走原有的轴对齐路径（`ComputedStyle::transforms`），
//! 其余组合由这里求出 4×4 矩阵，在布局端作为一般变换处理（见 `transform_layout.rs`）。
use super::css_position::{self, Position, Syntax};
use super::{
    parse_length_percentage, parse_scale_factor, split_top_level, split_top_level_ws,
    ComputedStyle, LengthContext, LengthPercentage,
};
use crate::fragments::Rect;
use crate::transform3d::Matrix4;

/// 单个变换函数的计算值。百分比平移要等参照盒确定后才能求值。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TransformFn {
    /// `matrix()` / `matrix3d()`。
    Matrix(Matrix4),
    Translate(LengthPercentage, LengthPercentage, f64),
    Scale(f64, f64, f64),
    /// 轴与角度（度）。
    Rotate([f64; 3], f64),
    /// 两个斜切角（度）。
    Skew(f64, f64),
    /// `perspective(<length> | none)`。
    Perspective(Option<f64>),
}

/// CSS Transforms 1 §6.1 `transform-box`。变体名与 CSS 关键字一一对应。
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TransformBox {
    ContentBox,
    BorderBox,
    FillBox,
    StrokeBox,
    /// 初始值。
    #[default]
    ViewBox,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transform3d {
    pub functions: Vec<TransformFn>,
    pub translate: Option<(LengthPercentage, LengthPercentage, f64)>,
    pub rotate: Option<([f64; 3], f64)>,
    pub scale: Option<[f64; 3]>,
    pub origin_z: f64,
    pub transform_box: TransformBox,
    pub perspective: Option<f64>,
    pub perspective_origin: Position,
    pub preserve_3d: bool,
    pub backface_hidden: bool,
}

impl Default for Transform3d {
    fn default() -> Self {
        Self {
            functions: Vec::new(),
            translate: None,
            rotate: None,
            scale: None,
            origin_z: 0.,
            transform_box: TransformBox::ViewBox,
            perspective: None,
            perspective_origin: Position::center(),
            preserve_3d: false,
            backface_hidden: false,
        }
    }
}

impl Transform3d {
    pub fn has_transform(&self) -> bool {
        !self.functions.is_empty()
            || self.translate.is_some()
            || self.rotate.is_some()
            || self.scale.is_some()
    }

    /// 仅含平面平移的两套写法（函数和独立属性），不进入 3D 合成。
    pub(crate) fn translation_only(&self) -> bool {
        self.translate.as_ref().is_none_or(|(_, _, z)| *z == 0.)
            && self.rotate.is_none()
            && self.scale.is_none()
            && self.perspective.is_none()
            && !self.preserve_3d
            && !self.backface_hidden
            && self.functions.iter().all(|f| match f {
                TransformFn::Translate(_, _, z) => *z == 0.,
                TransformFn::Matrix(m) => m.planar_translation().is_some(),
                _ => false,
            })
    }

    fn uses_border_box(&self) -> bool {
        // CSS Transforms 1 §6.1：带 CSS 布局盒的元素上，fill-box 按 content-box，
        // stroke-box 与 view-box 按 border-box。
        !matches!(
            self.transform_box,
            TransformBox::ContentBox | TransformBox::FillBox
        )
    }

    /// 与原有轴对齐路径完全等价：只有 `transform` 里的 2D 平移与缩放，参照盒为边框盒。
    fn axis_aligned_only(&self) -> bool {
        self.translate.is_none()
            && self.rotate.is_none()
            && self.scale.is_none()
            && self.uses_border_box()
            && self.functions.iter().all(|f| {
                matches!(
                    f,
                    TransformFn::Translate(_, _, z) if *z == 0.
                ) || matches!(f, TransformFn::Scale(_, _, z) if *z == 1.)
            })
    }

    /// 需要一般矩阵（旋转、斜切、矩阵、3D、透视、独立属性或非边框参照盒）。
    pub fn is_general(&self) -> bool {
        self.has_transform() && !self.axis_aligned_only()
    }

    /// Blink `CompositingReasonFinder::PotentialCompositingReasonsFor3DTransform`：
    /// `transform` 列表含 `perspective()` 以外的 3D 函数，或独立属性带 z 平移、
    /// 绕非 z 轴旋转、z 缩放。这样的元素直接获得合成层（`k3DTransform` / `kTrivial3DTransform`、
    /// `k3DTranslate`、`k3DRotate`、`k3DScale`）。
    /// 计算值不保留函数名，所以 `translateZ(0)`、`scale3d(x, y, 1)`、`rotate3d(0, 0, 1, a)` 与
    /// 内容是 2D 的 `matrix3d()` 这类「平凡 3D」函数与 2D 写法无法区分，按 2D 处理。
    pub fn has_3d_operation(&self) -> bool {
        let rotate_3d = |axis: &[f64; 3]| axis[0] != 0. || axis[1] != 0.;
        self.functions.iter().any(|f| match f {
            TransformFn::Matrix(m) => !m.is_flat_affine(),
            TransformFn::Translate(_, _, z) => *z != 0.,
            TransformFn::Scale(_, _, z) => *z != 1.,
            TransformFn::Rotate(axis, _) => rotate_3d(axis),
            TransformFn::Skew(..) | TransformFn::Perspective(_) => false,
        }) || self.translate.as_ref().is_some_and(|(_, _, z)| *z != 0.)
            || self
                .rotate
                .as_ref()
                .is_some_and(|(axis, _)| rotate_3d(axis))
            || self.scale.is_some_and(|[_, _, z]| z != 1.)
    }

    /// `transform` 列表里有 `perspective()`（Blink `TransformOperations::HasPerspective`）。
    pub fn has_perspective_function(&self) -> bool {
        self.functions
            .iter()
            .any(|f| matches!(f, TransformFn::Perspective(_)))
    }

    /// 容器自己的 `perspective` 属性或 `transform` 列表里的 `perspective()`。
    pub fn has_perspective(&self) -> bool {
        self.perspective.is_some() || self.has_perspective_function()
    }

    /// 旧的旋转矢量表面只认识 `transform` 列表与边框参照盒。
    pub fn surface_compatible(&self) -> bool {
        self.translate.is_none()
            && self.rotate.is_none()
            && self.scale.is_none()
            && self.uses_border_box()
    }

    /// Blink `ComputedStyle::ApplyTransform`：
    /// `T(origin) · translate · rotate · scale · 变换函数列表 · T(-origin)`。
    /// `border` 与 `content` 是变换前的页面坐标，结果把页面坐标映射到变换后的页面坐标。
    pub fn matrix(&self, origin: &[LengthPercentage; 2], border: Rect, content: Rect) -> Matrix4 {
        let reference = if self.uses_border_box() {
            border
        } else {
            content
        };
        let (w, h) = (reference.width, reference.height);
        let ox = reference.x + origin[0].resolve(Some(w));
        let oy = reference.y + origin[1].resolve(Some(h));
        let mut m = Matrix4::IDENTITY;
        if let Some((x, y, z)) = &self.translate {
            m.pre_concat(&Matrix4::translation(
                x.resolve(Some(w)),
                y.resolve(Some(h)),
                *z,
            ));
        }
        if let Some((axis, angle)) = self.rotate {
            m.pre_concat(&Matrix4::rotation(axis, angle));
        }
        if let Some([x, y, z]) = self.scale {
            m.pre_concat(&Matrix4::scaling(x, y, z));
        }
        for f in &self.functions {
            m.pre_concat(&function_step(f, w, h));
        }
        Matrix4::about(&m, [ox, oy, self.origin_z])
    }

    /// 只含 `transform` 列表的矩阵（Blink `ComputedStyle::ApplyTransform` 带
    /// `kExcludeTransformOrigin`、`kExcludeIndependentTransformProperties`，供 `getComputedStyle`
    /// 的已解析值 `ComputedStyleUtils::ResolvedTransform`）：百分比按参照盒（`transform-box`）解析，
    /// 不绕 `transform-origin`，不含独立的 `translate` / `rotate` / `scale`。
    pub fn function_matrix(&self, border: Rect, content: Rect) -> Matrix4 {
        let reference = if self.uses_border_box() {
            border
        } else {
            content
        };
        let (w, h) = (reference.width, reference.height);
        let mut m = Matrix4::IDENTITY;
        for f in &self.functions {
            m.pre_concat(&function_step(f, w, h));
        }
        m
    }

    /// 容器的 `perspective` 作用于子元素：`T(po) · perspective(d) · T(-po)`，
    /// `po` 相对容器边框盒（Blink `LayoutObject::GetTransformFromContainer`）。
    pub fn child_perspective(&self, border: Rect) -> Option<Matrix4> {
        let d = self.perspective?;
        let px = border.x + self.perspective_origin.x.resolve(border.width);
        let py = border.y + self.perspective_origin.y.resolve(border.height);
        Some(Matrix4::about(&Matrix4::perspective(Some(d)), [px, py, 0.]))
    }
}

/// 单个变换函数的矩阵；百分比平移按参照盒宽高 `w` × `h` 解析。
fn function_step(f: &TransformFn, w: f64, h: f64) -> Matrix4 {
    match f {
        TransformFn::Matrix(v) => *v,
        TransformFn::Translate(x, y, z) => {
            Matrix4::translation(x.resolve(Some(w)), y.resolve(Some(h)), *z)
        }
        TransformFn::Scale(x, y, z) => Matrix4::scaling(*x, *y, *z),
        TransformFn::Rotate(axis, angle) => Matrix4::rotation(*axis, *angle),
        TransformFn::Skew(x, y) => Matrix4::skew(*x, *y),
        TransformFn::Perspective(d) => Matrix4::perspective(*d),
    }
}

impl ComputedStyle {
    pub(crate) fn transform3d(&self) -> Option<&Transform3d> {
        self.transform3d.as_deref()
    }

    /// 需要一般矩阵的变换。
    pub(crate) fn has_general_transform(&self) -> bool {
        self.transform3d().is_some_and(Transform3d::is_general)
    }

    /// CSS Transforms 2 §4：`transform-style: preserve-3d` 遇到分组属性时用值为 `flat`。
    pub(crate) fn used_preserve_3d(&self) -> bool {
        self.transform3d().is_some_and(|t| t.preserve_3d)
            && self.opacity >= 1.
            && !self.overflow_x.clips()
            && !self.overflow_y.clips()
            && self.color_filters.is_empty()
    }

    /// `perspective` 与 `transform-style: preserve-3d` 都会建立层叠上下文和绘制分组。
    pub(crate) fn transform_creates_group(&self) -> bool {
        self.transform3d()
            .is_some_and(|t| t.perspective.is_some() || t.preserve_3d)
            || self.has_general_transform()
    }

    pub(crate) fn backface_hidden(&self) -> bool {
        self.transform3d().is_some_and(|t| t.backface_hidden)
    }
}

fn props(style: &mut ComputedStyle) -> &mut Transform3d {
    style.transform3d.get_or_insert_with(Default::default)
}

/// 角度（度）。允许无单位的 0。
fn angle_degrees(raw: &str) -> Option<f64> {
    let s = raw.trim().to_ascii_lowercase();
    for (unit, factor) in [
        ("deg", 1.),
        ("grad", 0.9),
        ("rad", 180. / std::f64::consts::PI),
        ("turn", 360.),
    ] {
        if let Some(v) = s.strip_suffix(unit) {
            if v.ends_with(|c: char| c.is_ascii_alphabetic()) {
                continue;
            }
            let v = v.trim_end().parse::<f64>().ok()? * factor;
            return v.is_finite().then_some(v);
        }
    }
    s.parse::<f64>().ok().filter(|v| *v == 0.)
}

fn number(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// 不含百分比的长度（`translateZ`、`perspective`、`transform-origin` 的 z）。
fn length(raw: &str, ctx: LengthContext) -> Option<f64> {
    if raw.contains('%') {
        return None;
    }
    crate::css_math::eval_length_px(raw, ctx).filter(|v| v.is_finite())
}

fn parse_function(token: &str, ctx: LengthContext) -> Option<TransformFn> {
    let open = token.find('(')?;
    if !token.ends_with(')') {
        return None;
    }
    let name = token[..open].trim().to_ascii_lowercase();
    let args = split_top_level(&token[open + 1..token.len() - 1], b',');
    let lp = |i: usize| args.get(i).and_then(|a| parse_length_percentage(a, ctx));
    let scale = |i: usize| args.get(i).and_then(|a| parse_scale_factor(a));
    let deg = |i: usize| args.get(i).and_then(|a| angle_degrees(a));
    let arity = |n: &[usize]| n.contains(&args.len());
    let zero = LengthPercentage::ZERO;
    Some(match name.as_str() {
        "matrix" if arity(&[6]) => {
            let v: Vec<f64> = args.iter().map(|a| number(a)).collect::<Option<_>>()?;
            TransformFn::Matrix(Matrix4::affine(v[0], v[1], v[2], v[3], v[4], v[5]))
        }
        "matrix3d" if arity(&[16]) => {
            let v: Vec<f64> = args.iter().map(|a| number(a)).collect::<Option<_>>()?;
            TransformFn::Matrix(Matrix4::from_col_major(v.try_into().ok()?))
        }
        "translate" if arity(&[1, 2]) => {
            TransformFn::Translate(lp(0)?, if args.len() == 2 { lp(1)? } else { zero }, 0.)
        }
        "translatex" if arity(&[1]) => TransformFn::Translate(lp(0)?, zero, 0.),
        "translatey" if arity(&[1]) => TransformFn::Translate(zero, lp(0)?, 0.),
        "translatez" if arity(&[1]) => {
            TransformFn::Translate(zero.clone(), zero, length(args[0], ctx)?)
        }
        "translate3d" if arity(&[3]) => {
            TransformFn::Translate(lp(0)?, lp(1)?, length(args[2], ctx)?)
        }
        "scale" if arity(&[1, 2]) => {
            let x = scale(0)?;
            TransformFn::Scale(x, if args.len() == 2 { scale(1)? } else { x }, 1.)
        }
        "scalex" if arity(&[1]) => TransformFn::Scale(scale(0)?, 1., 1.),
        "scaley" if arity(&[1]) => TransformFn::Scale(1., scale(0)?, 1.),
        "scalez" if arity(&[1]) => TransformFn::Scale(1., 1., scale(0)?),
        "scale3d" if arity(&[3]) => TransformFn::Scale(scale(0)?, scale(1)?, scale(2)?),
        "rotate" | "rotatez" if arity(&[1]) => TransformFn::Rotate([0., 0., 1.], deg(0)?),
        "rotatex" if arity(&[1]) => TransformFn::Rotate([1., 0., 0.], deg(0)?),
        "rotatey" if arity(&[1]) => TransformFn::Rotate([0., 1., 0.], deg(0)?),
        "rotate3d" if arity(&[4]) => TransformFn::Rotate(
            [number(args[0])?, number(args[1])?, number(args[2])?],
            deg(3)?,
        ),
        "skew" if arity(&[1, 2]) => {
            TransformFn::Skew(deg(0)?, if args.len() == 2 { deg(1)? } else { 0. })
        }
        "skewx" if arity(&[1]) => TransformFn::Skew(deg(0)?, 0.),
        "skewy" if arity(&[1]) => TransformFn::Skew(0., deg(0)?),
        "perspective" if arity(&[1]) => {
            if args[0].trim().eq_ignore_ascii_case("none") {
                TransformFn::Perspective(None)
            } else {
                let d = length(args[0], ctx)?;
                if d < 0. {
                    return None;
                }
                TransformFn::Perspective(Some(d))
            }
        }
        _ => return None,
    })
}

/// 解析完整的 `<transform-list>`；任一函数非法则整条声明无效。
pub(crate) fn parse_transform_list(val: &str, ctx: LengthContext) -> Option<Vec<TransformFn>> {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let tokens = split_top_level_ws(trimmed);
    if tokens.is_empty() {
        return None;
    }
    tokens.iter().map(|t| parse_function(t, ctx)).collect()
}

/// `transform` 声明的完整计算值。原有解析器只认识平移、缩放与旋转，且对旋转另有矢量表面；
/// 这里在它之后运行，保证两套状态与同一条声明一致：
/// - 只有 2D 平移与缩放时两边相同；
/// - 其余列表交给一般矩阵，并清掉原解析器沿用的旧平移缩放（旧解析器遇到不认识的函数会整条忽略）。
pub(crate) fn apply_transform_list(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    if matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "initial" | "unset"
    ) {
        // transform 不继承，unset 即初始值。
        props(style).functions.clear();
        return;
    }
    let Some(functions) = parse_transform_list(val, ctx) else {
        return;
    };
    let surface_only = functions.iter().all(|f| match f {
        TransformFn::Rotate(axis, _) => *axis == [0., 0., 1.],
        TransformFn::Translate(_, _, z) => *z == 0.,
        TransformFn::Scale(_, _, z) => *z == 1.,
        _ => false,
    });
    let entry = props(style);
    entry.functions = functions;
    let general = entry.functions.iter().any(|f| {
        !matches!(f, TransformFn::Translate(_, _, z) if *z == 0.)
            && !matches!(f, TransformFn::Scale(_, _, z) if *z == 1.)
    });
    if general {
        style.transforms.clear();
        if !surface_only {
            style.rotated_surface = None;
        }
    }
}

/// `transform-origin` 的第三个值（z 长度）。xy 仍由原解析器处理。
pub(crate) fn apply_origin_z(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    let toks = split_top_level_ws(val.trim());
    let z = match toks.len() {
        3 => match length(toks[2], ctx) {
            Some(z) => z,
            None => return,
        },
        _ => 0.,
    };
    if z != 0. || style.transform3d.is_some() {
        props(style).origin_z = z;
    }
}

fn parse_translate(
    val: &str,
    ctx: LengthContext,
) -> Option<(LengthPercentage, LengthPercentage, f64)> {
    let toks = split_top_level_ws(val);
    if toks.is_empty() || toks.len() > 3 {
        return None;
    }
    let x = parse_length_percentage(toks[0], ctx)?;
    let y = match toks.get(1) {
        Some(t) => parse_length_percentage(t, ctx)?,
        None => LengthPercentage::ZERO,
    };
    let z = match toks.get(2) {
        Some(t) => length(t, ctx)?,
        None => 0.,
    };
    Some((x, y, z))
}

/// `rotate: <angle> | [x | y | z | <number>{3}] && <angle>`。
fn parse_rotate(val: &str) -> Option<([f64; 3], f64)> {
    let toks = split_top_level_ws(val);
    if toks.len() == 1 {
        // 单个值只能是角度（含无单位的 0）。
        return Some(([0., 0., 1.], angle_degrees(toks[0])?));
    }
    let mut angle = None;
    let mut axis = None;
    let mut numbers = Vec::new();
    for t in &toks {
        let named = match t.to_ascii_lowercase().as_str() {
            "x" => Some([1., 0., 0.]),
            "y" => Some([0., 1., 0.]),
            "z" => Some([0., 0., 1.]),
            _ => None,
        };
        if let Some(a) = named {
            if axis.is_some() {
                return None;
            }
            axis = Some(a);
        } else if let Some(n) = number(t) {
            numbers.push(n);
        } else {
            if angle.is_some() {
                return None;
            }
            angle = Some(angle_degrees(t)?);
        }
    }
    // 三个轴分量必须连续书写，与角度的先后不限。
    let axis = match (axis, numbers.as_slice()) {
        (Some(a), []) => a,
        (None, [x, y, z]) => [*x, *y, *z],
        // `x 0` 之类：无单位 0 是角度。
        (Some(a), [n]) if angle.is_none() && *n == 0. => {
            angle = Some(0.);
            a
        }
        _ => return None,
    };
    Some((axis, angle?))
}

fn parse_scale(val: &str) -> Option<[f64; 3]> {
    let toks = split_top_level_ws(val);
    let v: Vec<f64> = toks
        .iter()
        .map(|t| parse_scale_factor(t))
        .collect::<Option<_>>()?;
    Some(match v.as_slice() {
        [s] => [*s, *s, 1.],
        [x, y] => [*x, *y, 1.],
        [x, y, z] => [*x, *y, *z],
        _ => return None,
    })
}

/// 独立属性、参照盒与 3D 相关属性。返回 `key` 是否属于本类。全部不继承。
pub(crate) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "translate"
            | "rotate"
            | "scale"
            | "transform-box"
            | "perspective"
            | "perspective-origin"
            | "transform-style"
            | "backface-visibility"
    ) {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    let defaults = Transform3d::default();
    let inherited = parent.transform3d().cloned().unwrap_or_default();
    let source = match lower.as_str() {
        "initial" | "unset" => Some(&defaults),
        "inherit" => Some(&inherited),
        _ => None,
    };
    if let Some(src) = source {
        let src = src.clone();
        let entry = props(style);
        match key {
            "translate" => entry.translate = src.translate,
            "rotate" => entry.rotate = src.rotate,
            "scale" => entry.scale = src.scale,
            "transform-box" => entry.transform_box = src.transform_box,
            "perspective" => entry.perspective = src.perspective,
            "perspective-origin" => entry.perspective_origin = src.perspective_origin,
            "transform-style" => entry.preserve_3d = src.preserve_3d,
            _ => entry.backface_hidden = src.backface_hidden,
        }
        return true;
    }
    match key {
        "translate" => {
            let v = if lower == "none" {
                None
            } else {
                match parse_translate(val, ctx) {
                    Some(v) => Some(v),
                    None => return true,
                }
            };
            props(style).translate = v;
        }
        "rotate" => {
            let v = if lower == "none" {
                None
            } else {
                match parse_rotate(val) {
                    Some(v) => Some(v),
                    None => return true,
                }
            };
            props(style).rotate = v;
        }
        "scale" => {
            let v = if lower == "none" {
                None
            } else {
                match parse_scale(val) {
                    Some(v) => Some(v),
                    None => return true,
                }
            };
            props(style).scale = v;
        }
        "transform-box" => {
            let b = match lower.as_str() {
                "content-box" => TransformBox::ContentBox,
                "border-box" => TransformBox::BorderBox,
                "fill-box" => TransformBox::FillBox,
                "stroke-box" => TransformBox::StrokeBox,
                "view-box" => TransformBox::ViewBox,
                _ => return true,
            };
            props(style).transform_box = b;
        }
        "perspective" => {
            let v = if lower == "none" {
                None
            } else {
                match length(val, ctx) {
                    Some(d) if d >= 0. => Some(d),
                    _ => return true,
                }
            };
            props(style).perspective = v;
        }
        "perspective-origin" => {
            // `<position>`（Blink `ConsumePosition`，不含三值写法）；非法声明保留原值。
            if let Some(p) = css_position::parse(&split_top_level_ws(val), Syntax::Position, ctx) {
                props(style).perspective_origin = p;
            }
        }
        "transform-style" => {
            let v = match lower.as_str() {
                "flat" => false,
                "preserve-3d" => true,
                _ => return true,
            };
            props(style).preserve_3d = v;
        }
        _ => {
            let v = match lower.as_str() {
                "visible" => false,
                "hidden" => true,
                _ => return true,
            };
            props(style).backface_hidden = v;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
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
    fn parses_every_function_family() {
        let list = parse_transform_list(
            "matrix(1,0,0,1,5,6) translate3d(1px, 2%, 3px) scale3d(1,2,3) rotate3d(0,0,1,.25turn) \
             skew(10deg, 20deg) skewX(1rad) perspective(none) perspective(100px) rotateY(0)",
            ctx(),
        )
        .unwrap();
        assert_eq!(list.len(), 9);
        assert!(parse_transform_list("rotate(12px)", ctx()).is_none());
        assert!(parse_transform_list("matrix(1,2,3)", ctx()).is_none());
        assert!(parse_transform_list("perspective(-1px)", ctx()).is_none());
        assert!(parse_transform_list("translateZ(10%)", ctx()).is_none());
    }

    #[test]
    fn independent_properties_apply_before_the_list() {
        let t = Transform3d {
            translate: Some((LengthPercentage::Px(10.), LengthPercentage::ZERO, 0.)),
            rotate: Some(([0., 0., 1.], 90.)),
            functions: vec![TransformFn::Translate(
                LengthPercentage::Px(5.),
                LengthPercentage::ZERO,
                0.,
            )],
            ..Default::default()
        };
        let origin = [LengthPercentage::ZERO, LengthPercentage::ZERO];
        let m = t.matrix(&origin, rect(0., 0., 10., 10.), rect(0., 0., 10., 10.));
        // translate(10px) · rotate(90deg) · translateX(5px)：局部 x 轴已转到 y 方向。
        let p = m.map_homogeneous(0., 0.);
        assert_eq!([p[0], p[1]], [10., 5.]);
    }

    #[test]
    fn perspective_origin_is_a_position() {
        let parent = ComputedStyle::root_default(16., super::super::LineHeight::Normal);
        let mut style = parent.clone();
        let origin = |s: &ComputedStyle| {
            let p = &s.transform3d().unwrap().perspective_origin;
            (p.x.resolve(100.), p.y.resolve(50.))
        };
        // CfT 158：四值写法合法（computed `754px -5px` 即 `right 10px bottom 5px`）。
        apply(
            &mut style,
            &parent,
            "perspective-origin",
            "right 10px bottom 5px",
            ctx(),
        );
        assert_eq!(origin(&style), (90., 45.));
        // CfT 158 拒绝 `top 10px`、`10px left` 与三值写法；非法声明保留原值。
        for v in ["top 10px", "10px left", "left 10px top"] {
            apply(&mut style, &parent, "perspective-origin", v, ctx());
            assert_eq!(origin(&style), (90., 45.), "{v}");
        }
        apply(
            &mut style,
            &parent,
            "perspective-origin",
            "bottom left",
            ctx(),
        );
        assert_eq!(origin(&style), (0., 50.));
    }

    #[test]
    fn rotate_property_grammar() {
        assert_eq!(parse_rotate("45deg"), Some(([0., 0., 1.], 45.)));
        assert_eq!(parse_rotate("y 30deg"), Some(([0., 1., 0.], 30.)));
        assert_eq!(parse_rotate("30deg x"), Some(([1., 0., 0.], 30.)));
        assert_eq!(parse_rotate("1 1 0 90deg"), Some(([1., 1., 0.], 90.)));
        assert_eq!(parse_rotate("0"), Some(([0., 0., 1.], 0.)));
        assert_eq!(parse_rotate("x y 3deg"), None);
        assert_eq!(parse_scale("50% 2"), Some([0.5, 2., 1.]));
    }

    #[test]
    fn content_box_reference_moves_the_origin() {
        let t = Transform3d {
            functions: vec![TransformFn::Rotate([0., 0., 1.], 180.)],
            transform_box: TransformBox::ContentBox,
            ..Default::default()
        };
        let origin = [
            LengthPercentage::Percent(50.),
            LengthPercentage::Percent(50.),
        ];
        let m = t.matrix(&origin, rect(0., 0., 40., 40.), rect(10., 10., 10., 10.));
        let p = m.map_homogeneous(15., 15.);
        assert_eq!([p[0], p[1]], [15., 15.]);
    }
}
