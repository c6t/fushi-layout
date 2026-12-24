//! 资源到达后按同一字素中心补偿滚动。各层分别保存相对客户区的位置，
//! 内层已吸收的位移不能在外层重算。以点做射影映射，避免反复取包围盒而放大目标。
use super::{Context, Layer, LayoutRect, Movement, Offset};
use std::collections::BTreeMap;

/// 键为滚动口的元素路径。只在同一份 DOM 的前后两次排版间有效。
#[derive(Debug, Default)]
pub struct Pin(BTreeMap<String, Offset>);

impl Pin {
    /// 没有需要移动的祖先时保留滚动原点。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn center(rect: LayoutRect) -> LayoutRect {
    LayoutRect {
        x: rect.x + rect.width * 0.5,
        y: rect.y + rect.height * 0.5,
        ..Default::default()
    }
}

impl Layer<'_> {
    fn local(&self, point: LayoutRect) -> Option<LayoutRect> {
        let Some(plane) = self.plane else {
            return Some(point);
        };
        Some(self.translate(plane.to_local(self.translate(point, -1.))?, 1.))
    }

    fn relative(&self, local: LayoutRect) -> Offset {
        [local.x - self.port.rect.x, local.y - self.port.rect.y]
    }

    fn compensate(&self, point: &mut LayoutRect, old: Offset) -> Option<Offset> {
        let mut local = self.local(*point)?;
        let delta = self.relative(local);
        let mut offset = self.port.offset;
        for (axis, value) in offset.iter_mut().enumerate() {
            let [lo, hi] = self.port.range[axis];
            let candidate = *value + (delta[axis] - old[axis]);
            if lo > hi || !candidate.is_finite() {
                return None;
            }
            *value = candidate.clamp(lo, hi);
        }
        if offset != self.port.offset {
            local.x += self.port.offset[0] - offset[0];
            local.y += self.port.offset[1] - offset[1];
            *point = match self.plane {
                Some(plane) => self.translate(plane.to_view(self.translate(local, -1.))?, 1.),
                None => local,
            };
        }
        Some(offset)
    }
}

impl Context {
    /// 自动选点时跳过还在原点的滚动口，避免首次打开章节就把新图滚出屏幕。
    /// 用户明确指定字素时可以要求原点也参与补偿。
    pub fn pin(
        &self,
        path: &str,
        rect: LayoutRect,
        offset: Offset,
        include_origin: bool,
    ) -> Option<Pin> {
        let mut pin = Pin::default();
        for (key, layer) in self.ports(path, offset, true) {
            if layer.port.scrollable && (include_origin || layer.port.offset != [0.; 2]) {
                let point = layer.local(center(rect))?;
                pin.0.insert(key.to_owned(), layer.relative(point));
            }
        }
        Some(pin)
    }

    /// 对新布局求实际可以补偿的偏移。无逆变换则整次失败，不能只挪动部分祖先。
    pub fn compensate(
        &self,
        path: &str,
        rect: LayoutRect,
        offset: Offset,
        pin: &Pin,
    ) -> Option<Movement> {
        let mut point = center(rect);
        let mut result = Movement::default();
        for (key, layer) in self.ports(path, offset, true) {
            if !layer.port.scrollable {
                continue;
            }
            let Some(old) = pin.0.get(key) else { continue };
            let to = layer.compensate(&mut point, *old)?;
            if to != layer.port.offset {
                result.push(key, to);
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scroll_view::{Element, Port};

    fn chain(x: f64, inner: f64, outer: f64) -> Context {
        let port = Port {
            scrollable: true,
            range: [[-300., 0.], [0., 0.]],
            offset: [outer, 0.],
            ..Default::default()
        };
        let container = Port {
            rect: LayoutRect {
                x,
                ..Default::default()
            },
            offset: [inner, 0.],
            ..port
        };
        Context {
            viewport: port,
            elements: [(
                "/1".into(),
                Element {
                    port: Some(container),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }
    }
    fn sample(x: f64) -> LayoutRect {
        LayoutRect {
            x,
            y: 4.,
            width: 12.,
            height: 10.,
        }
    }

    #[test]
    fn nested_compensation_passes_only_the_clamped_remainder_outward() {
        let old = chain(45., -240., -15.);
        // 视口在初始排版后又向左滚动了 5.25px，客户区已移动到 50.25。
        let pin = old.pin("/1/0", sample(60.25), [-20.25, 0.], false).unwrap();
        let new = chain(30., -240., -20.25);
        let moved = new
            .compensate("/1/0", sample(-40.), [-20.25, 0.], &pin)
            .unwrap();
        assert_eq!(moved.elements, [("/1".into(), [-300., 0.])]);
        assert_eq!(moved.viewport, Some([-60.5, 0.]));
    }

    #[test]
    fn automatic_pin_keeps_origin_unless_explicit() {
        let c = chain(0., 0., 0.);
        for forced in [false, true] {
            let pin = c.pin("/2", sample(50.), [0.; 2], forced).unwrap();
            let plan = c.compensate("/2", sample(15.), [0.; 2], &pin).unwrap();
            assert_eq!(plan.viewport, forced.then_some([-35., 0.]));
        }
    }
}
