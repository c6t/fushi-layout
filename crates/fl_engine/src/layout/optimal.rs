//! 出版模式下的全段断行。节点是合法断点，边是一条按实际行首、行尾重新测量的行。
//! 同一断点可能以不同的连续断字数、词距分布、浮动区行号到达，只有后续约束相同才能合并。

use super::{
    cjk_spacing_layout, line_indent, trim_trailing_spaces, BTreeMap, BTreeSet, BreakProbe,
    CollapsedMark, Direction, Hyphens, InlineItem, InlinePayload, LayoutContext, LineInfo, NodeId,
    OverflowWrap, ParagraphContext, TextAlign, WhiteSpace,
};
use crate::style::{HyphenateLimitLast, LineBreak, TextWrapStyle, WordBreak};

#[derive(Clone, Copy, Default)]
struct Path {
    prev: (usize, usize),
    lines: usize,
    ladder: usize,
    gaps: usize,
    overflow: f64,
    emergency: usize,
    eojeol_splits: usize,
    isolated_tail: usize,
    cost: f64,
}

impl Path {
    fn better(self, other: Self, balance: bool) -> bool {
        let key = |p: Self| {
            (
                p.overflow,
                p.emergency,
                p.eojeol_splits,
                p.isolated_tail,
                if balance { p.lines } else { 0 },
                p.cost,
            )
        };
        key(self) < key(other)
    }
}

/// 相邻两行若在同一位置扩张词距，交集越宽，形成连续白带的代价越高。
/// 与行尾余白同用平方像素。连续三行会在两个相邻行对中分别计分。
fn river_cost(previous: &[(f64, f64)], current: &[(f64, f64)]) -> f64 {
    let mut cost = 0.;
    let (mut i, mut j) = (0, 0);
    while i < previous.len() && j < current.len() {
        let (a, b) = previous[i];
        let (x, y) = current[j];
        let overlap = (b.min(y) - a.max(x)).max(0.);
        cost += overlap * overlap;
        if b <= y {
            i += 1;
        } else {
            j += 1;
        }
    }
    cost
}

type Point = (usize, Option<NodeId>, Option<RubyCut>);
type GapRow = Vec<(f64, f64)>;

struct Graph {
    points: Vec<Point>,
    emergency: BTreeSet<usize>,
    korean: Vec<(usize, usize)>,
    orphan: usize,
    nonmonotone: bool,
}

#[derive(Clone, Copy)]
struct Paragraph<'a> {
    container: NodeId,
    items: &'a [InlineItem],
    text: &'a str,
    width: f64,
    vertical: bool,
    scale: f64,
    balance: bool,
    hyphen_cost: f64,
    slots: usize,
    base: usize,
    positions: Option<&'a super::breaking::ParagraphShapeData>,
}

enum Split {
    Stop,
    Skip,
    Cost(f64),
}
struct Search {
    paths: Vec<Vec<Path>>,
    gaps: Vec<Vec<GapRow>>,
    blocked: bool,
    retry_ladder: bool,
    overflow_bound: Option<f64>,
}

#[derive(Default)]
struct MeasureCache {
    widths: BTreeMap<(usize, usize, Option<[usize; 3]>), f64>,
    gaps: BTreeMap<(usize, usize), usize>,
}
#[derive(Clone, Copy)]
struct Origin<'a> {
    i: usize,
    start: usize,
    from: Option<RubyCut>,
    trim: bool,
    cloned: f64,
    forbid_last: bool,
    protect_last: bool,
    incoming: &'a [GapRow],
    shared: bool,
}

/// 最坏的相邻行白带由与自身完全重合的词距给出。
fn river_ceiling(mut path: Path, rows: &[GapRow]) -> Path {
    if path.gaps != 0 {
        let row = &rows[path.gaps - 1];
        path.cost += river_cost(row, row);
    }
    path
}

fn prune_paths(
    paths: &mut Vec<Path>,
    incoming: &[GapRow],
    slot: impl Fn(&Path) -> usize,
    balance: bool,
) {
    if paths.len() > 1 {
        paths.sort_by_key(|p| (slot(p), p.gaps, p.ladder));
        let mut best: Option<Path> = None;
        paths.retain(|p| {
            if best
                .is_some_and(|b| slot(&b) == slot(p) && b.gaps == p.gaps && !p.better(b, balance))
            {
                return false;
            }
            best = Some(*p);
            true
        });
    }
    if paths.len() > 1 && paths.iter().any(|p| p.gaps != 0) {
        // 后继的空白互不重叠，每个前行区间的交集平方和至多为
        // 自身宽度的平方。仅当最坏代价仍严格更小时才跨分布剪枝。
        let mut upper = BTreeMap::<_, Path>::new();
        for p in paths.iter() {
            let bound = river_ceiling(*p, incoming);
            let best = upper.entry((slot(p), p.ladder)).or_insert(bound);
            if bound.better(*best, balance) {
                *best = bound;
            }
        }
        paths.retain(|p| !upper[&(slot(p), p.ladder)].better(*p, balance));
    }
}
fn insert_path(
    paths: &mut Vec<Path>,
    next: Path,
    terminal: bool,
    slot: impl Fn(&Path) -> usize,
    balance: bool,
) {
    // 最后一个浮动区之后，各行的可用宽度和制表位原点相同。
    // 段尾没有后继，所有行号与断字状态竞争同一个终点。
    let key = |p: &Path| {
        if terminal {
            (0, 0, 0)
        } else {
            (slot(p), p.gaps, p.ladder)
        }
    };
    if let Some(old) = paths.iter_mut().find(|p| key(p) == key(&next)) {
        if next.better(*old, balance) {
            *old = next;
        }
    } else {
        paths.push(next);
    }
}
impl Paragraph<'_> {
    #[allow(clippy::too_many_arguments)]
    fn edge_cost(
        self,
        graph: &Graph,
        i: usize,
        j: usize,
        path: Path,
        split_cost: f64,
        waste: f64,
        avail: f64,
        used: f64,
    ) -> f64 {
        let Self {
            items,
            scale,
            balance,
            hyphen_cost,
            ..
        } = self;
        let points = &graph.points;
        let first = points[0].0;
        let last = points.len() - 1;
        let orphan = graph.orphan;
        let (_, prev_hyphen, from) = points[i];
        let (_, hyphen, until) = points[j];
        let slack = (avail - used).max(0.);
        let matched_tracks = from.or(until).is_some_and(|p| {
            p.additive
                || p.linear
                || (p.full[0] == p.full[1] && (p.full[2] == 0. || p.full[2] == p.full[0]))
        });
        let mut cost = path.cost
            + split_cost
            + 4. * scale
            + if balance || matched_tracks {
                2. * avail * waste
            } else {
                0.
            };
        if balance || j != last {
            cost += slack * slack;
        }
        if hyphen.is_some() {
            cost += hyphen_cost * (1. + 4. * path.ladder as f64);
        }
        if !balance && j == last && i > 0 {
            if prev_hyphen.is_some() {
                cost += 4. * hyphen_cost;
            }
            if i >= orphan
                && points[orphan].2.is_none()
                && points[orphan].0 > first
                && items[points[orphan].0 - 1].is_space()
            {
                // 仅惩罚不足三分之一行的孤词，避免把充足的末行拉成满行。
                let shortfall = (avail / 3. - used).max(0.);
                cost += shortfall * shortfall;
            }
        }
        cost
    }
}

#[derive(Clone, Copy)]
struct Fragment {
    start: usize,
    fit: usize,
    boundary: usize,
    from: Option<RubyCut>,
    until: Option<RubyCut>,
}
impl Fragment {
    /// 只有行内邻字不允许借宽时，才把中间文字与柱内前缀相加。
    fn width(self, para: Paragraph<'_>) -> Option<f64> {
        let Self {
            start,
            fit,
            boundary,
            from,
            until,
        } = self;
        let cut = from.or(until)?;
        if !cut.linear
            || cut.first_style
            || (from.is_some() && until.is_some() && start != boundary)
        {
            return None;
        }
        let diff = |k: usize| {
            until.map_or(cut.full[k], |v| v.widths[k]) - from.map_or(0., |v| v.widths[k])
        };
        let width = diff(0).max(diff(1)).max(diff(2));
        if fit == start + 1 {
            return Some(width);
        }
        let (lo, hi, neighbor) = if from.is_some() {
            (start + 1, fit, start + 1)
        } else {
            (start, boundary, boundary - 1)
        };
        let adjacent = &para.items[neighbor];
        if width > diff(0)
            && !(adjacent.is_plain_text()
                && adjacent
                    .shaped_text
                    .chars()
                    .all(|c| matches!(c, '一'..='鿿')))
        {
            return None;
        }
        if para.items[lo..hi].iter().any(InlineItem::is_space) {
            return None;
        }
        Some(para.positions?.candidate_width(lo, hi, para.vertical)? + width)
    }

