//! 滚动偏移作用在局部坐标内。先将目标投影回滚动口，平移后再映射给下一层。
//! 可见区域按滚动口四条边裁切，不能把旋转包围盒四角的空白算进去。
use crate::fragments::Rect;
use crate::style::{transform_style::Transform3d, ComputedStyle, LengthPercentage};
use crate::transform3d::{
    projective_inverse, projective_map_point, projective_rect_bounds, Matrix4, Projective,
};
use fl_script::scroll_view::{Context, Offset, Plane, Port};
use fl_script::LayoutRect;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) struct Transform {
    spec: Box<Transform3d>,
    origin: [LengthPercentage; 2],
    inset: [f64; 4],
}

impl Transform {
    pub(super) fn from_style(s: &ComputedStyle) -> Option<Self> {
        let spec = s
            .transform3d()
            .filter(|t| t.has_transform() || t.perspective.is_some())?;
        Some(Self {
            spec: Box::new(spec.clone()),
            origin: s.transform_origin.clone(),
            inset: std::array::from_fn(|i| s.border_width[i] + s.padding[i]),
        })
    }
    fn resolve(&self, b: LayoutRect) -> Local {
        let border = rect(b);
        let [t, r, bt, l] = self.inset;
        let content = Rect {
            x: border.x + l,
            y: border.y + t,
            width: (border.width - l - r).max(0.),
            height: (border.height - t - bt).max(0.),
        };
        Local {
            matrix: self.spec.matrix(&self.origin, border, content),
            perspective: self.spec.child_perspective(border),
            preserve: self.spec.preserve_3d,
        }
    }
}

