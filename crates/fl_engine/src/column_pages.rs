//! CSS Fragmentation 3 §2.2：多栏在外层分页时，每个外层碎片有自己的一排栏。
//! 排版坐标仍以单栏长条为准。分片只负责选择断点、传递续排记号和安放几何。
//! 因而段落不会因换栏被重新断行，换到另一行宽的页仍由 page_reflow 续排。
use super::{
    ceil_layout_unit, union_rect, BoxDecorationBreak, BreakAt, BreakBetween, Columns,
    ComputedStyle, Display, Flow, FragmentationKind, LayoutContext, NodeId, Offset, PageChain,
    Pass, Rect, ResumeAt, Root, Stride, WritingMode, EPSILON,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

#[path = "column_trials.rs"]
mod column_trials;
use column_trials::Observations;
pub(super) use column_trials::Trials;

#[derive(Clone, Copy)]
struct Location {
    outer: usize,
    rank: usize,
}

/// 只记录强制换页跳过的空栏。实际栏号保持稠密，超大的 column-count 不产生空数组。
pub(super) struct Rows<'p> {
    parent: Columns<'p>,
    first: Offset,
    observations: Observations,
    source: f64,
    head: f64,
    foot: f64,
    count: usize,
    bounds: Bounds,
    consumed: RefCell<Vec<f64>>,
    terminal: std::cell::Cell<Option<usize>>,
    seed: usize,
    breaks: RefCell<BTreeMap<usize, usize>>,
    limits: RefCell<BTreeMap<usize, f64>>,
}

/// 外层给出的空间耗尽时另起一排。作者给出的高度上限耗尽时则在本排沿行内轴溢出。
/// 可用空间来自页面区域或父栏，两者不能用连续布局的平衡栏高代替。
#[derive(Clone, Copy)]
struct Bounds {
    max: Option<f64>,
    definite: bool,
}

impl<'p> Columns<'p> {
    pub(super) fn applicable(self, at: BreakBetween) -> BreakBetween {
        at.applicable(self.kind, self.chain().is_some())
    }

    /// 同一个栏目断点是否也是页尾。返回真实页号以便区分对页的两侧。
    pub(super) fn page_edge(self, index: usize) -> Option<usize> {
        if let Some(chain) = self.pages {
            return Some(chain.real(index));
        }
        let rows = self.rows?;
        let here = rows.position(index);
        if here.outer == rows.position(index + 1).outer {
            return None;
        }
        rows.edge(here.outer)
    }

    pub(super) fn avoid_break(self, at: BreakBetween, index: usize) -> bool {
        at.avoids(self.kind)
            || (at.avoids(FragmentationKind::Page) && self.page_edge(index).is_some())
    }

    pub(super) fn avoid_inside(self, style: &ComputedStyle, index: usize) -> bool {
        let rule = style.columns.inside;
        rule.avoids(self.kind)
            || (rule.avoids(FragmentationKind::Page) && self.page_edge(index).is_some())
    }

    fn chain(self) -> Option<&'p PageChain<'p>> {
        self.pages.or_else(|| self.rows?.parent.chain())
    }
}