    fn slice<'a>(
        self,
        items: &'a [InlineItem],
        fast: bool,
        pieces: &'a mut Vec<InlineItem>,
    ) -> (&'a [InlineItem], f64) {
        let Self {
            start,
            fit,
            boundary,
            from,
            until,
        } = self;
        let original = &items[start..fit];
        if from.is_none() && until.is_none() {
            return (original, 0.);
        }
        if fast {
            return (original, RubyCut::waste(from, until));
        }
        if start == boundary {
            pieces.push(ruby_fragment(&items[start], from, until));
            return (pieces, RubyCut::waste(from, until));
        }
        for (off, it) in original.iter().enumerate() {
            if off == 0 && from.is_some() {
                pieces.push(ruby_fragment(it, from, None));
            } else if start + off == boundary && until.is_some() {
                pieces.push(ruby_fragment(it, None, until));
            } else {
                pieces.push(it.clone());
            }
        }
        (
            pieces,
            RubyCut::waste(from, None) + RubyCut::waste(None, until),
        )
    }
}
impl LayoutContext<'_> {
    fn allows_emergency(&self, it: &InlineItem) -> bool {
        let st = self.style(it.owner_elem);
        it.is_plain_text()
            && !it.is_space()
            && !it.is_soft_hyphen()
            && self.item_allows_wrap(it)
            && st.overflow_wrap != OverflowWrap::Normal
    }
    /// 一根可加柱与普通汉字相邻时，没有借宽、词距、断字或双向重排。
    /// 先在最长轨上放松其余轨的非空约束，再检查最优路径能否逐轨实现。
    fn project_column(&self, para: Paragraph<'_>, first: usize, end: usize) -> Option<Projection> {
        if self.lines.continuation.is_some() || self.line_slots.is_some() {
            return None;
        }
        let mut column = None;
        for (i, it) in para.items[first..end].iter().enumerate() {
            if matches!(it.payload, InlinePayload::RubyColumn { .. }) && column.is_none() {
                column = Some(first + i);
            } else if !it.is_plain_text()
                || !it.shaped_text.chars().all(|ch| matches!(ch, '一'..='鿿'))
            {
                return None;
            }
        }
        let at = column?;
        let positions = para.positions?;
        for i in first..at {
            positions.candidate_width(i, at, para.vertical)?;
        }
        for i in at + 2..=end {
            positions.candidate_width(at + 1, i, para.vertical)?;
        }
        let tracks = self.ruby_tracks(&para.items[at], para.vertical)?;
        let driver = RubyCut::principal(tracks.full);
        if !tracks.independent || driver == 0 {
            return None;
        }
        Some(Projection {
            at,
            tracks: tracks.cuts,
            full: tracks.full,
            driver,
        })
    }

    fn ruby_tracks(&self, item: &InlineItem, vertical: bool) -> Option<RubyTracks> {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem: Some(rt),
            rt_items,
            rtc_elem,
            rtc_items,
            ..
        } = &item.payload
        else {
            return None;
        };
        if base_items.len() < 2
            || rt_items.len() < 2
            || matches!(
                self.style(*ruby_elem).white_space,
                WhiteSpace::Nowrap | WhiteSpace::Pre
            )
        {
            return None;
        }
        let (base, b, bs) = self.track_cuts(item, vertical, base_items, *ruby_elem, true);
        let (ann, a, rs) = self.track_cuts(item, vertical, rt_items, *rt, false);
        let (other, c, cs) = rtc_elem.filter(|_| !rtc_items.is_empty()).map_or_else(
            || (vec![(0, 0.)], 0., true),
            |id| self.track_cuts(item, vertical, rtc_items, id, false),
        );
        if base.is_empty() || ann.is_empty() || other.is_empty() {
            return None;
        }
        Some(RubyTracks {
            cuts: [base, ann, other],
            full: [b, a, c],
            independent: bs && rs && cs && item.edges.is_empty(),
        })
    }

    fn solve_paragraph(
        &mut self,
        para: Paragraph<'_>,
        first: usize,
        end: usize,
        probe: &BreakProbe,
        bounds: Option<&[usize]>,
    ) -> (Graph, Vec<Vec<Path>>) {
        if let Some(projected) = self.project_column(para, first, end) {
            let mut graph = self.break_graph(para, first, end, probe, bounds, Some(&projected));
            let paths = self.solve_graph(para, &graph);
            if projected.restore(&mut graph, &paths) {
                return (graph, paths);
            }
        }
        let graph = self.break_graph(para, first, end, probe, bounds, None);
        let paths = self.solve_graph(para, &graph);
        (graph, paths)
    }

    #[allow(clippy::too_many_arguments)]
    fn break_graph(
        &self,
        para: Paragraph<'_>,
        first: usize,
        end: usize,
        probe: &BreakProbe,
        bounds: Option<&[usize]>,
        projection: Option<&Projection>,
    ) -> Graph {
        let Paragraph {
            container,
            items,
            text,
            width,
            vertical,
            scale,
            balance,
            base,
            ..
        } = para;
        let loose = self.style(container).line_break == LineBreak::Loose;
        let mut points = BTreeMap::new();
        points.insert(first, None);
        points.extend(
            probe
                .candidates
                .range(first + 1..end)
                .map(|(&k, &v)| (k, v)),
        );
        // 拆分后的 ruby 柱边界是可选断点。词内应急断点必须来自完整字素，
        // 且在可避免溢出时严格优先选择应急断点更少的路径。
        let mut emergency = BTreeSet::new();
        for at in first + 1..end {
            if items[at - 1].ends_line_in_ruby() {
                points.insert(at, None);
            } else if !points.contains_key(&at)
                && self.allows_emergency(&items[at - 1])
                && self.allows_emergency(&items[at])
                && !self.joins_japanese_digits(items, at)
            {
                let pos = items[at].buf_start;
                if bounds.is_some_and(|b| b.binary_search(&pos).is_ok())
                    && !crate::text::protected_script_boundary(text, pos, loose)
                {
                    points.insert(at, None);
                    emergency.insert(at);
                }
            }
        }
        points.insert(end, None);
        // 可折叠尾空格不产生独立的空白行。强制换行符归属于前面的内容。
        let content_end = trim_trailing_spaces(
            items,
            first,
            end - usize::from(items[end - 1].is_forced_break()),
        );
        // 普通边界排在该项的柱内边界之前，同柱各轨按逻辑偏移拓扑排序。
        let mut nodes = Vec::new();
        for at in first..=end {
            if (at == first || at == end || at < content_end) && points.contains_key(&at) {
                nodes.push((at, points[&at], None));
            }
            if let Some(p) = projection.filter(|p| p.at == at) {
                p.append(&mut nodes);
            } else if at < content_end {
                self.ruby_points(
                    &items[at],
                    vertical,
                    first + 1 == end && self.lines.continuation.is_none(),
                    (self.line_slots.is_none()
                        && line_indent(self.style(container), width, base == 0) == 0.)
                        .then_some((width, 4. * scale, balance)),
                    |cut| nodes.push((at, None, Some(cut))),
                );
            }
        }
        let points = nodes;
        let penalties = self.eojeol_penalties(&items[first..end]);
        let korean: Vec<_> = points
            .iter()
            .map(|&(at, _, cut)| {
                if cut.is_some() {
                    (0, 0)
                } else {
                    penalties.get(&(at - first)).copied().unwrap_or_default()
                }
            })
            .collect();
        let last = points.len() - 1;
        let orphan = (1..last)
            .rev()
            .find(|&i| points[i].1.is_none() && !emergency.contains(&points[i].0))
            .unwrap_or(1);
        let nonmonotone = items[first..end].iter().any(|item| {
            let st = self.style(item.owner_elem);
            st.letter_spacing < 0.
                || st.word_spacing < 0.
                || item.edges.iter().any(|e| e.advance < 0.)
                || matches!(item.payload, InlinePayload::Atomic { .. })
        });
        Graph {
            points,
            emergency,
            korean,
            orphan,
            nonmonotone,
        }
    }
    fn trace_lines(
        &self,
        items: &[InlineItem],
        points: &[Point],
        paths: &[Vec<Path>],
        part: &[LineInfo],
        out: &mut Vec<LineInfo>,
        selected: &mut BTreeMap<usize, RubyCut>,
    ) {
        let last = points.len() - 1;
        let mut at = (last, 0);
        let base = out.len();
        while at.0 != 0 {
            let (mut to, hyphen_owner, cut) = points[at.0];
            if let Some(cut) = cut {
                to += 1;
                selected.insert(base + paths[at.0][at.1].lines - 1, cut);
            }
            at = paths[at.0][at.1].prev;
            let mut start = points[at.0].0;
            while start < to && items[start].is_space() {
                start += 1;
            }
            out.push(LineInfo {
                range: start..to,
                trim_start: self.line_start_trim(items, start),
                hyphen_owner,
            });
        }
        out[base..].reverse();
        if base == 0 && out[base].range.start == part[0].range.start {
            out[base].trim_start = part[0].trim_start;
        }
    }
    fn solve_graph(&mut self, para: Paragraph<'_>, graph: &Graph) -> Vec<Vec<Path>> {
        let points = &graph.points;
        let last = points.len() - 1;
        // 注音分轨和连续断字上限都会约束后继可用的断点。首轮先排能放下的边；
        // 若仍有溢出，允许把一部分超宽移到更早一行。首轮溢出平方和
        // 是可行上界，后继只会增加这个量。
        let mut blocked_by_ladder = false;
        let mut overflow_bound = None;
        loop {
            let retry_ladder = blocked_by_ladder;
            let mut paths = vec![Vec::<Path>::new(); points.len()];
            // 空白坐标只随尚未展开的节点保留。路径回溯只需要前驱下标。
            let gaps = vec![Vec::new(); points.len()];
            paths[0].push(Path::default());
            let mut search = Search {
                paths,
                gaps,
                blocked: blocked_by_ladder,
                retry_ladder,
                overflow_bound,
            };
            let mut first_overlay = None;
            for i in 0..last {
                if i > 0 || para.base != 0 {
                    if let Some(normal) = self.lines.continuation.take() {
                        first_overlay = Some(std::mem::replace(&mut self.lines.overlay, normal));
                    }
                }
                self.expand_node(para, graph, &mut search, i);
            }
            let paths = search.paths;
            blocked_by_ladder = search.blocked;
            let best = paths[last][0].overflow;
            if best == 0.
                || overflow_bound.is_some()
                || (!blocked_by_ladder && !points.iter().any(|p| p.2.is_some()))
            {
                break paths;
            }
            overflow_bound = Some(best);
            if let Some(first) = first_overlay {
                self.lines.continuation = Some(std::mem::replace(&mut self.lines.overlay, first));
            }
        }
    }
    fn expand_node(&self, para: Paragraph<'_>, graph: &Graph, search: &mut Search, i: usize) {
        let Paragraph {
            container,
            items,
            vertical,
            slots,
            base,
            balance,
            ..
        } = para;
        let points = &graph.points;
        let end = points.last().unwrap().0;
        let paths = &mut search.paths;
        let gaps = &mut search.gaps;
        let style = self.style(container);
        let (mut start, prev_hyphen, from) = points[i];
        while start < end && items[start].is_space() {
            start += 1;
        }
        if start == end || paths[i].is_empty() {
            return;
        }
        let incoming = std::mem::take(&mut gaps[i]);
        let trim = self.line_start_trim(items, start);
        let cloned = if vertical {
            0.
        } else {
            self.cloned_start_size(container, items, start)
        };
        let protect_last = style.hyphenate.limit_last == HyphenateLimitLast::Always;
        let forbid_last = prev_hyphen.is_some() && protect_last;
        // 到达节点后再删除被支配的路径，此时还没有后继引用它的下标。
        // 相同浮动行号和词距分布下，代价不高且连字符更少的路径对任何后缀都不会更差。
        let slot = |p: &Path| (base + p.lines).min(slots);
        prune_paths(&mut paths[i], &incoming, slot, balance);
        let mut cache = MeasureCache::default();
        let origin_node = Origin {
            i,
            start,
            from,
            trim,
            cloned,
            forbid_last,
            protect_last,
            incoming: &incoming,
            shared: paths[i].len() > 1,
        };
        for k in 0..paths[i].len() {
            self.expand_path(para, graph, search, origin_node, k, &mut cache);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn split_cost(
        &self,
        para: Paragraph<'_>,
        node: Origin<'_>,
        line: usize,
        origin: f64,
        avail: f64,
        boundary: usize,
        until: Option<RubyCut>,
        path: Path,
        overflow_bound: Option<f64>,
        seen_word: bool,
    ) -> Split {
        let Origin {
            start, from, trim, ..
        } = node;
        let Paragraph {
            balance,
            width,
            positions,
            vertical,
            items,
            ..
        } = para;
        let same_column = boundary == start;
        let mut split_cost = 0.;
        if let Some(cut) = until {
            // 独立柱按基文顺序枚举。即使注音可回到更短的前缀，
            // 所有后继片段也至少和当前的基文一样宽。
            if cut.additive || (cut.linear && same_column && !cut.first_style) {
                let base = cut.widths[0] - from.map_or(0., |prev| prev.widths[0]);
                if base > avail + 1. / 64.
                    && overflow_bound.map_or(seen_word, |bound| {
                        path.overflow + (base - avail) * (base - avail) > bound
                    })
                {
                    return Split::Stop;
                }
            }
            if same_column && from.is_some_and(|prev| !cut.follows(prev)) {
                return Split::Skip;
            }
            // 整组能移往次行且本行容得下全部注音时，保持短群组完整。
            if !same_column
                && !balance
                && from.is_none()
                && cut.full[0].max(cut.full[1]).max(cut.full[2])
                    <= self.line_width_at(line + 1, width)
            {
                let prefix = positions
                    .and_then(|p| p.candidate_width(start, boundary, vertical))
                    .unwrap_or_else(|| {
                        self.measure_line_inline_size_at(
                            &items[start..boundary],
                            vertical,
                            ParagraphContext::around(items, start, boundary)
                                .with_tab_origin(origin),
                            trim,
                        )
                    });
                if cut.full[1].max(cut.full[2]) + prefix <= avail + 1. / 64. {
                    split_cost = avail * avail;
                }
            }
        }
        Split::Cost(split_cost)
    }
    #[allow(clippy::too_many_arguments)]
    fn measure_edge(
        &self,
        para: Paragraph<'_>,
        edge: Fragment,
        slice: &[InlineItem],
        node: Origin<'_>,
        origin: f64,
        avail: f64,
        hyphen: Option<NodeId>,
        forced: bool,
        prefix_width: Option<f64>,
        slot: usize,
        cache: &mut MeasureCache,
    ) -> (f64, f64, bool) {
        let Fragment {
            from,
            until,
            start,
            fit,
            ..
        } = edge;
        let Paragraph {
            items,
            vertical,
            positions,
            container,
            ..
        } = para;
        let Origin { trim, shared, .. } = node;
        let original = prefix_width.is_some() || (from.is_none() && until.is_none());
        let style = self.style(container);
        let ctx = ParagraphContext::around(items, start, fit).with_tab_origin(origin);
        let measure = || {
            prefix_width
                .or_else(|| {
                    if from.is_some() || until.is_some() {
                        return None;
                    }
                    positions.as_ref()?.candidate_width(start, fit, vertical)
                })
                .unwrap_or_else(|| self.measure_line_inline_size_at(slice, vertical, ctx, trim))
        };
        let natural = if shared {
            *cache
                .widths
                .entry((slot, fit, until.map(|c| c.index)))
                .or_insert_with(measure)
        } else {
            measure()
        };
        let used = natural + hyphen.map_or(0., |h| self.hyphen_advance(h));
        let fits = used <= avail + 1. / 64.
            || (prefix_width.is_none() || fit > start + 1)
                && self.fits_adjusted_end(
                    if original { items } else { slice },
                    style,
                    if original { start } else { 0 },
                    if original { fit } else { slice.len() },
                    vertical,
                    origin,
                    trim,
                    used,
                    avail,
                    hyphen,
                    forced,
                    true,
                    false,
                );
        (natural, used, fits)
    }
    /// 纯横排西文在同一文字段内的视觉次序等于逻辑次序。只计算相邻行
    /// 需要的词距区间，不为每个未选候选行重建全部绘制片段。
    fn simple_word_gaps(
        &self,
        para: Paragraph<'_>,
        start: usize,
        slice: &[InlineItem],
        origin: f64,
        slack: f64,
    ) -> Option<GapRow> {
        let style = self.style(para.container);
        if para.vertical
            || slice.is_empty()
            || style.direction != Direction::Ltr
            || self.lines.continuation.is_some()
        {
            return None;
        }
        let advances = para
            .positions?
            .simple_advances(start, start + slice.len())?;
        let owner = self.style(slice[0].owner_elem);
        if owner.white_space != WhiteSpace::Normal
            || owner.direction != Direction::Ltr
            || !slice.iter().all(|it| {
                it.is_plain_text() && it.shaped_text.is_ascii() && !it.shaped_text.is_empty()
            })
        {
            return None;
        }
        if !slice.iter().any(InlineItem::is_space)
            || !slice
                .iter()
                .any(|it| it.shaped_text.bytes().any(|b| b.is_ascii_alphabetic()))
        {
            return Some(Vec::new());
        }
        let slots = self.justification_slots(slice, false);
        let spread = cjk_spacing_layout::spread_justification(
            &slots,
            slack,
            slice.len(),
            style.font_size,
            &|i| i,
        );
        let mut row = Vec::new();
        let mut x = origin;
        for (i, (&adv, (before, after))) in advances.iter().zip(spread).enumerate() {
            let end = x + adv + before + after;
            if i > 0 && i + 1 < slice.len() && slice[i].is_space() && before + after > 0. && end > x
            {
                row.push((x, end));
            }
            x = end;
        }
        Some(row)
    }

    #[allow(clippy::too_many_arguments)]
    fn gap_score(
        &self,
        para: Paragraph<'_>,
        node: Origin<'_>,
        cache: &mut MeasureCache,
        gaps: &mut [Vec<GapRow>],
        path: Path,
        slot: usize,
        j: usize,
        terminal: bool,
        slice: &[InlineItem],
        ctx: ParagraphContext<'_>,
        origin: f64,
        avail: f64,
        slack: f64,
        hyphen: Option<NodeId>,
    ) -> (usize, f64) {
        let Paragraph {
            container,
            vertical,
            ..
        } = para;
        let Origin { incoming, trim, .. } = node;
        let style = self.style(container);
        let mut river = 0.;
        // 对同一起点、终点与浮动区仅测一次。不同前驱的词距要保留到
        // 下一条边计分后，才可按相同后缀状态合并。
        let hang = style.hanging_punctuation;
        let gap_id = if (slack > 0. || hang.first || hang.last || hang.force_end)
            && (if terminal {
                style.text_align_last == Some(TextAlign::Justify)
            } else {
                style.text_align == TextAlign::Justify
            }) {
            *cache.gaps.entry((slot, j)).or_insert_with(|| {
                let visual = || {
                    self.expanded_word_gaps(
                        slice, vertical, ctx, trim, origin, slack, container, avail, terminal,
                        hyphen,
                    )
                };
                let row = if hyphen.is_none()
                    && !hang.first
                    && !hang.last
                    && !hang.force_end
                    && !hang.allow_end
                    && node.from.is_none()
                    && std::ptr::eq(slice.as_ptr(), para.items[node.start..].as_ptr())
                {
                    self.simple_word_gaps(para, node.start, slice, origin, slack)
                        .inspect(|row| debug_assert_eq!(*row, visual()))
                        .unwrap_or_else(visual)
                } else {
                    visual()
                };
                if row.is_empty() {
                    return 0;
                }
                gaps[j].push(row);
                gaps[j].len()
            })
        } else {
            0
        };
        if path.gaps != 0 && gap_id != 0 {
            river = river_cost(&incoming[path.gaps - 1], &gaps[j][gap_id - 1]);
        }
        (gap_id, river)
    }

    #[allow(clippy::too_many_arguments)]
    fn legal_end(
        &self,
        para: Paragraph<'_>,
        node: Origin<'_>,
        to: usize,
        end: usize,
        terminal: bool,
        hyphen: Option<NodeId>,
        found_fit: bool,
        ladder: usize,
        blocked: &mut bool,
    ) -> bool {
        let Origin {
            start, forbid_last, ..
        } = node;
        let Paragraph {
            items,
            text,
            container,
            ..
        } = para;
        let style = self.style(container);
        if found_fit
            && to < end
            && items[to].is_soft_hyphen()
            && self.style(items[to].owner_elem).hyphens != Hyphens::None
        {
            // 已有能放下的候选时，不把零宽软连字符独自推到下一行。
            return false;
        }
        if to <= start
            || (terminal && forbid_last)
            || (!terminal
                && to == start + 1
                && self.style(items[start].owner_elem).word_break == WordBreak::BreakAll
                && style.line_break != LineBreak::Anywhere
                && crate::text::joins_initial_hyphen(
                    &items[start].shaped_text,
                    &text[items[start].buf_end..],
                ))
        {
            return false;
        }
        if hyphen.is_some()
            && style
                .hyphenate
                .limit_lines
                .is_some_and(|n| ladder >= usize::from(n))
        {
            // 上限为零时所有路径都禁断，不存在通过换一个断点
            // 恢复该候选的可能。仅在实际遇到阶梯约束时扩展搜索。
            *blocked |= ladder > 0;
            return false;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn overflow_action(
        &self,
        search: &Search,
        nonmonotone: bool,
        until: Option<RubyCut>,
        path: Path,
        natural: f64,
        used: f64,
        avail: f64,
        fits: bool,
        seen_word: bool,
    ) -> Split {
        let overflow_bound = search.overflow_bound;
        let retry_ladder = search.retry_ladder;
        // 连字符只在断开时出现，行末约物可能悬挂。负边距使宽度不单调，
        // 不能因当前边超宽而排除更远的断点。
        if !fits && seen_word {
            let retry = overflow_bound.filter(|_| retry_ladder || until.is_some());
            let excess = natural - avail;
            if until.is_none_or(|cut| cut.synced && cut.additive)
                && !nonmonotone
                && excess > 1. / 64.
                && retry.is_none_or(|bound| {
                    // 柱内候选的注音前缀可缩短，不能用整片宽度截断。
                    until.is_none() && path.overflow + excess * excess > bound
                })
            {
                return Split::Stop;
            }
            if retry.is_none() {
                return Split::Skip;
            }
        }
        let overflow = path.overflow
            + if fits {
                0.
            } else {
                (used - avail) * (used - avail)
            };
        if overflow_bound.is_some_and(|bound| overflow > bound) {
            return Split::Skip;
        }
        Split::Cost(overflow)
    }

    fn expand_path(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        search: &mut Search,
        origin_node: Origin<'_>,
        k: usize,
        cache: &mut MeasureCache,
    ) {
        let Origin {
            i,
            start,
            from,
            cloned,
            protect_last,
            ..
        } = origin_node;
        let Paragraph {
            container,
            items,
            text,
            width,
            vertical,
            slots,
            base,
            balance,
            ..
        } = para;
        let points = &graph.points;
        let last = points.len() - 1;
        let end = points[last].0;
        let emergency = &graph.emergency;
        let korean = &graph.korean;
        let nonmonotone = graph.nonmonotone;
        let style = self.style(container);
        let slot = |p: &Path| (base + p.lines).min(slots);
        let paths = &search.paths;
        let path = paths[i][k];
        // 一条已经到达终点的路径给出上界。所有后继至少还需支付一行的固定费用。
        let lower = Path {
            lines: path.lines + 1,
            cost: path.cost + 4. * para.scale,
            ..path
        };
        if paths[last]
            .first()
            .is_some_and(|best| best.better(lower, balance))
        {
            return;
        }
        let overflow_bound = search.overflow_bound;
        let line = base + path.lines;
        let indent = line_indent(style, width, line == 0);
        let offset = if vertical {
            0.
        } else {
            self.line_float_offset(line, width, style.direction == Direction::Rtl)
        };
        let origin = indent + cloned + offset;
        let avail = (self.line_width_at(line, width) - indent - cloned).max(0.);
        let terminal_only = paths[last].first().is_some_and(|best| {
            best.overflow == 0.
                && best.better(
                    Path {
                        lines: lower.lines + 1,
                        cost: lower.cost + 4. * para.scale,
                        ..lower
                    },
                    balance,
                )
        });
        let mut seen_word = false;
        let mut found_fit = false;
        for j in (if terminal_only { last } else { i + 1 })..=last {
            let (boundary, hyphen, until) = points[j];
            let to = boundary + usize::from(until.is_some());
            let split = self.split_cost(
                para,
                origin_node,
                line,
                origin,
                avail,
                boundary,
                until,
                path,
                overflow_bound,
                seen_word,
            );
            let split_cost = match split {
                Split::Stop => break,
                Split::Skip => continue,
                Split::Cost(v) => v,
            };
            if !self.legal_end(
                para,
                origin_node,
                to,
                end,
                j == last,
                hyphen,
                found_fit,
                path.ladder,
                &mut search.blocked,
            ) {
                continue;
            }
            let forced = items[to - 1].is_forced_break();
            let fit = self.candidate_fit_end(items, text, start, to, forced);
            let ctx = ParagraphContext::around(items, start, fit).with_tab_origin(origin);
            let edge = Fragment {
                start,
                fit,
                boundary,
                from,
                until,
            };
            let prefix_width = edge.width(para);
            let mut pieces = Vec::new();

            let (slice, waste) = edge.slice(items, prefix_width.is_some(), &mut pieces);
            let (natural, used, fits) = self.measure_edge(
                para,
                edge,
                slice,
                origin_node,
                origin,
                avail,
                hyphen,
                forced,
                prefix_width,
                slot(&path),
                cache,
            );
            let overflow = match self.overflow_action(
                search,
                nonmonotone,
                until,
                path,
                natural,
                used,
                avail,
                fits,
                seen_word,
            ) {
                Split::Stop => break,
                Split::Skip => continue,
                Split::Cost(v) => v,
            };
            found_fit |= fits;
            // 明示连字符是合法断点。即使单个字素与连字符合计超宽，也不能
            // 把后面的字素并进同一条溢出行。末行限制需要保留不断字的路径。
            seen_word |= hyphen.is_none() || !protect_last;
            let slack = (avail - used).max(0.);
            let cost = para.edge_cost(graph, i, j, path, split_cost, waste, avail, used);
            let mut next = Path {
                gaps: 0,
                prev: (i, k),
                emergency: path.emergency + usize::from(emergency.contains(&to)),
                eojeol_splits: path.eojeol_splits + korean[j].0,
                isolated_tail: path.isolated_tail + korean[j].1,
                lines: path.lines + 1,
                ladder: if hyphen.is_some() { path.ladder + 1 } else { 0 },
                overflow,
                cost,
            };
            // 本边尚未计入白带，代价为下界。若同一后缀状态的最坏
            // 白带代价已严格胜出，则后继无论如何扩张都不能逆转。
            if style.text_align == TextAlign::Justify
                && search.paths[j].iter().any(|old| {
                    slot(old) == slot(&next)
                        && old.ladder == next.ladder
                        && river_ceiling(*old, &search.gaps[j]).better(next, balance)
                })
            {
                continue;
            }
            let (gap_id, river) = self.gap_score(
                para,
                origin_node,
                cache,
                &mut search.gaps,
                path,
                slot(&path),
                j,
                j == last,
                slice,
                ctx,
                origin,
                avail,
                slack,
                hyphen,
            );
            next.cost += river;
            next.gaps = gap_id;
            insert_path(&mut search.paths[j], next, j == last, slot, balance);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn expanded_word_gaps(
        &self,
        slice: &[InlineItem],
        vertical: bool,
        ctx: ParagraphContext<'_>,
        trim: bool,
        origin: f64,
        slack: f64,
        container: NodeId,
        avail: f64,
        last: bool,
        hyphen: Option<NodeId>,
    ) -> Vec<(f64, f64)> {
        use icu_properties::{maps, Script};
        if !slice.iter().any(InlineItem::is_space)
            || !slice.iter().any(|it| {
                it.shaped_text.chars().any(|c| {
                    matches!(
                        maps::script().get(c),
                        Script::Latin | Script::Greek | Script::Cyrillic
                    )
                })
            })
        {
            return Vec::new();
        }
        let mut gaps = if !vertical
            && !slice
                .iter()
                .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }))
        {
            self.visual_word_gaps(slice, ctx, container, origin, avail, last, trim, hyphen)
        } else {
            let em = self.style(container).font_size;
            let slots = self.justification_slots(slice, hyphen.is_some());
            if slots.is_empty() {
                return Vec::new();
            }
            let spread =
                cjk_spacing_layout::spread_justification(&slots, slack, slice.len(), em, &|i| i);
            let advance = |n| self.measure_line_inline_size_at(&slice[..n], vertical, ctx, trim);
            let mut added = origin;
            let mut gaps = Vec::new();
            for (i, (before, after)) in spread.into_iter().enumerate() {
                let extra = before + after;
                if i > 0 && i + 1 < slice.len() && slice[i].is_space() && extra > 0. {
                    let start = added + advance(i);
                    let end = added + advance(i + 1) + extra;
                    if end > start {
                        gaps.push((start, end));
                    }
                }
                added += extra;
            }
            gaps
        };
        // 负字距可能使区间倒序或重叠。取并集，避免同一段空白重复计分。
        gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
        gaps.dedup_by(|later, earlier| {
            if later.0 <= earlier.1 {
                earlier.1 = earlier.1.max(later.1);
                true
            } else {
                false
            }
        });
        gaps
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn optimal_lines(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        width: f64,
        vertical: bool,
        greedy: &[LineInfo],
        paragraphs: Vec<std::ops::Range<usize>>,
        probe: &BreakProbe,
        collapsed: &mut [CollapsedMark],
    ) -> Vec<LineInfo> {
        let style = self.style(container);

        let balance = style.text_wrap_style == TextWrapStyle::Balance;
        let justify = style.text_align == TextAlign::Justify;
        let scale = width.max(0.)
            * self
                .lines
                .continuation
                .as_ref()
                .map_or(style.font_size, |map| {
                    map.get(&container)
                        .unwrap_or(&self.styles[&container])
                        .font_size
                });
        let hyphen_cost = scale * if justify { 0.5 } else { 2. };
        let slots = self.line_slots.as_ref().map_or(0, Vec::len);
        // 只在边界会改变整形、探出或字距的区间重新测量。
        let positions = probe
            .shape
            .as_ref()
            .filter(|_| self.lines.continuation.is_none());
        let bounds = items
            .iter()
            .any(|it| self.allows_emergency(it))
            .then(|| crate::akshara::akshara_boundaries(text));
        let mut out = Vec::with_capacity(greedy.len());
        let mut selected = BTreeMap::new();
        for range in paragraphs {
            let part = &greedy[range];
            let first = part[0].range.start;
            let end = part.last().unwrap().range.end;
            // 分页续排点之前的行已经交付，不可在本页回写。
            if self.resumes_line_at(container, items, end) {
                out.extend_from_slice(part);
                continue;
            }
            if part.len() == 1
                && self.line_slots.is_none()
                && (!items[first..end]
                    .iter()
                    .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }))
                    || {
                        let indent = line_indent(self.style(container), width, out.is_empty());
                        let actual = self.measure_line_inline_size_at(
                            &items[first..end],
                            vertical,
                            ParagraphContext::around(items, first, end)
                                .with_tab_origin(if vertical { 0. } else { indent }),
                            part[0].trim_start,
                        );
                        actual + indent <= width + 1. / 64.
                    })
            {
                // 无逐行浮动时，单行已经覆盖整个强制区间，且无额外断行代价。
                out.push(part[0].clone());
                continue;
            }
            let para = Paragraph {
                items,
                text,
                container,
                width,
                vertical,
                scale,
                balance,
                hyphen_cost,
                slots,
                base: out.len(),
                positions,
            };
            let (graph, paths) = self.solve_paragraph(para, first, end, probe, bounds.as_deref());
            self.trace_lines(items, &graph.points, &paths, part, &mut out, &mut selected);
        }
        publish_ruby_breaks(items, &mut out, collapsed, selected);
        out
    }
}

