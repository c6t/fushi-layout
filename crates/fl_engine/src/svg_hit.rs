//! SVG 2 §15.6。绘制和命中共用解析后的路径、变换、画笔和裁剪。
//! clipPath 内部取并，嵌套裁剪取交，mask / filter 的像素透明度不限制点击。
use super::{node_id, Serializer};
use crate::{
    dom::NodeId,
    fragments::Rect,
    frame::{FillRule, PathVerb},
    transform3d::{contour, path_contains, projective_mul, HitMap, Projective},
};
use resvg::usvg;
use std::sync::Arc;
use tiny_skia::{Path, PathSegment, PathStroker, Point, Stroke, Transform};

type Shape = Arc<Mask>;

#[derive(Debug)]
pub(crate) enum Mask {
    Path {
        rule: FillRule,
        verbs: Vec<PathVerb>,
        curve: kurbo::BezPath,
        bounds: tiny_skia::Rect,
    },
    Box {
        rect: [f64; 4],
        inverse: Projective,
    },
    Union(Vec<Shape>),
    Intersection(Shape, Shape),
}

impl Mask {
    pub(crate) fn contains(&self, point: [f64; 2]) -> bool {
        let [x, y] = point;
        match self {
            Self::Path {
                rule,
                curve,
                bounds,
                ..
            } => {
                x >= bounds.left() as f64
                    && x <= bounds.right() as f64
                    && y >= bounds.top() as f64
                    && y <= bounds.bottom() as f64
                    && closed_area(curve, *rule, point)
            }
            Self::Box {
                rect: [l, t, r, b],
                inverse: m,
            } => {
                let a = x * m[0] + y * m[1] + m[2];
                let b0 = x * m[3] + y * m[4] + m[5];
                a >= *l && a <= *r && b0 >= *t && b0 <= *b
            }
            Self::Union(items) => items.iter().any(|child| child.contains(point)),
            Self::Intersection(a, b) => a.contains(point) && b.contains(point),
        }
    }
}

// winding 对扫描线的起止端采用半开区间。SVG 的命中还包含有效填充的边缘。
// 只有点落在实际曲线上才检查其邻域的绕数，避免把透明孔、重合抵消的边或
// 没有任何面积的开放线段判为命中。坐标分辨率由路径本身的浮点精度决定。
fn closed_area(curve: &kurbo::BezPath, rule: FillRule, p: [f64; 2]) -> bool {
    use kurbo::{ParamCurveNearest, Shape as _};
    if path_contains(curve, rule, p) {
        return true;
    }
    let [x, y] = p;
    let pt = kurbo::Point::new(x, y);
    let on_edge = curve.segments().any(|seg| {
        let r = seg.bounding_box();
        if x < r.x0 || y < r.y0 || x > r.x1 || y > r.y1 {
            return false;
        }
        let q = seg.nearest(pt, f32::EPSILON as f64);
        let tolerance = x.abs().max(y.abs()).max(r.width()).max(r.height()) * f64::EPSILON * 8.;
        q.distance_sq <= tolerance * tolerance
    });
    if !on_edge {
        return false;
    }
    neighbours(x).into_iter().any(|a| {
        neighbours(y)
            .into_iter()
            .any(|b| path_contains(curve, rule, [a, b]))
    })
}

fn neighbours(coordinate: f64) -> [f64; 3] {
    let adjacent = |direction: f32| {
        let candidate = libm::nextafterf(coordinate as f32, direction);
        if candidate.is_finite() {
            f64::from(candidate)
        } else {
            coordinate
        }
    };
    [
        adjacent(f32::NEG_INFINITY),
        coordinate,
        adjacent(f32::INFINITY),
    ]
}

fn union(mut items: Vec<Shape>) -> Shape {
    if items.len() == 1 {
        return items.pop().unwrap();
    }
    Arc::new(Mask::Union(items))
}

fn clipped(shape: Shape, clip: Option<&Shape>) -> Shape {
    match clip {
        None => shape,
        Some(c) => Arc::new(Mask::Intersection(c.clone(), shape)),
    }
}

fn point(p: Point) -> [f64; 2] {
    [p.x as f64, p.y as f64]
}

fn verb(segment: PathSegment) -> PathVerb {
    match segment {
        PathSegment::MoveTo(p) => PathVerb::Move { to: point(p) },
        PathSegment::LineTo(p) => PathVerb::Line { to: point(p) },
        PathSegment::QuadTo(a, b) => PathVerb::Quad {
            ctrl: point(a),
            to: point(b),
        },
        PathSegment::CubicTo(a, b, c) => PathVerb::Cubic {
            ctrl: [point(a), point(b)],
            to: point(c),
        },
        PathSegment::Close => PathVerb::Close,
    }
}

fn area(path: Path, rule: usvg::FillRule) -> Shape {
    let rule = match rule {
        usvg::FillRule::EvenOdd => FillRule::Evenodd,
        usvg::FillRule::NonZero => FillRule::Nonzero,
    };
    let verbs: Vec<_> = path.segments().map(verb).collect();
    Arc::new(Mask::Path {
        rule,
        curve: contour(&verbs),
        verbs,
        bounds: path.bounds(),
    })
}