impl Rows<'_> {
    /// 定高盒的留白也要续到新页，不能把后继兄弟提前到最后一个有字的栏底。
    fn extend_definite(&self, bands: &mut Vec<Row>) {
        if !self.bounds.definite {
            return;
        }
        while let Some(last) = bands.last_mut() {
            if self.parent.in_preamble(last.outer) {
                break;
            }
            last.used = self.space(last.outer);
            if self.terminal.get().is_some() {
                break;
            }
            let outer = last.outer + 1;
            bands.push(Row {
                outer,
                rules: Vec::new(),
                used: 0.,
                sum: 0.,
                at: None,
            });
        }
    }

    pub(super) fn reset(&self) {
        if let Some(chain) = self.parent.chain() {
            chain.truncate(self.seed);
        }
        self.consumed.borrow_mut().clear();
        self.terminal.set(None);
        let mut breaks = self.breaks.borrow_mut();
        breaks.clear();
        // 重排时第 0 段只用于定位起始断点，第一次断开即进入参照页。
        if self.parent.in_preamble(self.first.column) {
            breaks.insert(1, self.first.column + 1);
        }
    }

    fn position(&self, index: usize) -> Location {
        let (begin, outer) = self
            .breaks
            .borrow()
            .range(..=index)
            .next_back()
            .map_or((0, self.first.column), |(&i, &p)| (i, p));
        let offset = index - begin;
        let target = outer + offset / self.count;
        let band = self
            .terminal
            .get()
            .map_or(target, |last| target.min(last.max(outer)));
        Location {
            outer: band,
            rank: offset - (band - outer) * self.count,
        }
    }

    pub(super) fn force_page(&self, current: usize, at: BreakBetween) {
        self.observations.forced.set(true);
        let outer = self.position(current).outer;
        self.parent.force_page(outer, at);
        self.breaks.borrow_mut().insert(current + 1, outer + 1);
    }

    pub(super) fn in_preamble(&self, index: usize) -> bool {
        self.parent.in_preamble(self.position(index).outer)
    }

    pub(super) fn claim(&self, index: usize, name: Option<&str>) {
        self.parent.claim(self.position(index).outer, name);
    }

    fn start(&self, outer: usize) -> f64 {
        if outer == self.first.column {
            self.source + self.first.dy
        } else {
            self.parent.top + self.head
        }
    }

    fn space(&self, outer: usize) -> f64 {
        let room = self.unconstrained(outer);
        let Some(limit) = self.bounds.max else {
            return room;
        };
        if self.parent.in_preamble(outer) {
            return room;
        }
        let remaining = (limit - self.used_before(outer)).max(0.);
        if remaining <= room + EPSILON {
            self.terminal.set(Some(outer));
        }
        room.min(remaining).max(1.)
    }

    fn used_before(&self, outer: usize) -> f64 {
        let mut cache = self.consumed.borrow_mut();
        let mut used = cache.last().copied().unwrap_or_default();
        while cache.len() < outer - self.first.column {
            let current = self.first.column + cache.len();
            if !self.parent.in_preamble(current) {
                used += self.unconstrained(current);
            }
            cache.push(used);
        }
        if outer == self.first.column {
            0.
        } else {
            cache[outer - self.first.column - 1]
        }
    }

    fn unconstrained(&self, outer: usize) -> f64 {
        // CSS Fragmentation 3 §5.1：零高的碎片容器也须保证向前推进。
        let space = (self.parent.end_at(outer) - self.start(outer) - self.foot).max(1.);
        self.observations
            .record_height(outer - self.first.column, space);
        space
    }

    pub(super) fn height(&self, index: usize) -> f64 {
        let outer = self.position(index).outer;
        let space = self.space(outer);
        self.limits
            .borrow()
            .get(&outer)
            .map_or(space, |&test| test.min(space))
    }

    pub(super) fn origin(&self, index: usize, stride: Stride) -> (f64, f64) {
        let Location { outer, rank } = self.position(index);
        let (x, y) = self.parent.origin(outer);
        let (bx, by) = self
            .parent
            .flow
            .block_delta(self.start(outer) - self.source);
        let (cx, cy) = stride.at(rank);
        (x + bx + cx, y + by + cy)
    }

    fn placed(&self, pass: &Pass) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        let last = pass
            .end
            .column
            .max(pass.probe.extents.len().saturating_sub(1));
        for index in 0..=last {
            let Location { outer, rank } = self.position(index);
            if rank == 0 {
                rows.push(Row {
                    outer,
                    rules: Vec::new(),
                    at: pass.starts.get(&index).copied().flatten(),
                    used: 0.,
                    sum: 0.,
                });
            }
            let extent = pass.probe.extents.get(index).copied().unwrap_or_default();
            let row = rows.last_mut().expect("首栏开启一排");
            if rank > 0 && pass.separates(index) {
                row.rules.push(rank);
            }
            row.sum += extent;
            row.used = row.used.max(extent);
        }
        rows
    }
}

#[derive(Clone)]
struct Row {
    outer: usize,
    /// 间隙后方一栏的逻辑序号。强制换页前未使用的栏不生成分隔线。
    rules: Vec<usize>,
    at: Option<ResumeAt>,
    used: f64,
    sum: f64,
}

struct Group {
    id: NodeId,
    root: Root,
    available: f64,
    content_start: f64,
    before: f64,
    after: f64,
    first: Offset,
    early: BTreeSet<BreakAt>,
}

/// 先试理论下界。放得下就无需再二分；其余试排在有限的 1/64 px 整数区间内推进。
struct HeightSearch {
    low: u64,
    high: u64,
    trial: Option<u64>,
    best: Option<f64>,
}