/// 一个注音柱内的断点。所有轨道同时前进，偏移量相对于未切片的原始柱。
#[derive(Clone, Copy, Debug)]
struct RubyCut {
    index: [usize; 3],
    widths: [f64; 3],
    full: [f64; 3],
    /// 独立纯文字柱可安全使用各轨的前进量前缀差。
    additive: bool,
    synced: bool,
    linear: bool,
    first_style: bool,
}

struct RubyTracks {
    cuts: [Vec<(usize, f64)>; 3],
    full: [f64; 3],
    independent: bool,
}

/// 主轨片宽 d 是实宽 d+x 的下界。余白平方最多减少 2*avail*x，
/// 已由错位费抵消。若最优路径能容纳另外两轨，每条边下界同时取等。
struct Projection {
    at: usize,
    tracks: [Vec<(usize, f64)>; 3],
    full: [f64; 3],
    driver: usize,
}

impl Projection {
    fn append(&self, points: &mut Vec<Point>) {
        let full = self.full[self.driver];
        for &(index, width) in &self.tracks[self.driver] {
            points.push((
                self.at,
                None,
                Some(RubyCut {
                    index: [index; 3],
                    widths: [width; 3],
                    full: [full; 3],
                    additive: false,
                    synced: true,
                    linear: true,
                    first_style: false,
                }),
            ));
        }
    }

