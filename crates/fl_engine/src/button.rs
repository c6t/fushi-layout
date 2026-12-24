//! HTML 按钮 UA 外观。原生主题使用自己的笔画宽度，CSS 边框盒仍由级联结果决定。
use super::{CascadedColor, ComputedStyle, DomTree, NodeId};
use crate::{fragments::Rect, frame::Scene};

impl DomTree {
    /// 判定表单元素是否禁用，包括外层 fieldset 和首个 legend 的例外。
    /// 该节点应属于当前文档，失效的节点不接受操作。
    pub fn form_control_disabled(&self, id: NodeId) -> bool {
        id >= self.nodes.len() || disabled(self, id)
    }
}

pub(super) fn disabled(dom: &DomTree, id: NodeId) -> bool {
    if dom.attr(id, "disabled").is_some() {
        return true;
    }
    let mut child = id;
    while let Some(parent) = dom.node(child).parent {
        if dom.tag_name(parent) == Some("fieldset") && dom.attr(parent, "disabled").is_some() {
            let legend = dom
                .node(parent)
                .children
                .iter()
                .copied()
                .find(|&c| dom.tag_name(c) == Some("legend"));
            if legend != Some(child) {
                return true;
            }
        }
        child = parent;
    }
    false
}

pub(super) fn autofocus(dom: &DomTree, id: NodeId) -> bool {
    dom.attr(id, "autofocus").is_some()
        && !disabled(dom, id)
        && !dom
            .nodes
            .iter()
            .take(id)
            .any(|n| dom.attr(n.id, "autofocus").is_some() && !disabled(dom, n.id))
}

fn gray(v: u8) -> [u8; 4] {
    [v, v, v, 255]
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Button {
    dark: bool,
    disabled: bool,
    native: bool,
    outset: bool,
    focus: bool,
}

impl Button {
    pub(super) fn init<'a>(
        style: &mut ComputedStyle,
        dom: &DomTree,
        id: NodeId,
        author: impl Iterator<Item = (&'a str, &'a str)>,
    ) {
        let dark = style.dark_scheme;
        let disabled = disabled(dom, id);
        let mut native = true;
        let mut outset = true;
        let mut focus = autofocus(dom, id);
        for (key, value) in author {
            // 背景、边框与阴影由作者接手后使用普通盒绘制；文字、尺寸等声明不取消主题。
            if matches!(key, "border" | "border-style") {
                outset = value
                    .split_ascii_whitespace()
                    .any(|part| part.eq_ignore_ascii_case("outset"));
            } else if matches!(
                key,
                "border-top" | "border-right" | "border-bottom" | "border-left"
            ) || (key.starts_with("border-") && key.ends_with("-style"))
            {
                outset = false;
            }
            match key {
                "outline" | "outline-style" if matches!(value.trim(), "0" | "none") => {
                    focus = false
                }
                "background" | "background-color" | "background-image" | "box-shadow"
                | "border" => native = false,
                _ if key.starts_with("border-")
                    && !matches!(key, "border-collapse" | "border-spacing") =>
                {
                    native = false
                }
                _ => {}
            }
        }
        let button = Self {
            dark,
            disabled,
            focus,
            native: native && style.appearance != "none",
            outset,
        };
        style.button = Some(button);
        style.color = match (dark, disabled) {
            (true, true) => [255, 255, 255, 77],
            (false, true) => [16, 16, 16, 77],
            (true, false) => gray(255),
            (false, false) => gray(0),
        };
        style.background_paint = CascadedColor::Absolute(match (dark, disabled) {
            (true, true) => [19, 1, 1, 77],
            (false, true) => [239, 239, 239, 77],
            (true, false) => gray(107),
            (false, false) => gray(240),
        });
    }
    pub(super) fn border(self, style: &mut ComputedStyle) {
        let color = match (self.dark, self.disabled) {
            (true, true) => [195, 195, 195, 77],
            (false, true) => [118, 118, 118, 77],
            (true, false) => gray(255),
            (false, false) => gray(0),
        };
        style.border_paint = [CascadedColor::Absolute(color); 4];
    }
    pub(crate) fn edge_colors(self, style: &ComputedStyle) -> [[u8; 4]; 4] {
        if !self.outset {
            return style.border_colors();
        }
        // 立体边框没有指定颜色时用常规浅灰基色；UA 颜色和显式值仍取各自的色值。
        std::array::from_fn(|i| shade(style.border_paint[i].resolve(gray(238)), i == 1 || i == 2))
    }
    /// 交给帧的四条边。立体按钮边框已按 UA 基色改色，按实线交给帧；其余沿用元素样式。
    pub(crate) fn edges(self, style: &ComputedStyle) -> [crate::frame::BorderEdge; 4] {
        if !self.outset {
            return style.border_edges();
        }
        self.edge_colors(style).map(crate::frame::BorderEdge::solid)
    }
    pub(crate) fn native(self) -> bool {
        self.native
    }
    pub(crate) fn paint(self, scene: &mut Scene, rect: Rect) {
        if rect.width <= 0. || rect.height <= 0. {
            return;
        }
        // 控件主题绘制接收向整 CSS 像素取整的边界，不能把未取整的宽度直接乘以 DPR。
        let x = rect.x.round();
        let y = rect.y.round();
        let rect = Rect {
            x,
            y,
            width: (rect.x + rect.width).round() - x,
            height: (rect.y + rect.height).round() - y,
        };
        let inset = |amount: f64| Rect {
            x: rect.x + amount,
            y: rect.y + amount,
            width: rect.width - amount * 2.,
            height: rect.height - amount * 2.,
        };
        if self.native {
            // 默认按钮的 1px 线条在内缩半像素的圆角路径上居中。
            let (fill, border) = match (self.dark, self.disabled) {
                (false, false) => (gray(239), gray(118)),
                (true, false) => (gray(107), gray(107)),
                (false, true) => ([217, 217, 217, 112], [118, 118, 118, 77]),
                (true, true) => (gray(54), gray(54)),
            };
            // 原生主题在空间不足以放下两侧圆角和笔画时退为实心矩形。
            if rect.width < 5. || rect.height < 5. {
                scene.box_item(rect, [[0.; 2]; 4], None, fill);
            } else {
                scene.box_item(inset(0.5), [[2.; 2]; 4], None, fill);
                scene.box_item(rect, [[2.5; 2]; 4], Some([1.; 4]), border);
            }
        }
        if self.focus {
            if self.dark {
                scene.box_item(inset(-1.), [[4.; 2]; 4], Some([1.; 4]), gray(16));
            }
            scene.box_item(
                rect,
                [[3.; 2]; 4],
                Some([2.; 4]),
                gray(if self.dark { 238 } else { 16 }),
            );
        }
    }
}

