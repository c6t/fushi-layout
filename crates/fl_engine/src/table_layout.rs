//! CSS 表格布局（CSS 2.2 §17、CSS Tables 3，对照 Blink LayoutNG `TableLayoutAlgorithm`）。
//!
//! 流程与 Blink 相同：
//! 1. [`LayoutContext::table_grid`] 整理网格；合并边框时先解决冲突（table_borders.rs）。
//! 2. [`LayoutContext::table_plan`] 求单元格与 `<col>` 的列约束，按跨列数从小到大分配
//!    跨列单元格，得到网格的 min / max 行内尺寸（auto 与 fixed 两种算法）。
//! 3. 确定表格行内尺寸，把可分配宽度分给各列。
//! 4. 按列宽排单元格，求行高（基线对齐、跨行分配、表格高度多余量分配），最后按
//!    `vertical-align` 放置单元格内容。
//!
//! 列宽算法见 table_algo.rs，行高分配见 table_rows.rs，`<col>` / `<colgroup>` 的合成矩形见
//! table_columns.rs。本文件是横排实现；竖排表格复用第 1–3 步与行高算法，见 table_vertical.rs。

use super::table_algo::{
    clamp_percentages, distribute_auto, distribute_colspan_auto, distribute_colspan_fixed,
    grid_min_max, lu, lu_ceil, px, synchronize_fixed, Constraint, Lu, TABLE_MAX,
};
use super::table_borders::{
    physical_side, Collapsed, BLOCK_END, BLOCK_START, INLINE_END, INLINE_START,
};
use super::table_collapse::{cell_block as collapse_cell_block, row_offsets, GridOffsets};
use super::table_grid::{GridCell, GridColumn, TableGrid};
use super::table_rows::{
    distribute_excess, distribute_sections, sort_rowspans, RowSize, RowspanCell, SectionSize,
};
use super::{snap_layout_unit, BlockResult, Direction, LayoutContext, MarginStrut, NodeId, Rect};
use crate::style::{
    BoxSizing, CellAlign, ComputedStyle, LengthOrAuto, MaxSize, MinSize, TableRole as Role,
    WritingMode,
};

/// 表格的列方案：网格、边框、列约束与 min / max 行内尺寸。横排、竖排共用。
pub(super) struct Plan {
    /// 网格。`grid.columns` / `grid.mergeable` 已按 Blink 裁掉末尾的可合并列。
    pub grid: TableGrid,
    /// 裁剪前的列（含超出网格的 `<col>`），用于导出列元素的矩形。
    pub all_columns: Vec<GridColumn>,
    pub borders: Option<Collapsed>,
    pub columns: Vec<Constraint>,
    /// 各列是否 `visibility: collapse`（与 `grid.columns` 等长），见 table_collapse.rs。
    pub collapsed_columns: Vec<bool>,
    /// 表格自身的逻辑边（块起点、行内终点、块终点、行内起点）：分离模型为边框加内边距，
    /// 合并模型为外缘半宽（内边距不生效）。即 Blink 的 `BorderPadding`，不含滚动条：
    /// 列约束、表格行内尺寸与内在尺寸都只用它（`TableLayoutAlgorithm::Layout`）。
    pub edges: [f64; 4],
    /// 滚动条与 `scrollbar-gutter` 的逻辑四边（同 `edges` 的顺序）。只在放置行组、行、单元格与列时
    /// 叠加到 `edges` 上（`GenerateFragment` 用 `BorderScrollbarPadding`），见 [`Plan::content_edge`]。
    pub scrollbar: [f64; 4],
    /// 逻辑方向的间距：行内、块轴。合并模型为 0。
    pub spacing: [f64; 2],
    pub fixed: bool,
    /// 含表格边与间距的网格 min / max 行内尺寸（border-box）。
    pub min: f64,
    pub max: f64,
    pub writing_mode: WritingMode,
    pub direction: Direction,
}

impl Plan {
    /// `GenerateFragment` 放置行组与行时用的 border-spacing：网格没有列（`is_grid_empty`）时
    /// 两个方向都为 0，否则同 [`Self::spacing`]。
    pub fn generate_spacing(&self) -> [f64; 2] {
        if self.grid.columns.is_empty() {
            [0.; 2]
        } else {
            self.spacing
        }
    }

    /// 参与分配的（不可合并的）列数。
    pub fn live_columns(&self) -> usize {
        self.grid.mergeable.iter().filter(|m| !**m).count()
    }

    /// 列间距总量（含首尾两侧），没有列时为 0。
    pub fn inline_gutters(&self) -> f64 {
        let live = self.live_columns();
        if live == 0 {
            0.
        } else {
            self.spacing[0] * (live + 1) as f64
        }
    }

    /// 单元格的逻辑边框宽度：合并模型取解决冲突后的半宽，分离模型取自身边框。
    pub fn cell_border(&self, cell: &GridCell, style: &ComputedStyle) -> [f64; 4] {
        match &self.borders {
            Some(b) => b.cell_half(cell.row, cell.column, cell.rows, cell.span),
            None => std::array::from_fn(|l| {
                style.border_width[physical_side(self.writing_mode, self.direction, l)]
            }),
        }
    }

    /// 放置网格内容所用的逻辑边：`edges` 加滚动条（Blink `BorderScrollbarPadding`）。
    pub fn content_edge(&self, logical: usize) -> f64 {
        self.edges[logical] + self.scrollbar[logical]
    }

    /// 某个逻辑边对应的物理边。
    pub fn side(&self, logical: usize) -> usize {
        physical_side(self.writing_mode, self.direction, logical)
    }

    /// 把逻辑四边换成物理四边（上、右、下、左）。
    pub fn to_physical(&self, logical: [f64; 4]) -> [f64; 4] {
        let mut out = [0.; 4];
        for (l, v) in logical.into_iter().enumerate() {
            out[self.side(l)] = v;
        }
        out
    }