    fn restore(&self, graph: &mut Graph, paths: &[Vec<Path>]) -> bool {
        let mut current = (paths.len() - 1, 0);
        let mut cuts = Vec::new();
        while current.0 != 0 {
            if let Some(cut) = graph.points[current.0].2 {
                cuts.push((current.0, cut.widths[0]));
            }
            current = paths[current.0][current.1].prev;
        }
        if cuts.is_empty() {
            return true;
        }
        cuts.reverse();
        for k in 0..3 {
            let Some(selected) =
                proportional_cuts(&cuts, self.full[self.driver], &self.tracks[k], self.full[k])
                    .or_else(|| {
                        align_readings(&cuts, self.full[self.driver], &self.tracks[k], self.full[k])
                    })
            else {
                return false;
            };
            for (&(i, _), (index, width)) in cuts.iter().zip(selected) {
                let cut = graph.points[i].2.as_mut().unwrap();
                cut.index[k] = index;
                cut.widths[k] = width;
                cut.full[k] = self.full[k];
            }
        }
        true
    }
}

/// 独立、可加且等行宽的注音柱。每轨记录到达断点和从该点排到末尾至少需要的行数。
/// 切分仅用于构造代价上界，仍由全段求解器决定实际断点。
struct RubyBounds {
    tracks: [Vec<(usize, usize)>; 3],
    lines: usize,
}

