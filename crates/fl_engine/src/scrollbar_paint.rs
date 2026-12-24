//! CSS Scrollbars 1。按终排的客户区和可滚动区求滑块，单独绘制，不反向改变排版。
//! 视口滚动条固定在画布上。元素滚动条与边框共用变换、裁剪、效果和层叠次序。
use super::{
    scroll_offset::ScrollOutcome, stacking, BoxScale, LayoutContext, NodeId, Rect, Scene,
    ScrollbarTheme,
};
use crate::frame::Command;
use crate::style::{ComputedStyle, Direction, Overflow, WritingMode};

#[derive(Debug)]
pub(super) struct Bars {
    colors: [[u8; 4]; 2],
    // 按 x、y 存放。坐标均相对于边框内缘，以变换之前的 CSS 像素为单位。
    rails: [Option<Rail>; 2],
}

#[derive(Debug)]
struct Rail {
    track: Rect,
    thumb: Rect,
}

struct Port {
    size: [f64; 2],
    // 经典滚动条与稳定槽占用的空间。覆盖式滚动条不从客户区扣除。
    strut: [f64; 4],
    range: [[f64; 2]; 2],
    offset: [f64; 2],
    overflow: [Overflow; 2],
    left: bool,
}

impl Port {
    fn rails(&self, thickness: f64) -> [Option<Rail>; 2] {
        let visible = |axis: usize| match self.overflow[axis] {
            Overflow::Scroll => true,
            Overflow::Auto => self.range[axis][1] > self.range[axis][0],
            _ => false,
        };
        let [w, h] = self.size;
        let x = if visible(1) { thickness.min(w) } else { 0. };
        let y = if visible(0) { thickness.min(h) } else { 0. };
        let [t, r, b, l] = self.strut;
        let horizontal = Rect {
            x: if self.left { x } else { 0. },
            y: h - y,
            width: w - x,
            height: y,
        };
        let vertical = Rect {
            x: if self.left { 0. } else { w - x },
            y: 0.,
            width: x,
            height: h - y,
        };
        [
            self.rail(0, horizontal, w - l - r),
            self.rail(1, vertical, h - t - b),
        ]
    }

    fn rail(&self, axis: usize, track: Rect, client: f64) -> Option<Rail> {
        if track.width <= 0. || track.height <= 0. || client <= 0. {
            return None;
        }
        let [start, end] = self.range[axis];
        let distance = (end - start).max(0.);
        let length = [track.width, track.height][axis];
        // 对 RTL 与 vertical-rl 一样使用物理区间 [min,max]，零点不一定在左上。
        let fraction = if distance == 0. {
            0.
        } else {
            ((self.offset[axis] - start) / distance).clamp(0., 1.)
        };
        let size = (length * client / (client + distance)).clamp(1_f64.min(length), length);
        let pos = (length - size) * fraction;
        let thumb = if axis == 0 {
            Rect {
                x: track.x + pos,
                width: size,
                ..track
            }
        } else {
            Rect {
                y: track.y + pos,
                height: size,
                ..track
            }
        };
        Some(Rail { track, thumb })
    }
}

fn palette(style: &ComputedStyle, theme: ScrollbarTheme) -> Option<[[u8; 4]; 2]> {
    if !style.visibility.paints() {
        return None;
    }
    match style.used_scrollbar_colors() {
        Some([[_, _, _, 0], [_, _, _, 0]]) => None,
        Some(pair) => Some(pair),
        // 自动配色在经典常显主题下由 UA 决定。覆盖式自动条交给宿主手势层。
        None if theme == ScrollbarTheme::Classic => {
            if style.dark_color_scheme() {
                Some([[159, 159, 159, 255], [43, 43, 43, 255]])
            } else {
                Some([[139, 139, 139, 255], [241, 241, 241, 255]])
            }
        }
        None => None,
    }
}

impl Bars {
    fn new(port: Port, style: &ComputedStyle, theme: ScrollbarTheme) -> Option<Self> {
        let colors = palette(style, theme)?;
        let rails = port.rails(style.overflow_ext.scrollbar_width.classic_thickness());
        rails
            .iter()
            .any(Option::is_some)
            .then_some(Self { colors, rails })
    }

