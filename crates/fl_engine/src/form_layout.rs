//! 表单控件接入排版：默认内容尺寸与基线。具体规则见 `style/forms.rs`，这里只提供字体度量与行高换算。
use super::{LayoutContext, NodeId, Rect};
use crate::style::{forms, ComputedStyle, Display, LengthOrAuto, LineHeight};

impl LayoutContext<'_> {
    /// 控件内容区的默认行向尺寸；不是控件或没有默认值时为 `None`。
    pub(super) fn control_inline_size(&self, id: NodeId) -> Option<f64> {
        let style = self.styles.get(&id)?;
        style.control?;
        forms::intrinsic_inline(self.dom, id, style, self.fonts, self.dpr)
    }

    /// 控件 `height: auto` 时的内容高度。
    pub(super) fn control_block_size(&self, id: NodeId, style: &ComputedStyle) -> Option<f64> {
        style.control?;
        let metrics = self.resolve_font_metrics(style);
        forms::intrinsic_block(self.dom, id, style, metrics, |lh| {
            self.line_height_px(style, lh)
        })
    }

    /// 控件作为原子行内盒时的基线（到外边距盒顶的距离）。
    pub(super) fn control_baseline(
        &self,
        style: &ComputedStyle,
        border_box: Rect,
        margin_top: f64,
        flow_baseline: Option<f64>,
    ) -> Option<f64> {
        style.control?;
        let metrics = self.resolve_font_metrics(style);
        forms::baseline(
            style,
            border_box,
            margin_top,
            flow_baseline,
            metrics,
            |lh| self.line_height_px(style, lh),
        )
    }

    /// 块容器里的 `button` / `input` / `select` / `textarea` 在 `width: auto` 时不拉伸到可用宽度，
    /// 按 fit-content 取宽（`display: block` 的 input 保持固有宽度）。
    ///
    /// 机制：Blink `BlockLayoutAlgorithm::CreateConstraintSpaceForChild` 只在
    /// `ShouldBlockContainerChildStretchAutoInlineSize` 为真时给子项 `kStretchImplicit`；
    /// 该函数对替换元素、表格，以及不支持 base 外观的这四类表单元素（AppearanceBase 未启用时
    /// `SupportsBaseAppearance` 恒为假）返回假，子项于是退回默认的 fit-content。只作用于
    /// 块容器的同向流子项（弹性、网格项目各有自己的对齐规则；正交流另行处理），
    /// `justify-self` 不是 normal 时本来就是 fit-content 或显式拉伸。
    pub(super) fn control_fits_content(&self, id: NodeId) -> bool {
        let Some(style) = self.styles.get(&id) else {
            return false;
        };
        let inline = if style.writing_mode.is_vertical() {
            style.height
        } else {
            style.width
        };
        if !matches!(inline, LengthOrAuto::Auto)
            || style.inline_keyword().is_some()
            || style.position.out_of_flow()
            || matches!(
                style.display,
                Display::Inline | Display::Contents | Display::None
            )
        {
            return false;
        }
        let is_control_element = match self.dom.tag_name(id) {
            Some("button" | "select" | "textarea") => true,
            // `type=image` 是替换元素，本来就不拉伸。
            Some("input") => !self
                .dom
                .attr(id, "type")
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("image")),
            _ => false,
        };
        if !is_control_element {
            return false;
        }
        let Some(parent) = self.dom.node(id).parent.and_then(|p| self.styles.get(&p)) else {
            return false;
        };
        !parent.grid.active
            && !matches!(parent.display, Display::Flex | Display::InlineFlex)
            && parent.writing_mode.is_vertical() == style.writing_mode.is_vertical()
    }

    /// 以 `style` 的字体把行高取值换算为像素，规则与行盒相同。
    fn line_height_px(&self, style: &ComputedStyle, line_height: LineHeight) -> f64 {
        if line_height == style.line_height {
            return self.resolve_line_height(style);
        }
        let mut probe = style.clone();
        probe.line_height = line_height;
        self.resolve_line_height(&probe)
    }
}