impl RubyBounds {
    fn new(
        cuts: [&[(usize, f64)]; 3],
        full: [f64; 3],
        (width, fee, balance): (f64, f64, bool),
    ) -> Option<Self> {
        let mut tracks = [vec![], vec![], vec![]];
        let mut partitions = [vec![], vec![], vec![]];
        let limit = width + 1. / 64.;
        let mut lines = 0;
        for k in 0..3 {
            if full[k] == 0. {
                tracks[k].push((0, 0));
                continue;
            }
            let widths = std::iter::once(0.)
                .chain(cuts[k].iter().map(|p| p.1))
                .chain(std::iter::once(full[k]))
                .collect::<Vec<_>>();
            if widths
                .windows(2)
                .any(|p| p[1] <= p[0] || p[1] - p[0] > limit)
            {
                return None;
            }
            // 正前进量下，每行取最远可达点给出单轨最少行数，反向同理。
            let n = widths.len() - 1;
            let (mut left, mut right) = (0, n);
            let mut suffix = 1;
            tracks[k].resize(n - 1, (0, 0));
            for i in 1..=n {
                if widths[i] - widths[left] > limit {
                    left = i - 1;
                    partitions[k].push(left);
                }
                if widths[right] - widths[n - i] > limit {
                    right = n - i + 1;
                    suffix += 1;
                }
                if i < n {
                    tracks[k][i - 1].0 = partitions[k].len() + 1;
                    tracks[k][n - i - 1].1 = suffix;
                }
            }
            partitions[k].push(n);
            lines = lines.max(partitions[k].len());
        }
        let pieces = Self::partition(cuts, full, &partitions, lines)?;
        if !balance {
            let principal = RubyCut::principal(full);
            let mut upper = 0.;
            for (line, widths) in pieces.iter().enumerate() {
                let used = widths.iter().copied().fold(0., f64::max);
                upper = upper + fee + 2. * width * (used - widths[principal]);
                if line + 1 < lines {
                    let slack = (width - used).max(0.);
                    upper += slack * slack;
                }
            }
            // 与求解器按相同次序累加，避免除法取整误删同分路径。
            let mut lower = 0.;
            let max = cuts[0].len() + 1;
            for count in 1..=max {
                lower += fee;
                if lower > upper {
                    break;
                }
                lines = count;
            }
        }
        Some(Self { tracks, lines })
    }

