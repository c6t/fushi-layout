//! CSS Fragmentation 3 §5.4。断行和放置使用同一组逻辑盒边。行内盒的外边距只占行进，
//! 边框和内边距还进入片段矩形。断开的 clone 行内盒在行首和行尾各有完整的一侧。
//! 横排、竖排和侧向排版共用此规则，双向重排只改变片段在行内的物理位置。
use super::{
    vertical_pass_sides, BoxScale, ComputedStyle, Direction, Display, InlineEdge, InlineItem,
    LayoutContext, NodeId, Rect, Scene,
};
use crate::style::BoxDecorationBreak;

/// 原始边与续行边均在双向重排及 sideways-lr 镜像之前绑定到逻辑首尾。
pub(super) fn logical_edges(
    elem: NodeId,
    style: &ComputedStyle,
    vertical: bool,
) -> [InlineEdge; 2] {
    let mut sides = if vertical {
        vertical_pass_sides(style)
    } else {
        [3, 1]
    };
    if style.direction == Direction::Rtl {
        sides.reverse();
    }
    let edge = |side: usize, start| InlineEdge {
        elem,
        side,
        start,
        advance: style.margin[side] + style.padding[side] + style.border_width[side],
    };
    [edge(sides[0], true), edge(sides[1], false)]
}

impl InlineEdge {
    /// 负外边距可以抵消盒边的前进宽度，但不会让边框或内边距消失。
    pub(super) fn blocks_hanging(&self, style: &ComputedStyle) -> bool {
        style.border_width[self.side] != 0. || style.padding[self.side] != 0.
    }
}

#[derive(Clone, Copy, Default)]
struct FragmentEdges {
    widths: [f64; 2],
    // 外边距单独占位，不能用总宽度判断是否允许行尾悬挂。
    blocks_hanging: bool,
}

impl FragmentEdges {
    fn add(&mut self, style: &ComputedStyle, [first, last]: [InlineEdge; 2]) {
        self.widths[0] += first.advance;
        self.widths[1] += last.advance;
        self.blocks_hanging |= last.blocks_hanging(style);
    }
}

#[derive(Default)]
pub(super) struct CloneWidths {
    // 每项之前的普通断点及项内（注音柱）的断点分别占一格。
    widths: Vec<FragmentEdges>,
}

impl CloneWidths {
    fn sides(&self, at: usize, inner: bool) -> FragmentEdges {
        self.widths
            .get(2 * at + usize::from(inner))
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn opening(&self, at: usize, inner: bool) -> f64 {
        self.sides(at, inner).widths[0]
    }

    pub(super) fn closing(&self, at: usize, inner: bool) -> f64 {
        self.sides(at, inner).widths[1]
    }

    pub(super) fn blocks_hanging(&self, at: usize) -> bool {
        self.sides(at, false).blocks_hanging
    }

    // 行尾空白可以折叠或悬挂，附在这些项上的真实盒边仍然占位。
    pub(super) fn ending(&self, items: &[InlineItem], fit: usize, at: usize, inner: bool) -> f64 {
        self.closing(at, inner) + super::trailing_spaces::hanging_edges(items, fit, at)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.widths.is_empty()
    }
}

impl LayoutContext<'_> {
    /// 同一个断点可能被多条路径、多个连字符状态和多次试排访问。按相邻行内项
    /// 的共同祖先累计两侧的增量。正文没有克隆边时不分配表，也不遍历祖先。
    pub(super) fn clone_widths(
        &self,
        container: NodeId,
        items: &[InlineItem],
        vertical: bool,
    ) -> CloneWidths {
        if !items
            .iter()
            .flat_map(|item| &item.edges)
            .any(|e| self.style(e.elem).columns.decoration == BoxDecorationBreak::Clone)
        {
            return CloneWidths::default();
        }
        let mut widths = Vec::with_capacity(items.len() * 2);
        let mut prev: Option<&InlineItem> = None;
        let mut inner = FragmentEdges::default();
        for item in items {
            if prev.is_some_and(|it| it.owner_elem == item.owner_elem) {
                widths.extend([inner, inner]);
            } else {
                let mut open = FragmentEdges::default();
                inner = FragmentEdges::default();
                for e in self.cloned_inline_ancestors(item.owner_elem, container) {
                    let active = prev.is_some_and(|it| self.item_inside(it, e, container));
                    let style = self.style(e);
                    let edges = logical_edges(e, style, vertical);
                    inner.add(style, edges);
                    if active {
                        open.add(style, edges);
                    }
                }
                widths.extend([open, inner]);
            }
            prev = Some(item);
        }
        CloneWidths { widths }
    }
    /// 从 `owner` 起向上到 `container`（不含）为止的 clone 行内盒，由内向外。
    fn cloned_inline_ancestors(&self, owner: NodeId, container: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut current = Some(owner);
        while let Some(id) = current {
            if id == container {
                break;
            }
            if let Some(style) = self.styles.get(&id) {
                if style.display == Display::Inline
                    && style.columns.decoration == BoxDecorationBreak::Clone
                {
                    out.push(id);
                }
            }
            current = self.dom.node(id).parent;
        }
        out
    }

