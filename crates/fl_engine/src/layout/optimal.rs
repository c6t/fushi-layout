//! 出版模式下的全段断行。节点是合法断点，边是一条按实际行首、行尾重新测量的行。
//! 同一断点可能以不同的连续断字数、词距分布、浮动区行号到达，只有后续约束相同才能合并。

mod bands;
mod column;
mod opening;
use super::{
    cjk_spacing_layout, line_indent, trim_trailing_spaces, BTreeMap, BTreeSet, BreakProbe,
    CollapsedMark, Direction, Hyphens, InlineItem, InlinePayload, LayoutContext, LineInfo, NodeId,
    OverflowWrap, ParagraphContext, TextAlign, WhiteSpace,
};
use crate::style::{HyphenateLimitLast, LineBreak, TextWrapStyle, WordBreak};
use bands::{Progress, Sets};
use column::{Limits, Planner, Transition};

#[derive(Clone, Copy, Default)]
struct Path {
    prev: (usize, usize),
    progress: Progress,
    lines: usize,
    ladder: usize,
    gaps: usize,
    overflow: f64,
    emergency: usize,
    eojeol_splits: usize,
    isolated_tail: usize,
    cost: f64,
    drift: f64,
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
                p.drift,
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
    opening: Option<opening::Opening>,
    measured: Option<column::MeasuredAxis>,
    planner: Planner,
    points: Vec<Point>,
    emergency: BTreeSet<usize>,
    korean: Vec<(usize, usize)>,
    orphan: usize,
    nonmonotone: bool,
}

/// 试排只提供强制区间、所有合法软断点和可复用的整形数据。
pub(super) struct BreakPlan<'a> {
    pub width: f64,
    pub vertical: bool,
    pub lines: &'a [LineInfo],
    pub paragraphs: Vec<std::ops::Range<usize>>,
    pub probe: &'a BreakProbe,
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
    /// 试排只提示是否值得先核验两行路径的理论下界。
    check_pair: bool,
    positions: Option<&'a super::breaking::ParagraphShapeData>,
}

enum Split {
    Stop,
    Skip,
    Cost(f64),
}
type Arrival = (usize, usize, usize, [usize; 2]);
struct Search {
    sets: Sets,
    guide: bool,
    goal: Option<Path>,
    paths: Vec<Vec<Path>>,
    arrivals: Vec<BTreeMap<Arrival, usize>>,
    gaps: Vec<Vec<GapRow>>,
    overflow_bound: Option<f64>,
}

type EdgeKey = (usize, usize, Option<[usize; 3]>, Option<[usize; 3]>);
#[derive(Default)]
struct MeasureCache {
    widths: BTreeMap<EdgeKey, f64>,
    gaps: BTreeMap<EdgeKey, usize>,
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

#[derive(Clone, Copy)]
struct Row<'a> {
    node: Origin<'a>,
    k: usize,
    path: Path,
    origin: f64,
    avail: f64,
    j: usize,
    split_cost: f64,
    forced: bool,
    seen_word: bool,
    leading_shy: bool,
    hyphen: Option<NodeId>,
    terminal: bool,
}

#[derive(Clone, Copy)]
struct Measured<'a> {
    row: Row<'a>,
    edge: Fragment,
    slice: &'a [InlineItem],
    natural: f64,
    used: f64,
    fits: bool,
}

#[derive(Default)]
struct Scan {
    leading_shy: bool,
    seen_word: bool,
    found_fit: bool,
}

impl Scan {
    fn record(&mut self, result: Split, word: bool) -> bool {
        match result {
            Split::Stop => return true,
            Split::Skip => {}
            Split::Cost(v) => {
                self.found_fit |= v == 0.;
                self.seen_word |= word;
            }
        }
        false
    }
}

impl Search {
    /// 已经到达终点的路径是上界。每个后继至少还要支付一行的固定费用。
    fn range(&self, para: Paragraph<'_>, path: Path) -> Option<bool> {
        let Some(best) = self.paths.last()?.first().or(self.goal.as_ref()) else {
            return Some(false);
        };
        let lower = Path {
            lines: path.lines + 1,
            cost: path.cost + 4. * para.scale,
            ..path
        };
        if best.better(lower, para.balance) {
            return None;
        }
        let two = Path {
            lines: lower.lines + 1,
            cost: lower.cost + 4. * para.scale,
            ..lower
        };
        Some(best.overflow == 0. && best.better(two, para.balance))
    }

