//! 网格布局（CSS Grid 1 / 2；对照 Blink `GridLayoutAlgorithm`）：
//! 1. 由模板、`grid-template-areas`、auto 重复次数建立显式网格（§7）；
//! 2. 放置项目、建立隐式网格（[`place`]，§8）；auto-fit 折叠空的重复轨道；
//! 3. 行内轴（列）按项目的 min/max-content 贡献求轨道尺寸（[`track`]，§12）；
//! 4. 以列宽排版项目，得到块轴贡献后求行尺寸；
//! 5. `justify/align-content` 分配剩余空间，`justify/align-self` 在网格区域内对齐，
//!    `baseline` 在同一行内共享基线（竖排网格按中央基线）；
//! 6. subgrid（[`subgrid`]）：子网格把子项目的贡献并入父网格的轨道，再按父网格的轨道排版；
//!    支持正交书写模式、反向轴、自身间距、继承父网格线名与竖排；
//! 7. 竖排网格容器：行内轴为物理竖直方向，块轴（行）沿 `vertical-rl / lr` 推进；
//!    连续文本按规范包成匿名网格项目；
//! 8. 网格项目以网格区域为包含块：百分比高度按区域块尺寸解析；以网格容器为包含块的
//!    脱流子元素按 grid-area 求包含块（[`oof`]）。
#[path = "grid_oof.rs"]
mod oof;
#[path = "grid_place.rs"]
mod place;
#[path = "grid_subgrid.rs"]
mod subgrid;
#[path = "grid_track.rs"]
mod track;

pub(super) use oof::GridOofArea;

use super::aspect_ratio::{AutoSize, InlineSpace};
use super::{
    floor_layout_unit, snap_layout_unit, ComputedStyle, Direction, Display, FlexItem, FlexItemKind,
    LayoutContext, LengthOrAuto, MinSize, NodeId, NodeKind, WritingMode,
};
use crate::style::grid_style::{Breadth, ContentAlign, Placement, TrackList, TrackSize};
use crate::style::{AlignItems, LengthPercentage, MaxSize};
use oof::OofAxis;
use place::{AxisLines, ItemSpec, Placed};
use subgrid::SubgridMap;
use track::{Contribution, Input, Sizing, Space, TrackFn};

/// 父网格交给子网格（subgrid）的信息，按子网格节点登记在排版上下文里。
/// 所有字段都按子网格**自身**的轴与方向排列（正交 / 反向已由父网格换算好）。
#[derive(Clone, Debug, Default)]
pub(super) struct Subgrid {
    /// 子网格在父网格中跨越的列数 / 行数；`None` 表示该轴不是 subgrid。
    pub column_span: Option<usize>,
    pub row_span: Option<usize>,
    /// 父网格已求得的轨道尺寸（首尾轨道已扣除子网格自身的外边距、边框和内边距；
    /// 子网格自身间距的调整由子网格排版时再做）。
    pub columns: Option<Vec<f64>>,
    pub rows: Option<Vec<f64>>,
    /// 父网格在对应轴上的间距。
    pub column_gap: f64,
    pub row_gap: f64,
    /// 父网格在跨越范围内各条线的名字（长度为跨度 + 1），子网格的显式线名要并入它们。
    pub column_names: Vec<Vec<String>>,
    pub row_names: Vec<Vec<String>>,
    /// 行 subgrid 第一遍排版后写回的行贡献：`(起始行, 结束行, 外边距盒块尺寸)`，
    /// 已计入子网格自身在首尾行的外边距、边框和内边距以及间距差。
    pub reported_rows: Vec<(usize, usize, f64)>,
}

/// 一个轴放置后的轨道定义。
struct Axis {
    tracks: Vec<TrackFn>,
    collapsed: Vec<bool>,
}

struct Setup {
    placed: Placed,
    columns: Axis,
    rows: Axis,
    /// 显式网格各条线的名字（下标为显式线号；含区域隐式线名与 subgrid 继承的线名）。
    column_names: Vec<Vec<String>>,
    row_names: Vec<Vec<String>>,
}

impl Setup {
    /// 隐式网格坐标里 `from..=to` 各条线的名字（隐式线没有名字）。
    fn line_names(&self, columns: bool, from: usize, to: usize) -> Vec<Vec<String>> {
        let (names, offset) = if columns {
            (&self.column_names, self.placed.column_offset)
        } else {
            (&self.row_names, self.placed.row_offset)
        };
        (from..=to)
            .map(|k| {
                k.checked_sub(offset)
                    .and_then(|e| names.get(e))
                    .cloned()
                    .unwrap_or_default()
            })
            .collect()
    }

    fn span(&self, columns: bool, k: usize) -> (usize, usize) {
        if columns {
            self.placed.columns[k]
        } else {
            self.placed.rows[k]
        }
    }

    fn tracks(&self, columns: bool) -> &[TrackFn] {
        if columns {
            &self.columns.tracks
        } else {
            &self.rows.tracks
        }
    }
}

/// 一个轴的显式网格模板。
struct Template {
    tracks: Vec<TrackSize>,
    names: Vec<Vec<String>>,
    repeat: Option<(usize, usize, bool)>,
}

/// subgrid 在父网格某一轴上的跨越信息（父网格顺序）。
struct SubAxis {
    span: (usize, usize),
    gap: f64,
    names: Vec<Vec<String>>,
    reversed: bool,
}

fn breadth_px(b: Breadth, base: Option<f64>) -> Option<f64> {
    match b {
        Breadth::Px(v) => Some(v),
        Breadth::Percent(p) => base.map(|b| p * b),
        _ => None,
    }
}

/// 百分比按本轴确定尺寸解析；尺寸不确定时，百分比轨道按 auto 处理（§7.2.1）。
fn track_fn(t: &TrackSize, base: Option<f64>) -> TrackFn {
    let conv = |b: Breadth| match b {
        Breadth::Px(_) | Breadth::Percent(_) => {
            breadth_px(b, base).map_or(Sizing::Auto, |v| Sizing::Fixed(v.max(0.)))
        }
        Breadth::Fr(f) => Sizing::Flex(f),
        Breadth::Auto => Sizing::Auto,
        Breadth::MinContent => Sizing::MinContent,
        Breadth::MaxContent => Sizing::MaxContent,
    };
    let min = match conv(t.min) {
        // 弹性下限不合法，按 auto 处理。
        Sizing::Flex(_) => Sizing::Auto,
        other => other,
    };
    TrackFn {
        min,
        max: conv(t.max),
        // `fit-content(%)` 在不确定尺寸下等同 max-content。
        fit: t.fit.and_then(|b| breadth_px(b, base)),
    }
}

/// 隐式轨道按 `grid-auto-*` 模式循环取尺寸：显式网格之后正向取，之前反向取（§7.6）。
fn implicit_track(auto: &[TrackSize], distance: isize) -> TrackSize {
    if auto.is_empty() {
        return TrackSize::AUTO;
    }
    let len = auto.len() as isize;
    let i = if distance >= 0 {
        distance % len
    } else {
        (len - ((-distance) % len)) % len
    };
    auto[i as usize]
}

/// §7.2.3.2 auto 重复次数：每条轨道取确定的上限（否则下限），间距计入。
fn repeat_count(list: &TrackList, space: Option<f64>, min: Option<f64>, gap: f64) -> usize {
    let Some((fixed, body)) = list.repeat_parts() else {
        return 0;
    };
    let basis = space.or(min);
    let size = |t: &TrackSize| -> f64 {
        let max = breadth_px(t.max, basis);
        let min = breadth_px(t.min, basis);
        match (min, max) {
            (Some(a), Some(b)) => b.max(a),
            (None, Some(b)) => b,
            (Some(a), None) => a,
            (None, None) => 0.,
        }
    };
    let fixed_sum: f64 = fixed.iter().map(size).sum();
    let body_sum: f64 = body.iter().map(size).sum();
    let total = |reps: usize| -> f64 {
        let n = fixed.len() + reps * body.len();
        fixed_sum + body_sum * reps as f64 + gap * n.saturating_sub(1) as f64
    };
    let cap = (1000 / body.len().max(1)).max(1);
    if body_sum + gap * body.len() as f64 <= 0. {
        return 1;
    }
    if let Some(space) = space {
        let mut reps = 1;
        while reps < cap && total(reps + 1) <= space {
            reps += 1;
        }
        reps
    } else if let Some(min) = min {
        let mut reps = 1;
        while reps < cap && total(reps) < min {
            reps += 1;
        }
        reps
    } else {
        1
    }
}