fn rect(b: LayoutRect) -> Rect {
    Rect {
        x: b.x,
        y: b.y,
        width: b.width,
        height: b.height,
    }
}
fn layout(r: Rect) -> LayoutRect {
    LayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

struct Local {
    matrix: Matrix4,
    perspective: Option<Matrix4>,
    preserve: bool,
}

#[derive(Default)]
pub(crate) struct Planes(BTreeMap<String, Local>);

impl Planes {
    pub(super) fn record(&mut self, path: &str, transform: &Transform, border: LayoutRect) {
        self.0.insert(path.into(), transform.resolve(border));
    }
    fn combined(&self, path: &str) -> Matrix4 {
        let mut matrix = Matrix4::IDENTITY;
        let mut current = path;
        loop {
            if let Some(local) = self.0.get(current) {
                if current != path {
                    if let Some(p) = local.perspective {
                        matrix = p.mul(&matrix);
                    }
                    if !local.preserve {
                        matrix = matrix.flatten();
                    }
                }
                matrix = local.matrix.mul(&matrix);
            } else if current != path {
                matrix = matrix.flatten();
            }
            if current.is_empty() {
                break;
            }
            current = current.rsplit_once('/').map_or("", |p| p.0);
        }
        matrix
    }
    pub(crate) fn bind(self, context: &mut Context) {
        if self.0.is_empty() {
            return;
        }
        for (path, element) in &context.elements {
            if element.port.is_none() {
                continue;
            }
            let m = self.combined(path);
            if m.is_identity() {
                continue;
            }
            let view = m.projective();
            context.planes.insert(
                path.clone(),
                Arc::new(Projection {
                    view,
                    inverse: projective_inverse(&view),
                }),
            );
        }
    }
}

#[derive(Debug)]
struct Projection {
    view: Projective,
    inverse: Option<Projective>,
}

fn clip_side(points: Vec<Offset>, axis: usize, edge: f64, lower: bool) -> Vec<Offset> {
    let inside = |p: Offset| {
        if lower {
            p[axis] >= edge
        } else {
            p[axis] <= edge
        }
    };
    let Some(mut a) = points.last().copied() else {
        return points;
    };
    let mut out = Vec::with_capacity(points.len() + 1);
    for b in points {
        if inside(a) != inside(b) {
            let ratio = (edge - a[axis]) / (b[axis] - a[axis]);
            let mut p = a;
            p[axis] = edge;
            let j = 1 - axis;
            p[j] = a[j] + ratio * (b[j] - a[j]);
            out.push(p);
        }
        if inside(b) {
            out.push(b);
        }
        a = b;
    }
    out
}

fn bounds(points: &[Offset], matrix: &Projective) -> Option<LayoutRect> {
    // 顶点只在裁剪边上相切时，斜线的轴对齐包围盒仍可能有面积。
    let [x, y] = *points.first()?;
    if !points[1..]
        .windows(2)
        .any(|w| (w[0][0] - x) * (w[1][1] - y) != (w[0][1] - y) * (w[1][0] - x))
    {
        return None;
    }
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for &[x, y] in points {
        let p = projective_map_point(matrix, x, y)?;
        for axis in 0..2 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    (min[0] < max[0] && min[1] < max[1]).then_some(LayoutRect {
        x: min[0],
        y: min[1],
        width: max[0] - min[0],
        height: max[1] - min[1],
    })
}

impl Plane for Projection {
    fn to_local(&self, b: LayoutRect) -> Option<LayoutRect> {
        projective_rect_bounds(self.inverse.as_ref()?, rect(b)).map(layout)
    }
    fn to_view(&self, b: LayoutRect) -> Option<LayoutRect> {
        projective_rect_bounds(&self.view, rect(b)).map(layout)
    }
    fn clip(&self, b: LayoutRect, port: Port) -> Option<LayoutRect> {
        let inverse = self.inverse.as_ref()?;
        let (l, t, r, bt) = (b.x, b.y, b.x + b.width, b.y + b.height);
        let mut points = [[l, t], [r, t], [r, bt], [l, bt]]
            .into_iter()
            .map(|[x, y]| projective_map_point(inverse, x, y))
            .collect::<Option<Vec<_>>>()?;
        let client = port.rect;
        for (i, edge, size) in [(0, client.x, client.width), (1, client.y, client.height)] {
            if port.clip[i] {
                points = clip_side(points, i, edge, true);
                points = clip_side(points, i, edge + size, false);
            }
        }
        bounds(&points, &self.view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(m: Matrix4) -> Projection {
        let view = m.projective();
        Projection {
            view,
            inverse: projective_inverse(&view),
        }
    }

    fn area(x: f64, y: f64, width: f64, height: f64) -> LayoutRect {
        LayoutRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn rotated_clip_excludes_empty_corners_and_clips_partial_glyphs() {
        // 单位正方形映成顶点在 (0,0)、(10,10)、(0,20)、(-10,10) 的菱形。
        let p = plane(Matrix4::affine(1., 1., -1., 1., 0., 0.));
        let port = Port {
            rect: area(0., 0., 10., 10.),
            clip: [true; 2],
            ..Default::default()
        };
        assert!(p.clip(area(7., 1., 2., 2.), port).is_none());
        assert!(p.clip(area(5., 3., 2., 2.), port).is_none());
        assert_eq!(
            p.clip(area(6., 3., 2., 4.), port),
            Some(area(6., 6., 1., 1.))
        );
        assert_eq!(
            p.clip(area(-2., 8., 4., 4.), port),
            Some(area(-2., 8., 4., 4.))
        );
        let one = Port {
            clip: [true, false],
            ..port
        };
        assert_eq!(
            p.clip(area(7., 1., 2., 2.), one),
            Some(area(7., 1., 2., 2.))
        );
    }

    #[test]
    fn singular_scrollports_have_no_visible_inverse() {
        let p = plane(Matrix4::scaling(0., 1., 1.));
        let b = area(0., 0., 10., 10.);
        assert!(p.to_local(b).is_none());
        assert!(p
            .clip(
                b,
                Port {
                    rect: b,
                    clip: [true; 2],
                    ..Default::default()
                }
            )
            .is_none());
    }
}
