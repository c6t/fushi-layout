//! CSS Sizing 3 §3.2、§4.2 与 §5。只缓存固有尺寸，按每次布局实际可用的空间解析关键字。
//! 父布局在决定拉伸、收缩包裹或覆盖尺寸前也要经过相同的换算。

use super::LayoutContext;
use crate::dom::NodeId;
use crate::style::{BoxSizing, ComputedStyle, IntrinsicSize, LengthOrAuto, MaxSize, MinSize};

impl LayoutContext<'_> {
    pub(super) fn fit_inline_size((min, max): (f64, f64), available: Option<f64>) -> f64 {
        available.map_or(max, |a| max.min(min.max(a.max(0.0))))
    }

    /// 比例换算依赖本次布局中另一轴的确定尺寸，不沿用试排时的值。
    fn keyword_sizes(&mut self, id: NodeId, style: &ComputedStyle) -> (f64, f64) {
        if let Some(sizes) = self.aspect_keyword_sizes(id, style) {
            return sizes;
        }
        if let Some(&sizes) = self.size_intrinsic.get(&id) {
            return sizes;
        }
        let sizes = if style.writing_mode.is_vertical() {
            self.vertical_intrinsic_heights(id)
        } else {
            self.intrinsic_widths(id)
        };
        self.size_intrinsic.insert(id, sizes);
        sizes
    }

    /// CSS Sizing 3 §5.2：贡献分别在最小、最大内容约束下求，不能把实际布局的一次
    /// fit-content 值用作两端，也不能让子盒的 min/max 关键字在父盒测量时失效。
    pub(super) fn keyword_contribution(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        padding: f64,
    ) -> (f64, f64) {
        let sizes = self.keyword_sizes(id, style);
        let (length, min, max) = if style.writing_mode.is_vertical() {
            (style.height, style.min_height, style.max_height)
        } else {
            (style.width, style.min_width, style.max_width)
        };
        let fixed = self
            .resolve_length_raw(length, None)
            .map(|v| Self::to_content_size(v, padding, style.box_sizing));
        let lower =
            self.resolve_min_size_content(min, None, padding, style.box_sizing, Some(sizes));
        let upper =
            self.resolve_max_size_content(max, None, padding, style.box_sizing, Some(sizes));
        let contribution = |endpoint: f64| {
            let preferred = match style.inline_keyword() {
                Some(IntrinsicSize::MinContent) => sizes.0,
                Some(IntrinsicSize::MaxContent) => sizes.1,
                _ => fixed.unwrap_or(endpoint),
            };
            let lo = if min == MinSize::FitContent {
                endpoint
            } else {
                lower.unwrap_or(0.)
            };
            let hi = if max == MaxSize::FitContent {
                endpoint
            } else {
                upper.unwrap_or(f64::INFINITY)
            };
            preferred.min(hi).max(lo)
        };
        (contribution(sizes.0), contribution(sizes.1))
    }

    /// Flex 与 Grid 决定项目是否拉伸前，按项目自己的行内轴解析关键字。
    pub(super) fn item_sizing_style(
        &mut self,
        id: NodeId,
        width: Option<f64>,
        height: Option<f64>,
    ) -> ComputedStyle {
        let mut style = self.style(id).clone();
        let available = if style.writing_mode.is_vertical() {
            height
        } else {
            width
        };
        self.resolve_inline_keywords(id, &mut style, available);
        style
    }

    /// 将本次布局使用的样式副本换算为长度。固有度量是内容尺寸，边框盒只加一次边框与内边距。
    /// 伸展尺寸按外边距盒求，自动外边距按零；百分比的包含块基准保持原值。
    pub(super) fn resolve_inline_keywords(
        &mut self,
        id: NodeId,
        style: &mut ComputedStyle,
        containing: Option<f64>,
    ) {
        if !style.has_inline_keywords() {
            // 同向流内的表单控件即使未指定关键字，也按 fit-content 求自动宽度。
            if self.control_fits_content(id) {
                self.keyword_sizes(id, style);
            }
            return;
        }
        let sizes = self.keyword_sizes(id, style);
        let preferred = style.inline_keyword();
        let [start, end] = if style.writing_mode.is_vertical() {
            [0, 2]
        } else {
            [3, 1]
        };
        let padding = style.padding[start]
            + style.border_width[start]
            + style.padding[end]
            + style.border_width[end];
        let margin = |i: usize| {
            if style.margin_auto[i] {
                0.0
            } else {
                style.margin[i]
            }
        };
        let available = containing.map(|v| v - padding - margin(start) - margin(end));
        let extra = if style.box_sizing == BoxSizing::BorderBox {
            padding
        } else {
            0.0
        };
        let (size, min, max) = if style.writing_mode.is_vertical() {
            (
                &mut style.height,
                &mut style.min_height,
                &mut style.max_height,
            )
        } else {
            (&mut style.width, &mut style.min_width, &mut style.max_width)
        };
        let fit = Self::fit_inline_size(sizes, available);
        if let Some(keyword) = preferred {
            let content = match keyword {
                IntrinsicSize::MinContent => sizes.0,
                IntrinsicSize::MaxContent => sizes.1,
                IntrinsicSize::FitContent => fit,
            };
            *size = LengthOrAuto::Px(content + extra);
        }
        *min = match *min {
            MinSize::MinContent => MinSize::Px(sizes.0 + extra),
            MinSize::MaxContent => MinSize::Px(sizes.1 + extra),
            MinSize::FitContent => MinSize::Px(fit + extra),
            v => v,
        };
        *max = match *max {
            MaxSize::MinContent => MaxSize::Px(sizes.0 + extra),
            MaxSize::MaxContent => MaxSize::Px(sizes.1 + extra),
            MaxSize::FitContent => MaxSize::Px(fit + extra),
            v => v,
        };
    }
}