fn object_box(rect: usvg::Rect, transform: Transform) -> Option<Shape> {
    let m = transform.invert()?;
    let inverse = [
        m.sx as f64,
        m.kx as f64,
        m.tx as f64,
        m.ky as f64,
        m.sy as f64,
        m.ty as f64,
        0.,
        0.,
        1.,
    ];
    let rect = [rect.left(), rect.top(), rect.right(), rect.bottom()].map(f64::from);
    Some(Arc::new(Mask::Box { rect, inverse }))
}

// 虚线先沿中心线裁成笔段，再按端帽和接合方式展开。非缩放笔画用视口长度。
fn outline(
    path: &usvg::Path,
    mut pen: Stroke,
    non_scaling: bool,
    mut ts: Transform,
) -> Option<Shape> {
    let mut data = path.data().clone();
    if non_scaling {
        data = data.transform(ts)?;
        ts = Transform::identity();
    }
    let scale = PathStroker::compute_resolution_scale(&ts);
    if let Some(dash) = pen.dash.take() {
        data = data.dash(&dash, scale)?;
    }
    let stroke = data.stroke(&pen, scale)?.transform(ts)?;
    Some(area(stroke, usvg::FillRule::NonZero))
}

fn painted_path(path: &usvg::Path, ts: Transform) -> Option<Shape> {
    if path.hit_bounds() {
        return object_box(path.bounding_box(), ts);
    }
    let mut parts = Vec::new();
    if let Some(rule) = path.hit_fill() {
        if let Some(data) = path.data().clone().transform(ts) {
            parts.push(area(data, rule));
        }
    }
    if let Some((stroke, non_scaling)) = path.hit_stroke() {
        parts.extend(outline(path, stroke, non_scaling, ts));
    }
    (!parts.is_empty()).then(|| union(parts))
}

fn clip_children(group: &usvg::Group, m: Transform) -> Shape {
    let components = group.children().iter().filter_map(|node| match node {
        usvg::Node::Path(path) if path.is_visible() => {
            Some(area(path.data().clone().transform(m)?, path.fill()?.rule()))
        }
        usvg::Node::Group(child) => {
            let plane = m.pre_concat(child.transform());
            let clip = child.clip_path().map(|cp| clip_path(cp, plane));
            Some(clipped(clip_children(child, plane), clip.as_ref()))
        }
        _ => None,
    });
    union(components.collect())
}

fn clip_path(clip: &usvg::ClipPath, owner: Transform) -> Shape {
    let shape = clip_children(clip.root(), owner.pre_concat(clip.transform()));
    let outer = clip.clip_path().map(|cp| clip_path(cp, owner));
    clipped(shape, outer.as_ref())
}

pub(crate) struct Drawing {
    viewport: Rect,
    targets: Vec<(NodeId, Shape)>,
}

impl Drawing {
    pub(super) fn new(group: &usvg::Group, doc: &Serializer<'_>, viewport: Rect) -> Self {
        let mut out = Self {
            viewport,
            targets: Vec::new(),
        };
        out.collect(group, doc, Transform::identity(), None, None);
        out
    }

    fn collect(
        &mut self,
        group: &usvg::Group,
        doc: &Serializer<'_>,
        plane: Transform,
        instance: Option<NodeId>,
        parent_clip: Option<&Shape>,
    ) {
        let plane = plane.pre_concat(group.transform());
        let local = group
            .clip_path()
            .map(|cp| clipped(clip_path(cp, plane), parent_clip));
        let clip = local.as_ref().or(parent_clip);
        let id = node_id(group.id());
        let valid = |id: &NodeId| !doc.hidden.contains(id);
        if let Some(target) = instance.or(id.filter(valid)) {
            if let Some(shape) = group
                .hit_box()
                .and_then(|(r, m)| object_box(r, plane.pre_concat(m)))
            {
                self.targets.push((target, clipped(shape, clip)));
            }
        }
        // use 中的副本没有源 DOM 节点。事件穿过影子树时只返回最外层 use。
        let owner = instance.or_else(|| id.filter(|&n| doc.dom.tag_name(n) == Some("use")));
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => self.collect(g, doc, plane, owner, clip),
                usvg::Node::Path(p) => {
                    let Some(target) = owner.or_else(|| node_id(p.id()).filter(valid)) else {
                        continue;
                    };
                    if let Some(shape) = painted_path(p, plane) {
                        self.targets.push((target, clipped(shape, clip)));
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn append(
        &self,
        map: &mut HitMap,
        content: Rect,
        plane: &Projective,
        clips: &[(Projective, Rect)],
        source_len: usize,
    ) {
        let (w, h) = (self.viewport.width, self.viewport.height);
        let m = projective_mul(
            plane,
            &[
                content.width / w,
                0.,
                content.x,
                0.,
                content.height / h,
                content.y,
                0.,
                0.,
                1.,
            ],
        );
        let port = Rect {
            x: 0.,
            y: 0.,
            width: w,
            height: h,
        };
        for &(node, ref mask) in &self.targets {
            if node < source_len {
                map.push_region(node, port, &m, clips, Some(mask.clone()));
            }
        }
    }
}