impl HeightSearch {
    fn new(low: f64, high: f64) -> Self {
        Self {
            low: (low * 64.).ceil() as u64,
            high: (high * 64.).floor() as u64,
            trial: None,
            best: None,
        }
    }
    fn next(&mut self) -> Option<f64> {
        if self.low > self.high {
            return None;
        }
        let tick = if self.trial.is_none() {
            self.low
        } else {
            self.low + (self.high - self.low) / 2
        };
        self.trial = Some(tick);
        Some(tick as f64 / 64.)
    }
    fn observe(&mut self, fits: bool, shortage: Option<f64>) {
        let tick = self.trial.expect("已给出试排栏高");
        if fits {
            self.best = Some(tick as f64 / 64.);
            self.high = tick - 1;
        } else if tick == u64::MAX {
            self.high = tick - 1;
        } else if let Some(gap) = shortage.filter(|value| value.is_finite() && *value >= 1. / 64.) {
            self.low = tick.saturating_add((gap * 64.).ceil() as u64);
            self.trial = None;
        } else {
            self.low = tick + 1;
        }
    }
}

impl LayoutContext<'_> {
    /// CSS Fragmentation 3 §3.1.1。栏级指令止于最近的栏容器，页级指令继续传播。
    pub(super) fn propagate_break(&self, id: NodeId, at: BreakBetween) -> BreakBetween {
        if self.style(id).columns.active() {
            at.through_columns()
        } else {
            at
        }
    }

    pub(super) fn forces_page(
        &self,
        a: NodeId,
        b: NodeId,
        cols: Columns<'_>,
        at: BreakBetween,
    ) -> bool {
        // all 还会穿过连续媒体中的嵌套栏。always 由最近一层的 forces 处理。
        if at == BreakBetween::All && cols.rows.is_some() {
            return true;
        }
        cols.chain().is_some()
            && ((at != BreakBetween::Always && at.forces(FragmentationKind::Page))
                || self.page_name_changes(a, b, FragmentationKind::Page))
    }

    pub(super) fn column_box(&self, id: NodeId, wm: WritingMode) -> bool {
        let s = self.style(id);
        s.columns.active()
            && s.writing_mode == wm
            && matches!(s.display, Display::Block | Display::ListItem)
            && !s.grid.active
            && !self.is_float(id)
            && self.column_blocks(id).is_some()
            && !(s.overflow_x.scrollable() || s.overflow_y.scrollable())
    }

    /// 只有分页遍历可达的同轴多栏才延迟分栏。行内原子、滚动面及正交子树仍独立布局。
    pub(super) fn page_column_path(&self, id: NodeId, wm: WritingMode) -> bool {
        if !self.column_box(id, wm) {
            return false;
        }
        let mut cursor = self.dom.node(id).parent;
        while let Some(parent) = cursor {
            if parent == self.dom.document {
                break;
            }
            let style = self.style(parent);
            if style.display != Display::Contents
                && (self.is_float(parent)
                    || (self.is_monolithic(parent, wm) && !self.column_box(parent, wm))
                    || self.column_blocks(parent).is_none())
            {
                return false;
            }
            cursor = self.dom.node(parent).parent;
        }
        true
    }

    pub(super) fn needs_page_columns(&self, id: NodeId, cols: Columns<'_>) -> bool {
        (cols.chain().is_some() || self.tracks.through.contains(&id))
            && self.column_box(id, cols.wm)
    }

    /// CSS Fragmentation 4 §3.1。沿 all 所在的流向上寻找同轴多栏。只让确有外层
    /// 栏容器的内层盒延迟到外层分片，正常的独立多栏仍由原路径处理。
    pub(in crate::layout) fn link_nested_columns(&mut self) {
        for (&id, style) in self.styles {
            if style.columns.before != BreakBetween::All && style.columns.after != BreakBetween::All
            {
                continue;
            }
            if style.display == Display::None || style.position.out_of_flow() || self.is_float(id) {
                continue;
            }
            let mut cursor = self.dom.node(id).parent;
            let Some(wm) = cursor
                .filter(|&n| n != self.dom.document)
                .map(|n| self.style(n).writing_mode)
            else {
                continue;
            };
            let mut inner = None;
            while let Some(parent) = cursor.filter(|&n| n != self.dom.document) {
                if self.column_box(parent, wm) {
                    if let Some(nested) = inner.replace(parent) {
                        self.tracks.through.insert(nested);
                    }
                } else if self.style(parent).display != Display::Contents
                    && self.is_monolithic(parent, wm)
                {
                    break;
                }
                cursor = self.dom.node(parent).parent;
            }
        }
    }

    pub(super) fn first_column_extent(&self, id: NodeId, wm: WritingMode) -> f64 {
        let flow = Flow::of(wm);
        let Some(&r) = self.box_rects.get(&id) else {
            return 0.;
        };
        let style = self.style(id);
        if (!style.columns.active() && self.is_monolithic(id, wm))
            || !style.columns.active() && !flow.block_size_auto(style)
            || style.columns.inside.avoids(FragmentationKind::Column)
        {
            return flow.size(r);
        }
        if let Some(first) = self.column_blocks(id).and_then(|v| v.first().copied()) {
            if let Some(&child) = self.box_rects.get(&first) {
                return flow.start(child) - flow.start(r) + self.first_column_extent(first, wm);
            }
        }
        let first = self
            .tracks
            .lines
            .get(&id)
            .and_then(|lines| lines.get(1))
            .map_or(0., |v| v.0);
        self.box_start_inset(flow, id) + first
    }

    fn bounds(&self, group: &Group, flow: Flow) -> Bounds {
        let style = self.style(group.id);
        let edges = group.before + group.after;
        let auto = flow.block_size_auto(style) && !self.sized_column_line(group.id);
        let max = if auto {
            let limit = if flow == Flow::Down {
                style.max_height
            } else {
                style.max_width
            };
            self.resolve_max_size_content(limit, None, edges, style.box_sizing, None)
        } else {
            Some((flow.size(self.box_rects[&group.id]) - edges).max(0.))
        };
        Bounds {
            max,
            definite: !auto,
        }
    }

    fn group(&self, id: NodeId, parent: Columns<'_>, first: Offset, pass: &Pass) -> Group {
        let flow = parent.flow;
        let rect = self.box_rects[&id];
        let insets = self.column_insets(id);
        let edge = |i: usize| insets[i];
        let available = if flow == Flow::Down {
            rect.width - edge(1) - edge(3)
        } else {
            rect.height - edge(0) - edge(2)
        };
        let before = edge(flow.start_side());
        let root = if self.column_blocks(id).is_some_and(|b| b.is_empty()) {
            Root::Lines(id)
        } else {
            Root::Children(id)
        };
        Group {
            id,
            root,
            available: available.max(0.),
            content_start: flow.start(rect) + before,
            before,
            after: edge(flow.end_side()),
            first,
            early: pass
                .early
                .iter()
                .copied()
                .filter(|&at| self.early_within(id, at))
                .collect(),
        }
    }

    pub(super) fn fragment_page_columns(
        &mut self,
        id: NodeId,
        parent: Columns<'_>,
        pos: &mut Offset,
        pass: &mut Pass,
    ) {
        let group = self.group(id, parent, *pos, pass);
        let style = &self.styles[&id];
        let repeat = style.columns.decoration == BoxDecorationBreak::Clone;
        let rows = Rows {
            parent,
            observations: Observations::default(),
            first: *pos,
            source: group.content_start,
            bounds: self.bounds(&group, parent.flow),
            consumed: RefCell::default(),
            terminal: std::cell::Cell::new(None),
            head: if repeat { group.before } else { 0. },
            foot: if repeat { group.after } else { 0. },
            count: style
                .columns
                .used_count(group.available, style.font_size)
                .max(1),
            seed: parent.chain().map_or(0, |c| c.frames.borrow().len()),
            breaks: RefCell::default(),
            limits: RefCell::default(),
        };
        let cols = Columns {
            rows: Some(&rows),
            ..Self::column_context(
                style,
                parent.wm,
                group.available,
                group.content_start,
                rows.space(pos.column),
            )
        };
        if pass.dry {
            if let Some((bands, shortage)) = rows.replay(&group) {
                if let Some(s) = shortage {
                    pass.note_shortage(s);
                }
                self.place_rows(&group, &rows, bands, pos, pass);
                return;
            }
        }
        #[cfg(test)]
        column_trials::record_solve();
        let mut settled = self.settle_from(group.root, cols, group.early.clone());
        if !style.columns.sequential() && rows.count > 1 {
            settled = self.balance_rows(&group, cols, &rows, settled, style.columns.balance_all());
        }
        let done = if pass.dry {
            settled
        } else {
            self.run_pass(group.root, cols, false, false, settled.early)
        };
        // 逐层传递下一处实际可用断点所缺的最小空间。
        if let Some(s) = done.probe.shortage {
            pass.note_shortage(s);
        }
        let bands = rows.placed(&done);
        if pass.dry {
            rows.remember(&group, &bands, done.probe.shortage);
        }
        self.place_rows(&group, &rows, bands, pos, pass);
    }

    /// 平衡嵌套栏时，最低可用栏高由最深处的行或不可分的盒决定。
    /// 不能把在连续页面上已经平衡过的整排高度当作子树的最小高度。
    fn minimum_row(&self, id: NodeId, wm: WritingMode) -> f64 {
        let size = self
            .box_rects
            .get(&id)
            .map_or(0., |r| Flow::of(wm).size(*r));
        if !self.column_box(id, wm)
            && (self.is_monolithic(id, wm)
                || self.is_float(id)
                || self
                    .style(id)
                    .columns
                    .inside
                    .avoids(FragmentationKind::Column))
        {
            return size;
        }
        match self.column_blocks(id) {
            Some(blocks) if !blocks.is_empty() => blocks
                .into_iter()
                .map(|child| self.minimum_row(child, wm))
                .fold(0., f64::max),
            Some(_) => self.tallest_line(id).unwrap_or(0.),
            None => size,
        }
    }

    /// §7.1：先用完整的剩余空间求出分页位置，再在不改变分页位置的前提下平衡。
    /// 保留每页起始的块或行记号，不能只看总页数。
    fn balance_rows(
        &mut self,
        g: &Group,
        cols: Columns<'_>,
        rows: &Rows<'_>,
        initial: Pass,
        all: bool,
    ) -> Pass {
        let layout = rows.placed(&initial);
        let minimum = if layout.len() == 1 {
            self.minimum_row(g.id, cols.wm).max(self.line_edge_minimum(
                g.id,
                cols.wm,
                g.content_start,
            ))
        } else {
            0.
        };
        let mut last = Some(initial);
        for (n, row) in layout.iter().enumerate() {
            if (!all && n + 1 < layout.len()) || rows.parent.in_preamble(row.outer) {
                continue;
            }
            let target = ceil_layout_unit(row.sum / rows.count as f64)
                .max(minimum)
                .max(1.);
            if target + EPSILON >= row.used {
                continue;
            }
            let mut search = HeightSearch::new(target, row.used.min(rows.space(row.outer)));
            while let Some(test) = search.next() {
                rows.limits.borrow_mut().insert(row.outer, test);
                let trial = self.settle_from(g.root, cols, g.early.clone());
                let actual = rows.placed(&trial);
                let fits = actual.len() == layout.len()
                    && actual[n].used <= test + EPSILON
                    && actual.iter().zip(&layout).all(|(a, b)| a.at == b.at);
                search.observe(fits, trial.probe.shortage);
                last = fits.then_some(trial);
            }
            let mut limits = rows.limits.borrow_mut();
            if let Some(height) = search.best {
                limits.insert(row.outer, height);
            } else {
                limits.remove(&row.outer);
            }
        }
        last.unwrap_or_else(|| self.settle_from(g.root, cols, g.early.clone()))
    }

    fn place_rows(
        &mut self,
        g: &Group,
        rows: &Rows<'_>,
        mut bands: Vec<Row>,
        pos: &mut Offset,
        pass: &mut Pass,
    ) {
        let parent = rows.parent;
        let flow = parent.flow;
        let rect = self.box_rects[&g.id];
        let mut pieces = Vec::new();
        rows.extend_definite(&mut bands);
        for (i, row) in bands.iter().enumerate() {
            let top = if i == 0 {
                flow.start(rect) + g.first.dy
            } else {
                parent.top
            };
            let end = if i + 1 == bands.len() {
                rows.start(row.outer) + row.used + g.after
            } else {
                parent.end_at(row.outer)
            };
            *pos = Offset {
                column: row.outer,
                dy: end - flow.start(rect) - flow.size(rect),
            };
            if i > 0 {
                pass.mark_start(row.outer, row.at);
            }
            pass.note_extent(row.outer, end);
            if !pass.dry {
                let r = flow.with_range(rect, top, end.max(top));
                let (x, y) = parent.origin(row.outer);
                let piece = Rect {
                    x: r.x + x,
                    y: r.y + y,
                    ..r
                };
                if !row.rules.is_empty() {
                    let before = rows.start(row.outer) - top;
                    let after = if i + 1 == bands.len() {
                        g.after
                    } else {
                        rows.foot
                    };
                    self.record_rules(g.id, (i, piece), [before, after], row.rules.iter().copied());
                }
                pieces.push(piece);
            }
        }
        if let Some(bounding) = pieces.iter().copied().reduce(union_rect) {
            self.box_rects.insert(g.id, bounding);
            if pieces.len() > 1 {
                self.tracks.fragments.insert(g.id, pieces);
            } else {
                self.tracks.fragments.remove(&g.id);
            }
        }
    }
}
