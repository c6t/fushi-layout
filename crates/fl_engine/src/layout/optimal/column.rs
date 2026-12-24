//! 基文断点是段落图的拓扑坐标。注音在本行的候选由两条单轨转移表
//! 按宽度归并，行尾只传递可达集，不建立基文 × 主注音 × 副注音的点阵。

mod bounds;
mod measured;
pub(super) use measured::MeasuredAxis;
mod track;

use bounds::{Estimate, Suffix};
use std::{
    cell::{OnceCell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use track::{Advances, Track};

use super::super::{trim_trailing_spaces, visible_ruby_text};
use super::{
    bands::{self, Band, Progress, Sets, Step},
    Fragment, InlineItem, InlinePayload, LayoutContext, Paragraph, Point, RubyCut, RubyTracks,
};
use crate::text::ceil_layout_unit;

#[derive(Clone, Copy)]
pub(super) struct Transition {
    pub edge: Fragment,
    pub progress: Progress,
    pub peak: f64,
    pub drift: f64,
    pub standalone: Option<f64>,
}

/// 由排版阶段决定当前切片可以使用的宽度。试排只提供一条可行路径的
/// 上界，正式求解不要求沿用试排的断点、行数或轨道比例。
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub guide: bool,
    pub capacity: f64,
    pub monotone: bool,
}

#[derive(Default)]
pub(super) struct Planner {
    pub columns: BTreeMap<usize, Column>,
    future: [OnceCell<BTreeMap<usize, Estimate>>; 2],
}

impl Planner {
    pub fn base_allowed(&self, at: usize, cut: RubyCut, first: bool) -> bool {
        self.columns
            .get(&at)
            .and_then(|c| c.opening.as_ref())
            .is_none_or(|v| v.legal(first, 0).binary_search(&cut.index[0]).is_ok())
    }

    pub fn full_widths(&self, at: usize, cut: RubyCut, first: bool) -> [f64; 3] {
        self.columns
            .get(&at)
            .and_then(|c| c.opening.as_ref())
            .filter(|_| first)
            .map_or(cut.full, |v| v.full)
    }

    pub fn is_last_word(&self, at: usize, cut: Option<RubyCut>) -> bool {
        let Some((cut, column)) = cut.zip(self.columns.get(&at)) else {
            return false;
        };
        column
            .last_word
            .iter()
            .zip(&cut.index[1..])
            .any(|(&last, &start)| last == Some(start))
    }

    pub fn add(
        &mut self,
        at: usize,
        item: &InlineItem,
        tracks: RubyTracks,
        points: &mut Vec<Point>,
        required_tail: bool,
        ragged_tail: bool,
    ) {
        Self::markers(at, &tracks, points);
        self.columns
            .insert(at, Column::new(item, tracks, required_tail, ragged_tail));
    }

    pub fn markers(at: usize, tracks: &RubyTracks, points: &mut Vec<Point>) {
        for &(i, w) in &tracks.cuts[0] {
            points.push((
                at,
                None,
                Some(RubyCut {
                    index: [i, 0, 0],
                    widths: [w, 0., 0.],
                    full: tracks.full,
                    linear: false,
                }),
            ));
        }
    }

    pub fn contains(&self, at: usize, cut: Option<RubyCut>) -> bool {
        cut.is_some() && self.columns.contains_key(&at)
    }

    /// 柱片与纯汉字或另一组独立注音相接时没有借宽、悬挂或
    /// 可压缩间距。两端片宽可与中间文字分别计算。
    fn middle(&self, ctx: &LayoutContext<'_>, para: Paragraph<'_>, edge: Fragment) -> Option<f64> {
        if edge.start == edge.boundary
            || edge.from.is_some() && !self.columns.contains_key(&edge.start)
            || edge.until.is_some() && !self.columns.contains_key(&edge.boundary)
        {
            return None;
        }
        let a = edge.start + usize::from(edge.from.is_some());
        let b = edge.fit - usize::from(edge.until.is_some());
        self.fixed_middle(ctx, para, a, b, edge.from.is_some(), edge.until.is_some())
    }

    fn fixed_middle(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        a: usize,
        b: usize,
        left: bool,
        right: bool,
    ) -> Option<f64> {
        let mut prev = None;
        for at in [left.then(|| a - 1), right.then_some(b)]
            .into_iter()
            .flatten()
        {
            let it = &para.items[at];
            let InlinePayload::RubyColumn { ruby_elem, .. } = it.payload else {
                return None;
            };
            if Some(ruby_elem) == prev
                || !it.edges.is_empty()
                || ctx.style(ruby_elem).ruby_overhang == crate::style::RubyOverhang::Spaces
            {
                return None;
            }
            prev = Some(ruby_elem);
        }
        if a == b {
            return Some(0.);
        }
        let middle = &para.items[a..b];
        if !middle.iter().all(|it| {
            it.is_plain_text()
                && it.edges.is_empty()
                && ctx.style(it.owner_elem).letter_spacing >= 0.
                && it.shaped_text.chars().all(|ch| matches!(ch, '一'..='鿿'))
        }) {
            return None;
        }
        Some(
            para.positions
                .and_then(|p| p.candidate_width(a, b, para.vertical))
                .unwrap_or_else(|| {
                    ctx.measure_line_inline_size_at(
                        middle,
                        para.vertical,
                        super::ParagraphContext::around(para.items, a, b),
                        false,
                    )
                }),
        )
    }

    pub fn variants(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        edge: Fragment,
        prev: Progress,
        sets: &mut Sets,
        limits: Limits,
    ) -> Vec<Transition> {
        let from = edge.from.and_then(|_| self.columns.get(&edge.start));
        let until = edge.until.and_then(|_| self.columns.get(&edge.boundary));
        let alone = edge.fit == edge.start + 1 && para.items[edge.start].edges.is_empty();
        let middle = self.middle(ctx, para, edge);
        let mut options = vec![Transition {
            standalone: middle,
            ..Transition::new(edge)
        }];
        if let Some(column) = from {
            let is_inner = edge.start == edge.boundary && edge.until.is_some();
            let part = Part {
                at: edge.start,
                from: edge.from,
                until: edge.until.filter(|_| is_inner),
                alone: middle.is_some()
                    || alone
                    || (is_inner
                        && para.items[edge.start]
                            .edges
                            .iter()
                            .all(|e| e.side == 1 || e.side == 3)),
                trailing: alone
                    || para.items[edge.start + 1..edge.fit]
                        .iter()
                        .all(InlineItem::is_forced_break),
            };
            let mut limits = limits;
            if let Some(width) = middle {
                limits.capacity -= width;
            } else if !part.alone {
                limits.capacity = column.limit(
                    ctx,
                    para,
                    part.at,
                    edge.start + 1..edge.fit,
                    limits.capacity,
                );
            }
            let slices = column.slices(ctx, para, part, prev, sets, limits);
            options = options[0].attach(&slices, part);
            if is_inner || options.is_empty() {
                return options;
            }
        }
        if let Some(column) = until {
            let part = Part {
                at: edge.boundary,
                from: None,
                until: edge.until,
                alone: middle.is_some() || (alone && edge.start == edge.boundary),
                trailing: true,
            };
            let mut limits = limits;
            if let Some(width) = middle {
                limits.capacity -=
                    width + options.iter().map(|v| v.peak).fold(f64::INFINITY, f64::min);
            } else if !part.alone {
                limits.capacity = column.limit(
                    ctx,
                    para,
                    part.at,
                    edge.start..edge.boundary,
                    limits.capacity,
                );
            }
            let slices = column.slices(ctx, para, part, Progress::default(), sets, limits);
            options = options
                .into_iter()
                .flat_map(|v| v.attach(&slices, part))
                .collect();
        }
        options
    }

    /// 分词注音单独占据非平衡段落的末行时，允许读音填入空闲行尾。
    /// 仍以三轨实际宽度检验溢出。孤词余白由段落统一计入。
    pub fn charge(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        edge: Fragment,
        peak: f64,
    ) -> f64 {
        if edge.until.is_none() {
            if let Some((from, column)) = edge.from.zip(self.columns.get(&edge.start)) {
                if column.word_tail() {
                    let base = tracks(&para.items[edge.start])[0];
                    return ceil_layout_unit(
                        column.tracks[0]
                            .fragment(ctx, base, 0, from.index[0], base.len(), para.vertical)
                            .max(0.),
                    );
                }
            }
        }
        peak + self.whole(ctx, para, edge)
    }

    /// 对整柱和拆片都按实际外包宽度计费。行宽不变、可加时，
    /// 与累计错位费只相差每根柱都要支付一次的主轨总宽常数。
    pub fn whole(&self, ctx: &LayoutContext<'_>, para: Paragraph<'_>, edge: Fragment) -> f64 {
        if self.columns.is_empty() {
            return 0.;
        }
        let first = edge.start + usize::from(edge.from.is_some());
        let end = edge.fit.min(edge.boundary);
        if first >= end {
            return 0.;
        }
        self.columns
            .range(first..end)
            .map(|(&at, c)| {
                let trailing = para.items[at + 1..edge.fit]
                    .iter()
                    .all(InlineItem::is_forced_break);
                c.whole(ctx, para, at, trailing)
            })
            .sum()
    }
}

#[derive(Clone, Copy)]
struct Part {
    at: usize,
    from: Option<RubyCut>,
    until: Option<RubyCut>,
    alone: bool,
    trailing: bool,
}

impl Part {
    /// 只有原有全部代价相等时，才优先让各行的基文进度接近柱宽进度。
    fn drift(self, peak: f64) -> f64 {
        let full = self.from.or(self.until).unwrap().full;
        let width = full.into_iter().fold(0., f64::max);
        if width <= 0. {
            return 0.;
        }
        let base =
            self.until.map_or(full[0], |c| c.widths[0]) - self.from.map_or(0., |c| c.widths[0]);
        let error = base - peak * (full[0] / width);
        error * error
    }
}

impl Transition {
    pub fn new(edge: Fragment) -> Self {
        Self {
            edge,
            progress: Progress::default(),
            peak: 0.,
            drift: 0.,
            standalone: None,
        }
    }

    fn attach(self, slices: &[Band], part: Part) -> Vec<Self> {
        slices
            .iter()
            .map(|b| {
                let mut next = self;
                let mut progress = b.progress;
                if let Some(cut) = &mut next.edge.from {
                    if part.from.is_some() {
                        cut.index[1..].copy_from_slice(&b.start);
                        if part.until.is_none() {
                            progress = Progress {
                                tail: b.start,
                                ..Progress::default()
                            };
                        }
                    }
                }
                if part.until.is_some() {
                    next.edge.until.as_mut().unwrap().index[1..].copy_from_slice(&b.end);
                    progress.tail = self.progress.tail;
                }
                next.progress = progress;
                next.peak += b.peak;
                next.drift += part.drift(b.peak);
                if part.alone {
                    next.standalone = Some(next.standalone.unwrap_or_default() + b.peak);
                }
                next
            })
            .collect()
    }
}

type EnvelopeKey = ([usize; 2], bool, bool, u64);
pub(super) struct Column {
    opening: Option<Box<super::opening::TrackEnds>>,
    suffix: [OnceCell<Suffix>; 2],
    last_word: [Option<usize>; 2],
    tracks: [Track; 3],
    special: bool,
    required_tail: bool,
    events: RefCell<BTreeMap<EventKey, Rc<[Step]>>>,
    envelopes: RefCell<BTreeMap<EnvelopeKey, Rc<[Band]>>>,
    whole: RefCell<[[Option<f64>; 2]; 2]>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct EventKey {
    axis: usize,
    set: usize,
    first: bool,
    last: bool,
    capacity: bool,
    limit: u64,
}

fn tracks(item: &InlineItem) -> [&[InlineItem]; 3] {
    let InlinePayload::RubyColumn {
        base_items,
        rt_items,
        rtc_items,
        ..
    } = &item.payload
    else {
        unreachable!()
    };
    [base_items, rt_items, rtc_items]
}

struct Metrics<'a, 'b> {
    ctx: &'a LayoutContext<'b>,
    column: &'a Column,
    vertical: bool,
    items: [&'a [InlineItem]; 3],
    base: &'a [InlineItem],
    base_width: f64,
    block: f64,
    owners: [Option<super::NodeId>; 2],
    special: bool,
}

fn eligible_ends<'a>(
    ends: &'a [usize],
    starts: &[usize],
    guide: Option<std::ops::RangeInclusive<usize>>,
) -> &'a [usize] {
    let Some(&from) = starts.first() else {
        return &[];
    };
    let (lo, hi) = guide.map_or((0, usize::MAX), std::ops::RangeInclusive::into_inner);
    let start = ends.partition_point(|&to| to <= from || to < lo);
    let stop = ends.partition_point(|&to| to <= hi);
    &ends[start.min(stop)..stop]
}

impl<'a, 'b> Metrics<'a, 'b> {
    fn new(
        ctx: &'a LayoutContext<'b>,
        column: &'a Column,
        item: &'a InlineItem,
        vertical: bool,
        part: Part,
    ) -> Self {
        let items = tracks(item);
        let InlinePayload::RubyColumn {
            ruby_elem,
            rt_elem,
            rtc_elem,
            ..
        } = item.payload
        else {
            unreachable!()
        };
        let start = part.from.map_or(0, |c| c.index[0]);
        let mut end = part.until.map_or(items[0].len(), |c| c.index[0]);
        if part.trailing {
            end = trim_trailing_spaces(items[0], start, end);
        }
        let base = &items[0][start..end];
        let base_width = column.tracks[0].width(ctx, items[0], start, end, vertical);
        let (a, b, c) = ctx.ruby_block_extents(ruby_elem, rt_elem, rtc_elem, vertical);
        Self {
            ctx,
            column,
            vertical,
            items,
            base,
            base_width,
            block: a.max(b).max(c),
            owners: [rt_elem, rtc_elem],
            special: column.special
                && base.iter().filter(|it| !it.is_space()).count() == 1
                && (vertical || rt_elem.is_some_and(|id| ctx.inter_character_enabled(id))),
        }
    }

    fn reading(&self, k: usize, start: usize, end: usize) -> (f64, Option<f64>) {
        let all = self.items[k];
        let ann = visible_ruby_text(&all[start..end]);
        if ann.is_empty() {
            return (0., None);
        }
        let lo = start
            + all[start..end]
                .iter()
                .take_while(|it| it.is_space())
                .count();
        let nat = self.column.tracks[k].width(self.ctx, all, lo, lo + ann.len(), self.vertical);
        if !self.special || ann.len() > 4 {
            return (nat, None);
        }
        let (effective, side, _) = self.ctx.ruby_reading_size(
            self.base,
            self.base_width,
            crate::layout::shaping::RubyReading {
                items: ann,
                owner: self.owners[k - 1],
                primary: k == 1,
                natural: nat,
            },
            self.vertical,
        );
        (effective, side)
    }

    fn guide(&self, k: usize, part: Part) -> std::ops::RangeInclusive<usize> {
        let base = &self.column.tracks[0].cuts;
        let ends = &self.column.tracks[k].cuts;
        let i = part
            .until
            .map_or(base.len() - 1, |c| base.binary_search(&c.index[0]).unwrap());
        let len = base.len() - 1;
        let pos = i * (ends.len() - 1);
        let radius = (ends.len() - 1).div_ceil(len * 2);
        let lo = pos.div_ceil(len).saturating_sub(radius);
        let hi = (pos / len + radius).min(ends.len() - 1);
        ends[lo]..=ends[hi]
    }

    fn build(
        &self,
        key: EventKey,
        starts: &[usize],
        guide: Option<std::ops::RangeInclusive<usize>>,
    ) -> Vec<(f64, Step)> {
        let k = key.axis;
        let ends = &self.column.tracks[k].cuts;
        if ends.len() == 1 {
            return vec![(
                0.,
                Step {
                    from: 0,
                    to: 0,
                    width: 0.,
                },
            )];
        }
        let positive = !self.special
            && self.column.tracks[k]
                .advances(self.ctx, self.items[k], self.vertical)
                .is_some_and(Advances::independent);
        let monotone = key.capacity
            && !self.special
            && (positive || (!key.first && self.column.tracks[k].monotone.get() == Some(&true)));
        let to_range = if key.last {
            &ends[ends.len() - 1..]
        } else if let Some(opening) = &self.column.opening {
            opening.legal(key.first, k)
        } else {
            &ends[1..ends.len() - 1]
        };
        let range = eligible_ends(to_range, starts, guide);
        if monotone {
            return self.cheapest_steps(key, starts, range, positive);
        }
        let mut out = Vec::new();
        for &to in range {
            let mut least = None;
            for &from in starts.iter().take_while(|&&from| from < to) {
                let (width, side) = self.reading(k, from, to);
                let step = Step { from, to, width };
                if key.capacity && !self.special {
                    if least.is_none_or(|old: Step| width < old.width) {
                        least = Some(step);
                    }
                } else {
                    out.push((side.unwrap_or_default(), step));
                }
            }
            if let Some(step) = least {
                out.push((0., step));
            }
        }
        out.sort_by(|(s, a), (t, b)| s.total_cmp(t).then_with(|| a.width.total_cmp(&b.width)));
        out
    }

    /// 枚举给定容量下可达的终点。固定终点时，最靠后的可达起点
    /// 已被证实代价最低。只有正向也严格单调时才能提前停止延长。
    fn cheapest_steps(
        &self,
        key: EventKey,
        starts: &[usize],
        ends: &[usize],
        positive: bool,
    ) -> Vec<(f64, Step)> {
        let limit = f64::from_bits(key.limit);
        let mut out = Vec::new();
        for &to in ends {
            let n = starts.partition_point(|&from| from < to);
            let from = starts[n - 1];
            let (width, _) = self.reading(key.axis, from, to);
            if width <= limit {
                out.push((0., Step { from, to, width }));
            } else if positive && n == starts.len() {
                break;
            }
        }
        out.sort_by(|(_, a), (_, b)| a.width.total_cmp(&b.width));
        out
    }

    fn events(
        &self,
        key: EventKey,
        sets: &Sets,
        guide: Option<std::ops::RangeInclusive<usize>>,
    ) -> Rc<[Step]> {
        let uncached = guide.is_some() || self.special;
        let build = || {
            self.build(key, sets.get(key.set), guide)
                .into_iter()
                .map(|(_, step)| step)
                .collect::<Rc<[Step]>>()
        };
        if uncached {
            return build();
        }
        self.column
            .events
            .borrow_mut()
            .entry(key)
            .or_insert_with(build)
            .clone()
    }
}

impl Column {
    fn word_tail(&self) -> bool {
        self.last_word.iter().any(Option::is_some)
    }

    fn new(item: &InlineItem, data: RubyTracks, required_tail: bool, ragged_tail: bool) -> Self {
        let items = tracks(item);
        let special = items[1..].iter().any(|v| {
            v.iter()
                .any(|x| x.shaped_text.chars().any(crate::ruby::is_bopomofo_letter))
        });
        Self {
            opening: data.opening,
            suffix: Default::default(),
            last_word: [items[1], items[2]].map(|text| {
                if !ragged_tail {
                    return None;
                }
                let end = trim_trailing_spaces(text, 0, text.len());
                let gap = text[..end].iter().rposition(InlineItem::is_space)?;
                text[..gap]
                    .iter()
                    .any(|it| !it.is_space())
                    .then_some(gap + 1)
            }),
            tracks: std::array::from_fn(|k| Track::new(items[k], &data.cuts[k])),
            special,
            required_tail,
            events: RefCell::default(),
            envelopes: RefCell::default(),
            whole: RefCell::default(),
        }
    }

    fn whole(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        trailing: bool,
    ) -> f64 {
        let first = usize::from(ctx.lines.continuation.is_some());
        *self.whole.borrow_mut()[first][usize::from(trailing)].get_or_insert_with(|| {
            let part = Part {
                at,
                from: None,
                until: None,
                alone: false,
                trailing,
            };
            let m = Metrics::new(ctx, self, &para.items[at], para.vertical, part);
            let (a, side) = m.reading(1, 0, m.items[1].len());
            let (b, _) = m.reading(2, 0, m.items[2].len());
            ceil_layout_unit(m.base_width.max(m.block).max(a).max(b)) + side.unwrap_or_default()
        })
    }

    fn slices(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        part: Part,
        prev: Progress,
        sets: &mut Sets,
        limits: Limits,
    ) -> Vec<Band> {
        let m = Metrics::new(ctx, self, &para.items[part.at], para.vertical, part);
        let base = m.base_width.max(m.block);
        let limit = limits.capacity;
        if ceil_layout_unit(base) > limit {
            return Vec::new();
        }
        let check_words = part.until.is_none() && part.from.is_some() && self.word_tail();
        let capacity = !check_words
            && limits.monotone
            && (part.alone
                || (part.until.is_none()
                    && !m.special
                    && limits.capacity.is_finite()
                    && Self::fixed_tail(ctx, para, part.at)));
        let key = |axis: usize| EventKey {
            axis,
            set: prev.ends[axis - 1],
            first: ctx.lines.continuation.is_some(),
            last: part.until.is_none(),
            capacity,
            limit: limit.to_bits(),
        };
        let guide = |k| limits.guide.then(|| m.guide(k, part));
        if capacity && !limits.guide && !m.special {
            let cache_key = (prev.ends, key(1).first, key(1).last, limit.to_bits());
            let mut cache = self.envelopes.borrow_mut();
            let bands = cache.entry(cache_key).or_insert_with(|| {
                let events = [1, 2].map(|axis| m.events(key(axis), sets, None));
                let eligible = events
                    .each_ref()
                    .map(|v| &v[..v.partition_point(|p| ceil_layout_unit(p.width) <= limit)]);
                let mut rows = bands::sweep(sets, eligible, 0., true, None);
                for row in &mut rows {
                    row.peak = ceil_layout_unit(row.peak);
                }
                rows.into()
            });
            let lower = ceil_layout_unit(base);
            let start = bands.partition_point(|v| v.peak <= lower).saturating_sub(1);
            let mut out = bands[start..].to_vec();
            if let Some(first) = out.first_mut() {
                first.peak = first.peak.max(lower);
            }
            return out;
        }
        let neutral = isolated(
            &para.items[part.at],
            part.from.is_some(),
            part.until.is_some(),
        )
        .then_some(m.base_width);
        let b = m.events(key(2), sets, guide(2));
        let mut out = Vec::new();
        let mut offer = |sets: &mut Sets, side: f64, a: &[Step]| {
            let eligible = |steps: &[Step]| {
                steps.partition_point(|p| ceil_layout_unit(p.width) + side <= limit)
            };
            let events = [&a[..eligible(a)], &b[..eligible(&b)]];
            let mut bands = bands::sweep(sets, events, base, capacity, neutral);
            if check_words {
                // 同一宽度的普通尾片和孤词不能合并。额外扫一次两轨均
                // 不留孤词的事件即可，每个状态仍保留实际起点。
                let filtered = [0, 1].map(|k| {
                    events[k]
                        .iter()
                        .copied()
                        .filter(|s| Some(s.from) != self.last_word[k])
                        .collect::<Vec<_>>()
                });
                bands.extend(bands::sweep(
                    sets,
                    [&filtered[0], &filtered[1]],
                    base,
                    false,
                    neutral,
                ));
            }
            out.extend(bands.into_iter().map(|mut band| {
                band.peak = ceil_layout_unit(band.peak) + side;
                band
            }));
        };
        if m.special {
            let first = m.build(key(1), sets.get(key(1).set), guide(1));
            for group in first.chunk_by(|a, b| a.0 == b.0) {
                let a = group.iter().map(|(_, step)| *step).collect::<Vec<_>>();
                offer(sets, group[0].0, &a);
            }
        } else {
            let a = m.events(key(1), sets, guide(1));
            offer(sets, 0., &a);
        }
        out
    }
}

impl Column {
    /// 行首尾片之后只有不借宽的汉字时，减少尾片宽度不改变
    /// 其他字形、字距或探出，且不会增加整行代价。
    fn fixed_tail(ctx: &LayoutContext<'_>, para: Paragraph<'_>, at: usize) -> bool {
        let item = &para.items[at];
        if !item.edges.is_empty()
            || ctx.style(para.container).text_align == super::TextAlign::Justify
        {
            return false;
        }
        let InlinePayload::RubyColumn { ruby_elem, .. } = item.payload else {
            unreachable!()
        };
        para.items[at + 1..].iter().all(|it| {
            if let InlinePayload::RubyColumn {
                ruby_elem: other, ..
            } = it.payload
            {
                return ruby_elem != other && it.edges.is_empty();
            }
            it.is_plain_text()
                && it.edges.is_empty()
                && ctx.style(it.owner_elem).letter_spacing >= 0.
                && it.shaped_text.chars().all(|c| matches!(c, '一'..='鿿'))
        })
    }

    /// 邻柱的实际前进量非负。普通汉字、假名没有可挤压的间距。
    /// 首尾片最多只借一侧，额外保留一个完整读音字号。
    fn limit(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        others: std::ops::Range<usize>,
        cap: f64,
    ) -> f64 {
        let item = &para.items[at];
        let InlinePayload::RubyColumn {
            rt_elem,
            rtc_elem,
            ruby_elem,
            ..
        } = item.payload
        else {
            unreachable!()
        };
        if !cap.is_finite()
            || item.edges.iter().any(|e| e.advance < 0.)
            || ctx.style(ruby_elem).ruby_overhang == crate::style::RubyOverhang::Spaces
        {
            return f64::INFINITY;
        }
        // 空侧没有可借的对象。独立柱和汉字也不能让对方侵入。
        let mut may_borrow = false;
        let mut limit = cap;
        for it in &para.items[others] {
            if it.edges.iter().any(|e| e.advance < 0.) {
                return f64::INFINITY;
            }
            if let InlinePayload::RubyColumn {
                ruby_elem: other, ..
            } = it.payload
            {
                may_borrow |= ruby_elem == other;
                continue;
            }
            if it.is_forced_break() {
                continue;
            }
            let style = ctx.style(it.owner_elem);
            if !it.is_plain_text() {
                return f64::INFINITY;
            }
            for c in it.shaped_text.chars() {
                limit -= style.letter_spacing.min(0.) + style.word_spacing.min(0.);
                may_borrow |= !matches!(c, '一'..='鿿');
                match c {
                    '一'..='鿿' | 'ぁ'..='ゖ' | 'ァ'..='ヺ' => {}
                    // 预留行末悬挂和标点挤压。
                    '「' | '」' | '。' | '、' | '，' | '．' | '『' | '』' => {
                        limit += 2. * style.font_size
                    }
                    _ => return f64::INFINITY,
                }
            }
        }
        if !may_borrow {
            return limit;
        }
        limit
            + [rt_elem, rtc_elem]
                .into_iter()
                .flatten()
                .map(|id| ctx.style(id).font_size)
                .fold(0., f64::max)
    }
}

/// 只有同一熟语的兄弟柱可借用本片的注音余量。
fn isolated(item: &InlineItem, from: bool, until: bool) -> bool {
    matches!(item.payload, InlinePayload::RubyColumn {
        is_first_in_ruby, is_last_in_ruby, ..
    } if (from || is_first_in_ruby) && (until || is_last_in_ruby))
}

impl Column {
    /// 回溯时从可达的上行断点中，选择进度最接近基文的见证。
    /// 无探出、无兄弟借宽时，两轨只须收在基文内。其余情况严格
    /// 保持胜出轨和胜出宽度，保证本行以及相邻柱的几何完全相同。
    pub fn choose(
        &self,
        ctx: &LayoutContext<'_>,
        item: &InlineItem,
        vertical: bool,
        range: (RubyCut, Option<RubyCut>),
        choices: [&[usize]; 2],
        witness: [usize; 2],
    ) -> [usize; 2] {
        if self.special || choices.iter().all(|v| v.len() == 1) {
            return witness;
        }
        let (from, until) = range;
        let all = tracks(item);
        let end = until.map_or_else(|| all.map(<[_]>::len), |c| c.index);
        let width =
            |k: usize, start| self.tracks[k].fragment(ctx, all[k], k, start, end[k], vertical);
        let base = width(0, from.index[0]).min(self.tracks[0].width(
            ctx,
            all[0],
            from.index[0],
            end[0],
            vertical,
        ));
        let a = width(1, witness[0]);
        let b = width(2, witness[1]);
        let peak = a.max(b);
        let neutral = isolated(item, true, until.is_some()) && peak <= base;
        std::array::from_fn(|axis| {
            let k = axis + 1;
            let target = from.index[0] * all[k].len();
            choices[axis]
                .iter()
                .copied()
                .take_while(|&start| start < end[k])
                .filter(|&start| {
                    if until.is_none()
                        && self.last_word[axis]
                            .is_some_and(|word| (start == word) != (witness[axis] == word))
                    {
                        return false;
                    }
                    let w = width(k, start);
                    if neutral {
                        w <= base
                    } else if (a >= b) == (k == 1) {
                        w == peak
                    } else if k == 1 {
                        w < peak
                    } else {
                        w <= peak
                    }
                })
                .min_by_key(|&start| (start * all[0].len()).abs_diff(target))
                .unwrap_or(witness[axis])
        })
    }
}