    fn limits(&self, row: Row<'_>, width: f64) -> Limits {
        let fit = row.avail + 1. / 64.;
        let capacity = match self.overflow_bound {
            Some(bound) => fit + (bound - row.path.overflow).max(0.).sqrt(),
            None if row.seen_word && self.guide => fit,
            _ => f64::INFINITY,
        };
        Limits {
            guide: self.guide,
            capacity,
            monotone: row.avail <= width,
        }
    }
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
    sets: &Sets,
    paths: &mut Vec<Path>,
    incoming: &[GapRow],
    slot: impl Fn(&Path) -> usize,
    balance: bool,
) {
    if paths.len() > 1 {
        paths.sort_by_key(|p| (slot(p), p.gaps, p.progress.ends, p.ladder));
        let mut best: Option<Path> = None;
        paths.retain(|p| {
            if best.is_some_and(|b| {
                slot(&b) == slot(p)
                    && b.gaps == p.gaps
                    && b.progress.ends == p.progress.ends
                    && !p.better(b, balance)
            }) {
                return false;
            }
            best = Some(*p);
            true
        });
    }
    if paths.len() > 1 && paths[0].progress.ends != [0; 2] {
        // 同一行号和白带下，较便宜的超集可以接上子集的任意后缀。
        let mut frontier: Vec<Path> = Vec::new();
        for p in paths.drain(..) {
            let covers = |a: Path, b: Path| {
                slot(&a) == slot(&b)
                    && a.ladder <= b.ladder
                    && a.gaps == b.gaps
                    && !b.better(a, balance)
                    && sets.covers(a.progress.ends, b.progress.ends)
            };
            if !frontier.iter().any(|&a| covers(a, p)) {
                frontier.retain(|&a| !covers(p, a));
                frontier.push(p);
            }
        }
        *paths = frontier;
    }
    if paths.len() > 1 && paths.iter().any(|p| p.gaps != 0) {
        // 后继的空白互不重叠，每个前行区间的交集平方和至多为
        // 自身宽度的平方。仅当最坏代价仍严格更小时才跨分布剪枝。
        let mut upper = BTreeMap::<_, Path>::new();
        for p in paths.iter() {
            let bound = river_ceiling(*p, incoming);
            let best = upper
                .entry((slot(p), p.ladder, p.progress.ends))
                .or_insert(bound);
            if bound.better(*best, balance) {
                *best = bound;
            }
        }
        paths.retain(|p| !upper[&(slot(p), p.ladder, p.progress.ends)].better(*p, balance));
    }
}
fn insert_path(
    paths: &mut Vec<Path>,
    arrivals: &mut BTreeMap<Arrival, usize>,
    next: Path,
    terminal: bool,
    slot: impl Fn(&Path) -> usize,
    balance: bool,
) {
    // 仅柱内存在大量不同的可达集。普通正文直接扫描少数几条路径。
    let key = |p: &Path| (slot(p), p.gaps, p.ladder, p.progress.ends);
    let index = if terminal {
        0
    } else if next.progress.ends != [0; 2] {
        *arrivals.entry(key(&next)).or_insert(paths.len())
    } else {
        paths
            .iter()
            .position(|p| key(p) == key(&next))
            .unwrap_or(paths.len())
    };
    if let Some(old) = paths.get_mut(index) {
        if next.better(*old, balance) {
            *old = next;
        }
    } else {
        paths.push(next);
    }
}
impl Paragraph<'_> {
    fn edge_cost(self, graph: &Graph, row: Row<'_>, waste: f64, used: f64) -> f64 {
        let Row {
            node,
            path,
            j,
            split_cost,
            avail,
            ..
        } = row;
        let i = node.i;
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
        let (_, prev_hyphen, _) = points[i];
        let (_, hyphen, _) = points[j];
        let slack = (avail - used).max(0.);
        let mut cost = path.cost + split_cost + 4. * scale + 2. * self.width * waste;
        // 末行只有一个断开的柱尾，且其中一条分词读音只剩最后
        // 一个词时，按普通行计算余白。整柱与连续假名仍免收末行余白。
        let single_word = j == last && graph.planner.is_last_word(node.start, node.from);
        if balance || j != last || single_word {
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
        if !cut.linear || (from.is_some() && until.is_some() && start != boundary) {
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

    fn waste(self) -> f64 {
        // 可加柱只收相对主轨的超出量。一般柱已逐片支付实际外包宽度。
        let from = self.from.filter(|c| c.linear);
        let until = self.until.filter(|c| c.linear);
        if self.start == self.boundary {
            RubyCut::waste(from, until)
        } else {
            RubyCut::waste(from, None) + RubyCut::waste(None, until)
        }
    }

    fn slice<'a>(
        self,
        items: &'a [InlineItem],
        fast: bool,
        pieces: &'a mut Vec<InlineItem>,
    ) -> &'a [InlineItem] {
        let Self {
            start,
            fit,
            boundary,
            from,
            until,
        } = self;
        let original = &items[start..fit];
        if fast || (from.is_none() && until.is_none()) {
            return original;
        }
        if start == boundary {
            pieces.push(ruby_fragment(&items[start], from, until));
            return pieces;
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
        pieces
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
    /// 轨道宽度费按整栏宽度计价。负缩进或负的克隆边可能让实际
    /// 可用宽度超过整栏，此时加宽反而能降价，须保留全部宽度事件。
    fn fixed_capacity(&self, para: Paragraph<'_>, at: usize) -> bool {
        let indent = line_indent(self.style(para.container), para.width, para.base == 0);
        self.lines.continuation.is_none()
            && indent >= 0.
            && (para.vertical || self.cloned_start_size(para.container, para.items, at) >= 0.)
            && self
                .line_slots
                .iter()
                .flatten()
                .all(|s| s.width <= para.width)
    }

    /// 单柱与普通汉字相邻时，没有借宽、词距、断字或双向重排。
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
                || !it.edges.is_empty()
                || self.style(it.owner_elem).letter_spacing < 0.
                || !it.shaped_text.chars().all(|ch| matches!(ch, '一'..='鿿'))
            {
                return None;
            }
        }
        let at = column?;
        if !self.fixed_capacity(para, at) {
            return None;
        }
        let positions = para.positions?;
        for i in first..at {
            positions.candidate_width(i, at, para.vertical)?;
        }
        for i in at + 2..=end {
            positions.candidate_width(at + 1, i, para.vertical)?;
        }
        let tracks = self.ruby_tracks(&para.items[at], para.vertical)?;
        let driver = RubyCut::principal(tracks.full);
        if driver == 0 {
            return None;
        }
        let measured = if tracks.independent {
            None
        } else {
            Some(column::MeasuredAxis::new(self, para, at, driver, &tracks)?)
        };
        Some(Projection {
            measured,
            at,
            tracks: tracks.cuts,
            full: tracks.full,
            driver,
        })
    }

    fn ruby_tracks(&self, item: &InlineItem, vertical: bool) -> Option<RubyTracks> {
        self.ruby_data(item, vertical)
            .filter(RubyTracks::splittable)
    }

    fn ruby_data(&self, item: &InlineItem, vertical: bool) -> Option<RubyTracks> {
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
        Some(RubyTracks {
            opening: None,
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
        if let Some(mut projected) = self.project_column(para, first, end) {
            let mut graph = self.break_graph(para, first, end, probe, bounds, Some(&projected));
            graph.measured = projected.measured.take();
            let paths = self.solve_graph(para, &mut graph);
            if projected.restore(self, para, &mut graph, &paths) {
                return (graph, paths);
            }
        }
        let mut graph = self.break_graph(para, first, end, probe, bounds, None);
        let paths = self.solve_graph(para, &mut graph);
        (graph, paths)
    }

    fn paragraph_breaks(
        &self,
        para: Paragraph<'_>,
        first: usize,
        end: usize,
        probe: &BreakProbe,
        bounds: Option<&[usize]>,
    ) -> (BTreeMap<usize, Option<NodeId>>, BTreeSet<usize>) {
        let Paragraph {
            container,
            items,
            text,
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
        (points, emergency)
    }

    fn break_graph(
        &mut self,
        para: Paragraph<'_>,
        first: usize,
        end: usize,
        probe: &BreakProbe,
        bounds: Option<&[usize]>,
        projection: Option<&Projection>,
    ) -> Graph {
        let Paragraph {
            items, vertical, ..
        } = para;
        let (points, emergency) = self.paragraph_breaks(para, first, end, probe, bounds);
        let opening = self.opening_breaks(para, first, end, &points);
        // 可折叠尾空格不产生独立的空白行。强制换行符归属于前面的内容。
        let content_end = trim_trailing_spaces(
            items,
            first,
            end - usize::from(items[end - 1].is_forced_break()),
        );
        // 普通边界排在该项的柱内边界之前，同柱各轨按逻辑偏移拓扑排序。
        let mut nodes = Vec::new();
        let mut planner = Planner::default();
        for (at, item) in items.iter().enumerate().take(end).skip(first) {
            if at == first || at < content_end {
                if let Some(&owner) = points.get(&at) {
                    nodes.push((at, owner, None));
                }
                if let Some(first) = &opening {
                    first.append(at, &mut nodes);
                }
            }
            if let Some(p) = projection.filter(|p| p.at == at) {
                p.append(&mut nodes);
            } else if at < content_end {
                if let Some(tracks) = self.graph_tracks(item, at, vertical) {
                    let needs_all_widths = !self.fixed_capacity(para, at);
                    if !compact_column(&tracks, needs_all_widths, |cut| {
                        nodes.push((at, None, Some(cut)))
                    }) {
                        planner.add(
                            at,
                            item,
                            tracks,
                            &mut nodes,
                            !points.contains_key(&(at + 1)),
                            !para.balance && at + 1 == content_end,
                        );
                    }
                }
            }
        }
        nodes.push((end, None, None));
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
            measured: None,
            opening,
            planner,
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
    /// 展开全部首行后，每条非终点路径至少再付一行。按同一比较键选取
    /// 最低下界，用正常的终点出边验证。只有恰好达到它才能结束求解。
    /// 未达到时清除试探的终点，继续按拓扑序考察全部行数。
    fn reaches_lower_bound(&self, para: Paragraph<'_>, graph: &Graph, search: &mut Search) -> bool {
        let last = graph.points.len() - 1;
        if !para.check_pair
            || para.balance
            || !graph.planner.columns.is_empty()
            || search.goal.is_some()
            || !search.paths[last].is_empty()
            || search.overflow_bound.is_some()
        {
            return false;
        }
        let mut winner = None;
        for (i, rows) in search.paths.iter().enumerate().take(last).skip(1) {
            for &p in rows {
                let bound = Path {
                    lines: p.lines + 1,
                    cost: p.cost + 4. * para.scale,
                    ..p
                };
                if winner.is_none_or(|(_, best)| bound.better(best, false)) {
                    winner = Some((i, bound));
                }
            }
        }
        let Some((i, bound)) = winner else {
            return false;
        };
        if bound.overflow != 0.
            || search.paths[i].len() != 1
            || !search.gaps[i].is_empty()
            || !search.arrivals[i].is_empty()
        {
            return false;
        }
        search.goal = Some(bound);
        if search.range(para, search.paths[i][0]) == Some(true) {
            self.expand_node(para, graph, search, i);
        }
        search.goal = None;
        if search.paths[last]
            .first()
            .is_some_and(|&p| !bound.better(p, false))
        {
            return true;
        }
        search.paths[last].clear();
        search.gaps[last].clear();
        false
    }

    fn expand_graph(
        &mut self,
        para: Paragraph<'_>,
        graph: &Graph,
        search: &mut Search,
    ) -> Option<BTreeMap<NodeId, super::ComputedStyle>> {
        let last = graph.points.len() - 1;
        let mut first_overlay = None;
        let mut proved = None;
        for i in 0..last {
            if i > 0 || para.base != 0 {
                if let Some(normal) = self.lines.continuation.take() {
                    first_overlay = Some(std::mem::replace(&mut self.lines.overlay, normal));
                }
            }
            let active = self
                .lines
                .alternate
                .as_ref()
                .filter(|_| i == 0 && para.base == 0)
                .map_or(para, |source| para.opening(source));
            self.expand_node(active, graph, search, i);
            if i == 0 && self.reaches_lower_bound(active, graph, search) {
                if !cfg!(debug_assertions) {
                    break;
                }
                // 调试时继续完整求解，同时核验最优比较键和同价时的断点次序。
                proved = search.paths[last].pop();
                search.gaps[last].clear();
            }
        }
        #[cfg(test)]
        tests::observe(&search.paths, graph.planner.columns.is_empty());
        let best = search.paths[last].first().copied();
        if let Some(trial) = proved {
            let full = best.unwrap();
            debug_assert!(!trial.better(full, false) && !full.better(trial, false));
            debug_assert_eq!(full.prev.0, trial.prev.0);
        }

        first_overlay
    }

    fn solve_graph(&mut self, para: Paragraph<'_>, graph: &mut Graph) -> Vec<Vec<Path>> {
        let last = graph.points.len() - 1;
        let mut guide = !graph.planner.columns.is_empty();
        let mut goal = None;
        let mut overflow_bound = None;
        loop {
            let mut search = Search {
                sets: Sets::default(),
                guide,
                goal,
                paths: vec![Vec::new(); last + 1],
                arrivals: vec![BTreeMap::new(); last + 1],
                gaps: vec![Vec::new(); last + 1],
                overflow_bound,
            };
            search.paths[0].push(Path::default());
            let first_overlay = self.expand_graph(para, graph, &mut search);
            let best = search.paths[last].first().copied();
            if guide {
                // 试排只确定可行的溢出、行数和代价上界。即使失败也完整求解。
                goal = best;
                guide = false;
                overflow_bound = Some(best.map_or(f64::INFINITY, |p| p.overflow));
            } else {
                let best = best.expect("段尾必有可达路径");
                // 只要首轮发生超宽，就在相同的作者约束下重搜。后续
                // 标点可能完全收在注音探出量中，超宽不变却能省下一行。
                if best.overflow == 0. || overflow_bound.is_some() {
                    graph.restore(self, para, &search);
                    return search.paths;
                }
                overflow_bound = Some(best.overflow);
            }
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
        if let (Some(goal), true) = (search.goal, graph.planner.contains(start, from)) {
            paths[i].retain(|p| {
                graph
                    .planner
                    .possible(self, para, points[i], *p, &search.sets, goal)
            });
        }
        search.arrivals[i].clear();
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
        prune_paths(&search.sets, &mut paths[i], &incoming, slot, balance);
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
    fn split_cost(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        row: Row<'_>,
        overflow_bound: Option<f64>,
    ) -> Split {
        let Row {
            node,
            origin,
            avail,
            path,
            seen_word,
            j,
            ..
        } = row;
        let line = para.base + path.lines;
        let (boundary, _, until) = graph.points[j];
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
            if (cut.linear || graph.measured.is_some()) && same_column {
                let base = graph.measured.as_ref().map_or_else(
                    || cut.widths[0] - from.map_or(0., |prev| prev.widths[0]),
                    |track| track.minimum(from, cut),
                );
                if base > avail + 1. / 64.
                    && overflow_bound.map_or(seen_word, |bound| {
                        path.overflow + (base - avail) * (base - avail) > bound
                    })
                {
                    return Split::Stop;
                }
            }
            if same_column && cut.index[1] != 0 && from.is_some_and(|prev| !cut.follows(prev)) {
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
                let head =
                    graph
                        .planner
                        .full_widths(boundary, cut, self.lines.continuation.is_some());
                if head[1].max(head[2]) + prefix <= avail + 1. / 64. {
                    split_cost = avail * avail;
                }
            }
        }
        Split::Cost(split_cost)
    }
    fn measure_edge(
        &self,
        para: Paragraph<'_>,
        edge: Fragment,
        slice: &[InlineItem],
        row: Row<'_>,
        prefix_width: Option<f64>,
        cache: &mut MeasureCache,
    ) -> (f64, f64, bool) {
        let Row {
            node,
            origin,
            avail,
            hyphen,
            forced,
            ..
        } = row;
        let slot = (para.base + row.path.lines).min(para.slots);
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
            // 柱内断点图提供的是可达集合的容量。这里核对整形测量，
            // 不把容量与回溯前任意一个注音断点的实际宽度相混。
            if let Some(capacity) = prefix_width {
                return capacity;
            }
            let quick = positions.filter(|_| original).and_then(|data| {
                data.candidate_width(start, fit, vertical)
                    .or_else(|| data.with_ruby_width(self, start, slice, vertical, ctx.after))
            });
            #[cfg(test)]
            width_tests::observe(
                quick,
                || self.measure_line_inline_size_at(slice, vertical, ctx, trim),
                start,
                fit,
            );
            quick.unwrap_or_else(|| self.measure_line_inline_size_at(slice, vertical, ctx, trim))
        };
        let natural = if shared && prefix_width.is_none() {
            *cache
                .widths
                .entry((slot, fit, from.map(|c| c.index), until.map(|c| c.index)))
                .or_insert_with(measure)
        } else {
            measure()
        };
        let used = natural + hyphen.map_or(0., |h| self.hyphen_advance(h));
        let fits = used <= avail + 1. / 64.
            || (prefix_width.is_none() || fit > start + 1)
                && self.fits_adjusted_end(
                    if original { items } else { slice },
                    positions.filter(|_| original),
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
        if owner.white_space != WhiteSpace::Normal || owner.direction != Direction::Ltr {
            return None;
        }
        if !Self::has_word_gap_candidates(slice) {
            return Some(Vec::new());
        }
        // 即使父元素相同，跨文本节点的视觉片段也会独立取整。
        // 其余双向、组合、制表符及整形边界由 simple_advances 检查。
        let node = slice[0].paint_owner();
        if !slice.iter().all(|it| {
            it.is_plain_text()
                && it.paint_owner() == node
                && !it.shaped_text.is_empty()
                && !it.is_soft_hyphen()
        }) {
            return None;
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

    fn gap_score(
        &self,
        para: Paragraph<'_>,
        measured: Measured<'_>,
        cache: &mut MeasureCache,
        gaps: &mut [Vec<GapRow>],
    ) -> (usize, f64) {
        let Measured {
            row,
            edge,
            slice,
            used,
            ..
        } = measured;
        let Row {
            node,
            path,
            j,
            terminal,
            origin,
            avail,
            hyphen,
            ..
        } = row;
        let slot = (para.base + path.lines).min(para.slots);
        let slack = (avail - used).max(0.);
        let until = edge.until;
        let incoming = node.incoming;
        let container = para.container;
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
            *cache
                .gaps
                .entry((slot, j, node.from.map(|c| c.index), until.map(|c| c.index)))
                .or_insert_with(|| {
                    let visual = || self.expanded_word_gaps(para, measured);
                    let row = if hyphen.is_none()
                        && !hang.first
                        && !hang.last
                        && !hang.force_end
                        && !hang.allow_end
                        && node.from.is_none()
                        && std::ptr::eq(slice.as_ptr(), para.items[node.start..].as_ptr())
                    {
                        self.simple_word_gaps(para, node.start, slice, origin, slack)
                            .inspect(|row| {
                                if cfg!(any(test, debug_assertions)) {
                                    assert_eq!(*row, visual());
                                }
                            })
                            .unwrap_or_else(visual)
                    } else {
                        visual()
                    };
                    if row.is_empty() {
                        return 0;
                    }
                    if let Some(i) = gaps[j].iter().position(|old| *old == row) {
                        return i + 1;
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

    fn legal_end(
        &self,
        para: Paragraph<'_>,
        row: Row<'_>,
        to: usize,
        end: usize,
        found_fit: bool,
    ) -> bool {
        let Row {
            node,
            terminal,
            hyphen,
            ..
        } = row;
        let ladder = row.path.ladder;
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
            return false;
        }
        true
    }

    fn overflow_action(&self, search: &Search, nonmonotone: bool, measured: Measured<'_>) -> Split {
        let Measured {
            edge,
            row,
            natural,
            used,
            fits,
            ..
        } = measured;
        let Row {
            path,
            avail,
            seen_word,
            ..
        } = row;
        let until = edge.until;
        let overflow_bound = search.overflow_bound;
        // 连字符只在断开时出现，行末约物可能悬挂。负边距使宽度不单调，
        // 不能因当前边超宽而排除更远的断点。
        if !fits && row.leading_shy {
            return Split::Skip;
        }
        if !fits && seen_word {
            let excess = natural - avail;
            if until.is_none()
                && !nonmonotone
                && excess > 1. / 64.
                && overflow_bound.is_none_or(|bound| path.overflow + excess * excess > bound)
            {
                return Split::Stop;
            }
            if overflow_bound.is_none() {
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
        let Origin { i, cloned, .. } = origin_node;
        let Paragraph {
            container,
            items,
            width,
            vertical,
            base,
            ..
        } = para;
        let points = &graph.points;
        let last = points.len() - 1;
        let end = points[last].0;
        let style = self.style(container);
        let path = search.paths[i][k];
        let Some(terminal_only) = search.range(para, path) else {
            return;
        };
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
        let mut scan = Scan::default();
        for j in graph
            .planner
            .candidates(points[i], i, last, terminal_only, line < para.slots)
        {
            let (boundary, hyphen, until) = points[j];
            if !graph.allows_point(j, i == 0) || (until.is_none() && boundary <= origin_node.start)
            {
                continue;
            }
            let to = boundary + usize::from(until.is_some());
            let mut row = Row {
                node: origin_node,
                k,
                path,
                origin,
                avail,
                j,
                split_cost: 0.,
                forced: items[to - 1].is_forced_break(),
                seen_word: scan.seen_word,
                leading_shy: scan.leading_shy,
                hyphen,
                terminal: j == last,
            };
            row.split_cost = match self.split_cost(para, graph, row, overflow_bound) {
                Split::Stop => break,
                Split::Skip => continue,
                Split::Cost(v) => v,
            };
            if !self.legal_end(para, row, to, end, scan.found_fit) {
                continue;
            }
            // 第一个合法断点若是明示 SHY，不能靠省去行尾字形把后文一起
            // 挤进溢出行。仍考察能放下的整词。限制连续断字或末行断字时，
            // 当前断点可能使后缀不可行，须保留跨过它的路径。
            scan.leading_shy |= !scan.seen_word
                && hyphen.is_some()
                && items[to - 1].is_soft_hyphen()
                && !origin_node.protect_last
                && style.hyphenate.limit_lines.is_none();
            if self.visit(para, graph, search, row, cache, &mut scan) {
                break;
            }
        }
    }

    fn visit(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        search: &mut Search,
        mut row: Row<'_>,
        cache: &mut MeasureCache,
        scan: &mut Scan,
    ) -> bool {
        let Origin { start, from, .. } = row.node;
        let (boundary, _, until) = graph.points[row.j];
        let to = boundary + usize::from(until.is_some());
        let fit = self.candidate_fit_end(para.items, para.text, start, to, row.forced);
        let edge = Fragment {
            start,
            fit,
            boundary,
            from,
            until,
        };
        let word = graph.points[row.j].1.is_none() || !row.node.protect_last;
        if !graph.planner.contains(edge.start, edge.from)
            && !graph.planner.contains(edge.boundary, edge.until)
        {
            let step = graph.measured.as_ref().map_or_else(
                || Transition::new(edge),
                |track| track.transition(self, para, edge),
            );
            let result = self.try_edge(para, graph, search, row, step, cache);
            return scan.record(result, word);
        }
        let limits = search.limits(row, para.width);
        let variants = graph.planner.variants(
            self,
            para,
            edge,
            row.path.progress,
            &mut search.sets,
            limits,
        );
        for candidate in variants {
            row.seen_word = scan.seen_word;
            let result = self.try_edge(para, graph, search, row, candidate, cache);
            // 某个读音分片过宽，不能据此排除同一基文的其他分片。
            scan.record(result, word);
        }
        false
    }

    fn try_edge(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        search: &mut Search,
        row: Row<'_>,
        candidate: Transition,
        cache: &mut MeasureCache,
    ) -> Split {
        let edge = candidate.edge;
        let mut row = row;
        row.node.from = edge.from;
        let j = row.j;
        let slot = |p: &Path| (para.base + p.lines).min(para.slots);
        let prefix_width = candidate.standalone.or_else(|| edge.width(para));
        let mut pieces = Vec::new();
        let slice = edge.slice(para.items, prefix_width.is_some(), &mut pieces);
        let (natural, used, fits) = self.measure_edge(para, edge, slice, row, prefix_width, cache);
        let measured = Measured {
            row,
            edge,
            slice,
            natural,
            used,
            fits,
        };
        let overflow = match self.overflow_action(search, graph.nonmonotone, measured) {
            Split::Cost(v) => v,
            other => return other,
        };
        let mut next = self.advance(para, graph, row, candidate, used, overflow);
        let accepted = Split::Cost(if fits { 0. } else { 1. });
        if !self.competitive(para, graph, search, next, j) {
            return accepted;
        }
        let (gap_id, river) = self.gap_score(para, measured, cache, &mut search.gaps);
        next.cost += river;
        next.gaps = gap_id;
        insert_path(
            &mut search.paths[j],
            &mut search.arrivals[j],
            next,
            row.terminal,
            slot,
            para.balance,
        );
        accepted
    }

    fn advance(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        row: Row<'_>,
        candidate: Transition,
        used: f64,
        overflow: f64,
    ) -> Path {
        let Row {
            node, k, path, j, ..
        } = row;
        let Transition {
            edge,
            progress,
            peak,
            drift,
            ..
        } = candidate;
        let i = node.i;
        let hyphen = graph.points[j].1;
        let to = edge.boundary + usize::from(edge.until.is_some());
        let korean = &graph.korean;
        let charge = graph.planner.charge(self, para, edge, peak);
        let waste = edge.waste();
        let cost = para.edge_cost(graph, row, waste, used) + 2. * para.width * charge;
        Path {
            gaps: 0,
            progress,
            prev: (i, k),
            emergency: path.emergency + usize::from(graph.emergency_at(to, i == 0)),
            eojeol_splits: path.eojeol_splits + korean[j].0,
            isolated_tail: path.isolated_tail + korean[j].1,
            lines: path.lines + 1,
            ladder: if hyphen.is_some() { path.ladder + 1 } else { 0 },
            overflow,
            cost,
            drift: path.drift + drift,
        }
    }

    fn competitive(
        &self,
        para: Paragraph<'_>,
        graph: &Graph,
        search: &Search,
        next: Path,
        j: usize,
    ) -> bool {
        if let Some(best) = search.goal {
            if best.better(next, para.balance) {
                return false;
            }
            let point = graph.points[j];
            if graph.planner.contains(point.0, point.2)
                && !graph
                    .planner
                    .possible(self, para, point, next, &search.sets, best)
            {
                return false;
            }
        }
        // 本边尚未计入白带，代价为下界。若同一后缀状态的最坏
        // 白带代价已严格胜出，则后继无论如何扩张都不能逆转。
        let slot = |p: &Path| (para.base + p.lines).min(para.slots);
        self.style(para.container).text_align != TextAlign::Justify
            || !search.paths[j].iter().any(|old| {
                slot(old) == slot(&next)
                    && old.ladder == next.ladder
                    && old.progress.ends == next.progress.ends
                    && river_ceiling(*old, &search.gaps[j]).better(next, para.balance)
            })
    }

    fn has_word_gap_candidates(slice: &[InlineItem]) -> bool {
        use icu_properties::{maps, Script};
        slice.iter().any(InlineItem::is_space)
            && slice.iter().any(|it| {
                it.shaped_text.chars().any(|c| {
                    matches!(
                        maps::script().get(c),
                        Script::Latin | Script::Greek | Script::Cyrillic
                    )
                })
            })
    }

    fn expanded_word_gaps(&self, para: Paragraph<'_>, measured: Measured<'_>) -> Vec<(f64, f64)> {
        let Measured {
            row,
            edge,
            slice,
            used,
            ..
        } = measured;
        let Row {
            node,
            terminal: last,
            origin,
            avail,
            hyphen,
            ..
        } = row;
        let Paragraph {
            container,
            vertical,
            ..
        } = para;
        let trim = node.trim;
        let slack = (avail - used).max(0.);
        let ctx =
            ParagraphContext::around(para.items, edge.start, edge.fit).with_tab_origin(origin);
        if !Self::has_word_gap_candidates(slice) {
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

    pub(super) fn optimal_lines(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        plan: BreakPlan<'_>,
        collapsed: &mut [CollapsedMark],
    ) -> Vec<LineInfo> {
        let BreakPlan {
            width,
            vertical,
            lines: greedy,
            paragraphs,
            probe,
        } = plan;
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
        let styled = self.lines.continuation.is_some();
        let mut out = Vec::with_capacity(greedy.len());
        let mut selected = BTreeMap::new();
        for range in paragraphs {
            if !out.is_empty() {
                if let Some(normal) = self.lines.continuation.take() {
                    self.lines.overlay = normal;
                }
            }
            let part = &greedy[range];
            let first = part[0].range.start;
            let end = part.last().unwrap().range.end;
            // 分页续排点之前的行已经交付，不可在本页回写。
            if self.resumes_line_at(container, items, end) {
                out.extend_from_slice(part);
                continue;
            }
            if !styled
                && part.len() == 1
                && !probe.overflow_starts.contains(&first)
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
                check_pair: part.len() == 2 && !styled,
                positions,
            };
            let (graph, paths) = self.solve_paragraph(para, first, end, probe, bounds.as_deref());
            self.trace_lines(items, &graph.points, &paths, part, &mut out, &mut selected);
        }
        let first_cut = selected.get(&0).copied();
        publish_ruby_breaks(items, &mut out, collapsed, selected);
        if let (Some(first), Some(source)) = (out.first(), self.lines.alternate.as_deref()) {
            opening::publish_opening(items, first, source, first_cut);
        }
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
    linear: bool,
}

struct RubyTracks {
    opening: Option<Box<opening::TrackEnds>>,
    cuts: [Vec<(usize, f64)>; 3],
    full: [f64; 3],
    independent: bool,
}

/// 主轨片宽 d 是实宽 d+x 的下界。余白平方最多减少 2*avail*x，
/// 已由错位费抵消。若最优路径能容纳另外两轨，每条边下界同时取等。
struct Projection {
    measured: Option<column::MeasuredAxis>,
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
                    linear: self.measured.is_none(),
                }),
            ));
        }
    }

    fn restore(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        graph: &mut Graph,
        paths: &[Vec<Path>],
    ) -> bool {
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
            if k == self.driver {
                continue;
            }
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
        graph.measured.as_ref().is_none_or(|m| {
            m.verifies(
                ctx,
                para,
                cuts.iter().map(|&(i, _)| graph.points[i].2.unwrap()),
            )
        })
    }
}

/// 仅压缩逐基字对齐、至多一轨有一个额外读音单位的可加柱。
/// 更一般的情形使用可达集，绝不令两个未定范围相乘。
fn compact_column(
    tracks: &RubyTracks,
    needs_all_widths: bool,
    mut emit: impl FnMut(RubyCut),
) -> bool {
    let [b, a, c] = &tracks.cuts;
    if !tracks.independent || needs_all_widths {
        return false;
    }
    let [base, rt, rtc] = tracks.full;
    let excess = |track: &[(usize, f64)], total: f64| {
        if total <= base {
            0.
        } else {
            (total - base) / track[0].1
        }
    };
    if excess(a, rt) + excess(c, rtc) > 1. {
        return false;
    }
    let [Some(primary), Some(secondary)] = [
        reading_ranges(b, base, a, rt),
        reading_ranges(b, base, c, rtc),
    ] else {
        return false;
    };
    for (i, &(bi, bw)) in b.iter().enumerate() {
        let p = &a[primary[i].clone()];
        let q = &c[secondary[i].clone()];
        // 至多一轨多一个字。只沿这个尚未确定的方向前进。
        debug_assert!(p.len() == 1 || q.len() == 1);
        for j in 0..p.len().max(q.len()) {
            let (ai, aw) = p[j.min(p.len() - 1)];
            let (ci, cw) = q[j.min(q.len() - 1)];
            emit(RubyCut {
                index: [bi, ai, ci],
                widths: [bw, aw, cw],
                full: tracks.full,
                linear: true,
            });
        }
    }
    true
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
}

/// 从左到右每一行只保存兼容位置及前驱。确定段尾最优路径后，逐轨
/// 从最后一片反查，直到回到柱首。此时才固定真正发布的三轨偏移。
impl Graph {
    fn restore(&mut self, ctx: &LayoutContext<'_>, para: Paragraph<'_>, search: &Search) {
        if self.planner.columns.is_empty() {
            return;
        }
        let mut cursor = (self.points.len() - 1, 0);
        let mut current = [0; 2];
        while cursor.0 != 0 {
            let path = search.paths[cursor.0][cursor.1];
            let (next, _, cut) = self.points[cursor.0];
            cursor = path.prev;
            let (at, _, prev) = &mut self.points[cursor.0];
            if let Some(c) = prev
                .as_mut()
                .filter(|_| self.planner.columns.contains_key(at))
            {
                let until = cut.filter(|_| *at == next);
                let witness = if until.is_some() {
                    path.progress.previous(&search.sets, current)
                } else {
                    path.progress.tail
                };
                let starts = search.paths[cursor.0][cursor.1].progress.ends;
                let choices = starts.map(|id| search.sets.get(id));
                current = self.planner.columns[at].choose(
                    ctx,
                    &para.items[*at],
                    para.vertical,
                    (*c, until),
                    choices,
                    witness,
                );
                c.index[1..].copy_from_slice(&current);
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
mod width_tests;

#[cfg(test)]
mod tests {
    use super::bands::{sweep, Sets, Step};
    use super::{compact_column, reading_ranges, Planner, RubyCut, RubyTracks};

    // 连同试排和浮动重新定位，记录每一轮实际保留的最大图和路径数。
    // 在单元测试内跑完整布局，不把统计接口暴露给引擎调用方。
    thread_local! {
        static PEAK: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
    }

    pub(super) fn observe(paths: &[Vec<super::Path>], projected: bool) {
        let (nodes, driver, states) = PEAK.get();
        PEAK.set((
            if projected {
                nodes
            } else {
                nodes.max(paths.len())
            },
            if projected {
                driver.max(paths.len())
            } else {
                driver
            },
            states.max(paths.iter().map(Vec::len).sum()),
        ));
    }

    #[test]
    fn rendered_tracks_share_states_with_neighbours_and_variable_widths() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fonts = root.join("conformance/fonts");
        if !fonts.join("files").exists() {
            return;
        }
        let options = crate::RenderOptions {
            case_id: "spec/track-states.html".to_owned(),
            viewport_width: 480.,
            viewport_height: 640.,
            device_pixel_ratio: 2.,
            font_size_px: 16.,
            line_height: "1.6".to_owned(),
            matrix_injection: crate::style::MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(root),
        };
        let float = r#"<i style="display:block;float:left;width:57px;height:116px">一</i>"#;
        let tracks = |n: usize| {
            format!(
                "<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>",
                "東西".repeat(n / 2),
                "あい".repeat(n),
                "かき".repeat(n) + "か",
            )
        };
        let render = |html: &str| {
            PEAK.set((0, 0, 0));
            crate::render_html(html, &fonts, &options).unwrap();
            PEAK.get()
        };
        for (n, size, opening, lead, prefix, suffix) in [
            (
                80,
                160,
                "p{text-indent:8px}p::first-line{font-size:18px}",
                "",
                "前文",
                "後文",
            ),
            (250, 160, "", float, "「", "」"),
            (250, 32, "", "", "", ""),
        ] {
            let ruby = tracks(n);
            for axis in [
                format!("width:{size}px"),
                format!("height:{size}px;writing-mode:vertical-rl"),
            ] {
                for mode in ["auto", "pretty", "balance"] {
                    let html = format!(
                        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
                        <style>body{{margin:0;font:16px/1.6 var(--fl-font-japanese)}}
                        p{{{axis};text-wrap-style:{mode}}}{opening}
                        rt{{font-size:8.5px}}rtc{{font-size:9.25px}}</style>
                        <body><p>{lead}{prefix}{ruby}{suffix}</p></body>"#
                    );
                    let (nodes, driver, states) = render(&html);
                    let sample = format!(
                        "{axis} {mode} n={n}, nodes={nodes}, driver={driver}, states={states}"
                    );
                    // 主轨放松图每个读音位置一节点，容量校验失败后
                    // 重新求解的联合图每个基文位置一节点。
                    assert!(driver <= 2 * n + 2, "{sample}");
                    assert!((n - 1..=n + 6).contains(&nodes), "{sample}");
                    assert!((1..=128 * n).contains(&states), "{sample}");
                }
            }
        }
        let ruby = tracks(250);
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;width:160px;font:16px/1.6 var(--fl-font-japanese)}}
            p::first-line{{font-size:18px}}rt{{font-size:8.5px}}rtc{{font-size:9.25px}}</style>
            <body><p>前{ruby}次{ruby}後</p></body>"#
        );
        let (nodes, _, states) = render(&html);
        assert!((498..=506).contains(&nodes), "{nodes}");
        assert!((1..=16 * 500).contains(&states), "{states}");
        // 非布局单位字号，主轨可独立求解，但不能直接使用整段前缀差。
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;width:160px;font:16px/1.6 var(--fl-font-japanese)}}
            rt{{font-size:8.5px}}rtc{{font-size:9.3px}}</style>
            <body><p>前文<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>後文</p></body>"#,
            "東西".repeat(125),
            "あい".repeat(250),
            "かきく".repeat(501),
        );
        let (nodes, driver, states) = render(&html);
        assert_eq!(nodes, 0);
        assert!((1502..=1508).contains(&driver), "{driver}");
        assert_eq!(states, driver);
    }

    // 保留原有对齐候选的参考枚举，仅作逐项核验。生产图须覆盖每个
    // 参考候选，且记录的基文节点数不随两条注音轨的长度相乘。
    fn verify_alignment(
        tracks: [&[(usize, f64)]; 3],
        full: [f64; 3],
        first: bool,
        emit: &mut impl FnMut(RubyCut),
    ) -> bool {
        let data = RubyTracks {
            opening: None,
            cuts: tracks.map(<[_]>::to_vec),
            full,
            independent: true,
        };
        let mut points = Vec::new();
        let compact = compact_column(&data, first, |cut| points.push((0, None, Some(cut))));
        if !compact {
            Planner::markers(0, &data, &mut points);
        }
        assert_eq!(points.len(), tracks[0].len() * if compact { 2 } else { 1 });
        let events = [1, 2].map(|k| {
            tracks[k]
                .iter()
                .map(|&(to, width)| Step { from: 0, to, width })
                .collect::<Vec<_>>()
        });
        let mut sets = Sets::default();
        let rows = if compact {
            Vec::new()
        } else {
            sweep(
                &mut sets,
                events.each_ref().map(Vec::as_slice),
                0.,
                true,
                None,
            )
        };
        assert!(rows.len() <= tracks[1].len() + tracks[2].len());
        reference_cuts(tracks, full, &mut |cut| {
            if compact {
                assert!(points
                    .binary_search_by_key(&cut.index, |p| p.2.unwrap().index)
                    .is_ok());
            } else {
                assert!(points
                    .binary_search_by_key(&cut.index[0], |p| p.2.unwrap().index[0])
                    .is_ok());
                let peak = cut.widths[1].max(cut.widths[2]);
                let band = &rows[rows.partition_point(|b| b.peak < peak)];
                assert_eq!(band.peak, peak);
                for k in 0..2 {
                    assert!(sets
                        .get(band.progress.ends[k])
                        .binary_search(&cut.index[k + 1])
                        .is_ok());
                }
            }
            emit(cut);
        })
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

    fn reference_cuts(
        tracks: [&[(usize, f64)]; 3],
        full: [f64; 3],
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
                        linear: true,
                    });
                }
            }
        }
        true
    }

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
            assert!(verify_alignment(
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
        assert!(verify_alignment(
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
                assert!(verify_alignment(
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