    fn partition(
        cuts: [&[(usize, f64)]; 3],
        full: [f64; 3],
        partitions: &[Vec<usize>; 3],
        lines: usize,
    ) -> Option<Vec<[f64; 3]>> {
        // 每轨都能通过细分排成相同行数时，得到一条确定不溢出的路径。
        let mut pieces = vec![[0.; 3]; lines];
        for k in 0..3 {
            if full[k] == 0. {
                continue;
            }
            let end = cuts[k].len() + 1;
            if end < lines {
                return None;
            }
            let mut extra = lines - partitions[k].len();
            let mut prev = 0.;
            let mut row = 0;
            for i in 1..=end {
                if partitions[k].binary_search(&i).is_err() {
                    if extra == 0 {
                        continue;
                    }
                    extra -= 1;
                }
                let at = if i == end { full[k] } else { cuts[k][i - 1].1 };
                pieces[row][k] = at - prev;
                prev = at;
                row += 1;
            }
        }
        Some(pieces)
    }

    fn range(&self, track: usize, before: usize, after: usize) -> std::ops::Range<usize> {
        let v = &self.tracks[track];
        let start = v.partition_point(|p| before + p.1 > self.lines);
        let end = v.partition_point(|p| after + p.0 <= self.lines);
        start..end.max(start)
    }
}

/// 在不扩大主轨片段的前提下，优先将读音放在最接近相对进度的合法边界。
fn proportional_cuts(
    guide: &[(usize, f64)],
    width: f64,
    track: &[(usize, f64)],
    total: f64,
) -> Option<Vec<(usize, f64)>> {
    if total == 0. {
        return Some(vec![(0, 0.); guide.len()]);
    }
    let mut selected = Vec::with_capacity(guide.len());
    let mut last = 0.;
    let mut previous = 0.;
    for &(_, end) in guide {
        let target = total * (end / width);
        let right = track.partition_point(|p| p.1 < target);
        let &point = track[right.saturating_sub(1)..(right + 1).min(track.len())]
            .iter()
            .min_by(|a, b| (a.1 - target).abs().total_cmp(&(b.1 - target).abs()))?;
        if point.1 <= last || point.1 - last > end - previous {
            return None;
        }
        selected.push(point);
        previous = end;
        last = point.1;
    }
    (total - last <= width - previous).then_some(selected)
}

/// 每个基文间隔分配非空且不超宽的合法注音区间。
fn align_readings(
    base: &[(usize, f64)],
    b: f64,
    cuts: &[(usize, f64)],
    full: f64,
) -> Option<Vec<(usize, f64)>> {
    if full == 0. {
        return Some(vec![(0, 0.); base.len()]);
    }
    if cuts.len() < base.len() {
        return None;
    }
    let mut selected = Vec::with_capacity(base.len());
    let (mut cursor, mut prev, mut last) = (0, 0., 0.);
    for (n, &(_, bw)) in base.iter().enumerate() {
        let max = last + (bw - prev);
        let stop = cuts.len() - (base.len() - n - 1);
        let next = cursor + cuts[cursor..stop].partition_point(|p| p.1 <= max);
        if next == cursor {
            return None;
        }
        selected.push(cuts[next - 1]);
        cursor = next;
        prev = bw;
        last = cuts[next - 1].1;
    }
    (full - last <= b - prev).then_some(selected)
}