    /// 列宽分配后各列的行内起止偏移（相对表格边框盒的行内起点，含行内起点一侧的滚动条）。
    /// 可合并列宽度为 0，也不占间距。
    pub fn column_offsets(&self, widths: &[f64]) -> Vec<(f64, f64)> {
        let mut cursor = self.content_edge(INLINE_START) + self.spacing[0];
        let mut last_end = cursor;
        widths
            .iter()
            .zip(&self.grid.mergeable)
            .map(|(&w, &skip)| {
                if skip {
                    (last_end, last_end)
                } else {
                    let span = (cursor, cursor + w);
                    last_end = span.1;
                    cursor += w + self.spacing[0];
                    span
                }
            })
            .collect()
    }

    /// 单元格的行内起点与尺寸。
    pub fn cell_extent(&self, offsets: &[(f64, f64)], cell: &GridCell) -> (f64, f64) {
        let start = offsets[cell.column].0;
        let end = offsets[cell.column..cell.column + cell.span]
            .iter()
            .map(|o| o.1)
            .fold(start, f64::max);
        (start, end - start)
    }

    /// 可分配给列的行内尺寸，按 auto / fixed 算法分给各列。
    pub fn column_widths(&self, inline_size: f64) -> Vec<f64> {
        let assignable = lu(inline_size
            - self.edges[INLINE_START]
            - self.edges[INLINE_END]
            - self.inline_gutters())
        .max(0);
        // `SynchronizeAssignableTableInlineSizeAndColumns`：表格本身的目标总视为受约束。
        let sizes = if self.fixed {
            synchronize_fixed(assignable, &self.columns)
        } else {
            distribute_auto(assignable, &self.columns, &self.grid.mergeable, true)
        };
        sizes.into_iter().map(px).collect()
    }

    /// 含表格边与间距的网格 min / max（`ComputeGridInlineMinMax` 加不可分配空间）。
    pub fn min_max(&self, allow_percent: bool) -> (f64, f64) {
        let (min, max) = grid_min_max(&self.columns, self.fixed, allow_percent);
        let outside = self.edges[INLINE_START] + self.edges[INLINE_END] + self.inline_gutters();
        (px(min) + outside, px(max) + outside)
    }
}

/// 单元格测量结果（逻辑方向），用于求行高与内容对齐。
#[derive(Clone, Copy, Debug)]
pub(super) struct MeasuredCell {
    pub cell: GridCell,
    pub inline_start: f64,
    pub inline_size: f64,
    /// 按解决后的边框换算的单元格自然块尺寸。
    pub block_size: f64,
    /// 首行基线，相对单元格边框盒块起点；无内容的单元格不参与基线对齐。
    pub baseline: Option<f64>,
    pub align: CellAlign,
    /// 指定了确定的块尺寸（`CellBlockConstraint::is_constrained`，只看固定长度）。
    pub constrained: bool,
    /// 指定块尺寸换算成的边框盒块尺寸（含解决后的边框与内边距）。
    pub css_block: Option<Lu>,
    /// 百分比块尺寸。
    pub percent: Option<f32>,
}

/// 行高求解结果。
pub(super) struct RowPlan {
    pub sizes: Vec<f64>,
    pub baselines: Vec<Option<f64>>,
    /// LayoutUnit 行约束，供表格多余高度再分配。
    pub rows: Vec<RowSize>,
    /// 行组（含匿名行组与空行组），顺序同网格。
    pub sections: Vec<SectionSize>,
    /// 各行是否折叠（`visibility: collapse`），见 table_collapse.rs。
    pub collapsed: Vec<bool>,
}

impl RowPlan {
    /// 各行与行组的块起点（相对第一行块起点），见 [`row_offsets`]。
    pub fn offsets(&self, plan: &Plan, spacing: f64) -> GridOffsets {
        let section_sizes: Vec<f64> = self.sections.iter().map(|s| px(s.size)).collect();
        row_offsets(plan, &self.sizes, &self.collapsed, &section_sizes, spacing)
    }

    /// 单元格跨越的块尺寸（跳过折叠行）。
    pub fn cell_block(&self, cell: &GridCell, spacing: f64) -> f64 {
        collapse_cell_block(&self.sizes, &self.collapsed, cell, spacing)
    }

    /// 单元格内容在块轴的偏移（CSS 2.2 §17.5.3）。
    pub fn align_shift(&self, m: &MeasuredCell, cell_block: f64) -> f64 {
        let free = (cell_block - m.block_size).max(0.);
        match m.align {
            CellAlign::Top => 0.,
            // Blink：可用空间的一半，LayoutUnit 整除。
            CellAlign::Middle => px(lu(free) / 2),
            CellAlign::Bottom => free,
            CellAlign::Baseline => match (self.baselines[m.cell.row], m.baseline) {
                (Some(row), Some(own)) => (row - own).clamp(0., free),
                _ => 0.,
            },
        }
    }
}

/// 是否有可见内容：空单元格不参与基线对齐，`empty-cells: hide` 时也不绘制背景与边框。
pub(super) fn has_content(ctx: &LayoutContext<'_>, id: NodeId) -> bool {
    use crate::dom::NodeKind;
    ctx.dom
        .node(id)
        .children
        .iter()
        .any(|&c| match &ctx.dom.node(c).kind {
            NodeKind::Text(t) => !t
                .chars()
                .all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')),
            NodeKind::Element { .. } => ctx
                .styles
                .get(&c)
                .is_some_and(|s| s.display != super::Display::None),
            _ => false,
        })
}

