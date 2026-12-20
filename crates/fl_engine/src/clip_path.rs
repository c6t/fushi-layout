//! CSS Masking 1 §5 `clip-path`：`<basic-shape> || <geometry-box>`、`path()` 与 `none`。
//!
//! 与 Blink `ClipPathClipper` 一致，形状在参照盒确定后才求值为几何：`inset()`、
//! `circle()`、`ellipse()` 与只写 `<geometry-box>` 的情形都是圆角矩形（椭圆即四角半径
//! 等于半轴的圆角矩形），沿用 fl-display 的圆角矩形裁剪；`polygon()` 与 `path()`
//! 是任意路径，用 fl-display/2 的 `push_path`。`url()` 引用的 SVG `<clipPath>` 尚未支持，按 none 处理。
use super::css_position::{self, Position, Syntax};
use super::{
    effects::parse_radii, inset_radii, parse_length_percentage, split_top_level,
    split_top_level_ws, ComputedStyle, LengthContext, LengthPercentage,
};
use crate::frame::{FillRule, PathVerb, Radii};

/// CSS 盒模型的参照盒。HTML 元素没有 SVG 布局盒，`fill-box` 计算为 `content-box`，
/// `stroke-box`、`view-box` 计算为 `border-box`（CSS Masking 1 §5.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeometryBox {
    Margin,
    Border,
    Padding,
    Content,
}

impl GeometryBox {
    fn parse(token: &str) -> Option<Self> {
        Some(match token.to_ascii_lowercase().as_str() {
            "margin-box" => Self::Margin,
            "border-box" | "stroke-box" | "view-box" => Self::Border,
            "padding-box" => Self::Padding,
            "content-box" | "fill-box" => Self::Content,
            _ => return None,
        })
    }
}

/// `<shape-radius>`。
#[derive(Clone, Debug, PartialEq)]
enum ShapeRadius {
    Length(LengthPercentage),
    ClosestSide,
    FarthestSide,
}

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Inset {
        /// 上、右、下、左。
        sides: [LengthPercentage; 4],
        /// 装箱：八个圆角分量使该变体远大于其余变体（clippy::large_enum_variant）。
        radii: Option<Box<[[LengthPercentage; 2]; 4]>>,
    },
    Circle {
        radius: ShapeRadius,
        at: Position,
    },
    Ellipse {
        radii: [ShapeRadius; 2],
        at: Position,
    },
    Polygon {
        rule: FillRule,
        points: Vec<[LengthPercentage; 2]>,
    },
    /// 坐标相对参照盒左上角，单位 CSS px。
    Path {
        rule: FillRule,
        verbs: Vec<PathVerb>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClipPath {
    shape: Option<Shape>,
    reference: GeometryBox,
}

/// 参照盒确定后的裁剪几何，坐标相对边框盒左上角，单位为局部 CSS px。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Resolved {
    RoundRect {
        rect: [f64; 4],
        radii: Radii,
    },
    Path {
        rule: FillRule,
        verbs: Vec<PathVerb>,
    },
}

fn keyword(token: &str, word: &str) -> bool {
    token.eq_ignore_ascii_case(word)
}

/// 函数记号 `name( ... )`，返回括号内的参数。
fn function<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let open = value.find('(')?;
    if !value[..open].trim().eq_ignore_ascii_case(name) || !value.ends_with(')') {
        return None;
    }
    Some(&value[open + 1..value.len() - 1])
}

fn parse_fill_rule(token: &str) -> Option<FillRule> {
    match token.trim().to_ascii_lowercase().as_str() {
        "nonzero" => Some(FillRule::Nonzero),
        "evenodd" => Some(FillRule::Evenodd),
        _ => None,
    }
}

