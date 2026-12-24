// SPDX-License-Identifier: Apache-2.0 OR MIT
//! SVG 2 §15.6。命中和绘制有不同的可见性、填充与描边条件。
//! 在解析 use 实例时保留应用其自身继承链后的结果，不改变绘制树的节点编号。
use super::{FillRule, Group, Path, Rect, Transform};

/// SVG 2 §15.6 定义的指针响应方式。未声明时按 visiblePainted 处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerMode {
    /// 初始值。
    #[default]
    Auto,
    /// 不响应。
    None,
    /// 使用对象包围盒。
    BoundingBox,
    /// 可见且已绘制。
    VisiblePainted,
    /// 可见的填充区域。
    VisibleFill,
    /// 可见的描边区域。
    VisibleStroke,
    /// 可见的填充和描边区域。
    Visible,
    /// 已绘制区域。
    Painted,
    /// 填充区域。
    Fill,
    /// 描边区域。
    Stroke,
    /// 填充和描边区域。
    All,
}

impl PointerMode {
    const KEYWORDS: [(Self, &'static str); 11] = [
        (Self::Auto, "auto"),
        (Self::None, "none"),
        (Self::BoundingBox, "bounding-box"),
        (Self::VisiblePainted, "visiblepainted"),
        (Self::VisibleFill, "visiblefill"),
        (Self::VisibleStroke, "visiblestroke"),
        (Self::Visible, "visible"),
        (Self::Painted, "painted"),
        (Self::Fill, "fill"),
        (Self::Stroke, "stroke"),
        (Self::All, "all"),
    ];
    /// CSS 关键字按 ASCII 大小写不敏感匹配。
    pub fn parse(key: &str) -> Option<Self> {
        Self::KEYWORDS
            .iter()
            .find_map(|&(v, k)| key.eq_ignore_ascii_case(k).then_some(v))
    }
    /// CSSOM 返回的小写形式。
    pub fn keyword(self) -> &'static str {
        Self::KEYWORDS[self as usize].1
    }
    pub(crate) fn active(self, visible: bool) -> bool {
        match self {
            Self::None => false,
            Self::Visible
            | Self::Auto
            | Self::VisiblePainted
            | Self::VisibleFill
            | Self::VisibleStroke => visible,
            _ => true,
        }
    }
    pub(crate) fn fill(self, painted: bool) -> bool {
        match self {
            Self::Auto | Self::VisiblePainted | Self::Painted => painted,
            Self::Fill | Self::VisibleFill | Self::All | Self::Visible => true,
            _ => false,
        }
    }
    pub(crate) fn stroke(self, painted: bool) -> bool {
        match self {
            Self::Auto | Self::VisiblePainted | Self::Painted => painted,
            Self::Stroke | Self::VisibleStroke | Self::All | Self::Visible => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Input {
    pub(crate) bounds: bool,
    pub(crate) fill: Option<FillRule>,
    pub(crate) stroke: bool,
    pub(crate) unpainted: Option<Box<tiny_skia_path::Stroke>>,
    pub(crate) non_scaling: bool,
}

impl Path {
    /// 命中时是否按未变换的对象包围盒判断。
    pub fn hit_bounds(&self) -> bool {
        self.input.bounds
    }
    /// 命中时应采用的填充规则，未绘制时也可能有效。
    pub fn hit_fill(&self) -> Option<FillRule> {
        self.input.fill
    }
    /// 命中所用的笔画参数，及是否应在宿主坐标系描边。
    pub fn hit_stroke(&self) -> Option<(tiny_skia_path::Stroke, bool)> {
        if !self.input.stroke {
            return None;
        }
        let style = self
            .stroke()
            .map(|s| s.to_tiny_skia())
            .or_else(|| self.input.unpainted.as_deref().cloned())?;
        Some((style, self.input.non_scaling))
    }
}

impl Group {
    /// 容器对象包围盒或位图视口及其到当前组的变换。
    pub fn hit_box(&self) -> Option<(Rect, Transform)> {
        self.hit_box
    }
}