impl LayoutContext<'_> {
    /// 单元格（或 `<col>`）在行内方向的指定尺寸：(长度, 最小, 最大)，竖排取物理高度。
    fn inline_sizes(style: &ComputedStyle, vertical: bool) -> (LengthOrAuto, MinSize, MaxSize) {
        if vertical {
            (style.height, style.min_height, style.max_height)
        } else {
            (style.width, style.min_width, style.max_width)
        }
    }

    /// 单元格的行内约束（`TableTypes::CreateCellInlineConstraint`）。尺寸含内边距与边框。
    ///
    /// - 指定长度先 `LayoutUnit(px)` 截断再加边框内边距（border-box 时不小于边框内边距）。
    /// - 最小宽度只取内容最小宽度与 `min-width`，固定 `width` **不**抬高最小宽度
    ///   （仅完整 quirks 模式下带 `nowrap` 属性时才抬高）；固定布局最小宽度为 0。
    /// - 最大宽度取指定宽度，否则取内容最大宽度（固定布局也一样）；`max-width` 同时
    ///   压低最大与最小宽度。
    /// - 百分比由 `max-width` 的百分比封顶；固定布局 content-box 的百分比单元格记下边框内边距。
    fn cell_constraint(&mut self, plan: &Plan, cell: &GridCell, vertical: bool) -> Constraint {
        let cs = self.style(cell.id).clone();
        let border = plan.cell_border(cell, &cs);
        let bp = lu(cs.padding[plan.side(INLINE_START)])
            + lu(cs.padding[plan.side(INLINE_END)])
            + lu(border[INLINE_START])
            + lu(border[INLINE_END]);
        let outer = |v: f64| -> Lu {
            let v = lu(v);
            match cs.box_sizing {
                BoxSizing::ContentBox => v + bp,
                BoxSizing::BorderBox => v.max(bp),
            }
        };
        let (length, min_len, max_len) = Self::inline_sizes(&cs, vertical);
        let mut percent = None;
        let css = match length {
            LengthOrAuto::Percent(p) => {
                percent = Some(p as f32);
                None
            }
            other => self.resolve_length_raw(other, None).map(outer),
        };
        let css_min = match min_len {
            MinSize::Px(v) => Some(outer(v)),
            _ => None,
        };
        let mut css_max = match max_len {
            MaxSize::Px(v) => Some(outer(v)),
            _ => None,
        };
        if let (Some(lo), Some(hi)) = (css_min, css_max) {
            css_max = Some(hi.max(lo));
        }
        if let (Some(p), MaxSize::Percent(limit)) = (percent, max_len) {
            percent = Some(p.min(limit as f32));
        }
        // 只有用得到时才测内容（Blink 的惰性 MinMaxSizesFunc）。
        let (content_min, content_max) = if !plan.fixed || css.is_none() {
            let (mi, ma) = if vertical {
                self.vertical_intrinsic_heights(cell.id)
            } else {
                self.intrinsic_widths(cell.id)
            };
            (lu_ceil(mi) + bp, lu_ceil(ma) + bp)
        } else {
            (0, 0)
        };
        let mut min = if plan.fixed {
            0
        } else {
            let mut min = content_min.max(css_min.unwrap_or(0));
            // 表格单元格 nowrap 最小宽度 quirk（quirks.spec.whatwg.org
            // #the-table-cell-nowrap-minimum-width-calculation-quirk）：完整 quirks 模式下带
            // `nowrap` 属性且指定了宽度的单元格，最小宽度不小于指定宽度。
            if let Some(css) = css {
                if self.mode.in_quirks() && self.dom.attr(cell.id, "nowrap").is_some() {
                    min = min.max(css);
                }
            }
            min
        };
        let mut max = css.unwrap_or(content_max);
        if let Some(limit) = css_max {
            max = max.min(limit);
            min = min.min(limit);
        }
        let percent_bp =
            if plan.fixed && percent.is_some() && cs.box_sizing == BoxSizing::ContentBox {
                bp
            } else {
                0
            };
        Constraint::cell(min, min.max(max), percent, percent_bp, css.is_some())
    }

    /// `<col>` / `<colgroup>` 的列约束（`TableTypes::CreateColumn`）：返回约束与是否可合并。
    /// 宽度先取自身，否则取 `default`（列组的宽度，仅自动布局）；有 `min-width` 时宽度不小于它。
    /// 自动布局中宽度为 0 / auto 且无百分比的列元素列可合并；固定布局没有可合并列。
    fn create_column(
        &self,
        id: NodeId,
        default: Option<Lu>,
        fixed: bool,
        vertical: bool,
    ) -> (Constraint, bool) {
        let style = self.style(id);
        let (length, min_len, _) = Self::inline_sizes(style, vertical);
        let mut percent = None;
        let mut inline = match length {
            LengthOrAuto::Percent(p) => {
                percent = Some(p as f32);
                None
            }
            other => self.resolve_length_raw(other, None).map(lu),
        };
        let min = match min_len {
            MinSize::Px(v) => Some(lu(v)),
            _ => None,
        };
        if inline.is_none() {
            inline = default;
        }
        if let (Some(lo), Some(w)) = (min, inline) {
            inline = Some(w.max(lo));
        }
        if percent == Some(0.) {
            percent = None;
        }
        let mergeable = !fixed && inline.unwrap_or(0) == 0 && percent.unwrap_or(0.) == 0.;
        let column = Constraint {
            min: min.unwrap_or(0),
            max: inline.unwrap_or(0),
            percent,
            percent_bp: 0,
            constrained: inline.is_some(),
            has_min: true,
            has_max: inline.is_some(),
        };
        (column, mergeable)
    }

    /// `TableNode::AllowColumnPercentages`（求内在尺寸时）：表格行内尺寸为 `max-content` 时列百分比
    /// 一律不参与推算最大宽度（排版与求内在尺寸都如此）；表格位于单元格、弹性或网格容器中时，
    /// 求内在尺寸也不用列百分比。
    pub(super) fn allow_column_percentages(&self, id: NodeId) -> bool {
        let style = self.style(id);
        if style.inline_keyword() == Some(crate::style::IntrinsicSize::MaxContent) {
            return false;
        }
        let mut node = self.dom.node(id).parent;
        while let Some(p) = node {
            if let Some(s) = self.styles.get(&p) {
                if s.table.role == Role::Cell
                    || s.grid.active
                    || matches!(s.display, super::Display::Flex | super::Display::InlineFlex)
                {
                    return false;
                }
            }
            node = self.dom.node(p).parent;
        }
        true
    }

    /// 表格的列方案（`ComputeColumnConstraints`）。`vertical` 为真时行内方向是物理竖直方向。
    pub(super) fn table_plan(&mut self, id: NodeId) -> Plan {
        let style = self.style(id).clone();
        let vertical = style.writing_mode.is_vertical();
        let grid = self.table_grid(id);
        let collapsed = style.table.collapse;
        let borders = collapsed.then(|| self.collapse_borders(id, &grid));
        let (wm, dir) = (style.writing_mode, style.direction);
        let physical = |l: usize| physical_side(wm, dir, l);
        // Blink `TableLayoutAlgorithm::Layout` 用 `BorderPadding()`（边框——分离或折叠后的半边框——
        // 加内边距，不含滚动条）求列约束、分配列宽与表格行内尺寸；`GenerateFragment` 才改用
        // `BorderScrollbarPadding()` 放置行组：行组从滚动条内侧起排、宽度扣掉滚动条，但单元格仍取
        // 按 `BorderPadding` 分好的列宽。所以 `scrollbar-gutter` 不让列变窄，只把网格朝行内终点推开
        // （表格只可能是 overflow: hidden，见 effects.rs 的 AdjustOverflow）。
        let strut = self.scrollbar_strut(id, &style);
        let scrollbar: [f64; 4] = std::array::from_fn(|l| strut[physical(l)]);
        let edges: [f64; 4] = match &borders {
            Some(b) => b.table_half(),
            None => std::array::from_fn(|l| {
                style.border_width[physical(l)] + style.padding[physical(l)]
            }),
        };
        // `border-spacing` 的两个分量按逻辑方向取用，不随书写模式换成物理方向：Blink
        // `ComputedStyle::TableBorderSpacing()` 返回 `LogicalSize(HorizontalBorderSpacing,
        // VerticalBorderSpacing)`，第一个值恒为行内（列间）间距、第二个值恒为块轴（行间）间距。
        let spacing = if collapsed {
            [0.; 2]
        } else {
            style.table.spacing
        };
        let (table_length, _, _) = Self::inline_sizes(&style, vertical);
        let fixed = style.table.fixed && table_length != LengthOrAuto::Auto;
        let all_columns = grid.columns.clone();

        // 1. 列元素的约束（`ComputeColumnElementConstraints`）；没有列元素的列取默认列。
        let mut columns = Vec::with_capacity(all_columns.len());
        let mut mergeable = Vec::with_capacity(all_columns.len());
        for source in &all_columns {
            let (column, merge) = match (source.col, source.group) {
                (None, None) => (Constraint::default(), !fixed),
                (None, Some(group)) => self.create_column(group, None, fixed, vertical),
                (Some(col), group) => {
                    let default = if fixed {
                        None
                    } else {
                        group.and_then(|g| {
                            let (c, _) = self.create_column(g, None, fixed, vertical);
                            c.has_max.then_some(c.max)
                        })
                    };
                    self.create_column(col, default, fixed, vertical)
                }
            };
            columns.push(column);
            mergeable.push(merge);
        }

        // 2. 单元格约束：只跨一列的单元格先在列内合并，跨列单元格另存（固定布局只看第一行）。
        let extent = grid
            .cells
            .iter()
            .map(|c| c.column + c.span)
            .max()
            .unwrap_or(0);
        let mut plan = Plan {
            grid,
            all_columns,
            borders,
            columns: Vec::new(),
            collapsed_columns: Vec::new(),
            edges,
            scrollbar,
            spacing,
            fixed,
            min: 0.,
            max: 0.,
            writing_mode: wm,
            direction: dir,
        };
        // 列元素的 `visibility: collapse`（`CreateColumn` 的 is_collapsed）。
        let mut collapsed_columns = self.collapsed_columns(&plan);
        let cells: Vec<GridCell> = plan
            .grid
            .cells
            .iter()
            .copied()
            .filter(|c| !fixed || c.row == 0)
            .collect();
        let mut per_column: Vec<Option<Constraint>> = vec![None; extent];
        let mut spanning = Vec::new();
        for cell in &cells {
            let constraint = self.cell_constraint(&plan, cell, vertical);
            if cell.span == 1 {
                match &mut per_column[cell.column] {
                    Some(existing) => existing.encompass(constraint),
                    slot => *slot = Some(constraint),
                }
            } else {
                spanning.push((*cell, constraint));
            }
        }

        // 3. `ApplyCellConstraintsToColumnConstraints`：列数与单元格对齐——不足补默认列，
        //    多出的末尾可合并列裁掉。
        if columns.len() < extent {
            columns.resize(extent, Constraint::default());
            mergeable.resize(extent, !fixed);
            collapsed_columns.resize(extent, false);
        } else {
            let mut keep = columns.len();
            while keep > extent && mergeable[keep - 1] {
                keep -= 1;
            }
            columns.truncate(keep);
            mergeable.truncate(keep);
            collapsed_columns.truncate(keep);
        }
        let n = columns.len();
        // 每个跨列单元格至少有一列可分配（`EnsureDistributableColumnExists`）：取区间内第一个
        // 未折叠的列，全部折叠时取首列。
        for (cell, _) in &spanning {
            if cell.column < n {
                let end = (cell.column + cell.span).min(n);
                let keep = (cell.column..end)
                    .find(|&c| !collapsed_columns[c])
                    .unwrap_or(cell.column);
                mergeable[keep] = false;
            }
        }
        for (i, cell) in per_column.iter().enumerate() {
            if let Some(cell) = cell {
                if columns[i].absorb_cell(cell, fixed) {
                    mergeable[i] = false;
                }
            }
        }
        // 跨列单元格按跨度从小到大、再按起始列分配（稳定排序）。
        spanning.sort_by_key(|(c, _)| (c.span, c.column));
        let spacing_lu = lu(spacing[0]);
        for (cell, constraint) in spanning {
            let range = cell.column..(cell.column + cell.span).min(n);
            if range.is_empty() {
                continue;
            }
            let skip = mergeable[range.clone()].to_vec();
            if fixed {
                distribute_colspan_fixed(&mut columns[range], &skip, constraint, spacing_lu);
            } else {
                distribute_colspan_auto(&mut columns[range], &skip, constraint, spacing_lu);
            }
        }
        clamp_percentages(&mut columns, fixed);

        plan.grid.columns.truncate(n);
        plan.grid.columns.resize(n, GridColumn::default());
        plan.grid.mergeable = mergeable;
        plan.columns = columns;
        plan.collapsed_columns = collapsed_columns;
        // 排版时百分比可用，除非表格宽度是 max-content（`AllowColumnPercentages(true)`）。
        let (min, max) =
            plan.min_max(style.inline_keyword() != Some(crate::style::IntrinsicSize::MaxContent));
        plan.min = min;
        plan.max = max;
        plan
    }

    /// 标题对表格最小行内尺寸的贡献。
    pub(super) fn caption_min(&mut self, plan: &Plan) -> f64 {
        let vertical = plan.writing_mode.is_vertical();
        let mut min: f64 = 0.;
        for &caption in &plan.grid.captions.clone() {
            let contribution = if vertical {
                self.vertical_outer_intrinsic_contribution(caption).0
            } else {
                self.outer_intrinsic_contribution(caption).0
            };
            min = min.max(contribution);
        }
        min
    }

    /// 表格的行内尺寸（`ComputeTableInlineSize`）：指定尺寸不小于网格最小尺寸；
    /// auto 时在 min 与 max 之间取可用空间。`overridden` 是父级指定的内容尺寸。
    pub(super) fn table_inline_size(
        &self,
        plan: &Plan,
        style: &ComputedStyle,
        available: f64,
        overridden: Option<f64>,
        caption_min: f64,
    ) -> f64 {
        let vertical = plan.writing_mode.is_vertical();
        let (length, min_length, max_length) = Self::inline_sizes(style, vertical);
        let edges = plan.edges[INLINE_START] + plan.edges[INLINE_END];
        let margins = if vertical {
            style.margin[0] + style.margin[2]
        } else {
            style.margin[1] + style.margin[3]
        };
        // 表格的固有尺寸已经含两侧边框。标题和网格的最小尺寸是强制下限。
        let min = plan.min.max(caption_min);
        let max = plan.max.max(min);
        let fit = (available - margins).clamp(min, max);
        let sizes = Some(((min - edges).max(0.), (max - edges).max(0.)));
        let preferred = match style.inline_keyword() {
            Some(crate::style::IntrinsicSize::MinContent) => min,
            Some(crate::style::IntrinsicSize::MaxContent) => max,
            Some(crate::style::IntrinsicSize::FitContent) => fit,
            None => self
                .resolve_length_raw(length, Some(available))
                .map_or(fit, |v| {
                    Self::to_content_size(v, edges, style.box_sizing) + edges
                }),
        };
        let lower = self
            .resolve_min_size_content(
                min_length,
                Some(if min_length == MinSize::FitContent {
                    available - margins
                } else {
                    available
                }),
                edges,
                style.box_sizing,
                sizes,
            )
            .unwrap_or(0.);
        let upper = self
            .resolve_max_size_content(
                max_length,
                Some(if max_length == MaxSize::FitContent {
                    available - margins
                } else {
                    available
                }),
                edges,
                style.box_sizing,
                sizes,
            )
            .unwrap_or(f64::INFINITY);
        let content = overridden.unwrap_or(preferred - edges);
        (content.min(upper).max(lower) + edges).max(min)
    }

    /// 行高：行的指定高度、单行单元格、基线对齐，再按跨度从小到大分配跨行单元格
    /// （`ComputeSectionMinimumRowBlockSizes`、`DistributeRowspanCellToRows`）。
    pub(super) fn table_rows(
        &self,
        plan: &Plan,
        measured: &[MeasuredCell],
        vertical: bool,
    ) -> RowPlan {
        let n = plan.grid.rows.len();
        let mut rows = vec![RowSize::default(); n];
        // 单元格与行指定尺寸中的最大者（`max_cell_block_size`）。
        let mut max_cell: Vec<Lu> = vec![0; n];
        let mut ascent: Vec<Option<Lu>> = vec![None; n];
        let mut descent: Vec<Option<Lu>> = vec![None; n];
        let mut rowspans = Vec::new();
        for m in measured {
            let r = m.cell.row;
            let size = lu(m.block_size);
            let spanned = m.cell.rows > 1;
            // `RowBaselineTabulator::ProcessCell`：跨行单元格只贡献上部，下部记 0。
            if let (CellAlign::Baseline, Some(b)) = (m.align, m.baseline) {
                let b = lu(b);
                ascent[r] = Some(ascent[r].map_or(b, |a| a.max(b)));
                descent[r] = Some(if spanned {
                    descent[r].unwrap_or(0)
                } else {
                    descent[r].map_or(size - b, |d| d.max(size - b))
                });
            }
            if spanned {
                rows[r].rowspan_start = true;
                rowspans.push(RowspanCell {
                    start: r,
                    rows: m.cell.rows,
                    min: size.max(m.css_block.unwrap_or(0)),
                });
                continue;
            }
            if m.constrained || m.css_block.is_some() || m.percent.is_some() {
                rows[r].constrained = true;
            }
            if let Some(p) = m.percent {
                rows[r].percent = Some(rows[r].percent.unwrap_or(0.).max(p));
            }
            max_cell[r] = max_cell[r].max(size).max(m.css_block.unwrap_or(0));
        }
        for (r, row) in plan.grid.rows.iter().enumerate() {
            let s = self.style(row.id);
            match if vertical { s.width } else { s.height } {
                LengthOrAuto::Percent(p) => {
                    rows[r].constrained = true;
                    rows[r].percent = Some(rows[r].percent.unwrap_or(0.).max(p as f32));
                }
                LengthOrAuto::Px(v) => {
                    rows[r].constrained = true;
                    max_cell[r] = max_cell[r].max(lu(v));
                }
                _ => {}
            }
            rows[r].size = match (ascent[r], descent[r]) {
                (Some(a), Some(d)) => max_cell[r].max(a + d),
                _ => max_cell[r],
            };
        }

        // 逐个行组（`ComputeSectionMinimumRowBlockSizes`）。
        let spacing = lu(plan.spacing[1]);
        let mut sections = Vec::new();
        for (start, count, group, tbody) in table_sections(plan) {
            // 行组内百分比总和不超过 100%。
            let mut total_percent: f32 = 0.;
            for row in &mut rows[start..start + count] {
                if let Some(p) = row.percent {
                    let p = p.min(100. - total_percent);
                    row.percent = Some(p);
                    total_percent += p;
                }
            }
            // 注意：Blink 的行组尺寸在跨行分配之前累加，跨行分配不更新它。
            let mut size: Lu = rows[start..start + count]
                .iter()
                .map(|r| r.size)
                .sum::<Lu>()
                + spacing * (count as Lu - 1).max(0);
            let mut cells: Vec<RowspanCell> = rowspans
                .iter()
                .copied()
                .filter(|c| c.start >= start && c.start < start + count)
                .collect();
            sort_rowspans(&mut cells);
            for c in cells {
                let end = (c.start + c.rows).min(start + count);
                distribute_excess(&mut rows[c.start..end], c.min, true, spacing, None);
            }
            let mut percent = None;
            let mut constrained = false;
            if let Some(g) = group {
                let s = self.style(g);
                match if vertical { s.width } else { s.height } {
                    LengthOrAuto::Px(v) => {
                        constrained = true;
                        let fixed = lu(v);
                        if fixed > size {
                            distribute_excess(
                                &mut rows[start..start + count],
                                fixed,
                                false,
                                spacing,
                                Some(fixed),
                            );
                            size = fixed;
                        }
                    }
                    LengthOrAuto::Percent(p) => {
                        constrained = true;
                        percent = Some(p as f32);
                    }
                    _ => {}
                }
            }
            sections.push(SectionSize {
                start,
                count,
                size,
                percent,
                constrained,
                tbody,
                redistribute: false,
            });
        }
        RowPlan {
            sizes: rows.iter().map(|r| px(r.size)).collect(),
            baselines: ascent.into_iter().map(|a| a.map(px)).collect(),
            rows,
            sections,
            collapsed: self.collapsed_rows(plan),
        }
    }

    /// 表格指定块尺寸（不含表格边框、内边距）大于各行组最小尺寸之和时，先分给行组再分给行
    /// （`DistributeTableBlockSizeToSections`）。
    pub(super) fn distribute_table_block(&self, plan: &Plan, rows: &mut RowPlan, content: f64) {
        let total: Lu = rows.sections.iter().map(|s| s.size).sum();
        let distributable = lu(content).max(0);
        if distributable <= total {
            return;
        }
        distribute_sections(
            lu(plan.spacing[1]),
            distributable,
            &mut rows.sections,
            &mut rows.rows,
        );
        rows.sizes = rows.rows.iter().map(|r| px(r.size)).collect();
    }

    /// 表格的内在行内尺寸（`TableLayoutAlgorithm::ComputeMinMaxSizes`）：网格 min / max 与标题
    /// 最小尺寸取大；求内在尺寸时列百分比是否参与由 [`Self::allow_column_percentages`] 决定；
    /// 固定布局且宽度为百分比时最大尺寸为 `kTableMaxInlineSize`。
    pub(super) fn table_intrinsic(&mut self, id: NodeId) -> (f64, f64) {
        let plan = self.table_plan(id);
        let caption = self.caption_min(&plan);
        let edges = plan.edges[INLINE_START] + plan.edges[INLINE_END];
        let (grid_min, grid_max) = plan.min_max(self.allow_column_percentages(id));
        let min = grid_min.max(caption);
        let mut max = grid_max.max(caption);
        let vertical = plan.writing_mode.is_vertical();
        let (length, _, _) = Self::inline_sizes(self.style(id), vertical);
        if plan.fixed && matches!(length, LengthOrAuto::Percent(_) | LengthOrAuto::Calc { .. }) {
            max = px(TABLE_MAX);
        }
        (min - edges, max.max(min) - edges)
    }

    /// 横排单元格按物理左缘 `left`、行内尺寸 `w` 排版，块轴先放在第一行 `first_row`
    /// （之后整体平移到所在行）。返回（按解决后边框换算的块尺寸, 首行基线, 绘制项区间）。
    fn layout_table_cell(
        &mut self,
        cell: &GridCell,
        cs: &ComputedStyle,
        res: [f64; 4],
        left: f64,
        w: f64,
        first_row: f64,
    ) -> (f64, Option<f64>, std::ops::Range<usize>) {
        let paint_start = self.display_items.len();
        let content = (w - cs.padding[1] - cs.padding[3] - res[1] - res[3]).max(0.);
        self.width_override.insert(cell.id, content);
        // layout_block 按单元格自身的边框放内容；平移盒的起点，使内容落在解决后的边框之内。
        let box_x = left + res[3] - cs.border_width[3] - cs.margin[3];
        let lift = res[0] - cs.border_width[0];
        // 单元格自身排版不看指定高度（layout_block 对单元格取内在块尺寸），指定高度只经
        // `cell_block_size` 参与行高。
        let result = self.layout_block(cell.id, box_x, first_row + lift, w, true);
        self.width_override.remove(&cell.id);
        let block_size =
            result.border_height - cs.border_width[0] - cs.border_width[2] + res[0] + res[2];
        let baseline = if has_content(self, cell.id) {
            Some(
                result
                    .first_baseline
                    .map_or(block_size - res[2] - cs.padding[2], |b| b + lift),
            )
        } else {
            None
        };
        (block_size, baseline, paint_start..self.display_items.len())
    }

    pub(super) fn layout_table(
        &mut self,
        id: NodeId,
        ax: f64,
        ay: f64,
        available: f64,
        bfc: bool,
    ) -> BlockResult {
        let style = self.style(id).clone();
        let plan = self.table_plan(id);
        let caption_min = self.caption_min(&plan);
        let overridden = self.width_override.get(&id).copied();
        let assigned = self.table_inline_size(&plan, &style, available, overridden, caption_min);
        let widths = plan.column_widths(assigned);
        // 求行高用折叠前的列位置；有折叠列时单元格最终按折叠后的列位置排版（table_collapse.rs）。
        let measure_offsets = plan.column_offsets(&widths);
        let columns_collapsed = plan.has_collapsed_columns();
        let offsets = if columns_collapsed {
            plan.collapsed_column_offsets(&widths)
        } else {
            measure_offsets.clone()
        };
        let width = if columns_collapsed && overridden.is_none() {
            plan.collapsed_inline_size(&offsets, caption_min)
        } else {
            assigned
        };
        let rtl = style.direction == Direction::Rtl;
        let extra = (available - width - style.margin[1] - style.margin[3]).max(0.);
        let x = snap_layout_unit(
            ax + style.margin[3]
                + if style.margin_auto[3] {
                    if style.margin_auto[1] {
                        extra / 2.
                    } else {
                        extra
                    }
                } else {
                    0.
                },
        );
        // 逻辑行内偏移换成物理横坐标。
        let physical_x = |offset: f64, size: f64| {
            if rtl {
                x + width - offset - size
            } else {
                x + offset
            }
        };
        let top = snap_layout_unit(ay + if bfc { 0. } else { style.margin[0] });
        let mut y = top;
        for &c in &plan.grid.captions {
            if !self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        let grid_top = y;
        let [gx, gy] = plan.generate_spacing();
        let first_row = grid_top
            + plan.content_edge(BLOCK_START)
            + if plan.grid.rows.is_empty() { 0. } else { gy };

        // 第一遍：按列宽排每个单元格，全部放在第一行的位置，之后整体平移。
        let mut measured = Vec::with_capacity(plan.grid.cells.len());
        let mut paint_ranges = Vec::with_capacity(plan.grid.cells.len());
        for cell in plan.grid.cells.clone() {
            let cs = self.style(cell.id).clone();
            let (start, w) = plan.cell_extent(&measure_offsets, &cell);
            let res = plan.to_physical(plan.cell_border(&cell, &cs));
            let (block_size, baseline, painted) =
                self.layout_table_cell(&cell, &cs, res, physical_x(start, w), w, first_row);
            paint_ranges.push(painted);
            let block_bp = res[0] + res[2] + cs.padding[0] + cs.padding[2];
            let (css_block, percent) =
                cell_block_size(cs.height, block_bp, cs.box_sizing, self.mode.in_quirks());
            measured.push(MeasuredCell {
                cell,
                inline_start: start,
                inline_size: w,
                block_size,
                baseline,
                align: cs.table.align,
                constrained: matches!(cs.height, LengthOrAuto::Px(_)),
                css_block,
                percent,
            });
        }
        let mut rows = self.table_rows(&plan, &measured, false);

        // CSS Tables：使用高度不能低于网格自然高度。定位时的百分比已在
        // 包含块坐标系里解析到内容区；非定位表格按其包含块的确定高度解析。
        let block_edges = plan.edges[BLOCK_START] + plan.edges[BLOCK_END];
        let mut target = self.height_override.get(&id).copied().or_else(|| {
            self.resolve_length_raw(style.height, self.containing_block_definite_height(id))
                .map(|h| Self::to_content_size(h, block_edges, style.box_sizing))
        });
        // 完整 quirks 模式下没有行组的空表格忽略指定的块尺寸
        // （`TableLayoutAlgorithm::ComputeRows` 的 is_empty_quirks_mode_table）。
        if self.mode.in_quirks() && table_sections(&plan).is_empty() {
            target = None;
        }
        if let Some(height) = target {
            self.distribute_table_block(&plan, &mut rows, height);
        }
        rows.collapse_rows(&mut target, block_edges, gy);
        self.hide_collapsed(&plan, &rows, columns_collapsed);
        let grid_offsets = rows.offsets(&plan, gy);
        let row_offsets = &grid_offsets.rows;

        // 有折叠列时按折叠后的列位置重排单元格；行高沿用折叠前测得的值（Blink 先 ComputeRows，
        // 再以 shrink_collapsed 重算列位置并排版单元格）。
        if columns_collapsed {
            for (m, painted) in measured.iter_mut().zip(&paint_ranges) {
                let (start, w) = plan.cell_extent(&offsets, &m.cell);
                let cs = self.style(m.cell.id).clone();
                let res = plan.to_physical(plan.cell_border(&m.cell, &cs));
                // 撤回测量时的绘制项，按新列宽重排。
                self.display_items.discard(painted.clone());
                let (block_size, baseline, _) =
                    self.layout_table_cell(&m.cell, &cs, res, physical_x(start, w), w, first_row);
                m.inline_start = start;
                m.inline_size = w;
                m.block_size = block_size;
                m.baseline = baseline;
            }
        }

        // 第二遍：平移到所在行并按 vertical-align 放置内容。
        let mut first_cell_baseline = None;
        for m in &measured {
            let cell_block = rows.cell_block(&m.cell, gy);
            let shift = rows.align_shift(m, cell_block);
            let dy = row_offsets[m.cell.row] + shift;
            if dy != 0. {
                self.shift_subtree_y(m.cell.id, dy);
            }
            let cell_y = first_row + row_offsets[m.cell.row];
            self.box_rects.insert(
                m.cell.id,
                Rect {
                    x: physical_x(m.inline_start, m.inline_size),
                    y: cell_y,
                    width: m.inline_size,
                    height: cell_block,
                },
            );
            if m.cell.row == 0 && first_cell_baseline.is_none() {
                first_cell_baseline = m.baseline.map(|b| cell_y - top + b + shift);
            }
        }
        // `GenerateFragment` 的 section_inline_offset / section_available_inline_size：
        // 按 `BorderScrollbarPadding` 扣除，行组与行可比单元格窄（列宽不扣滚动条）。
        let track_start = plan.content_edge(INLINE_START) + gx;
        let track =
            (width - plan.content_edge(INLINE_START) - plan.content_edge(INLINE_END) - 2. * gx)
                .max(0.);
        let row_x = physical_x(track_start, track);
        let mut first = None;
        let mut last = None;
        for (i, row) in plan.grid.rows.iter().enumerate() {
            let row_y = first_row + row_offsets[i];
            self.box_rects.insert(
                row.id,
                Rect {
                    x: row_x,
                    y: row_y,
                    width: track,
                    height: rows.sizes[i],
                },
            );
            if let Some(b) = rows.baselines[i] {
                first.get_or_insert(row_y - top + b);
                last = Some(row_y - top + b);
            }
        }
        for (group, (start, size)) in table_sections(&plan)
            .into_iter()
            .zip(&grid_offsets.sections)
            .filter_map(|((_, _, g, _), s)| g.map(|g| (g, *s)))
        {
            self.box_rects.insert(
                group,
                Rect {
                    x: row_x,
                    y: first_row + start,
                    width: track,
                    height: size,
                },
            );
        }
        let first = first.or(first_cell_baseline);
        let last = last.or(first);
        // 网格块尺寸不小于表格指定的块尺寸（`EndTableBoxLayout` 的 minimal_table_grid_block_size）。
        let grid_block = if grid_offsets.sections.is_empty() {
            target.unwrap_or(0.)
        } else {
            let base = if plan.grid.rows.is_empty() { 0. } else { gy };
            (row_offsets[rows.sizes.len()] + base).max(target.unwrap_or(0.))
        };
        // 列与列组的矩形：行内取列位置，块轴取全部行组的并集。
        let (sections_start, sections_size) = if plan.grid.rows.is_empty() {
            (top, 0.)
        } else {
            (first_row, row_offsets[rows.sizes.len()] - gy)
        };
        self.place_table_columns(
            &plan,
            &offsets,
            (x, top),
            &|start, size| Rect {
                x: physical_x(start, size),
                y: sections_start,
                width: size,
                height: sections_size,
            },
            &|r, group| Rect {
                x: r.x,
                y: group.map_or(top, |g| g.y),
                width: 0.,
                height: 0.,
            },
        );
        y = grid_top + plan.content_edge(BLOCK_START) + grid_block + plan.content_edge(BLOCK_END);
        for &c in &plan.grid.captions {
            if self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        self.box_rects.insert(
            id,
            Rect {
                x,
                y: top,
                width,
                height: y - top,
            },
        );
        BlockResult {
            border_height: y - top,
            margin_top: MarginStrut::from_margin(style.margin[0]),
            margin_bottom: MarginStrut::from_margin(style.margin[2]),
            collapsed_through: false,
            first_baseline: first,
            // 行内表格的基线是首行基线（CSS 2.2 §17.5.3）。
            last_baseline: if style.table.inline { first } else { last },
        }
    }
}

/// 行组划分（Blink `TableGroupedChildren` 的遍历顺序）：每个行组（含空行组）一段，
/// 直接位于表格下的连续行视为一个匿名 tbody。返回（起始行、行数、行组元素、是否按 tbody 对待）；
/// 第一个 thead（排在最前）与第一个 tfoot（排在最后）不按 tbody 对待。
pub(super) fn table_sections(plan: &Plan) -> Vec<(usize, usize, Option<NodeId>, bool)> {
    let grid = &plan.grid;
    let mut out = Vec::new();
    let mut pos = 0;
    let last = grid.groups.len().saturating_sub(1);
    for (k, g) in grid.groups.iter().enumerate() {
        if g.start > pos {
            out.push((pos, g.start - pos, None, true));
        }
        let head = k == 0 && g.role == Role::Header;
        let foot = k == last && g.role == Role::Footer;
        out.push((g.start, g.end - g.start, Some(g.id), !head && !foot));
        pos = pos.max(g.end);
    }
    if pos < grid.rows.len() {
        out.push((pos, grid.rows.len() - pos, None, true));
    }
    out
}

/// 单元格指定块尺寸（`ComputeMinimumRowBlockSize`）：固定长度换成含边框内边距的边框盒尺寸
/// （border-box 时不小于边框内边距；不看 min / max），百分比原样返回。
///
/// 表格单元格高度 box-sizing quirk（quirks.spec.whatwg.org
/// #the-table-cell-height-box-sizing-quirk）：完整 quirks 模式下 content-box 的单元格也按
/// border-box 处理，即指定高度含边框与内边距。
pub(super) fn cell_block_size(
    length: LengthOrAuto,
    block_bp: f64,
    sizing: BoxSizing,
    quirks: bool,
) -> (Option<Lu>, Option<f32>) {
    let bp = lu(block_bp);
    match length {
        LengthOrAuto::Px(v) => {
            let v = lu(v);
            let size = if quirks || sizing == BoxSizing::BorderBox {
                v.max(bp)
            } else {
                v + bp
            };
            (Some(size), None)
        }
        LengthOrAuto::Percent(p) => (None, Some(p as f32)),
        _ => (None, None),
    }
}
