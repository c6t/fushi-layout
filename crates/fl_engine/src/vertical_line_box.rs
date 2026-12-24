//! 竖排行盒（列）的块轴伸展：对照 Blink `InlineBoxState` 的行盒度量机制。
//!
//! - `ComputeTextMetrics`：每个行内盒按行内格式化上下文的主基线（`GetFontBaseline`：
//!   竖排直立 / 混排为 central，侧转排版为 alphabetic）取主字体的整数度量
//!   （`FontMetrics::GetFontHeight`；central 升部为 `Height() - Height() / 2`），再按
//!   `CalculateLeadingSpace` 加半行距（over 侧取 `floor(L / 2)`，余量给 under 侧）。
//! - `AccumulateUsedFonts`：`line-height: normal` 的盒还并入文字实际用到的字体，基线类型取
//!   盒**自身**的 `GetFontBaseline`（混排列里 `text-orientation: sideways` 的行内盒按
//!   alphabetic 计入），行距取该字体自己的 `line-height: normal`。
//! - 原子行内盒：central 主基线以外边距盒中线对齐；alphabetic 主基线以 under 外边距边坐落在
//!   基线上（CSS Inline 3 合成基线）。
//!
//! 伸展以 `(over, under)` 表示，相对列的主基线；物理方向由
//! [`crate::writing_modes::sideways_over_is_right`] 决定。

use std::collections::BTreeSet;

use std::collections::BTreeMap;

use super::{
    pick_font_for_cluster, record_inline_bound, InlineEdge, InlineItem, InlinePayload,
    LayoutContext, LineHeight, LineVisualOrder, NodeId, Rect,
};
use crate::style::ComputedStyle;
use crate::text::snap_layout_unit;
use crate::writing_modes::{font_baseline, sideways_over_is_right, FontBaseline};

/// 列相对主基线的 over / under 伸展。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ColumnExtent {
    pub(super) over: f64,
    pub(super) under: f64,
}

impl ColumnExtent {
    fn unite(&mut self, (over, under): (f64, f64)) {
        self.over = self.over.max(over);
        self.under = self.under.max(under);
    }

    pub(super) fn width(self) -> f64 {
        self.over + self.under
    }
}

/// 整数字体度量在给定基线类型下的升部 / 降部（`FontMetrics::Ascent` / `Descent`）。
fn font_height(ascent: f64, descent: f64, baseline: FontBaseline) -> (f64, f64) {
    match baseline {
        FontBaseline::Alphabetic => (ascent, descent),
        FontBaseline::Central => {
            let height = ascent + descent;
            let half = (height / 2.0).floor();
            (height - half, half)
        }
    }
}

/// `CalculateLeadingSpace` + `AddLeading`：over 侧取向下取整的半行距。
fn with_leading((ascent, descent): (f64, f64), line_height: f64) -> (f64, f64) {
    let leading = line_height - (ascent + descent);
    let over = (leading / 2.0).floor();
    (ascent + over, descent + (leading - over))
}

/// 竖排列自上而下排版时，在排版顺序中先后遇到的行内盒物理边 `[前, 后]`（上 0、下 2）。
/// `sideways-lr` 先自上而下排再沿 y 镜像，排版时的「前」是物理下边。
pub(super) fn vertical_pass_sides(style: &ComputedStyle) -> [usize; 2] {
    if crate::writing_modes::is_inline_reversed(style) {
        [2, 0]
    } else {
        [0, 2]
    }
}