    /// 行内项是否在元素 `elem` 之内（沿所属元素向上找，到 `container` 为止）。
    pub(super) fn item_inside(&self, item: &InlineItem, elem: NodeId, container: NodeId) -> bool {
        let mut current = Some(item.owner_elem);
        while let Some(id) = current {
            if id == elem {
                return true;
            }
            if id == container {
                return false;
            }
            current = self.dom.node(id).parent;
        }
        false
    }

    /// 给一行（`line` 是该行在 `items` 里的范围，`line_items` 是去掉行尾空白并合并字素簇后的
    /// 行内项）补上 clone 行内盒在断开处的盒边：在本行之前已开始的盒，首项补起始边；在本行之后
    /// 仍继续的盒，末项补结束边。没有需要补的盒边时返回 `None`。
    pub(super) fn clone_line_edges(
        &self,
        container: NodeId,
        items: &[InlineItem],
        line: std::ops::Range<usize>,
        line_items: &[InlineItem],
        vertical: bool,
    ) -> Option<Vec<InlineItem>> {
        let (first, last) = (line_items.first()?, line_items.last()?);
        let mut starts = Vec::new();
        if line.start > 0 {
            for e in self.cloned_inline_ancestors(first.owner_elem, container) {
                if self.item_inside(&items[line.start - 1], e, container) {
                    starts.push(logical_edges(e, self.style(e), vertical)[0]);
                }
            }
        }
        let mut ends = Vec::new();
        // 放置阶段不再有被折叠的空白项。它所携带的结束边随该盒最后的可见项移动。
        let trimmed = super::trim_trailing_spaces(items, line.start, line.end);
        for edge in items[trimmed..line.end].iter().flat_map(|item| &item.edges) {
            if !edge.start && self.item_inside(last, edge.elem, container) {
                ends.push(*edge);
            }
        }
        if let Some(next) = items.get(line.end) {
            for e in self.cloned_inline_ancestors(last.owner_elem, container) {
                if self.item_inside(next, e, container) {
                    ends.push(logical_edges(e, self.style(e), vertical)[1]);
                }
            }
        }
        if starts.is_empty() && ends.is_empty() {
            return None;
        }
        let mut out = line_items.to_vec();
        out[0].edges.extend(starts);
        let tail = out.len() - 1;
        out[tail].edges.extend(ends);
        Some(out)
    }

    /// `clone` 的行内盒片段：每段各是完整的盒（Blink 对 clone 不按 image strip 接回，
    /// `SidesToInclude` 包含全部四边）。绘制顺序同单个盒：外阴影、背景、渐变、内阴影、边框。
    pub(super) fn paint_cloned_parts(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        for &part in parts {
            let radii = scale.radii(style, part);
            crate::style::shadow::enqueue(scene, style, part, false);
            if style.background_color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(
                    part,
                    radii,
                    style.background_color,
                    source,
                    scale.active,
                );
            }
            crate::style::gradient::enqueue(scene, style, part, radii, scale.active, viewport);
            crate::style::shadow::enqueue(scene, style, part, true);
            let widths = scale.widths(style.border_width);
            if widths.iter().any(|&v| v > 0.) {
                let start = scene.commands.len();
                scene.border_item(
                    part,
                    radii,
                    widths,
                    scale.edges(style.border_edges()),
                    scale.active,
                );
                scene.fill_paint_sources(start, &style.border_source_table());
            }
        }
    }
}