fn template(
    list: &TrackList,
    reps: usize,
    area_tracks: usize,
    auto: &[TrackSize],
    area_lines: &[(usize, String)],
    subgrid_span: Option<usize>,
    inherited_names: &[Vec<String>],
) -> Template {
    let mut t = if let Some(span) = subgrid_span {
        // 子网格本轴的显式网格就是父网格里跨越的轨道；线名来自 `subgrid [名字]*`
        // （auto-fill 按跨度展开），再并入父网格在这些线上的名字（CSS Grid 2 §9.4）。
        let mut names = list.subgrid_line_names(span + 1);
        for (line, parent) in inherited_names.iter().enumerate().take(span + 1) {
            for name in parent {
                if !names[line].contains(name) {
                    names[line].push(name.clone());
                }
            }
        }
        Template {
            tracks: vec![TrackSize::AUTO; span],
            names,
            repeat: None,
        }
    } else {
        let e = list.expand(reps);
        Template {
            tracks: e.tracks,
            names: e.names,
            repeat: e.repeat,
        }
    };
    if subgrid_span.is_none() {
        // 区域比模板大时，多出的显式轨道按 grid-auto-* 取尺寸。
        let explicit = t.tracks.len();
        while t.tracks.len() < area_tracks {
            let k = (t.tracks.len() - explicit) as isize;
            t.tracks.push(implicit_track(auto, k));
            t.names.push(Vec::new());
        }
    }
    for (line, name) in area_lines {
        if let Some(names) = t.names.get_mut(*line) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    t
}

/// LayoutUnit 除以整数：先量化到 1/64，再按原始值做截断整数除法（Blink `LayoutUnit::operator/(int)`）。
fn layout_unit_div(v: f64, n: usize) -> f64 {
    let raw = (v * 64.).trunc() as i64;
    (raw / n.max(1) as i64) as f64 / 64.
}

/// 内容分布对齐：返回（起点偏移，相邻轨道之间追加的空间）。
///
/// 对照 Blink `GridLayoutAlgorithm::ComputeSetGeometry` 的内容分布：
/// - 分布值的回退（CSS Box Alignment 3 §5.3）：剩余空间为负或轨道数不够时，
///   `space-between` 回退为 `safe flex-start`，`space-around / space-evenly` 回退为 `safe center`；
///   `safe` 在溢出（剩余空间为负）时再退为 start，所以负剩余空间下三者都从起点开始，不会居中溢出；
/// - 分布量是 LayoutUnit 除以轨道数（截断），`space-around` 的起点偏移再除以 2。
fn content_offsets(align: ContentAlign, free: f64, count: usize, rtl: bool) -> (f64, f64) {
    // 居中是 LayoutUnit 的有符号整数除法，奇数个最小单位时余数留在末端。
    let center = (free * 32.).trunc() / 64.;
    let align = match align {
        ContentAlign::Left if rtl => ContentAlign::End,
        ContentAlign::Right if !rtl => ContentAlign::End,
        ContentAlign::Left | ContentAlign::Right => ContentAlign::Start,
        a => a,
    };
    // `safe center`：不溢出时居中，溢出时按 start。
    let safe_center = if free < 0. { 0. } else { center };
    match align {
        ContentAlign::Normal | ContentAlign::Stretch | ContentAlign::Start => (0., 0.),
        ContentAlign::End => (free, 0.),
        ContentAlign::Center => (center, 0.),
        ContentAlign::SpaceBetween => {
            if free <= 0. || count < 2 {
                (0., 0.)
            } else {
                (0., layout_unit_div(free, count - 1))
            }
        }
        ContentAlign::SpaceAround => {
            if free <= 0. || count == 0 {
                (safe_center, 0.)
            } else {
                let d = layout_unit_div(free, count);
                (layout_unit_div(d, 2), d)
            }
        }
        ContentAlign::SpaceEvenly => {
            if free <= 0. || count == 0 {
                (safe_center, 0.)
            } else {
                let d = layout_unit_div(free, count + 1);
                (d, d)
            }
        }
        ContentAlign::Left | ContentAlign::Right => (0., 0.),
    }
}

/// 各轨道起止位置（相对内容盒行内 / 块起点）。折叠轨道不占位，两侧间距合并为一个。
fn track_positions(
    sizes: &[f64],
    collapsed: &[bool],
    gap: f64,
    space: f64,
    align: ContentAlign,
    safe: bool,
    rtl: bool,
) -> (Vec<f64>, Vec<f64>) {
    let visible = (0..sizes.len())
        .filter(|&i| !collapsed.get(i).copied().unwrap_or(false))
        .count();
    let used = sizes.iter().sum::<f64>() + gap * visible.saturating_sub(1) as f64;
    // `safe` 溢出对齐：剩余空间为负时按 0，内容不越过起边（Blink `ComputeSetGeometry` 的
    // `FreeSpace`；分布值不带 safe，解析器不会产出）。
    let free = space - used;
    let free = if safe { free.max(0.) } else { free };
    let (offset, extra) = content_offsets(align, free, visible, rtl);
    let mut starts = Vec::with_capacity(sizes.len());
    let mut ends = Vec::with_capacity(sizes.len());
    let mut pos = offset;
    let mut first = true;
    for (i, &s) in sizes.iter().enumerate() {
        if collapsed.get(i).copied().unwrap_or(false) {
            starts.push(pos);
            ends.push(pos);
            continue;
        }
        if !first {
            pos += gap + extra;
        }
        first = false;
        starts.push(snap_layout_unit(pos));
        pos += s;
        ends.push(snap_layout_unit(pos));
    }
    (starts, ends)
}

fn stretches(a: ContentAlign) -> bool {
    matches!(a, ContentAlign::Normal | ContentAlign::Stretch)
}

/// 自身对齐在区域内的物理偏移（从区域的物理起边量起）。`reversed` 表示逻辑起点在物理终边。
/// 竖排网格项目在区域内沿行内轴（物理竖直）的外边距盒偏移：auto 外边距优先，否则按
/// `justify-self` 对齐。`ma` 是物理四边的 auto 外边距，`free` 是区域内的剩余空间。
fn vertical_inline_offset(ma: [bool; 4], align: AlignItems, free: f64, rtl: bool) -> f64 {
    if ma[0] && ma[2] {
        free.max(0.) / 2.
    } else if ma[0] {
        free.max(0.)
    } else if ma[2] {
        0.
    } else {
        self_offset(align, free, rtl, false)
    }
}

fn self_offset(align: AlignItems, free: f64, reversed: bool, physical_lr: bool) -> f64 {
    // left / right 只在物理水平轴上有意义，其余轴按 start 处理。
    match align {
        AlignItems::Left if physical_lr => return 0.,
        AlignItems::Right if physical_lr => return free,
        _ => {}
    }
    let logical = match align {
        AlignItems::End | AlignItems::LastBaseline => free,
        AlignItems::Center => floor_layout_unit(free / 2.),
        _ => 0.,
    };
    if reversed {
        free - logical
    } else {
        logical
    }
}

fn spans_auto_min(tracks: &[TrackFn], span: (usize, usize)) -> bool {
    tracks
        .get(span.0..span.1)
        .is_some_and(|t| t.iter().any(|t| t.min == Sizing::Auto))
}

/// 只跨固定上限轨道时，基于内容的最小尺寸不超过这些轨道（含间距）之和（§6.6）。
fn fixed_cap(tracks: &[TrackFn], span: (usize, usize), gap: f64) -> Option<f64> {
    let spanned = tracks.get(span.0..span.1)?;
    let mut sum = gap * spanned.len().saturating_sub(1) as f64;
    for t in spanned {
        match t.max {
            Sizing::Fixed(v) => sum += v,
            _ => return None,
        }
    }
    Some(sum)
}

/// 子网格某一轴在物理方向上首、尾两侧的外边距 + 边框 + 内边距。`reversed` 表示
/// 该轴的逻辑起点在物理右 / 下边。
fn axis_insets(cs: &ComputedStyle, horizontal: bool, reversed: bool) -> (f64, f64) {
    let side = |i: usize| cs.margin[i] + cs.border_width[i] + cs.padding[i];
    match (horizontal, reversed) {
        (true, false) => (side(3), side(1)),
        (true, true) => (side(1), side(3)),
        (false, false) => (side(0), side(2)),
        (false, true) => (side(2), side(0)),
    }
}

/// subgrid 把父网格轨道交给子网格时，首尾轨道扣除子网格在该侧的外边距、边框和内边距。
fn inset_tracks(sizes: &[f64], start: f64, end: f64) -> Vec<f64> {
    let mut out = sizes.to_vec();
    if let Some(first) = out.first_mut() {
        *first = (*first - start).max(0.);
    }
    if let Some(last) = out.last_mut() {
        *last = (*last - end).max(0.);
    }
    out
}

/// 高度、最小高度或最大高度是百分比（要以包含块高度为基准）。
fn is_percent_height(cs: &ComputedStyle) -> bool {
    matches!(
        cs.height,
        LengthOrAuto::Percent(_) | LengthOrAuto::Calc { .. }
    ) || matches!(cs.min_height, MinSize::Percent(_))
        || matches!(cs.max_height, MaxSize::Percent(_))
}

/// 横排网格块轴的自身对齐偏移：auto 外边距优先，其次 `align-self`。`baseline` 为
/// 共享基线要求的偏移（只对单行项目给出）。
fn block_delta(ma: [bool; 4], align: AlignItems, rem: f64, baseline: Option<f64>) -> f64 {
    if ma[0] && ma[2] {
        rem / 2.
    } else if ma[0] {
        rem
    } else if ma[2] {
        0.
    } else {
        match (align, baseline) {
            (AlignItems::Baseline, Some(b)) => b,
            (other, _) => self_offset(other, rem, false, false),
        }
    }
}

impl LayoutContext<'_> {
    /// 网格容器的（列间距，行间距）。百分比按内容盒对应轴解析，不确定时按 0。
    fn grid_gaps(
        &self,
        style: &ComputedStyle,
        inline: Option<f64>,
        block: Option<f64>,
    ) -> (f64, f64) {
        let resolve = |raw: &Option<LengthPercentage>, fallback: f64, base: Option<f64>| match raw {
            None | Some(LengthPercentage::Px(_)) => fallback,
            Some(lp) => floor_layout_unit(lp.resolve(base).max(0.)),
        };
        // column-gap 沿行内轴、row-gap 沿块轴（竖排时分别是物理竖直与水平）。
        (
            resolve(&style.grid.column_gap, style.gap, inline),
            resolve(&style.grid.row_gap, style.row_gap, block),
        )
    }

    /// 计入 subgrid 的间距：在沿用父轨道的轴上，`normal` 取父网格的间距，指定了就用
    /// 自己的（CSS Grid 2 §9.3；与父间距之差由 [`subgrid::adjust_for_gap`] 摊到轨道上）。
    fn grid_effective_gaps(
        &self,
        style: &ComputedStyle,
        inline: Option<f64>,
        block: Option<f64>,
        sub: Option<&Subgrid>,
    ) -> (f64, f64) {
        let (mut col, mut row) = self.grid_gaps(style, inline, block);
        if let Some(s) = sub {
            if s.column_span.is_some() && style.grid.column_gap.is_none() {
                col = s.column_gap;
            }
            if s.row_span.is_some() && style.grid.row_gap.is_none() {
                row = s.row_gap;
            }
        }
        (col, row)
    }

    /// 沿用父网格的轨道尺寸，并按子网格自身间距与父间距之差调整内侧轨道。
    fn grid_inherited_tracks(
        sub: Option<&Subgrid>,
        columns: bool,
        gap: f64,
        len: usize,
    ) -> Option<Vec<f64>> {
        let s = sub?;
        let (sizes, parent_gap) = if columns {
            (s.columns.as_ref()?, s.column_gap)
        } else {
            (s.rows.as_ref()?, s.row_gap)
        };
        (sizes.len() == len)
            .then(|| subgrid::adjust_for_gap(sizes, subgrid::gap_delta(gap, parent_gap)))
    }

    fn grid_placement(&self, item: &FlexItem) -> Placement {
        match item.kind {
            FlexItemKind::Element(c) => self.style(c).grid.placement.clone(),
            FlexItemKind::Anonymous(_) => Placement::default(),
        }
    }

    /// 项目作为 subgrid 与本网格的轴对应（含正交书写模式与反向轴）。
    fn grid_subgrid_map(&self, container: &ComputedStyle, item: &FlexItem) -> SubgridMap {
        let FlexItemKind::Element(c) = item.kind else {
            return SubgridMap::default();
        };
        let s = self.style(c);
        if !s.grid.active {
            return SubgridMap::default();
        }
        subgrid::map(
            container.writing_mode,
            container.direction,
            s.writing_mode,
            s.direction,
            s.grid.columns.subgrid.is_some(),
            s.grid.rows.subgrid.is_some(),
        )
    }

    /// 显式网格、放置与轨道定义。`inline` / `block` 为两轴的确定内容尺寸。
    #[allow(clippy::too_many_arguments)]
    fn grid_setup(
        &self,
        style: &ComputedStyle,
        items: &[FlexItem],
        inline: Option<f64>,
        block: Option<f64>,
        block_limit: Option<f64>,
        gaps: (f64, f64),
        sub: Option<&Subgrid>,
    ) -> Setup {
        let g = &style.grid;
        let col_span = sub.and_then(|s| s.column_span);
        let row_span = sub.and_then(|s| s.row_span);
        let col_inherited: &[Vec<String>] = sub.map(|s| s.column_names.as_slice()).unwrap_or(&[]);
        let row_inherited: &[Vec<String>] = sub.map(|s| s.row_names.as_slice()).unwrap_or(&[]);
        let col_reps = repeat_count(&g.columns, inline, None, gaps.0);
        let row_reps = repeat_count(&g.rows, block.or(block_limit), None, gaps.1);
        let mut col_lines = Vec::new();
        let mut row_lines = Vec::new();
        if let Some(a) = &g.areas {
            for (name, [r0, r1, c0, c1]) in &a.named {
                row_lines.push((*r0, format!("{name}-start")));
                row_lines.push((*r1, format!("{name}-end")));
                col_lines.push((*c0, format!("{name}-start")));
                col_lines.push((*c1, format!("{name}-end")));
            }
        }
        let area_rows = g.areas.as_ref().map_or(0, |a| a.rows);
        let area_cols = g.areas.as_ref().map_or(0, |a| a.columns);
        let col_t = template(
            &g.columns,
            col_reps,
            area_cols,
            &g.auto_columns,
            &col_lines,
            col_span,
            col_inherited,
        );
        let row_t = template(
            &g.rows,
            row_reps,
            area_rows,
            &g.auto_rows,
            &row_lines,
            row_span,
            row_inherited,
        );
        let placements: Vec<Placement> = items.iter().map(|it| self.grid_placement(it)).collect();
        // 未指定跨度的 subgrid 按其名字列表决定跨度；正交时看对应的自身轴。
        let hints: Vec<(Option<u32>, Option<u32>)> = items
            .iter()
            .map(|it| {
                let map = self.grid_subgrid_map(style, it);
                let FlexItemKind::Element(c) = it.kind else {
                    return (None, None);
                };
                let s = &self.style(c).grid;
                let hint = |parent_columns: bool| -> Option<u32> {
                    map.axis(parent_columns)?;
                    let list = if map.own_columns(parent_columns) {
                        &s.columns
                    } else {
                        &s.rows
                    };
                    list.subgrid_span_hint()
                };
                (hint(true), hint(false))
            })
            .collect();
        let specs: Vec<ItemSpec> = placements
            .iter()
            .zip(&hints)
            .map(|(p, h)| ItemSpec {
                column: (&p.column_start, &p.column_end),
                row: (&p.row_start, &p.row_end),
                column_hint: h.0,
                row_hint: h.1,
            })
            .collect();
        let mut placed = place::place(
            &AxisLines {
                count: col_t.tracks.len(),
                names: &col_t.names,
            },
            &AxisLines {
                count: row_t.tracks.len(),
                names: &row_t.names,
            },
            &specs,
            g.flow_column,
            g.dense,
        );
        // subgrid 轴不能产生隐式轨道：项目夹回子网格跨越的轨道内。
        let clamp = |spans: &mut [(usize, usize)], offset: usize, n: usize| {
            for s in spans.iter_mut() {
                let a = (s.0 as isize - offset as isize).clamp(0, n as isize - 1) as usize;
                let b = (s.1 as isize - offset as isize).clamp(a as isize + 1, n as isize) as usize;
                *s = (a, b);
            }
        };
        if let Some(n) = col_span.filter(|&n| n > 0) {
            clamp(&mut placed.columns, placed.column_offset, n);
            placed.column_count = n;
            placed.column_offset = 0;
        }
        if let Some(n) = row_span.filter(|&n| n > 0) {
            clamp(&mut placed.rows, placed.row_offset, n);
            placed.row_count = n;
            placed.row_offset = 0;
        }
        let axis = |t: &Template,
                    count: usize,
                    offset: usize,
                    auto: &[TrackSize],
                    base: Option<f64>,
                    spans: &[(usize, usize)]| {
            let mut tracks = Vec::with_capacity(count);
            let mut collapsed = vec![false; count];
            for k in 0..count {
                let e = k as isize - offset as isize;
                let size = if e >= 0 && (e as usize) < t.tracks.len() {
                    t.tracks[e as usize]
                } else if e >= 0 {
                    implicit_track(auto, e - t.tracks.len() as isize)
                } else {
                    implicit_track(auto, e)
                };
                tracks.push(track_fn(&size, base));
            }
            // auto-fit：没有项目的重复轨道折叠为 0（§7.2.3.2）。
            if let Some((first, len, true)) = t.repeat {
                for k in first + offset..(first + len + offset).min(count) {
                    if !spans.iter().any(|&(a, b)| a <= k && k < b) {
                        collapsed[k] = true;
                        tracks[k] = TrackFn::ZERO;
                    }
                }
            }
            Axis { tracks, collapsed }
        };
        let columns = axis(
            &col_t,
            placed.column_count,
            placed.column_offset,
            &g.auto_columns,
            inline,
            &placed.columns,
        );
        let rows = axis(
            &row_t,
            placed.row_count,
            placed.row_offset,
            &g.auto_rows,
            block,
            &placed.rows,
        );
        Setup {
            placed,
            columns,
            rows,
            column_names: col_t.names,
            row_names: row_t.names,
        }
    }

    /// 项目沿本网格某一轴（`columns` 为列轴）、在物理方向 `horizontal` 上的尺寸贡献；
    /// 沿用该轴的 subgrid 递归展开为其子项目的贡献。
    #[allow(clippy::too_many_arguments)]
    fn grid_axis_contributions(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        setup: &Setup,
        columns: bool,
        gap: f64,
        horizontal: bool,
    ) -> Vec<Contribution> {
        let container_vertical = style.writing_mode.is_vertical();
        let mut out = Vec::with_capacity(items.len());
        for (k, item) in items.iter().enumerate() {
            let span = setup.span(columns, k);
            if let FlexItemKind::Element(c) = item.kind {
                let map = self.grid_subgrid_map(style, item);
                if let Some(reversed) = map.axis(columns) {
                    let axis = SubAxis {
                        span,
                        gap,
                        names: setup.line_names(columns, span.0, span.1),
                        reversed,
                    };
                    self.grid_subgrid_contributions(c, &map, columns, &axis, horizontal, &mut out);
                    continue;
                }
            }
            let auto_min = spans_auto_min(setup.tracks(columns), span);
            let cap = fixed_cap(setup.tracks(columns), span, gap);
            let (mn, mx, minimum) = match &item.kind {
                FlexItemKind::Anonymous(nodes) => {
                    let nodes = nodes.clone();
                    let (mn, mx) = match (horizontal, container_vertical) {
                        (true, false) => self.inline_intrinsic(id, &nodes),
                        // 竖排匿名项目：行内方向（物理竖直）按竖排断列求内在尺寸。
                        (false, true) => self.vertical_inline_intrinsic(id, &nodes),
                        // 匿名项目在容器块轴方向上的贡献：一行（列）的行高。
                        _ => {
                            let lh = self.resolve_line_height(style);
                            (lh, lh)
                        }
                    };
                    (mn, mx, if auto_min { mn } else { 0. })
                }
                FlexItemKind::Element(c) => {
                    let c = *c;
                    let cs = self.style(c).clone();
                    let (margins, pb) = if horizontal {
                        (
                            cs.margin[1] + cs.margin[3],
                            cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3],
                        )
                    } else {
                        (
                            cs.margin[0] + cs.margin[2],
                            cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2],
                        )
                    };
                    let mbp = margins + pb;
                    let (mn, mx) =
                        self.grid_item_physical_contribution(c, horizontal, container_vertical);
                    let (pref, min_size) = if horizontal {
                        (cs.width, cs.min_width)
                    } else {
                        (cs.height, cs.min_height)
                    };
                    // §6.6 最小贡献：首选尺寸确定时取最小内容贡献；否则以使用的最小尺寸为首选尺寸。
                    let minimum = if matches!(pref, LengthOrAuto::Px(_)) {
                        mn
                    } else if !matches!(min_size, MinSize::Auto) {
                        self.resolve_min_size_content(
                            min_size,
                            None,
                            pb,
                            cs.box_sizing,
                            Some((mn - mbp, mx - mbp)),
                        )
                        .unwrap_or(0.)
                            + mbp
                    } else if auto_min && !cs.overflow_scroll_or_clip {
                        cap.map_or(mn, |cap| mn.min(cap.max(mbp)))
                    } else {
                        mbp
                    };
                    (mn, mx, minimum)
                }
            };
            out.push(Contribution {
                start: span.0,
                end: span.1,
                min_content: mn,
                max_content: mx,
                minimum,
            });
        }
        out
    }

    /// 项目外边距盒在物理水平 / 竖直方向上的 (min, max) 内容贡献。
    fn grid_item_physical_contribution(
        &mut self,
        c: NodeId,
        horizontal: bool,
        container_vertical: bool,
    ) -> (f64, f64) {
        if horizontal {
            let cs = self.style(c).clone();
            if container_vertical
                && cs.writing_mode.is_vertical()
                && !matches!(cs.width, LengthOrAuto::Px(_))
            {
                // 竖排容器里竖排项目的物理宽度是其块尺寸：按实际排版路径试排求得。
                let w = self.measure_orthogonal_block(c).width + cs.margin[1] + cs.margin[3];
                return (w, w);
            }
            self.outer_intrinsic_contribution(c)
        } else if container_vertical {
            self.grid_vertical_inline_contribution(c)
        } else {
            self.vertical_outer_intrinsic_contribution(c)
        }
    }

    /// 沿用父网格某一轴的 subgrid：把它的子项目按子网格自身的放置换算到父网格的轨道上。
    /// 首尾轨道计入子网格在该侧的外边距、边框和内边距；与内侧间隙相邻的端点计入间距差；
    /// 反向轴上的区间整体倒转。
    fn grid_subgrid_contributions(
        &mut self,
        sub: NodeId,
        map: &SubgridMap,
        parent_columns: bool,
        axis: &SubAxis,
        horizontal: bool,
        out: &mut Vec<Contribution>,
    ) {
        let n = axis.span.1.saturating_sub(axis.span.0);
        if n == 0 {
            return;
        }
        let ss = self.style(sub).clone();
        let own_columns = map.own_columns(parent_columns);
        let raw = self.dom.node(sub).children.clone();
        let flat = self.flatten_display_contents_readonly(&raw);
        let kids = self.flex_items_from_flat(&flat);
        let mut names = axis.names.clone();
        if axis.reversed {
            names.reverse();
        }
        let mut entry = Subgrid::default();
        if own_columns {
            entry.column_span = Some(n);
            entry.column_gap = axis.gap;
            entry.column_names = names;
        } else {
            entry.row_span = Some(n);
            entry.row_gap = axis.gap;
            entry.row_names = names;
        }
        let gaps = self.grid_effective_gaps(&ss, None, None, Some(&entry));
        let setup = self.grid_setup(&ss, &kids, None, None, None, gaps, Some(&entry));
        let own_gap = if own_columns { gaps.0 } else { gaps.1 };
        let delta = subgrid::gap_delta(own_gap, axis.gap);
        let kid_contrib =
            self.grid_axis_contributions(sub, &ss, &kids, &setup, own_columns, own_gap, horizontal);
        let (_, own_rev) = subgrid::axis_physical(ss.writing_mode, ss.direction, own_columns);
        let (start, end) = axis_insets(&ss, horizontal, own_rev);
        for mut c in kid_contrib {
            let a = c.start.min(n - 1);
            let b = c.end.clamp(a + 1, n);
            let mut extra = delta * subgrid::inner_edges(a, b, n) as f64;
            if a == 0 {
                extra += start;
            }
            if b >= n {
                extra += end;
            }
            c.min_content = (c.min_content + extra).max(0.);
            c.max_content = (c.max_content + extra).max(0.);
            c.minimum = (c.minimum + extra).max(0.);
            let (a, b) = subgrid::flip((a, b), n, axis.reversed);
            c.start = axis.span.0 + a;
            c.end = axis.span.0 + b;
            out.push(c);
        }
    }

    /// 父网格给第 `k` 个项目（subgrid）的登记信息。`col_sizes / row_sizes` 为父网格
    /// 已定下的轨道尺寸（尚未定下的轴传 `None`，之后由 [`Self::grid_subgrid_set_tracks`] 补登）。
    #[allow(clippy::too_many_arguments)]
    fn grid_subgrid_entry(
        &self,
        container: &ComputedStyle,
        c: NodeId,
        map: &SubgridMap,
        setup: &Setup,
        k: usize,
        col_sizes: Option<&[f64]>,
        row_sizes: Option<&[f64]>,
        gaps: (f64, f64),
    ) -> Subgrid {
        let mut e = Subgrid::default();
        for parent_columns in [true, false] {
            let Some(reversed) = map.axis(parent_columns) else {
                continue;
            };
            let span = setup.span(parent_columns, k);
            let n = span.1 - span.0;
            let mut names = setup.line_names(parent_columns, span.0, span.1);
            if reversed {
                names.reverse();
            }
            let gap = if parent_columns { gaps.0 } else { gaps.1 };
            let sizes = if parent_columns { col_sizes } else { row_sizes };
            let tracks = sizes
                .and_then(|s| s.get(span.0..span.1))
                .map(|s| self.grid_subgrid_tracks(container, c, map, parent_columns, s));
            if map.own_columns(parent_columns) {
                e.column_span = Some(n);
                e.columns = tracks;
                e.column_gap = gap;
                e.column_names = names;
            } else {
                e.row_span = Some(n);
                e.rows = tracks;
                e.row_gap = gap;
                e.row_names = names;
            }
        }
        e
    }

    /// 父网格某一轴上跨越的轨道尺寸换成子网格自身轴的顺序，再扣除子网格首尾两侧的
    /// 外边距、边框和内边距。
    fn grid_subgrid_tracks(
        &self,
        container: &ComputedStyle,
        c: NodeId,
        map: &SubgridMap,
        parent_columns: bool,
        sizes: &[f64],
    ) -> Vec<f64> {
        let cs = self.style(c);
        let own_columns = map.own_columns(parent_columns);
        let (horizontal, _) =
            subgrid::axis_physical(container.writing_mode, container.direction, parent_columns);
        let (_, own_rev) = subgrid::axis_physical(cs.writing_mode, cs.direction, own_columns);
        let mut v = sizes.to_vec();
        if map.axis(parent_columns) == Some(true) {
            v.reverse();
        }
        let (start, end) = axis_insets(cs, horizontal, own_rev);
        inset_tracks(&v, start, end)
    }

    /// 父网格的行轴定下后，补登 subgrid 在对应自身轴上的轨道。
    fn grid_subgrid_set_tracks(
        &mut self,
        container: &ComputedStyle,
        c: NodeId,
        map: &SubgridMap,
        parent_columns: bool,
        sizes: &[f64],
    ) {
        let tracks = self.grid_subgrid_tracks(container, c, map, parent_columns, sizes);
        let own_columns = map.own_columns(parent_columns);
        if let Some(e) = self.grid_subgrid.get_mut(&c) {
            if own_columns {
                e.columns = Some(tracks);
            } else {
                e.rows = Some(tracks);
            }
        }
    }

    /// 项目排版是否依赖网格区域的块尺寸（物理高度）：自身的百分比高度 / 最小 / 最大高度
    /// 以区域为基准；被拉伸时项目高度确定，子元素的百分比高度又以它为基准
    /// （Blink 以拉伸后的尺寸作为确定的包含块尺寸再排一次）。
    fn grid_percent_height_dependent(&self, c: NodeId, stretched: bool) -> bool {
        is_percent_height(self.style(c)) || (stretched && self.grid_children_percent_height(c))
    }

    fn grid_children_percent_height(&self, c: NodeId) -> bool {
        self.dom.node(c).children.iter().any(|&k| {
            if self.dom.tag_name(k).is_none() {
                return false;
            }
            let ks = self.style(k);
            match ks.display {
                Display::None => false,
                Display::Contents => self.grid_children_percent_height(k),
                _ => is_percent_height(ks),
            }
        })
    }

    /// 网格项目的自身对齐：auto 换成容器的 *-items，flex-start / flex-end 换成 start / end；
    /// `normal` 对替换元素换成 start（fit-content），对非替换元素保留，表示隐式拉伸
    /// （Blink `AxisEdgeFromItemPosition`：`is_replaced ? kFitContent : kStretchImplicit`）。
    /// 各轴的自动尺寸行为见 [`AutoSize::from_alignment`]。
    fn grid_self_align(
        &self,
        container: &ComputedStyle,
        item: &FlexItem,
        inline_axis: bool,
    ) -> AlignItems {
        let (own, replaced) = match item.kind {
            FlexItemKind::Element(c) => {
                let style = self.style(c);
                (
                    if inline_axis {
                        style.grid.justify_self
                    } else {
                        style.align_self
                    },
                    crate::images::is_replaced(self.dom.tag_name(c)),
                )
            }
            FlexItemKind::Anonymous(_) => (AlignItems::Auto, false),
        };
        let items = if inline_axis {
            container.grid.justify_items
        } else {
            container.align_items
        };
        match own.or_items(items) {
            AlignItems::Normal | AlignItems::Auto if replaced => AlignItems::Start,
            AlignItems::Auto => AlignItems::Normal,
            AlignItems::FlexStart => AlignItems::Start,
            AlignItems::FlexEnd => AlignItems::End,
            other => other,
        }
    }

    /// 网格项目在某一轴上的 auto 尺寸是否拉伸到区域：显式 `stretch` 总是拉伸；`normal` 隐式拉伸，
    /// 但项目有比例、且比例能由另一轴确定本轴时让给比例（`ratio_decides`）。
    fn grid_item_stretches(align: AlignItems, ratio_decides: bool) -> bool {
        AutoSize::from_alignment(align, false).stretches(ratio_decides)
    }

    /// 与网格同向（物理轴相同）且 `aspect-ratio` 适用的项目：块轴尺寸由比例从行内尺寸换算。
    fn grid_item_ratio_parallel(&self, container: &ComputedStyle, c: NodeId) -> bool {
        let cs = self.style(c);
        cs.writing_mode.is_vertical() == container.writing_mode.is_vertical()
            && self.aspect_applies(c, cs)
    }

    /// 网格项目行内轴的自动尺寸行为（Blink `AxisEdgeFromItemPosition`）：行内轴有 auto 外边距时
    /// fit-content，否则按 `justify-self` 解析（见 [`AutoSize::from_alignment`]）。`ma` 是物理四边
    /// 的 auto 外边距，`vertical` 表示网格（与项目同向）的行内轴是物理竖直方向。
    fn grid_item_inline_auto(
        &self,
        container: &ComputedStyle,
        item: &FlexItem,
        ma: [bool; 4],
        vertical: bool,
    ) -> AutoSize {
        let auto_margin = if vertical {
            ma[0] || ma[2]
        } else {
            ma[1] || ma[3]
        };
        if auto_margin {
            AutoSize::FitContent
        } else {
            AutoSize::from_alignment(self.grid_self_align(container, item, true), false)
        }
    }

    /// 网格区域块尺寸确定后，块轴拉伸决定块尺寸、进而经比例决定行内尺寸的项目：返回块轴自动尺寸
    /// 行为与拉伸后的边框盒块尺寸。项目与网格同向、块尺寸 auto、块轴无 auto 外边距，且
    /// （Blink `ComputeInlineSizeForFragmentInternal` / `ComputeReplacedSize`，CfT 158 实测）：
    /// - 非替换比例项目：行内尺寸 auto；块轴显式 `stretch`，或块轴 `normal`（隐式拉伸）而行内轴
    ///   fit-content；
    /// - 替换元素：块轴显式 `stretch`（`normal` 对替换元素是 fit-content），块尺寸固定为拉伸值。
    ///
    /// `area_block` 是网格区域的块尺寸。
    fn grid_item_ratio_block(
        &self,
        container: &ComputedStyle,
        item: &FlexItem,
        area_block: f64,
    ) -> Option<(AutoSize, f64)> {
        let FlexItemKind::Element(c) = item.kind else {
            return None;
        };
        let vertical = container.writing_mode.is_vertical();
        let cs = self.style(c);
        let replaced = crate::images::is_replaced(self.dom.tag_name(c));
        let (inline_len, block_len) = if vertical {
            (cs.height, cs.width)
        } else {
            (cs.width, cs.height)
        };
        if cs.writing_mode.is_vertical() != vertical
            || !matches!(block_len, LengthOrAuto::Auto)
            || (!replaced
                && (!self.aspect_applies(c, cs) || !matches!(inline_len, LengthOrAuto::Auto)))
        {
            return None;
        }
        let (m, ma, hp, vp) = self.flex_item_mbp(item);
        let block_auto_margin = if vertical {
            ma[1] || ma[3]
        } else {
            ma[0] || ma[2]
        };
        if block_auto_margin {
            return None;
        }
        let block = AutoSize::from_alignment(self.grid_self_align(container, item, false), false);
        let inline = self.grid_item_inline_auto(container, item, ma, vertical);
        let resolves = block == AutoSize::StretchExplicit
            || (!replaced && block == AutoSize::StretchImplicit && inline == AutoSize::FitContent);
        if !resolves {
            return None;
        }
        let border = if vertical {
            let raw = (area_block - m[1] - m[3] - hp).max(0.);
            self.clamp_content_width(raw, cs, area_block, hp) + hp
        } else {
            let raw = (area_block - m[0] - m[2] - vp).max(0.);
            self.clamp_content_height(raw, cs, Some(area_block), vp) + vp
        };
        Some((block, border))
    }

    /// 与网格正交的比例项目在网格行内轴上的尺寸（内容区）：网格行内轴是项目的块轴，项目行内
    /// 尺寸确定时块尺寸由比例换算（Blink `ComputeBlockSizeForFragmentInternal`：隐式拉伸遇到比例
    /// 时让给比例；显式 `stretch` 仍拉伸）。`inline_auto` 是网格行内轴的自动尺寸行为。
    fn grid_orthogonal_ratio_size(
        &self,
        container: &ComputedStyle,
        c: NodeId,
        inline_auto: AutoSize,
    ) -> Option<f64> {
        let cs = self.style(c);
        let vertical = container.writing_mode.is_vertical();
        if cs.writing_mode.is_vertical() == vertical || inline_auto == AutoSize::StretchExplicit {
            return None;
        }
        // 项目自身的行内尺寸（网格块轴）：横排网格里的竖排项目是高度，反之是宽度。
        let (own_inline, pb) = if vertical {
            (
                cs.width,
                cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3],
            )
        } else {
            (
                cs.height,
                cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2],
            )
        };
        let inline = self
            .resolve_length_raw(own_inline, None)
            .map(|v| Self::to_content_size(v, pb, cs.box_sizing))?;
        self.aspect_block_from_inline(c, cs, inline)
    }

    /// 横排网格：项目在网格区域内的内容宽度与相对区域物理左边的外边距盒偏移。
    /// `block` 是区域块尺寸确定后让比例生效的块轴拉伸（见 [`Self::grid_item_ratio_block`]）。
    fn grid_item_inline(
        &mut self,
        container: &ComputedStyle,
        item: &FlexItem,
        area_w: f64,
        block: Option<(AutoSize, f64)>,
    ) -> (f64, f64) {
        let FlexItemKind::Element(c) = item.kind else {
            return (area_w, 0.);
        };
        let rtl = container.direction == Direction::Rtl;
        let cs = self.item_sizing_style(c, Some(area_w), None);
        let (m, ma, hp, vp) = self.flex_item_mbp(item);
        let align = self.grid_self_align(container, item, true);
        let inline_auto = self.grid_item_inline_auto(container, item, ma, false);
        let space = InlineSpace {
            inline: inline_auto,
            block: block.map_or(AutoSize::FitContent, |b| b.0),
            stretched_block: block.map(|b| b.1),
            ..InlineSpace::fit_content(area_w)
        };
        let mut size = if let Some(px) = self.resolve_length_raw(cs.width, Some(area_w)) {
            Self::to_content_size(px, hp, cs.box_sizing)
        } else if let Some(w) = self.aspect_auto_width(c, &cs, space) {
            // aspect-ratio：高度确定时按比例取宽，否则按对齐拉伸或收缩适应，并受转移范围约束。
            w
        } else if let Some(w) = self.grid_orthogonal_ratio_size(container, c, inline_auto) {
            // 正交的竖排比例项目：宽度是它的块尺寸，由确定的高度经比例换算。
            w
        } else if inline_auto != AutoSize::FitContent {
            (area_w - m[1] - m[3] - hp).max(0.)
        } else if crate::images::is_replaced(self.dom.tag_name(c)) {
            // 替换元素：按替换尺寸算法以网格区域为可用行内尺寸（Blink 网格项目的约束空间），
            // 块轴显式拉伸时块尺寸固定为拉伸值。
            let saved = block.map(|b| self.height_override.insert(c, (b.1 - vp).max(0.)));
            let w = self.replaced_content_size(c, &cs, area_w).0;
            match saved {
                Some(Some(prev)) => {
                    self.height_override.insert(c, prev);
                }
                Some(None) => {
                    self.height_override.remove(&c);
                }
                None => {}
            }
            w
        } else {
            // fit-content：min(max-content, max(min-content, 区域))。
            let (mn, mx) = self.outer_intrinsic_contribution(c);
            (mx.min(mn.max(area_w)) - m[1] - m[3] - hp).max(0.)
        };
        size = self.clamp_content_width(size, &cs, area_w, hp);
        let free = area_w - size - hp - m[1] - m[3];
        let left = if ma[1] && ma[3] {
            free.max(0.) / 2.
        } else if ma[3] {
            free.max(0.)
        } else if ma[1] {
            0.
        } else {
            self_offset(align, free, rtl, true)
        };
        (size, left)
    }

    /// 排版结束后撤销按项目登记的临时信息（网格区域高度、subgrid 轨道）。
    fn grid_forget_items(&mut self, style: &ComputedStyle, items: &[FlexItem]) {
        for it in items {
            if let FlexItemKind::Element(c) = it.kind {
                self.grid_area_heights.remove(&c);
                self.grid_area_widths.remove(&c);
                if self.grid_subgrid_map(style, it).any() {
                    self.grid_subgrid.remove(&c);
                }
            }
        }
    }

    /// 横排网格容器的布局入口。返回（内容高度，首行基线相对内容盒顶的距离）。
    pub(super) fn layout_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &mut [FlexItem],
        origin: (f64, f64),
        available: f64,
        height: Option<f64>,
    ) -> (f64, Option<f64>) {
        let (x, y) = origin;
        let rtl = style.direction == Direction::Rtl;
        let sub = self.grid_subgrid.get(&id).cloned();
        let (col_gap, row_gap) =
            self.grid_effective_gaps(style, Some(available), height, sub.as_ref());
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let block_limit =
            self.resolve_max_size_content(style.max_height, None, vp, style.box_sizing, None);
        let setup = self.grid_setup(
            style,
            items,
            Some(available),
            height,
            block_limit,
            (col_gap, row_gap),
            sub.as_ref(),
        );
        let n = items.len();

        // ---- 列（行内轴）
        let widths = match Self::grid_inherited_tracks(
            sub.as_ref(),
            true,
            col_gap,
            setup.columns.tracks.len(),
        ) {
            Some(w) => w,
            None => {
                let contrib =
                    self.grid_axis_contributions(id, style, items, &setup, true, col_gap, true);
                track::size_tracks(&Input {
                    tracks: &setup.columns.tracks,
                    items: &contrib,
                    gap: col_gap,
                    collapsed: &setup.columns.collapsed,
                    space: Space::Definite(available),
                    stretch: stretches(style.grid.justify_content),
                })
            }
        };
        let (col_start, col_end) = track_positions(
            &widths,
            &setup.columns.collapsed,
            col_gap,
            available,
            style.grid.justify_content,
            style.grid.justify_content_safe,
            rtl,
        );

        // ---- 以列宽排版项目（网格区域块尺寸未定：项目内百分比高度按 auto）
        let mut pos_x = Vec::with_capacity(n);
        for (k, item) in items.iter_mut().enumerate() {
            let (c0, c1) = setup.placed.columns[k];
            let a0 = col_start.get(c0).copied().unwrap_or(0.);
            let a1 = col_end.get(c1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_w = (a1 - a0).max(0.);
            let area_left = if rtl { x + available - a1 } else { x + a0 };
            let map = self.grid_subgrid_map(style, item);
            if let (FlexItemKind::Element(c), true) = (&item.kind, map.any()) {
                let entry = self.grid_subgrid_entry(
                    style,
                    *c,
                    &map,
                    &setup,
                    k,
                    Some(widths.as_slice()),
                    None,
                    (col_gap, row_gap),
                );
                self.grid_subgrid.insert(*c, entry);
            }
            let (cw, left) = self.grid_item_inline(style, item, area_w, None);
            let ix = snap_layout_unit(area_left + left);
            pos_x.push(ix);
            let first = self.display_items.len();
            let (h, base) = self.layout_flex_item_at(id, item, ix, y, cw);
            item.paint_range = first..self.display_items.len();
            item.border_cross = h;
            item.target = cw;
            item.baseline = base;
        }

        // ---- 行（块轴）贡献，含基线对齐的补偿
        let aligns: Vec<AlignItems> = items
            .iter()
            .map(|it| self.grid_self_align(style, it, false))
            .collect();
        let rows_n = setup.rows.tracks.len();
        let mut max_ascent = vec![0f64; rows_n];
        let ascent = |this: &Self, it: &FlexItem| -> f64 {
            let (m, _, _, _) = this.flex_item_mbp(it);
            m[0] + it.baseline.unwrap_or(it.border_cross)
        };
        for (k, it) in items.iter().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            if aligns[k] == AlignItems::Baseline && r1 == r0 + 1 && r0 < rows_n {
                max_ascent[r0] = max_ascent[r0].max(ascent(self, it));
            }
        }
        let mut row_contrib = Vec::with_capacity(n);
        for (k, it) in items.iter().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            let map = self.grid_subgrid_map(style, it);
            if let (FlexItemKind::Element(c), Some(reversed)) = (&it.kind, map.rows) {
                if map.orthogonal {
                    // 正交 subgrid：本网格的行轴对应它的列轴（物理竖直），按其子项目的
                    // 内在贡献并入（它的列轴此时还没有排版结果可回传）。
                    let axis = SubAxis {
                        span: (r0, r1),
                        gap: row_gap,
                        names: setup.line_names(false, r0, r1),
                        reversed,
                    };
                    self.grid_subgrid_contributions(
                        *c,
                        &map,
                        false,
                        &axis,
                        false,
                        &mut row_contrib,
                    );
                } else {
                    let reported = self
                        .grid_subgrid
                        .get(c)
                        .map(|s| s.reported_rows.clone())
                        .unwrap_or_default();
                    for (a, b, h) in reported {
                        let start = (r0 + a).min(r1 - 1);
                        row_contrib.push(Contribution {
                            start,
                            end: (r0 + b).clamp(start + 1, r1),
                            min_content: h,
                            max_content: h,
                            minimum: h,
                        });
                    }
                }
                continue;
            }
            let (m, _, _, vp_item) = self.flex_item_mbp(it);
            let mut outer = it.border_cross + m[0] + m[2];
            let mut minimum = match it.kind {
                FlexItemKind::Element(c) => {
                    let cs = self.style(c);
                    if !matches!(cs.min_height, MinSize::Auto) {
                        self.resolve_min_size_content(
                            cs.min_height,
                            None,
                            vp_item,
                            cs.box_sizing,
                            None,
                        )
                        .unwrap_or(0.)
                            + vp_item
                            + m[0]
                            + m[2]
                    } else if cs.overflow_scroll_or_clip
                        || !spans_auto_min(&setup.rows.tracks, (r0, r1))
                    {
                        vp_item + m[0] + m[2]
                    } else {
                        outer
                    }
                }
                FlexItemKind::Anonymous(_) => outer,
            };
            if aligns[k] == AlignItems::Baseline && r1 == r0 + 1 && r0 < rows_n {
                let shim = max_ascent[r0] - ascent(self, it);
                outer += shim;
                minimum += shim;
            }
            row_contrib.push(Contribution {
                start: r0,
                end: r1,
                min_content: outer,
                max_content: outer,
                minimum,
            });
        }
        // 第一遍排版的行 subgrid：把行贡献写回父网格（计入首尾的外边距、边框、内边距与间距差）。
        if let Some(s) = sub
            .as_ref()
            .filter(|s| s.row_span.is_some() && s.rows.is_none())
        {
            let span = s.row_span.unwrap_or(0);
            let delta = subgrid::gap_delta(row_gap, s.row_gap);
            let (top, bottom) = axis_insets(style, false, false);
            let reported: Vec<(usize, usize, f64)> = row_contrib
                .iter()
                .map(|c| {
                    let mut h =
                        c.max_content + delta * subgrid::inner_edges(c.start, c.end, span) as f64;
                    if c.start == 0 {
                        h += top;
                    }
                    if c.end >= span {
                        h += bottom;
                    }
                    (c.start, c.end, h.max(0.))
                })
                .collect();
            if let Some(entry) = self.grid_subgrid.get_mut(&id) {
                entry.reported_rows = reported;
            }
        }
        let heights = match Self::grid_inherited_tracks(sub.as_ref(), false, row_gap, rows_n) {
            Some(h) => h,
            None => track::size_tracks(&Input {
                tracks: &setup.rows.tracks,
                items: &row_contrib,
                gap: row_gap,
                collapsed: &setup.rows.collapsed,
                space: height.map_or(Space::Indefinite, Space::Definite),
                stretch: stretches(style.grid.align_content),
            }),
        };
        let visible_rows = setup.rows.collapsed.iter().filter(|c| !**c).count();
        let natural = heights.iter().sum::<f64>() + row_gap * visible_rows.saturating_sub(1) as f64;
        let (row_start, row_end) = track_positions(
            &heights,
            &setup.rows.collapsed,
            row_gap,
            height.unwrap_or(natural),
            style.grid.align_content,
            style.grid.align_content_safe,
            false,
        );
        // 以本容器为包含块的脱流子元素：记下其网格区域（物理边到内边距盒的距离）。
        self.grid_record_out_of_flow(
            id,
            style,
            &OofAxis {
                starts: &col_start,
                ends: &col_end,
                names: &setup.column_names,
                offset: setup.placed.column_offset,
                horizontal: true,
                reversed: rtl,
                pad_start: if rtl {
                    style.padding[1]
                } else {
                    style.padding[3]
                },
            },
            &OofAxis {
                starts: &row_start,
                ends: &row_end,
                names: &setup.row_names,
                offset: setup.placed.row_offset,
                horizontal: false,
                reversed: false,
                pad_start: style.padding[0],
            },
        );

        // ---- 块轴对齐、拉伸、百分比高度与行 subgrid 的第二遍排版
        let mut tops = vec![0f64; n];
        for (k, item) in items.iter_mut().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            let a0 = row_start.get(r0).copied().unwrap_or(0.);
            let a1 = row_end.get(r1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_h = (a1 - a0).max(0.);
            // 正交项目先按最终行轨道确定行内尺寸，再按新的换行结果求块尺寸与对齐。
            let orthogonal = if let FlexItemKind::Element(c) = item.kind {
                self.grid_area_heights.insert(c, area_h);
                self.style(c).writing_mode.is_vertical()
            } else {
                false
            };
            let block = self.grid_item_ratio_block(style, item, area_h);
            if orthogonal || block.is_some() {
                let (c0, c1) = setup.placed.columns[k];
                let ca0 = col_start.get(c0).copied().unwrap_or(0.);
                let ca1 = col_end.get(c1.saturating_sub(1)).copied().unwrap_or(ca0);
                let area_w = (ca1 - ca0).max(0.);
                let area_left = if rtl { x + available - ca1 } else { x + ca0 };
                let (cw, left) = self.grid_item_inline(style, item, area_w, block);
                let replaced = matches!(item.kind, FlexItemKind::Element(c)
                    if crate::images::is_replaced(self.dom.tag_name(c)));
                if orthogonal || replaced || (cw - item.target).abs() > 1e-9 {
                    self.display_items.discard(item.paint_range.clone());
                    let ix = snap_layout_unit(area_left + left);
                    let first = self.display_items.len();
                    // 替换元素的块尺寸固定为拉伸值。
                    let fixed = match (&item.kind, block) {
                        (FlexItemKind::Element(c), Some(block)) if replaced => {
                            let (_, _, _, vp_item) = self.flex_item_mbp(item);
                            self.height_override.insert(*c, (block.1 - vp_item).max(0.));
                            Some(*c)
                        }
                        _ => None,
                    };
                    let (h, base) = self.layout_flex_item_at(id, item, ix, y, cw);
                    if let Some(c) = fixed {
                        self.height_override.remove(&c);
                    }
                    item.paint_range = first..self.display_items.len();
                    item.border_cross = h;
                    item.target = cw;
                    item.baseline = base;
                    pos_x[k] = ix;
                }
            }
            let (m, ma, _, vp_item) = self.flex_item_mbp(item);
            let rem = area_h - m[0] - m[2] - item.border_cross;
            let align = aligns[k];
            let single_row = r1 == r0 + 1 && r0 < rows_n;
            if let FlexItemKind::Element(c) = item.kind {
                let cs = self.item_sizing_style(c, None, Some(area_h));
                let map = self.grid_subgrid_map(style, item);
                let row_sub = map.rows.is_some();
                let stretch = !ma[0]
                    && !ma[2]
                    && Self::grid_item_stretches(align, self.grid_item_ratio_parallel(style, c))
                    && matches!(cs.height, LengthOrAuto::Auto)
                    && !crate::images::is_replaced(self.dom.tag_name(c));
                if row_sub {
                    self.grid_subgrid_set_tracks(style, c, &map, false, &heights[r0..r1]);
                }
                let pct = !orthogonal && self.grid_percent_height_dependent(c, stretch);
                // subgrid 在沿用的轴上总是填满网格区域。拉伸项目的块尺寸就是区域尺寸
                // （Blink `GridLayoutAlgorithm` 给拉伸项目固定块尺寸，内容放不下时溢出，
                // 不回退到内容高度），所以区域比内容矮时同样要收缩。
                let fill = row_sub || stretch;
                if row_sub || (stretch && rem.abs() > 1e-9) || pct {
                    let target = self.clamp_content_height(
                        (area_h - m[0] - m[2] - vp_item).max(0.),
                        &cs,
                        Some(area_h),
                        vp_item,
                    );
                    let needs_relayout = row_sub
                        || orthogonal
                        || pct
                        || self.dom.tag_name(c) == Some("button")
                        || cs.grid.active
                        || matches!(cs.display, Display::Flex | Display::InlineFlex);
                    if needs_relayout {
                        self.display_items.discard(item.paint_range.clone());
                        if fill {
                            self.height_override.insert(c, target);
                        }
                        let first = self.display_items.len();
                        let top = snap_layout_unit(a0);
                        let (h, base) =
                            self.layout_flex_item_at(id, item, pos_x[k], y + top, item.target);
                        if fill {
                            self.height_override.remove(&c);
                        }
                        item.paint_range = first..self.display_items.len();
                        item.border_cross = h;
                        item.baseline = base;
                        if fill {
                            tops[k] = top;
                            continue;
                        }
                        // 只因百分比高度重排：按新尺寸重新求块轴对齐偏移。
                        let rem = area_h - m[0] - m[2] - h;
                        let shift = if align == AlignItems::Baseline && single_row {
                            Some(max_ascent[r0] - ascent(self, item))
                        } else {
                            None
                        };
                        let dy = snap_layout_unit(block_delta(ma, align, rem, shift));
                        if dy != 0. {
                            self.shift_nodes_y(&item.nodes(), dy);
                        }
                        tops[k] = top + dy;
                        continue;
                    }
                    if let Some(rect) = self.box_rects.get_mut(&c) {
                        rect.height = snap_layout_unit(target + vp_item);
                    }
                    item.border_cross = snap_layout_unit(target + vp_item);
                }
            }
            let shift = if align == AlignItems::Baseline && single_row {
                Some(max_ascent[r0] - ascent(self, item))
            } else {
                None
            };
            let dy = snap_layout_unit(a0 + block_delta(ma, align, rem, shift));
            if dy != 0. {
                self.shift_nodes_y(&item.nodes(), dy);
            }
            tops[k] = dy;
        }
        self.grid_forget_items(style, items);

        // ---- 首行基线（§10.?：首行有基线对齐项目时取共享基线，否则取网格序第一个项目）
        let first_row: Vec<usize> = (0..n).filter(|&k| setup.placed.rows[k].0 == 0).collect();
        let first = if let Some(&k) = first_row
            .iter()
            .find(|&&k| aligns[k] == AlignItems::Baseline && setup.placed.rows[k].1 == 1)
        {
            Some(tops[k] - (max_ascent[0] - ascent(self, &items[k])) + max_ascent[0])
        } else {
            first_row
                .iter()
                .min_by_key(|&&k| (setup.placed.columns[k].0, k))
                .map(|&k| tops[k] + ascent(self, &items[k]))
        };
        (natural, first)
    }

    /// 横排网格容器内容区的 (min-content, max-content) 宽度。
    pub(super) fn intrinsic_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        children: &[NodeId],
    ) -> (f64, f64) {
        let items = self.flex_items_from_flat(children);
        self.grid_intrinsic_inline(id, style, &items, false)
    }

    fn grid_intrinsic_inline(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        items: &[FlexItem],
        vertical: bool,
    ) -> (f64, f64) {
        let (col_gap, row_gap) = self.grid_gaps(style, None, None);
        let setup = self.grid_setup(style, items, None, None, None, (col_gap, row_gap), None);
        let contrib =
            self.grid_axis_contributions(id, style, items, &setup, true, col_gap, !vertical);
        let visible = setup.columns.collapsed.iter().filter(|c| !**c).count();
        let gaps = col_gap * visible.saturating_sub(1) as f64;
        let size = |space: Space| -> f64 {
            track::size_tracks(&Input {
                tracks: &setup.columns.tracks,
                items: &contrib,
                gap: col_gap,
                collapsed: &setup.columns.collapsed,
                space,
                stretch: false,
            })
            .iter()
            .sum::<f64>()
                + gaps
        };
        let min = size(Space::MinContent);
        let max = size(Space::MaxContent);
        (min, max.max(min))
    }

    // ------------------------------------------------------------ 竖排网格

    /// 竖排网格项目在容器行内轴（物理竖直）上的外边距盒 (min, max) 贡献。
    fn grid_vertical_inline_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        let vp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let margins = cs.margin[0] + cs.margin[2];
        if cs.writing_mode.is_vertical() {
            if cs.has_inline_keywords() {
                return self.vertical_outer_intrinsic_contribution(c);
            }
            let (mut mn, mut mx) = match self.resolve_length_raw(cs.height, None) {
                Some(v) => {
                    let h = Self::to_content_size(v, vp, cs.box_sizing);
                    (h, h)
                }
                // aspect-ratio：块尺寸（宽度）确定时贡献比例换算的高度。
                None => self
                    .aspect_contribution_inline(c)
                    .unwrap_or_else(|| self.vertical_intrinsic_heights(c)),
            };
            if let Some(max) =
                self.resolve_max_size_content(cs.max_height, None, vp, cs.box_sizing, None)
            {
                mn = mn.min(max);
                mx = mx.min(max);
            }
            if let Some(min) =
                self.resolve_min_size_content(cs.min_height, None, vp, cs.box_sizing, None)
            {
                mn = mn.max(min);
                mx = mx.max(min);
            }
            (mn + vp + margins, mx + vp + margins)
        } else {
            // 正交的横排项目：其块尺寸（高度）就是在本网格行内轴上的贡献，试排一次后撤销绘制。
            let first = self.display_items.len();
            let _ = self.layout_orthogonal_horizontal_block(c, 0., 0., &cs);
            let end = self.display_items.len();
            self.display_items.discard(first..end);
            let h = self.box_rects.get(&c).map_or(0., |r| r.height);
            (h + margins, h + margins)
        }
    }

    /// 竖排网格容器内容区的 (min-content, max-content) 行内尺寸（物理高度）。
    pub(super) fn vertical_intrinsic_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> (f64, f64) {
        let flat = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let items = self.flex_items_from_flat(&flat);
        self.grid_intrinsic_inline(id, style, &items, true)
    }

    /// 竖排网格容器：在给定内容盒行内尺寸（物理高度）下排版，返回自然块尺寸（物理宽度）。
    /// 项目先排在 x = 0，行尺寸确定后再平移到所在行。连续文本是匿名网格项目
    /// （CSS Grid 1 §6.1），按竖排匿名块排版。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_grid(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        content_x: f64,
        content_y: f64,
        inline: f64,
        explicit_block: Option<f64>,
    ) -> f64 {
        let lr = style.writing_mode == WritingMode::VerticalLr;
        let rtl = style.direction == Direction::Rtl;
        let wm = style.writing_mode;
        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children);
        let sub = self.grid_subgrid.get(&id).cloned();
        let (col_gap, row_gap) =
            self.grid_effective_gaps(style, Some(inline), explicit_block, sub.as_ref());
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let block_limit =
            self.resolve_max_size_content(style.max_width, None, hp, style.box_sizing, None);
        let setup = self.grid_setup(
            style,
            &items,
            Some(inline),
            explicit_block,
            block_limit,
            (col_gap, row_gap),
            sub.as_ref(),
        );
        let n = items.len();
        let sizes = match Self::grid_inherited_tracks(
            sub.as_ref(),
            true,
            col_gap,
            setup.columns.tracks.len(),
        ) {
            Some(s) => s,
            None => {
                let contrib =
                    self.grid_axis_contributions(id, style, &items, &setup, true, col_gap, false);
                track::size_tracks(&Input {
                    tracks: &setup.columns.tracks,
                    items: &contrib,
                    gap: col_gap,
                    collapsed: &setup.columns.collapsed,
                    space: Space::Definite(inline),
                    stretch: stretches(style.grid.justify_content),
                })
            }
        };
        let (col_start, col_end) = track_positions(
            &sizes,
            &setup.columns.collapsed,
            col_gap,
            inline,
            style.grid.justify_content,
            style.grid.justify_content_safe,
            false,
        );
        // ---- 行内轴：项目排在 x = 0，物理纵向就位。
        let mut widths = vec![0f64; n];
        let mut tops = vec![0f64; n];
        let mut area_hs = vec![0f64; n];
        let mut area_tops = vec![0f64; n];
        let mut inline_stretched = vec![false; n];
        for (k, item) in items.iter_mut().enumerate() {
            let (c0, c1) = setup.placed.columns[k];
            let a0 = col_start.get(c0).copied().unwrap_or(0.);
            let a1 = col_end.get(c1.saturating_sub(1)).copied().unwrap_or(a0);
            let area_h = (a1 - a0).max(0.);
            let area_top = if rtl {
                content_y + inline - a1
            } else {
                content_y + a0
            };
            area_hs[k] = area_h;
            area_tops[k] = area_top;
            let c = match &item.kind {
                FlexItemKind::Anonymous(nodes) => {
                    // 匿名项目总是拉伸：行内尺寸即区域高度。
                    let nodes = nodes.clone();
                    let first = self.display_items.len();
                    let w = self.grid_layout_vertical_anonymous(id, &nodes, area_top, area_h, wm);
                    item.paint_range = first..self.display_items.len();
                    item.target = area_h;
                    tops[k] = area_top;
                    widths[k] = w;
                    continue;
                }
                FlexItemKind::Element(c) => *c,
            };
            let map = self.grid_subgrid_map(style, item);
            if map.any() {
                let entry = self.grid_subgrid_entry(
                    style,
                    c,
                    &map,
                    &setup,
                    k,
                    Some(sizes.as_slice()),
                    None,
                    (col_gap, row_gap),
                );
                self.grid_subgrid.insert(c, entry);
            }
            // 网格区域的物理高度在竖排网格里是行内轴，排版前就确定。
            self.grid_area_heights.insert(c, area_h);
            let cs = self.item_sizing_style(c, None, Some(area_h));
            let (m, ma, _, vp) = self.flex_item_mbp(item);
            let align = self.grid_self_align(style, item, true);
            let resolved = self.resolve_length_raw(cs.height, Some(area_h));
            // aspect-ratio（同横排 `grid_item_inline`）：与网格同向的比例项目的行内尺寸（高度）
            // 按自动尺寸行为求——宽度确定时取比例换算值，否则按对齐拉伸或收缩适应，并受转移范围
            // 约束。行轨道此时未定，块轴拉伸让比例生效的情形在块轴遍重求。
            let aspect_h = if resolved.is_none()
                && map.columns.is_none()
                && self.grid_item_ratio_parallel(style, c)
            {
                let space = InlineSpace {
                    inline: self.grid_item_inline_auto(style, item, ma, true),
                    ..InlineSpace::fit_content(area_h)
                };
                self.aspect_auto_inline_size(c, &cs, space)
            } else {
                None
            };
            // 拉伸（含沿用列轴的 subgrid）：高度取区域高度。横排项目的高度是它的块尺寸，
            // 也一样拉伸（排版时以确定高度传入）。
            // 正交的横排比例项目：高度是它的块尺寸，由确定的宽度经比例换算。
            let ortho_h = if resolved.is_none() && map.columns.is_none() {
                let inline_auto = self.grid_item_inline_auto(style, item, ma, true);
                self.grid_orthogonal_ratio_size(style, c, inline_auto)
            } else {
                None
            };
            let stretched = resolved.is_none()
                && aspect_h.is_none()
                && ortho_h.is_none()
                && (Self::grid_item_stretches(align, false) || map.columns.is_some())
                && !ma[0]
                && !ma[2];
            let mut h = if let Some(px) = resolved {
                Self::to_content_size(px, vp, cs.box_sizing)
            } else if let Some(h) = aspect_h {
                h
            } else if let Some(h) = ortho_h {
                h
            } else if stretched {
                (area_h - m[0] - m[2] - vp).max(0.)
            } else if crate::images::is_replaced(self.dom.tag_name(c))
                && cs.writing_mode.is_vertical()
            {
                // 替换元素：按替换尺寸算法以网格区域为可用行内尺寸（同横排网格）。
                self.replaced_content_size(c, &cs, area_h).1
            } else {
                let (mn, mx) = self.grid_vertical_inline_contribution(c);
                (mx.min(mn.max(area_h)) - m[0] - m[2] - vp).max(0.)
            };
            h = self.clamp_content_height(h, &cs, Some(area_h), vp);
            let free = area_h - h - vp - m[0] - m[2];
            let item_top =
                snap_layout_unit(area_top + vertical_inline_offset(ma, align, free, rtl));
            tops[k] = item_top;
            inline_stretched[k] = stretched;
            let first = self.display_items.len();
            let w = self.grid_layout_vertical_item(c, &cs, item_top, area_h, h, wm, stretched);
            item.paint_range = first..self.display_items.len();
            item.target = h;
            widths[k] = w;
        }
        // ---- 块轴（物理水平）：基线共享与行尺寸。
        let aligns: Vec<AlignItems> = items
            .iter()
            .map(|it| self.grid_self_align(style, it, false))
            .collect();
        let rows_n = setup.rows.tracks.len();
        let ascents: Vec<f64> = items
            .iter()
            .enumerate()
            .map(|(k, it)| self.grid_vertical_ascent(it, widths[k], lr))
            .collect();
        let mut max_ascent = vec![0f64; rows_n];
        for k in 0..n {
            let (r0, r1) = setup.placed.rows[k];
            if aligns[k] == AlignItems::Baseline && r1 == r0 + 1 && r0 < rows_n {
                max_ascent[r0] = max_ascent[r0].max(ascents[k]);
            }
        }
        let shim = |k: usize| -> Option<f64> {
            let (r0, r1) = setup.placed.rows[k];
            (aligns[k] == AlignItems::Baseline && r1 == r0 + 1 && r0 < rows_n)
                .then(|| max_ascent[r0] - ascents[k])
        };
        let mut row_contrib = Vec::with_capacity(n);
        for (k, it) in items.iter().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            let (outer, minimum) = match it.kind {
                FlexItemKind::Anonymous(_) => (widths[k], widths[k]),
                FlexItemKind::Element(c) => {
                    let map = self.grid_subgrid_map(style, it);
                    if let Some(reversed) = map.rows {
                        // 沿用行轴（物理水平）的 subgrid：按其子项目的内在贡献并入。
                        let axis = SubAxis {
                            span: (r0, r1),
                            gap: row_gap,
                            names: setup.line_names(false, r0, r1),
                            reversed,
                        };
                        self.grid_subgrid_contributions(
                            c,
                            &map,
                            false,
                            &axis,
                            true,
                            &mut row_contrib,
                        );
                        continue;
                    }
                    let cs = self.style(c);
                    let outer = widths[k] + cs.margin[1] + cs.margin[3];
                    let hp_item =
                        cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
                    let minimum = if !matches!(cs.min_width, MinSize::Auto) {
                        self.resolve_min_size_content(
                            cs.min_width,
                            None,
                            hp_item,
                            cs.box_sizing,
                            None,
                        )
                        .unwrap_or(0.)
                            + hp_item
                            + cs.margin[1]
                            + cs.margin[3]
                    } else if cs.overflow_scroll_or_clip
                        || !spans_auto_min(&setup.rows.tracks, (r0, r1))
                    {
                        hp_item + cs.margin[1] + cs.margin[3]
                    } else {
                        outer
                    };
                    (outer, minimum)
                }
            };
            let s = shim(k).unwrap_or(0.);
            row_contrib.push(Contribution {
                start: r0,
                end: r1,
                min_content: outer + s,
                max_content: outer + s,
                minimum: minimum + s,
            });
        }
        let row_sizes = match Self::grid_inherited_tracks(sub.as_ref(), false, row_gap, rows_n) {
            Some(r) => r,
            None => track::size_tracks(&Input {
                tracks: &setup.rows.tracks,
                items: &row_contrib,
                gap: row_gap,
                collapsed: &setup.rows.collapsed,
                space: explicit_block.map_or(Space::Indefinite, Space::Definite),
                stretch: stretches(style.grid.align_content),
            }),
        };
        let visible = setup.rows.collapsed.iter().filter(|c| !**c).count();
        let natural = row_sizes.iter().sum::<f64>() + row_gap * visible.saturating_sub(1) as f64;
        let total = explicit_block.unwrap_or(natural);
        let (row_start, row_end) = track_positions(
            &row_sizes,
            &setup.rows.collapsed,
            row_gap,
            total,
            style.grid.align_content,
            style.grid.align_content_safe,
            false,
        );
        self.grid_record_out_of_flow(
            id,
            style,
            &OofAxis {
                starts: &col_start,
                ends: &col_end,
                names: &setup.column_names,
                offset: setup.placed.column_offset,
                horizontal: false,
                reversed: rtl,
                pad_start: if rtl {
                    style.padding[2]
                } else {
                    style.padding[0]
                },
            },
            &OofAxis {
                starts: &row_start,
                ends: &row_end,
                names: &setup.row_names,
                offset: setup.placed.row_offset,
                horizontal: true,
                reversed: !lr,
                pad_start: if lr {
                    style.padding[3]
                } else {
                    style.padding[1]
                },
            },
        );
        // ---- 块轴对齐、拉伸、行 subgrid 的第二遍排版，并平移到所在行。
        for (k, item) in items.iter_mut().enumerate() {
            let (r0, r1) = setup.placed.rows[k];
            let b0 = row_start.get(r0).copied().unwrap_or(0.);
            let b1 = row_end.get(r1.saturating_sub(1)).copied().unwrap_or(b0);
            let area_w = (b1 - b0).max(0.);
            let area_left = if lr {
                content_x + b0
            } else {
                content_x + total - b1
            };
            let c = match &item.kind {
                FlexItemKind::Anonymous(nodes) => {
                    // 匿名项目拉伸到整个区域：文字列从块起点（rl 右侧、lr 左侧）排起。
                    let nodes = nodes.clone();
                    let free = area_w - widths[k];
                    let left_off = if lr { 0. } else { free };
                    let dx = snap_layout_unit(area_left + left_off);
                    if dx.abs() > 1e-9 {
                        self.shift_nodes(&nodes, dx, 0.);
                    }
                    continue;
                }
                FlexItemKind::Element(c) => *c,
            };
            self.grid_area_widths.insert(c, area_w);
            let cs = self.item_sizing_style(c, Some(area_w), Some(area_hs[k]));
            let (m, ma, hp_item, _) = self.flex_item_mbp(item);
            let map = self.grid_subgrid_map(style, item);
            let row_sub = map.rows.is_some();
            if row_sub {
                self.grid_subgrid_set_tracks(style, c, &map, false, &row_sizes[r0..r1]);
            }
            // aspect-ratio：区域宽度确定后，块轴拉伸让比例决定高度（行内尺寸）的项目按新高度重排
            // （同横排网格的块轴遍）。
            if let Some(block) = self.grid_item_ratio_block(style, item, area_w) {
                let (_, _, _, vp_item) = self.flex_item_mbp(item);
                let replaced = crate::images::is_replaced(self.dom.tag_name(c));
                let new_h = if replaced {
                    // 替换元素的块尺寸（宽度）固定为拉伸值，行内尺寸行内轴拉伸时保持区域值，
                    // 否则由替换尺寸算法经比例换算。
                    self.width_override.insert(c, (block.1 - hp_item).max(0.));
                    Some(if inline_stretched[k] {
                        item.target
                    } else {
                        self.replaced_content_size(c, &cs, area_hs[k]).1
                    })
                } else {
                    let space = InlineSpace {
                        containing: Some(area_hs[k]),
                        available: area_hs[k],
                        inline: self.grid_item_inline_auto(style, item, ma, true),
                        block: block.0,
                        stretched_block: Some(block.1),
                        out_of_flow: false,
                    };
                    self.aspect_auto_inline_size(c, &cs, space)
                };
                if let Some(h) = new_h {
                    let h = self.clamp_content_height(h, &cs, Some(area_hs[k]), vp_item);
                    if replaced || (h - item.target).abs() > 1e-9 {
                        let align = self.grid_self_align(style, item, true);
                        let free = area_hs[k] - h - vp_item - m[0] - m[2];
                        let top = snap_layout_unit(
                            area_tops[k] + vertical_inline_offset(ma, align, free, rtl),
                        );
                        self.display_items.discard(item.paint_range.clone());
                        let first = self.display_items.len();
                        widths[k] =
                            self.grid_layout_vertical_item(c, &cs, top, area_hs[k], h, wm, false);
                        item.paint_range = first..self.display_items.len();
                        item.target = h;
                        tops[k] = top;
                    }
                }
                if replaced {
                    self.width_override.remove(&c);
                }
            }
            let mut w = widths[k];
            // 块轴拉伸：竖排项目拉伸其块尺寸，横排项目拉伸其行内尺寸（宽度），都以物理宽度传入。
            let stretch =
                Self::grid_item_stretches(aligns[k], self.grid_item_ratio_parallel(style, c))
                    && !ma[1]
                    && !ma[3]
                    && matches!(cs.width, LengthOrAuto::Auto)
                    && !crate::images::is_replaced(self.dom.tag_name(c));
            let orthogonal = !cs.writing_mode.is_vertical();
            if row_sub || orthogonal || (stretch && (area_w - m[1] - m[3] - w).abs() > 1e-9) {
                let target = if orthogonal && !row_sub && !stretch {
                    self.resolve_orthogonal_horizontal_content_width(c, &cs)
                } else {
                    self.clamp_content_width(
                        (area_w - m[1] - m[3] - hp_item).max(0.),
                        &cs,
                        area_w,
                        hp_item,
                    )
                };
                self.display_items.discard(item.paint_range.clone());
                self.width_override.insert(c, target);
                let first = self.display_items.len();
                w = self.grid_layout_vertical_item(
                    c,
                    &cs,
                    tops[k],
                    area_hs[k],
                    item.target,
                    wm,
                    inline_stretched[k],
                );
                self.width_override.remove(&c);
                item.paint_range = first..self.display_items.len();
                if orthogonal && !inline_stretched[k] {
                    // 试排时块轴的区域宽度未知，重新换行后要按实际高度重算行内轴对齐。
                    let height = self.box_rects[&c].height;
                    let free = area_hs[k] - height - m[0] - m[2];
                    let align = self.grid_self_align(style, item, true);
                    let top = snap_layout_unit(
                        area_tops[k] + vertical_inline_offset(ma, align, free, rtl),
                    );
                    self.shift_nodes_y(&[c], top - tops[k]);
                    tops[k] = top;
                }
            }
            let free = area_w - w - m[1] - m[3];
            let (start_auto, end_auto) = if lr { (ma[3], ma[1]) } else { (ma[1], ma[3]) };
            let logical = if start_auto && end_auto {
                free.max(0.) / 2.
            } else if start_auto {
                free.max(0.)
            } else if end_auto {
                0.
            } else {
                match aligns[k] {
                    // 共享中央基线：块起点到基线的距离补齐到本行最大值。
                    AlignItems::Baseline => shim(k).unwrap_or(0.),
                    AlignItems::End | AlignItems::LastBaseline => free,
                    AlignItems::Center => floor_layout_unit(free / 2.),
                    _ => 0.,
                }
            };
            // 块起点在 rl 的右侧、lr 的左侧。
            let left_off = if lr { logical } else { free - logical };
            let target_x = snap_layout_unit(area_left + left_off + m[3]);
            let current = self.box_rects.get(&c).map_or(0., |r| r.x);
            if (target_x - current).abs() > 1e-9 {
                self.shift_subtree_x(c, target_x - current);
            }
        }
        self.grid_forget_items(style, &items);
        natural
    }

    /// 以给定内容高度排一个竖排网格项目（外边距盒顶在 `top`），返回边框盒宽度。
    /// `stretched` 表示项目沿网格行内轴（物理竖直）被拉伸：横排项目以此为确定高度。
    #[allow(clippy::too_many_arguments)]
    fn grid_layout_vertical_item(
        &mut self,
        c: NodeId,
        cs: &ComputedStyle,
        top: f64,
        area_h: f64,
        content_h: f64,
        wm: WritingMode,
        stretched: bool,
    ) -> f64 {
        if cs.writing_mode.is_vertical() {
            // 网格项目建立独立格式化上下文：按 BFC 根排版，外边距自行加上。
            self.layout_vertical_block(
                c,
                0.,
                top + cs.margin[0],
                area_h,
                true,
                false,
                Some(content_h),
                wm,
            )
            .border_width
        } else {
            // 正交的横排项目：网格行内轴是它的块轴，拉伸时高度确定（Blink 对正交项目
            // 同样按 `stretch` 给出确定的块尺寸）。
            if stretched {
                self.height_override.insert(c, content_h);
            }
            let w = self
                .layout_vertical_block(c, 0., top, area_h, true, false, None, wm)
                .border_width;
            if stretched {
                self.height_override.remove(&c);
            }
            w
        }
    }

    /// 竖排网格里连续文本合成的匿名项目：作为独立的竖排匿名块排在 x ∈ [0, 宽度]，
    /// 外层兄弟之间传递的注解空白不进出网格项目。返回自然块尺寸（物理宽度）。
    fn grid_layout_vertical_anonymous(
        &mut self,
        id: NodeId,
        nodes: &[NodeId],
        top: f64,
        area_h: f64,
        wm: WritingMode,
    ) -> f64 {
        let saved = (
            std::mem::take(&mut self.vertical_annotation_space),
            std::mem::take(&mut self.vertical_annotation_end),
        );
        let w = self.layout_inline_vertical_nodes(id, nodes, 0., top, area_h, None, wm);
        (self.vertical_annotation_space, self.vertical_annotation_end) = saved;
        w
    }

    /// 竖排网格项目在块轴（物理水平）上的基线位置：从外边距盒块起点（rl 右、lr 左）量起。
    /// 竖排排印模式用中央基线（Blink 竖排时 `FontBaseline` 为 central）：取首个文字簇的
    /// 中线；没有文字时由边框盒合成（中央基线合成在边框盒正中）。
    fn grid_vertical_ascent(&self, item: &FlexItem, w: f64, lr: bool) -> f64 {
        match &item.kind {
            FlexItemKind::Element(c) => {
                let cs = self.style(*c);
                let rect = self.box_rects.get(c).copied().unwrap_or_default();
                let bx = self
                    .grid_first_text_center_x(&[*c])
                    .unwrap_or(rect.x + rect.width / 2.);
                if lr {
                    cs.margin[3] + bx - rect.x
                } else {
                    cs.margin[1] + rect.x + rect.width - bx
                }
            }
            FlexItemKind::Anonymous(nodes) => {
                // 匿名项目此时排在 x ∈ [0, w]。
                let bx = self.grid_first_text_center_x(nodes).unwrap_or(w / 2.);
                if lr {
                    bx
                } else {
                    w - bx
                }
            }
        }
    }

    /// 按树序找首个已排版文字簇的水平中线（跳过 `display: none` 与脱流子树）。
    fn grid_first_text_center_x(&self, nodes: &[NodeId]) -> Option<f64> {
        for &n in nodes {
            match &self.dom.node(n).kind {
                NodeKind::Text(_) => {
                    if let Some(r) = self
                        .text_clusters
                        .get(&n)
                        .and_then(|tc| tc.rects.iter().flatten().next())
                    {
                        // Blink `FontMetrics::Ascent/Descent(kCentralBaseline)`：整数字体高度 H
                        // 的下半取 H / 2（整除），上半取 H - H / 2；竖排行的 over 侧在右，
                        // 所以中央基线在字形格左缘右侧 floor(H / 2) 处。
                        return Some(r.x + (r.width / 2.).floor());
                    }
                }
                NodeKind::Element { .. } => {
                    if self.style(n).display == Display::None || self.is_out_of_flow(n) {
                        continue;
                    }
                    if let Some(x) = self.grid_first_text_center_x(&self.dom.node(n).children) {
                        return Some(x);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_tracks_cycle_in_both_directions() {
        let a = TrackSize {
            min: Breadth::Px(1.),
            max: Breadth::Px(1.),
            fit: None,
        };
        let b = TrackSize {
            min: Breadth::Px(2.),
            max: Breadth::Px(2.),
            fit: None,
        };
        let auto = [a, b];
        assert_eq!(implicit_track(&auto, 0), a);
        assert_eq!(implicit_track(&auto, 3), b);
        assert_eq!(implicit_track(&auto, -1), b);
        assert_eq!(implicit_track(&auto, -2), a);
    }

    #[test]
    fn safe_content_alignment_does_not_overflow_the_start_edge() {
        // 100px 的轨道放进 50px：center 两侧溢出，safe center 从起点开始。
        let (unsafe_start, _) = track_positions(
            &[100.],
            &[false],
            0.,
            50.,
            ContentAlign::Center,
            false,
            false,
        );
        let (safe_start, _) = track_positions(
            &[100.],
            &[false],
            0.,
            50.,
            ContentAlign::Center,
            true,
            false,
        );
        assert_eq!((unsafe_start[0], safe_start[0]), (-25., 0.));
        // 不溢出时 safe 不起作用。
        let (start, _) = track_positions(&[30.], &[false], 0., 50., ContentAlign::End, true, false);
        assert_eq!(start[0], 20.);
    }

    #[test]
    fn content_distribution_offsets() {
        assert_eq!(
            content_offsets(ContentAlign::SpaceBetween, 30., 4, false),
            (0., 10.)
        );
        assert_eq!(content_offsets(ContentAlign::Left, 30., 4, true), (30., 0.));
        assert_eq!(
            content_offsets(ContentAlign::Center, 1. / 64., 1, false),
            (0., 0.)
        );
    }

    #[test]
    fn negative_free_space_distribution_falls_back_to_safe_alignment() {
        // 溢出时 space-around / space-evenly 回退为 safe center，即从起点开始，不向负方向居中。
        assert_eq!(
            content_offsets(ContentAlign::SpaceAround, -40., 3, false),
            (0., 0.)
        );
        assert_eq!(
            content_offsets(ContentAlign::SpaceEvenly, -40., 3, false),
            (0., 0.)
        );
        assert_eq!(
            content_offsets(ContentAlign::SpaceBetween, -40., 3, false),
            (0., 0.)
        );
        // 显式 center 没有 safe，仍然两侧等量溢出。
        assert_eq!(
            content_offsets(ContentAlign::Center, -40., 3, false),
            (-20., 0.)
        );
        // 分布量按 LayoutUnit 截断：10 / 3 = 3.328125，起点偏移再除以 2。
        assert_eq!(
            content_offsets(ContentAlign::SpaceAround, 10., 3, false),
            (1.65625, 3.328125)
        );
        assert_eq!(
            content_offsets(ContentAlign::SpaceEvenly, 10., 2, false),
            (3.328125, 3.328125)
        );
    }

    #[test]
    fn auto_fill_counts_gaps() {
        let ctx = crate::css_math::LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        };
        let list =
            crate::style::grid_style::parse_track_list("repeat(auto-fill, 100px)", ctx).unwrap();
        // 3×100 + 2×10 = 320 ≤ 330，4 条需要 430。
        assert_eq!(repeat_count(&list, Some(330.), None, 10.), 3);
        assert_eq!(repeat_count(&list, None, None, 10.), 1);
        assert_eq!(repeat_count(&list, None, Some(250.), 10.), 3);
    }
}