impl LayoutContext<'_> {
    /// 双向重排后，把列内行内盒的行内轴边缘挂到盒在本列视觉范围的两端（Blink
    /// `InlineLayoutStateStack::ComputeInlinePositions` 按盒子项重排后的视觉范围放置
    /// `margin_line_left` / `margin_line_right`）：排版时的前边（行左）挂在盒内最先摆放的项上，
    /// 后边（行右）挂在最后摆放的项上。收集时边缘按盒的方向分到首末片段；没有边缘需要移动时
    /// （包括不重排的列）原样返回。同一项上的多个边缘保持内层盒在前（见 [`Self::vertical_inline_edges`]）。
    pub(super) fn place_vertical_edges_visually<'i>(
        &self,
        items: &'i [InlineItem],
        visual: &LineVisualOrder,
        container: NodeId,
        pass_top: usize,
    ) -> std::borrow::Cow<'i, [InlineItem]> {
        if items.iter().all(|it| it.edges.is_empty()) {
            return std::borrow::Cow::Borrowed(items);
        }
        let mut rank = vec![0_usize; items.len()];
        for (r, (li, _)) in visual.visual_items().into_iter().enumerate() {
            rank[li] = r;
        }
        // 元素到容器的深度（越深越靠内）；`None` 表示不在 `elem` 之内。
        let depth_within = |elem: NodeId, mut node: NodeId| -> Option<usize> {
            let mut depth = 0;
            loop {
                if node == elem {
                    return Some(depth);
                }
                if node == container {
                    return None;
                }
                node = self.dom.node(node).parent?;
                depth += 1;
            }
        };
        let box_depth = |elem: NodeId| -> usize {
            let mut depth = 0;
            let mut node = elem;
            while node != container {
                match self.dom.node(node).parent {
                    Some(parent) => node = parent,
                    None => break,
                }
                depth += 1;
            }
            depth
        };
        // （目标项, 盒深度, 原顺序, 边缘）
        let mut placed: Vec<(usize, usize, usize, InlineEdge)> = Vec::new();
        let mut moved = false;
        for (li, it) in items.iter().enumerate() {
            for &edge in &it.edges {
                let members = (0..items.len())
                    .filter(|&j| depth_within(edge.elem, items[j].owner_elem).is_some());
                let target = if edge.side == pass_top {
                    members.min_by_key(|&j| rank[j])
                } else {
                    members.max_by_key(|&j| rank[j])
                }
                .unwrap_or(li);
                moved |= target != li;
                placed.push((target, box_depth(edge.elem), placed.len(), edge));
            }
        }
        if !moved {
            return std::borrow::Cow::Borrowed(items);
        }
        placed.sort_by_key(|&(target, depth, seq, _)| (target, std::cmp::Reverse(depth), seq));
        let mut out = items.to_vec();
        for it in &mut out {
            it.edges.clear();
        }
        for (target, _, _, edge) in placed {
            out[target].edges.push(edge);
        }
        std::borrow::Cow::Owned(out)
    }

    /// 在排版位置 `y` 依次放下 `item` 上挂在物理边 `side` 的行内盒边缘（`leading` 为 1 时是
    /// 排版顺序中的前边）（CSS Inline §2：外边距
    /// 只占行内空间，边框与内边距计入盒片段），返回之后的位置。前边从外层盒到内层盒，
    /// 后边从内层到外层（收集时内层盒的边缘先挂上）。
    pub(super) fn vertical_inline_edges(
        &self,
        item: &InlineItem,
        [side, leading]: [usize; 2],
        mut y: f64,
        (x, width): (f64, f64),
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let edges = item.edges.iter().filter(|e| e.side == side);
        let leading = leading == 1;
        let ordered: Vec<_> = if leading {
            edges.rev().collect()
        } else {
            edges.collect()
        };
        for edge in ordered {
            let style = self.style(edge.elem);
            let margin = style.margin[side];
            let inner = edge.advance - margin;
            if leading {
                y += margin;
            }
            record_inline_bound(
                bounds,
                edge.elem,
                Rect {
                    x,
                    y,
                    width,
                    height: inner,
                },
            );
            y += inner;
            if !leading {
                y += margin;
            }
        }
        y
    }

    /// 行内盒文字在列主基线 `baseline` 下的升部 / 降部（不含行距）：文字片段矩形的块轴范围。
    pub(super) fn vertical_text_height(
        &self,
        style: &ComputedStyle,
        baseline: FontBaseline,
    ) -> (f64, f64) {
        let m = self.resolve_font_metrics(style);
        font_height(m.ascent, m.descent, baseline)
    }

    /// 行内盒的度量（`ComputeTextMetrics` 加半行距）。
    pub(super) fn vertical_box_height(
        &self,
        style: &ComputedStyle,
        baseline: FontBaseline,
    ) -> (f64, f64) {
        let line_height = self.resolve_line_height(style);
        with_leading(self.vertical_text_height(style, baseline), line_height)
    }

    /// 行内盒文字矩形的物理左边与宽度。根行内盒的文字矩形为 `(text_x, box_w)`；字体度量不同的
    /// 行内盒以同一条列主基线为准，over 侧的升部与 under 侧的降部各按自身字体。
    pub(super) fn vertical_text_box(
        &self,
        style: &ComputedStyle,
        root: &ComputedStyle,
        text_x: f64,
        box_w: f64,
    ) -> (f64, f64) {
        let baseline = font_baseline(root);
        let own = self.vertical_text_height(style, baseline);
        let base = self.vertical_text_height(root, baseline);
        if own == base {
            return (text_x, box_w);
        }
        let left = if sideways_over_is_right(root) {
            text_x + base.1 - own.1
        } else {
            text_x + base.0 - own.0
        };
        (snap_layout_unit(left), snap_layout_unit(own.0 + own.1))
    }

    /// 一列的行盒伸展。`strut` 为假时不放根盒支柱（行高 quirk）。
    pub(super) fn vertical_column_extent(
        &self,
        items: &[InlineItem],
        container_id: NodeId,
        container_style: &ComputedStyle,
        strut: bool,
    ) -> ColumnExtent {
        let baseline = font_baseline(container_style);
        let mut ext = ColumnExtent {
            over: 0.,
            under: 0.,
        };
        if strut {
            ext.unite(self.vertical_box_height(container_style, baseline));
        }
        let mut boxes: BTreeSet<NodeId> = BTreeSet::new();
        let mut used: BTreeSet<(NodeId, String)> = BTreeSet::new();
        for it in items {
            match &it.payload {
                InlinePayload::ListMarker { .. } => {
                    ext.unite(self.vertical_marker_extent(container_id, baseline));
                }
                InlinePayload::Text { is_space, .. } => {
                    if *is_space || it.shaped_text.is_empty() {
                        continue;
                    }
                    // 文字所在的各层行内盒（不含容器，容器即支柱）。
                    let mut cur = it.owner_elem;
                    while cur != container_id {
                        if boxes.insert(cur) {
                            ext.unite(self.vertical_box_height(self.style(cur), baseline));
                        }
                        match self.dom.node(cur).parent {
                            Some(p) => cur = p,
                            None => break,
                        }
                    }
                    let style = self.style(it.owner_elem);
                    if style.line_height != LineHeight::Normal {
                        continue;
                    }
                    let Some(font) =
                        pick_font_for_cluster(self.fonts, &style.font_family, &it.shaped_text)
                    else {
                        continue;
                    };
                    if !used.insert((it.owner_elem, font.family.clone())) {
                        continue;
                    }
                    let eff_size = self.subrun_effective_font_size(style, &font.family);
                    let m = font.metrics(eff_size);
                    let own = font_height(m.ascent, m.descent, font_baseline(style));
                    ext.unite(with_leading(own, m.line_height_normal));
                }
                InlinePayload::RubyColumn {
                    ruby_elem,
                    base_items,
                    ..
                } => {
                    if boxes.insert(*ruby_elem) {
                        ext.unite(self.vertical_box_height(self.style(*ruby_elem), baseline));
                    }
                    for b in base_items {
                        if b.is_plain_text()
                            && !b.is_space()
                            && !b.shaped_text.is_empty()
                            && boxes.insert(b.owner_elem)
                        {
                            ext.unite(self.vertical_box_height(self.style(b.owner_elem), baseline));
                        }
                    }
                }
                InlinePayload::TextCombine { elem_id, .. } if boxes.insert(*elem_id) => {
                    ext.unite(self.vertical_box_height(self.style(*elem_id), baseline));
                }
                InlinePayload::Atomic { elem_id } => {
                    let w = self.atomic_boxes[elem_id].margin_width;
                    ext.unite(match baseline {
                        FontBaseline::Central => {
                            let o = self.vertical_atomic_over(
                                *elem_id,
                                w,
                                container_style.writing_mode,
                            );
                            (o, w - o)
                        }
                        FontBaseline::Alphabetic => (w, 0.),
                    });
                }
                _ => {}
            }
        }
        ext
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn central_ascent_takes_the_larger_half_of_an_odd_height() {
        assert_eq!(font_height(20., 5., FontBaseline::Central), (13., 12.));
        assert_eq!(font_height(19., 5., FontBaseline::Central), (12., 12.));
    }

    #[test]
    fn over_side_gets_the_floored_half_leading() {
        assert_eq!(with_leading((13., 12.), 35.), (18., 17.));
        assert_eq!(with_leading((13., 12.), 34.), (17., 17.));
    }
}