fn parse_shape_radius(token: &str, ctx: LengthContext) -> Option<ShapeRadius> {
    if keyword(token, "closest-side") {
        return Some(ShapeRadius::ClosestSide);
    }
    if keyword(token, "farthest-side") {
        return Some(ShapeRadius::FarthestSide);
    }
    let value = parse_length_percentage(token, ctx)?;
    match value {
        LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0. => None,
        _ => Some(ShapeRadius::Length(value)),
    }
}

/// 拆出 `at <position>` 之前与之后的部分。
fn split_at<'a>(tokens: &'a [&'a str]) -> (&'a [&'a str], Option<&'a [&'a str]>) {
    match tokens.iter().position(|t| keyword(t, "at")) {
        Some(i) => (&tokens[..i], Some(&tokens[i + 1..])),
        None => (tokens, None),
    }
}

fn parse_at(rest: Option<&[&str]>, ctx: LengthContext) -> Option<Position> {
    match rest {
        None => Some(Position::center()),
        Some(tokens) => css_position::parse(tokens, Syntax::Position, ctx),
    }
}

fn parse_inset(args: &str, ctx: LengthContext) -> Option<Shape> {
    let tokens = split_top_level_ws(args);
    let round = tokens.iter().position(|t| keyword(t, "round"));
    let lengths = &tokens[..round.unwrap_or(tokens.len())];
    let values = lengths
        .iter()
        .map(|t| parse_length_percentage(t, ctx))
        .collect::<Option<Vec<_>>>()?;
    let order = match values.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    let radii = match round {
        Some(i) => Some(parse_radii(&tokens[i + 1..].join(" "), ctx)?),
        None => None,
    };
    Some(Shape::Inset {
        sides: order.map(|i| values[i].clone()),
        radii: radii.map(Box::new),
    })
}

fn parse_shape(value: &str, ctx: LengthContext) -> Option<Shape> {
    if let Some(args) = function(value, "inset") {
        return parse_inset(args, ctx);
    }
    if let Some(args) = function(value, "circle") {
        let tokens = split_top_level_ws(args);
        let (head, at) = split_at(&tokens);
        let radius = match head {
            [] => ShapeRadius::ClosestSide,
            [r] => parse_shape_radius(r, ctx)?,
            _ => return None,
        };
        return Some(Shape::Circle {
            radius,
            at: parse_at(at, ctx)?,
        });
    }
    if let Some(args) = function(value, "ellipse") {
        let tokens = split_top_level_ws(args);
        let (head, at) = split_at(&tokens);
        let radii = match head {
            [] => [ShapeRadius::ClosestSide, ShapeRadius::ClosestSide],
            [x, y] => [parse_shape_radius(x, ctx)?, parse_shape_radius(y, ctx)?],
            _ => return None,
        };
        return Some(Shape::Ellipse {
            radii,
            at: parse_at(at, ctx)?,
        });
    }
    if let Some(args) = function(value, "polygon") {
        let mut items = split_top_level(args, b',');
        let rule = match items.first().and_then(|t| parse_fill_rule(t)) {
            Some(rule) => {
                items.remove(0);
                rule
            }
            None => FillRule::Nonzero,
        };
        let points = items
            .into_iter()
            .map(|item| match split_top_level_ws(item).as_slice() {
                [x, y] => Some([
                    parse_length_percentage(x, ctx)?,
                    parse_length_percentage(y, ctx)?,
                ]),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        return (!points.is_empty()).then_some(Shape::Polygon { rule, points });
    }
    if let Some(args) = function(value, "path") {
        let items = split_top_level(args, b',');
        let (rule, data) = match items.as_slice() {
            [data] => (FillRule::Nonzero, *data),
            [rule, data] => (parse_fill_rule(rule)?, *data),
            _ => return None,
        };
        let data = data.trim();
        let quote = data.chars().next()?;
        if !(quote == '"' || quote == '\'') || data.len() < 2 || !data.ends_with(quote) {
            return None;
        }
        let verbs = svg_path::parse(&data[1..data.len() - 1])?;
        return Some(Shape::Path { rule, verbs });
    }
    None
}

fn parse(value: &str, ctx: LengthContext) -> Option<Option<ClipPath>> {
    if keyword(value, "none") {
        return Some(None);
    }
    let mut shape = None;
    let mut reference = None;
    for token in split_top_level_ws(value) {
        if let Some(b) = GeometryBox::parse(token) {
            if reference.replace(b).is_some() {
                return None;
            }
        } else if token.len() >= 4 && token[..4].eq_ignore_ascii_case("url(") {
            // 引用 SVG <clipPath> 的裁剪尚未实现。
            return Some(None);
        } else if shape.replace(parse_shape(token, ctx)?).is_some() {
            return None;
        }
    }
    if shape.is_none() && reference.is_none() {
        return None;
    }
    Some(Some(ClipPath {
        shape,
        reference: reference.unwrap_or(GeometryBox::Border),
    }))
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if key != "clip-path" {
        return false;
    }
    match val.to_ascii_lowercase().as_str() {
        // 非继承属性：unset 即初始值 none。
        "initial" | "unset" => style.clip_path = None,
        "inherit" => style.clip_path.clone_from(&parent.clip_path),
        _ => {
            if let Some(value) = parse(val.trim(), ctx) {
                style.clip_path = value.map(Box::new);
            }
        }
    }
    true
}

/// 按 CSS Backgrounds 3 §5.5 等比缩小相邻半径之和超出边长的圆角。
fn constrain(mut radii: Radii, width: f64, height: f64) -> Radii {
    let mut scale: f64 = 1.;
    for (i, length) in [width, height, width, height].into_iter().enumerate() {
        let axis = i % 2;
        let sum = radii[i][axis] + radii[(i + 1) % 4][axis];
        if sum > length && sum > 0. {
            scale = scale.min(length / sum);
        }
    }
    for r in &mut radii {
        if r[0] <= 0. || r[1] <= 0. {
            *r = [0.; 2];
        } else {
            r[0] *= scale;
            r[1] *= scale;
        }
    }
    radii
}

impl ComputedStyle {
    pub(crate) fn has_clip_path(&self) -> bool {
        self.clip_path.is_some()
    }

    /// 用局部边框盒尺寸求裁剪几何。坐标原点为边框盒左上角。
    pub(crate) fn resolved_clip_path(&self, width: f64, height: f64) -> Option<Resolved> {
        let clip = self.clip_path.as_ref()?;
        let [bt, br, bb, bl] = self.border_width;
        let [pt, pr, pb, pl] = self.padding;
        let [mt, mr, mb, ml] = self.margin;
        let border_radii = self.resolved_border_radii(width, height);
        let (rect, box_radii) = match clip.reference {
            GeometryBox::Border => ([0., 0., width, height], border_radii),
            GeometryBox::Padding => (
                [bl, bt, width - bl - br, height - bt - bb],
                inset_radii(border_radii, self.border_width),
            ),
            GeometryBox::Content => (
                [
                    bl + pl,
                    bt + pt,
                    width - bl - br - pl - pr,
                    height - bt - bb - pt - pb,
                ],
                inset_radii(border_radii, [bt + pt, br + pr, bb + pb, bl + pl]),
            ),
            GeometryBox::Margin => {
                // 外边距盒的圆角按各自所邻两边的外边距外扩，直角保持直角。
                let grow = [[ml, mt], [mr, mt], [mr, mb], [ml, mb]];
                let mut radii = border_radii;
                for (r, [dx, dy]) in radii.iter_mut().zip(grow) {
                    if r[0] > 0. && r[1] > 0. {
                        *r = [r[0] + dx.max(0.), r[1] + dy.max(0.)];
                    }
                }
                ([-ml, -mt, width + ml + mr, height + mt + mb], radii)
            }
        };
        let [x, y, w, h] = [rect[0], rect[1], rect[2].max(0.), rect[3].max(0.)];
        let Some(shape) = &clip.shape else {
            return Some(Resolved::RoundRect {
                rect: [x, y, w, h],
                radii: constrain(box_radii, w, h),
            });
        };
        let center = |at: &Position| [x + at.x.resolve(w), y + at.y.resolve(h)];
        let side = |r: &ShapeRadius, [c, size]: [f64; 2]| match r {
            ShapeRadius::Length(_) => 0.,
            ShapeRadius::ClosestSide => c.abs().min((size - c).abs()),
            ShapeRadius::FarthestSide => c.abs().max((size - c).abs()),
        };
        Some(match shape {
            Shape::Inset { sides, radii } => {
                let [t, r, b, l] = [
                    sides[0].resolve(Some(h)),
                    sides[1].resolve(Some(w)),
                    sides[2].resolve(Some(h)),
                    sides[3].resolve(Some(w)),
                ];
                let (iw, ih) = ((w - l - r).max(0.), (h - t - b).max(0.));
                // Blink BasicShapeInset::GetPath：圆角百分比相对参照盒尺寸。
                let corners = radii.as_ref().map_or([[0.; 2]; 4], |radii| {
                    radii
                        .each_ref()
                        .map(|[rx, ry]| [rx.resolve(Some(w)).max(0.), ry.resolve(Some(h)).max(0.)])
                });
                Resolved::RoundRect {
                    rect: [x + l, y + t, iw, ih],
                    radii: constrain(corners, iw, ih),
                }
            }
            Shape::Circle { radius, at } => {
                let [cx, cy] = center(at);
                let (lx, ly) = (cx - x, cy - y);
                let r = match radius {
                    // 百分比相对参照盒对角线长除以 √2。
                    ShapeRadius::Length(v) => {
                        v.resolve(Some(libm::sqrt((w * w + h * h) / 2.))).max(0.)
                    }
                    ShapeRadius::ClosestSide => side(radius, [lx, w]).min(side(radius, [ly, h])),
                    ShapeRadius::FarthestSide => side(radius, [lx, w]).max(side(radius, [ly, h])),
                };
                Resolved::RoundRect {
                    rect: [cx - r, cy - r, 2. * r, 2. * r],
                    radii: [[r, r]; 4],
                }
            }
            Shape::Ellipse { radii, at } => {
                let [cx, cy] = center(at);
                let rx = match &radii[0] {
                    ShapeRadius::Length(v) => v.resolve(Some(w)).max(0.),
                    other => side(other, [cx - x, w]),
                };
                let ry = match &radii[1] {
                    ShapeRadius::Length(v) => v.resolve(Some(h)).max(0.),
                    other => side(other, [cy - y, h]),
                };
                Resolved::RoundRect {
                    rect: [cx - rx, cy - ry, 2. * rx, 2. * ry],
                    radii: [[rx, ry]; 4],
                }
            }
            Shape::Polygon { rule, points } => {
                let mut verbs = Vec::with_capacity(points.len() + 1);
                for (i, [px, py]) in points.iter().enumerate() {
                    let to = [x + px.resolve(Some(w)), y + py.resolve(Some(h))];
                    verbs.push(if i == 0 {
                        PathVerb::Move { to }
                    } else {
                        PathVerb::Line { to }
                    });
                }
                verbs.push(PathVerb::Close);
                Resolved::Path { rule: *rule, verbs }
            }
            Shape::Path { rule, verbs } => {
                let shift = |[px, py]: [f64; 2]| [px + x, py + y];
                Resolved::Path {
                    rule: *rule,
                    verbs: verbs
                        .iter()
                        .map(|v| match *v {
                            PathVerb::Move { to } => PathVerb::Move { to: shift(to) },
                            PathVerb::Line { to } => PathVerb::Line { to: shift(to) },
                            PathVerb::Quad { ctrl, to } => PathVerb::Quad {
                                ctrl: shift(ctrl),
                                to: shift(to),
                            },
                            PathVerb::Cubic { ctrl, to } => PathVerb::Cubic {
                                ctrl: ctrl.map(shift),
                                to: shift(to),
                            },
                            PathVerb::Close => PathVerb::Close,
                        })
                        .collect(),
                }
            }
        })
    }
}

/// SVG 2 路径数据（§9.3.9 语法）。相对命令换算为绝对坐标，H / V 换为直线，
/// S / T 反射前一控制点，A 按 SVG 2 附录 B.2.4 展开成不超过 90° 一段的三次曲线。
mod svg_path {
    use crate::frame::PathVerb;

    struct Lexer<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl Lexer<'_> {
        fn skip(&mut self) {
            while self
                .bytes
                .get(self.pos)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b',')
            {
                self.pos += 1;
            }
        }
        fn command(&mut self) -> Option<u8> {
            self.skip();
            let b = *self.bytes.get(self.pos)?;
            b.is_ascii_alphabetic().then(|| {
                self.pos += 1;
                b
            })
        }
        fn at_number(&mut self) -> bool {
            self.skip();
            self.bytes
                .get(self.pos)
                .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
        }
        fn number(&mut self) -> Option<f64> {
            self.skip();
            let start = self.pos;
            let digits = |lx: &mut Self| {
                let s = lx.pos;
                while lx.bytes.get(lx.pos).is_some_and(u8::is_ascii_digit) {
                    lx.pos += 1;
                }
                lx.pos > s
            };
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut any = digits(self);
            if self.bytes.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                any |= digits(self);
            }
            if !any {
                return None;
            }
            if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
                let save = self.pos;
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                if !digits(self) {
                    self.pos = save;
                }
            }
            let text = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
            text.parse::<f64>().ok().filter(|v| v.is_finite())
        }
        /// 圆弧标志只有一位，可以与后续数字紧贴。
        fn flag(&mut self) -> Option<bool> {
            self.skip();
            let b = *self.bytes.get(self.pos)?;
            self.pos += 1;
            match b {
                b'0' => Some(false),
                b'1' => Some(true),
                _ => None,
            }
        }
    }

    /// 两向量的有向夹角。
    fn angle(u: [f64; 2], v: [f64; 2]) -> f64 {
        libm::atan2(u[0] * v[1] - u[1] * v[0], u[0] * v[0] + u[1] * v[1])
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(
        out: &mut Vec<PathVerb>,
        from: [f64; 2],
        radii: [f64; 2],
        rotation: f64,
        large: bool,
        sweep: bool,
        to: [f64; 2],
    ) {
        if from == to {
            return;
        }
        let (mut rx, mut ry) = (radii[0].abs(), radii[1].abs());
        if rx == 0. || ry == 0. {
            out.push(PathVerb::Line { to });
            return;
        }
        let phi = rotation.to_radians();
        let (sin, cos) = (libm::sin(phi), libm::cos(phi));
        let dx = (from[0] - to[0]) / 2.;
        let dy = (from[1] - to[1]) / 2.;
        let x1 = cos * dx + sin * dy;
        let y1 = -sin * dx + cos * dy;
        let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
        if lambda > 1. {
            let s = libm::sqrt(lambda);
            rx *= s;
            ry *= s;
        }
        let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
        let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
        let mut coef = if den > 0. {
            libm::sqrt((num / den).max(0.))
        } else {
            0.
        };
        if large == sweep {
            coef = -coef;
        }
        let cxp = coef * rx * y1 / ry;
        let cyp = -coef * ry * x1 / rx;
        let cx = cos * cxp - sin * cyp + (from[0] + to[0]) / 2.;
        let cy = sin * cxp + cos * cyp + (from[1] + to[1]) / 2.;
        let start = angle([1., 0.], [(x1 - cxp) / rx, (y1 - cyp) / ry]);
        let mut delta = angle(
            [(x1 - cxp) / rx, (y1 - cyp) / ry],
            [(-x1 - cxp) / rx, (-y1 - cyp) / ry],
        );
        let tau = 2. * std::f64::consts::PI;
        if !sweep && delta > 0. {
            delta -= tau;
        } else if sweep && delta < 0. {
            delta += tau;
        }
        let segments = libm::ceil(delta.abs() / (tau / 4.) - 1e-9).max(1.);
        let step = delta / segments;
        let k = 4. / 3. * libm::tan(step / 4.);
        let map = |ux: f64, uy: f64| {
            [
                cx + rx * cos * ux - ry * sin * uy,
                cy + rx * sin * ux + ry * cos * uy,
            ]
        };
        for i in 0..segments as usize {
            let a = start + step * i as f64;
            let b = a + step;
            let (sa, ca) = (libm::sin(a), libm::cos(a));
            let (sb, cb) = (libm::sin(b), libm::cos(b));
            let end = if i + 1 == segments as usize {
                to
            } else {
                map(cb, sb)
            };
            out.push(PathVerb::Cubic {
                ctrl: [map(ca - k * sa, sa + k * ca), map(cb + k * sb, sb - k * cb)],
                to: end,
            });
        }
    }

    pub(super) fn parse(data: &str) -> Option<Vec<PathVerb>> {
        let mut lx = Lexer {
            bytes: data.as_bytes(),
            pos: 0,
        };
        let mut out = Vec::new();
        let mut current = [0.; 2];
        let mut start = [0.; 2];
        // 上一段的第二控制点（三次）或控制点（二次），供 S / T 反射。
        let mut last_cubic: Option<[f64; 2]> = None;
        let mut last_quad: Option<[f64; 2]> = None;
        let mut command = lx.command()?;
        if !matches!(command, b'M' | b'm') {
            return None;
        }
        loop {
            let relative = command.is_ascii_lowercase();
            let base = if relative { current } else { [0.; 2] };
            let point = |lx: &mut Lexer| -> Option<[f64; 2]> {
                let x = lx.number()?;
                let y = lx.number()?;
                Some([base[0] + x, base[1] + y])
            };
            let (cubic, quad) = match command.to_ascii_uppercase() {
                b'M' => {
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Move { to });
                    current = to;
                    start = to;
                    // 移动后的隐式坐标对按直线处理。
                    command = if relative { b'l' } else { b'L' };
                    if lx.at_number() {
                        continue;
                    }
                    (None, None)
                }
                b'L' => {
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Line { to });
                    current = to;
                    (None, None)
                }
                b'H' => {
                    let x = lx.number()? + if relative { current[0] } else { 0. };
                    current = [x, current[1]];
                    out.push(PathVerb::Line { to: current });
                    (None, None)
                }
                b'V' => {
                    let y = lx.number()? + if relative { current[1] } else { 0. };
                    current = [current[0], y];
                    out.push(PathVerb::Line { to: current });
                    (None, None)
                }
                b'C' => {
                    let a = point(&mut lx)?;
                    let b = point(&mut lx)?;
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Cubic { ctrl: [a, b], to });
                    current = to;
                    (Some(b), None)
                }
                b'S' => {
                    let a = last_cubic.map_or(current, |c| {
                        [2. * current[0] - c[0], 2. * current[1] - c[1]]
                    });
                    let b = point(&mut lx)?;
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Cubic { ctrl: [a, b], to });
                    current = to;
                    (Some(b), None)
                }
                b'Q' => {
                    let ctrl = point(&mut lx)?;
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Quad { ctrl, to });
                    current = to;
                    (None, Some(ctrl))
                }
                b'T' => {
                    let ctrl = last_quad.map_or(current, |c| {
                        [2. * current[0] - c[0], 2. * current[1] - c[1]]
                    });
                    let to = point(&mut lx)?;
                    out.push(PathVerb::Quad { ctrl, to });
                    current = to;
                    (None, Some(ctrl))
                }
                b'A' => {
                    let rx = lx.number()?;
                    let ry = lx.number()?;
                    let rotation = lx.number()?;
                    let large = lx.flag()?;
                    let sweep = lx.flag()?;
                    let to = point(&mut lx)?;
                    arc(&mut out, current, [rx, ry], rotation, large, sweep, to);
                    current = to;
                    (None, None)
                }
                b'Z' => {
                    out.push(PathVerb::Close);
                    current = start;
                    (None, None)
                }
                _ => return None,
            };
            last_cubic = cubic;
            last_quad = quad;
            // 同一命令可以重复跟多组参数；Z 之后必须是新命令。
            if !command.eq_ignore_ascii_case(&b'Z') && lx.at_number() {
                continue;
            }
            lx.skip();
            if lx.pos >= lx.bytes.len() {
                break;
            }
            command = lx.command()?;
        }
        Some(out)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn relative_and_smooth_commands_become_absolute() {
            let verbs = parse("m10 10 h20 v20 s-10 10 -20 0 z").unwrap();
            assert_eq!(verbs[0], PathVerb::Move { to: [10., 10.] });
            assert_eq!(verbs[1], PathVerb::Line { to: [30., 10.] });
            assert_eq!(verbs[2], PathVerb::Line { to: [30., 30.] });
            assert_eq!(
                verbs[3],
                PathVerb::Cubic {
                    ctrl: [[30., 30.], [20., 40.]],
                    to: [10., 30.]
                }
            );
            assert_eq!(verbs[4], PathVerb::Close);
            assert!(parse("L0 0").is_none());
        }

        #[test]
        fn arc_flags_may_touch_numbers_and_end_exactly() {
            let verbs = parse("M0 0A10 10 0 1110 0").unwrap();
            let Some(PathVerb::Cubic { to, .. }) = verbs.last() else {
                panic!("圆弧应展开为三次曲线");
            };
            assert_eq!(*to, [10., 0.]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 390.,
            viewport_h: 844.,
            percent_base: None,
        }
    }

    #[test]
    fn shapes_and_boxes_parse_in_either_order() {
        let a = parse("circle(40% at left top) padding-box", ctx()).unwrap();
        let b = parse("padding-box circle(40% at left top)", ctx()).unwrap();
        assert_eq!(a, b);
        assert!(parse("circle(-1px)", ctx()).is_none());
        assert!(parse("border-box content-box", ctx()).is_none());
        assert_eq!(parse("none", ctx()), Some(None));
        assert!(parse("polygon(evenodd, 0 0, 100% 0, 50% 100%)", ctx()).is_some());
        assert!(parse("path('M0 0 L10 0 L5 10 Z')", ctx()).is_some());
        assert!(parse("ellipse(closest-side farthest-side at 20px 30%)", ctx()).is_some());
        assert!(parse("inset(10px 5% round 4px / 2px)", ctx()).is_some());
    }

    #[test]
    fn at_position_uses_the_shared_position_grammar() {
        let Some(Some(ClipPath {
            shape: Some(Shape::Circle { at, .. }),
            ..
        })) = parse("circle(10px at right 10px bottom 20%)", ctx())
        else {
            panic!("四值 at 应合法");
        };
        assert_eq!((at.x.resolve(100.), at.y.resolve(50.)), (90., 40.));
        // CfT 158：基本形状的 `at` 只接受 `<position>`，三值写法与同轴关键字非法。
        assert!(parse("circle(10px at right 10px bottom)", ctx()).is_none());
        assert!(parse("ellipse(1px 2px at left top 10px)", ctx()).is_none());
        assert!(parse("circle(at top 10px)", ctx()).is_none());
        assert!(parse("circle(at left right)", ctx()).is_none());
    }
}