/// 每个基文断点所对应的合法读音范围。短轨可以完全收在基文内时，
/// 逐段合并该分配仍不增加任何行的宽度。长轨以等宽部分为原点，
/// 各断点独立保留余字的所有分配，不要求基文断点等距。
fn reading_ranges(
    base: &[(usize, f64)],
    width: f64,
    cuts: &[(usize, f64)],
    full: f64,
) -> Option<Vec<std::ops::Range<usize>>> {
    if full <= width {
        let selected = align_readings(base, width, cuts, full)?;
        return Some(
            selected
                .into_iter()
                .map(|p| {
                    let i = cuts.partition_point(|v| v.0 < p.0);
                    i..i + 1
                })
                .collect(),
        );
    }
    let step = cuts.first()?.1;
    if step <= 0.
        || full != step * (cuts.len() + 1) as f64
        || !cuts
            .iter()
            .enumerate()
            .all(|(i, p)| p.1 == (i + 1) as f64 * step)
    {
        return None;
    }
    let extra = (full - width) / step;
    if extra.fract() != 0. {
        return None;
    }
    base.iter()
        .map(|&(_, w)| {
            let matched = w / step;
            if matched.fract() != 0. || matched < 1. {
                return None;
            }
            let start = matched as usize - 1;
            let end = matched as usize + extra as usize;
            (end <= cuts.len()).then_some(start..end)
        })
        .collect()
}

/// 两条读音轨有相同的合法步长时，长度较短的一轨只需选择在哪些
/// 片段扣除余字。固定任意长轨分片，每片至少留一个字，其余位置的
/// 容量之和足以容纳短轨。短轨跨过长轨只会扩大该片的外包宽度。
fn reading_pair(tracks: [&[(usize, f64)]; 3], full: [f64; 3]) -> Option<(usize, usize)> {
    let [_, a, b] = tracks;
    if full[2] == 0. || a.is_empty() || b.is_empty() {
        return None;
    }
    if full[1] == full[2] && a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.1 == y.1) {
        return Some((0, 0));
    }
    let step = a[0].1;
    let uniform = |k: usize| {
        let t = tracks[k];
        full[k] == step * (t.len() + 1) as f64
            && t.iter()
                .enumerate()
                .all(|(i, x)| x.1 == step * (i + 1) as f64)
    };
    (uniform(1) && uniform(2)).then_some((
        a.len().saturating_sub(b.len()),
        b.len().saturating_sub(a.len()),
    ))
}

fn aligned_cuts(
    tracks: [&[(usize, f64)]; 3],
    full: [f64; 3],
    first_style: bool,
    emit: &mut impl FnMut(RubyCut),
) -> bool {
    let ranges = |k: usize| reading_ranges(tracks[0], full[0], tracks[k], full[k]);
    let (primary, secondary) = (ranges(1), ranges(2));
    let pair = if primary.is_some() && secondary.is_some() {
        None
    } else {
        reading_pair(tracks, full)
    };
    if primary.is_none() && (secondary.is_none() || full[2] == 0.) && pair.is_none() {
        return false;
    }
    let span = |ranges: &Option<Vec<std::ops::Range<usize>>>, i: usize, k: usize| {
        ranges.as_ref().map_or(0..tracks[k].len(), |r| r[i].clone())
    };
    for (i, &(bi, bw)) in tracks[0].iter().enumerate() {
        let p = span(&primary, i, 1);
        let q = span(&secondary, i, 2);
        let synced = p.len() == 1 && q.len() == 1;
        for j in p {
            let (ai, aw) = tracks[1][j];
            let others = match pair {
                Some((left, right)) => {
                    q.start.max(j.saturating_sub(left))..q.end.min(j + right + 1)
                }
                None => q.clone(),
            };
            for &(ci, cw) in tracks[2].get(others).unwrap_or_default() {
                emit(RubyCut {
                    index: [bi, ai, ci],
                    widths: [bw, aw, cw],
                    full,
                    additive: false,
                    synced,
                    linear: true,
                    first_style,
                });
            }
        }
    }
    true
}

impl RubyCut {
    fn principal(full: [f64; 3]) -> usize {
        (1..3).fold(0, |best, k| if full[k] > full[best] { k } else { best })
    }

    fn follows(self, earlier: Self) -> bool {
        (0..3).all(|k| self.index[k] > earlier.index[k] || (k == 2 && self.index[k] == 0))
    }

    /// 对每一片只计算超出整柱主导轨的额外宽度，避免通过错配轨道人为填满行宽。
    fn waste(from: Option<Self>, to: Option<Self>) -> f64 {
        let Some(c) = from.or(to) else { return 0. };
        let principal = Self::principal(c.full);
        let width =
            |k: usize| to.map_or(c.full[k], |p| p.widths[k]) - from.map_or(0., |p| p.widths[k]);
        (0..3).map(width).fold(0., f64::max) - width(principal)
    }
}

/// 只复制实际可见范围。注音轨道在换行空格的两侧各保留一份零宽 DOM 矩形。
fn ruby_fragment(item: &InlineItem, from: Option<RubyCut>, to: Option<RubyCut>) -> InlineItem {
    ruby_slice(item, from.map(|c| c.index), to.map(|c| c.index))
}

fn ruby_slice(item: &InlineItem, from: Option<[usize; 3]>, to: Option<[usize; 3]>) -> InlineItem {
    let InlinePayload::RubyColumn {
        ruby_elem,
        is_first_in_ruby,
        is_last_in_ruby,
        base_items,
        rt_elem,
        rt_items,
        rtc_elem,
        rtc_items,
        ends_line,
    } = &item.payload
    else {
        unreachable!()
    };
    let a = from.unwrap_or_default();
    let b = to.unwrap_or([base_items.len(), rt_items.len(), rtc_items.len()]);
    let bytes = |i: usize| {
        base_items.get(i).map_or(item.shaped_text.len(), |it| {
            it.buf_start - base_items[0].buf_start
        })
    };
    let start = bytes(a[0]);
    let end = bytes(b[0]);
    let track = |v: &[InlineItem], k: usize| {
        let mut first = a[k];
        while first > 0 && v[first - 1].is_space() {
            first -= 1;
        }
        v[first..b[k]].to_vec()
    };
    InlineItem {
        edges: item
            .edges
            .iter()
            .filter(|e| (from.is_none() || e.side != 3) && (to.is_none() || e.side != 1))
            .cloned()
            .collect(),
        owner_elem: item.owner_elem,
        shaped_text: item.shaped_text[start..end].to_owned(),
        buf_start: item.buf_start + start,
        buf_end: if to.is_none() {
            item.buf_end
        } else {
            item.buf_start + end
        },
        payload: InlinePayload::RubyColumn {
            ruby_elem: *ruby_elem,
            is_first_in_ruby: *is_first_in_ruby && from.is_none(),
            is_last_in_ruby: *is_last_in_ruby && to.is_none(),
            base_items: base_items[a[0]..b[0]].to_vec(),
            rt_elem: *rt_elem,
            rt_items: track(rt_items, 1),
            rtc_elem: *rtc_elem,
            rtc_items: track(rtc_items, 2),
            ends_line: *ends_line || to.is_some(),
        },
    }
}