// 普通 CSS 盒的 inset / outset 也用它（style.rs border_colors）。按相对亮度决定每侧对比度，保持颜色比例及透明度。
// https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/paint/box_border_painter.cc#L1051-L1069
// https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/platform/graphics/color.cc#L1187-L1228
pub(super) fn shade(color: [u8; 4], shadow: bool) -> [u8; 4] {
    let linear = |v: u8| {
        let c = f32::from(v) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            libm::powf((c + 0.055) / 1.055, 2.4)
        }
    };
    let y = 0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2]);
    let adjust = |[r, g, b, a]: [u8; 4], delta: f32| {
        let peak = f32::from(r.max(g).max(b)) / 255.;
        if peak == 0. {
            return [84, 84, 84, a];
        }
        let factor = (peak + delta).clamp(0., 1.) / peak;
        let scale = f32::from_bits(256.0_f32.to_bits() - 1);
        let channel = |v: u8| ((f32::from(v) / 255.) * factor * scale) as u8;
        [channel(r), channel(g), channel(b), a]
    };
    if y <= linear(32) {
        let low = adjust(color, 0.33);
        if shadow {
            low
        } else {
            adjust(low, 0.33)
        }
    } else if shadow {
        adjust(color, -0.33)
    } else if y > linear(235) {
        color
    } else {
        adjust(color, 0.33)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outset_preserves_opacity_and_contrast() {
        assert_eq!(shade(gray(0), false), gray(168));
        assert_eq!(shade(gray(0), true), gray(84));
        assert_eq!(shade(gray(255), false), gray(255));
        assert_eq!(shade(gray(255), true), gray(171));
        assert_eq!(shade([118, 118, 118, 77], false), [202, 202, 202, 77]);
        assert_eq!(shade([118, 118, 118, 77], true), [33, 33, 33, 77]);
    }
}