    fn paint(&self, scene: &mut Scene, area: Rect, scale: [f64; 2], transformed: bool) {
        let [sx, sy] = scale;
        let paint = |scene: &mut Scene, local: Rect, color: [u8; 4]| {
            if color[3] == 0 {
                return;
            }
            let x = local.x * sx;
            let y = local.y * sy;
            let width = local.width * sx.abs();
            let height = local.height * sy.abs();
            let rect = Rect {
                x: area.x + x + if sx < 0. { area.width - width } else { 0. },
                y: area.y + y + if sy < 0. { area.height - height } else { 0. },
                width,
                height,
            };
            scene.background_item(rect, [[0.; 2]; 4], color, transformed);
        };
        for rail in self.rails.iter().flatten() {
            paint(scene, rail.track, self.colors[1]);
            paint(scene, rail.thumb, self.colors[0]);
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn prepare_bars(
        &mut self,
        root: NodeId,
        mode: WritingMode,
        scroll: &ScrollOutcome,
        host: bool,
    ) {
        let theme = self.overflow.theme;
        if !host && theme == ScrollbarTheme::HiddenClassic {
            return;
        }
        for (&id, &range) in &scroll.ranges {
            let style = self.style(id);
            let Some(rect) = self.box_rects.get(&id) else {
                continue;
            };
            let [t, r, b, l] = style.border_width;
            let port = Port {
                size: [rect.width - l - r, rect.height - t - b],
                strut: scroll.scrollbars.get(&id).copied().unwrap_or_default(),
                range,
                offset: scroll.offsets.get(&id).copied().unwrap_or_default(),
                overflow: [style.overflow_x, style.overflow_y],
                left: !style.writing_mode.is_vertical() && style.direction == Direction::Rtl,
            };
            if let Some(bars) = Bars::new(port, style, theme) {
                self.overflow.bars.insert(id, bars);
            }
        }
        self.overflow.viewport_bars = self.viewport_bars(root, mode, scroll);
    }

    fn viewport_bars(
        &self,
        root: NodeId,
        mode: WritingMode,
        scroll: &ScrollOutcome,
    ) -> Option<Bars> {
        let style = self.style(root);
        let body = crate::scroll_context::body(self.dom, root).and_then(|id| self.styles.get(&id));
        let overflow = if crate::scroll_context::propagates(style) {
            body.unwrap_or(style)
        } else {
            style
        };
        // overflow 可从 body 传播，颜色与粗细只能取根元素（CSS Scrollbars 1 §2、§3）。
        let axis = |v: Overflow| {
            if v == Overflow::Visible {
                Overflow::Auto
            } else {
                v
            }
        };
        let port = Port {
            size: [self.viewport_width, self.viewport_height],
            strut: [0.; 4],
            range: scroll.viewport_range,
            offset: scroll.viewport_offset,
            overflow: [axis(overflow.overflow_x), axis(overflow.overflow_y)],
            left: !mode.is_vertical() && body.unwrap_or(style).direction == Direction::Rtl,
        };
        Bars::new(port, style, self.overflow.theme)
    }

    pub(super) fn paint_bars(&self, id: NodeId, scene: &mut Scene, scale: BoxScale) {
        let Some(bars) = self.overflow.bars.get(&id) else {
            return;
        };
        let Some(clip) = self.overflow_clip(id, scale) else {
            return;
        };
        let area = clip.rect;
        scene.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(clip),
            fold: false,
            transformed: scale.active,
        });
        bars.paint(scene, area, scale.factors(), scale.active);
        stacking::pop_clip(scene);
    }

    pub(super) fn paint_viewport_bars(&self, scene: &mut Scene) {
        if let Some(bars) = &self.overflow.viewport_bars {
            let area = Rect {
                x: 0.,
                y: 0.,
                width: self.viewport_width,
                height: self.viewport_height,
            };
            bars.paint(scene, area, [1., 1.], false);
        }
    }
}