/// 在回溯完成后才把胜出路径上的切片写回，并统一变换行号对应的项区间和折叠标记。
fn publish_ruby_breaks(
    items: &mut Vec<InlineItem>,
    lines: &mut [LineInfo],
    collapsed: &mut [CollapsedMark],
    breaks: BTreeMap<usize, RubyCut>,
) {
    if breaks.is_empty() {
        return;
    }
    let mut by_item = BTreeMap::<usize, Vec<RubyCut>>::new();
    for (line, cut) in &breaks {
        by_item
            .entry(lines[*line].range.end - 1)
            .or_default()
            .push(*cut);
    }
    let mut added = 0;
    for (i, line) in lines.iter_mut().enumerate() {
        line.range.start += added;
        line.range.end += added;
        added += usize::from(breaks.contains_key(&i));
    }
    let mut rebuilt = Vec::with_capacity(items.len() + added);
    let mut after = Vec::with_capacity(items.len());
    for (i, item) in items.drain(..).enumerate() {
        if let Some(cuts) = by_item.get(&i) {
            let mut prev = None;
            for &next in cuts {
                rebuilt.push(ruby_fragment(&item, prev, Some(next)));
                prev = Some(next);
            }
            rebuilt.push(ruby_fragment(&item, prev, None));
        } else {
            rebuilt.push(item);
        }
        after.push(rebuilt.len() - 1);
    }
    for mark in collapsed {
        let (CollapsedMark::Space { after_item, .. }
        | CollapsedMark::EmptyInline { after_item, .. }
        | CollapsedMark::OutOfFlow { after_item, .. }) = mark;
        if let Some(index) = after_item {
            *index = after[*index];
        }
    }
    *items = rebuilt;
}

impl LayoutContext<'_> {
    /// 逐轨提取合法内部边界与前进量，保留首尾上下文需要重新整形的标记。
    fn track_cuts(
        &self,
        item: &InlineItem,
        vertical: bool,
        v: &[InlineItem],
        elem: NodeId,
        base: bool,
    ) -> (Vec<(usize, f64)>, f64, bool) {
        let lead = if base {
            0
        } else {
            v.iter().take_while(|it| it.is_space()).count()
        };
        let t = self.ruby_sub_line(v, elem, lead, vertical);
        let mut cuts = Vec::new();
        let mut pen = 0.;
        let mut ink = 0.;
        let last = t.items.iter().rposition(|it| !it.is_space()).unwrap_or(0);
        for (i, it) in t.items.iter().enumerate() {
            pen += t.advances[i];
            if !it.is_space() {
                ink = pen;
            }
            if i < last && t.breaks[i] && ink > 0. {
                let at = lead + i + 1;
                if !base
                    || v[at]
                        .buf_start
                        .checked_sub(v[0].buf_start)
                        .is_some_and(|n| {
                            n > 0
                                && n < item.shaped_text.len()
                                && item.shaped_text.is_char_boundary(n)
                        })
                {
                    cuts.push((at, ink));
                }
            }
        }
        // 字形及字距均可独立累计，而且没有空格、附标或注音专列的特殊定位。
        let additive = t.independent
            && lead == 0
            && t.glyphs == v.len()
            && t.advances
                .iter()
                .all(|&w| w > 0. && (w * 64.).fract() == 0.)
            && v.iter().all(|it| {
                it.is_plain_text()
                    && it.edges.is_empty()
                    && it
                        .shaped_text
                        .chars()
                        .all(|ch| matches!(ch,'一'..='鿿'|'ぁ'..='ゖ'|'ァ'..='ヺ'))
                    && !self.is_block_level(it.owner_elem)
            });
        (cuts, ink, additive)
    }

    fn ruby_points(
        &self,
        item: &InlineItem,
        vertical: bool,
        isolated: bool,
        fixed: Option<(f64, f64, bool)>,
        mut emit: impl FnMut(RubyCut),
    ) {
        let Some(RubyTracks {
            cuts: [base, ann, secondary],
            full: [b, a, c],
            independent,
        }) = self.ruby_tracks(item, vertical)
        else {
            return;
        };
        let first_style = self.lines.continuation.is_some();
        let plain = independent && !first_style;
        let additive = isolated && plain;
        if independent && aligned_cuts([&base, &ann, &secondary], [b, a, c], first_style, &mut emit)
        {
            return;
        }
        let bounds = fixed
            .filter(|_| additive)
            .and_then(|params| RubyBounds::new([&base, &ann, &secondary], [b, a, c], params));
        for (i, &(bi, bw)) in base.iter().enumerate() {
            let readings = bounds.as_ref().map_or(0..ann.len(), |r| {
                let (before, after) = r.tracks[0][i];
                r.range(1, before, after)
            });
            for j in readings {
                let (ai, aw) = ann[j];
                let others = bounds.as_ref().map_or(0..secondary.len(), |r| {
                    let (p, s) = r.tracks[0][i];
                    let (q, t) = r.tracks[1][j];
                    r.range(2, p.max(q), s.max(t))
                });
                for &(ci, cw) in &secondary[others] {
                    emit(RubyCut {
                        index: [bi, ai, ci],
                        widths: [bw, aw, cw],
                        full: [b, a, c],
                        additive,
                        synced: false,
                        linear: plain,
                        first_style: false,
                    });
                }
            }
        }
    }
}

/// 从排好的一行回到未切片序列。恢复上次选定的三个偏移，不能按新页宽度重分已排过的注音。
pub(super) fn resume_ruby(
    item: &InlineItem,
    index: [usize; 3],
) -> Option<(InlineItem, InlineItem)> {
    let InlinePayload::RubyColumn {
        base_items,
        rt_items,
        rtc_items,
        ..
    } = &item.payload
    else {
        return None;
    };
    if index[0] == 0
        || index[0] >= base_items.len()
        || index[1] == 0
        || index[1] >= rt_items.len()
        || (index[2] > 0 && index[2] >= rtc_items.len())
    {
        return None;
    }
    let n = base_items[index[0]]
        .buf_start
        .checked_sub(base_items[0].buf_start)?;
    if !item.shaped_text.is_char_boundary(n) {
        return None;
    }
    Some((
        ruby_slice(item, None, Some(index)),
        ruby_slice(item, Some(index), None),
    ))
}

#[cfg(test)]
mod tests {
    use super::aligned_cuts;

    #[test]
    fn matched_annotation_steps_need_no_integral_base_ratio() {
        for n in [6, 20, 80] {
            let track =
                |len: usize, step: f64| (1..len).map(|i| (i, i as f64 * step)).collect::<Vec<_>>();
            let base = track(n, 16.);
            let a = track(2 * n, 9.);
            let b = track(2 * n + 1, 9.);
            let mut count = 0;
            let w = n as f64;
            assert!(aligned_cuts(
                [&base, &a, &b],
                [16. * w, 18. * w, 18. * w + 9.],
                false,
                &mut |cut| {
                    assert!((cut.index[1]..=cut.index[1] + 1).contains(&cut.index[2]));
                    count += 1;
                }
            ));
            assert_eq!(count, 2 * (n - 1) * (2 * n - 1));
        }
    }

    #[test]
    fn unequal_intervals_share_the_same_base_coordinate() {
        let base = [(1, 16.), (3, 48.), (4, 64.)];
        let rt = [(1, 8.), (2, 16.), (3, 24.), (4, 32.), (5, 40.)];
        let rtc = (1..13).map(|i| (i, 8. * i as f64)).collect::<Vec<_>>();
        let mut selected = Vec::new();
        assert!(aligned_cuts(
            [&base, &rt, &rtc],
            [80., 48., 104.],
            false,
            &mut |cut| selected.push(cut.index)
        ));
        assert_eq!(selected.len(), 12);
        for (i, n) in [2, 6, 8].into_iter().enumerate() {
            assert_eq!(selected[i * 4][2], n);
            assert_eq!(selected[i * 4 + 3][2], n + 3);
        }
    }

    #[test]
    fn aligned_ruby_states_grow_with_base_breaks() {
        let cuts = |n: usize, w: f64| (1..n).map(|i| (i, i as f64 * w)).collect::<Vec<_>>();
        for n in [6, 10, 20, 80, 130, 1024] {
            let base = cuts(n, 16.);
            let rt = cuts(2 * n, 8.);
            let rtc = cuts(2 * n + 1, 8.);
            let width = 16. * n as f64;
            for first in [true, false] {
                let mut count = 0;
                assert!(aligned_cuts(
                    [&base, &rt, &rtc],
                    [width, width, width + 8.],
                    first,
                    &mut |cut| {
                        count += 1;
                        assert_eq!(cut.index[1], 2 * cut.index[0]);
                        assert!((cut.index[1]..=cut.index[1] + 1).contains(&cut.index[2]));
                    }
                ));
                assert_eq!(count, 2 * (n - 1));
            }
        }
    }
}
