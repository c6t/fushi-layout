//! 分轨计算剩余行数和代价的下界。只剪去已经不能胜过完整可行路径的状态。
mod joint;
mod sharing;
use super::super::Path;
use super::{
    tracks, Column, InlineItem, InlinePayload, LayoutContext, Paragraph, Planner, Point, Progress,
    Sets,
};
use crate::text::ceil_layout_unit;
use joint::Joint;
use sharing::{Head, Sharing};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Estimate {
    lines: usize,
    cost: f64,
}

impl Estimate {
    fn better(self, other: Self, balance: bool) -> bool {
        if balance && self.lines != other.lines {
            self.lines < other.lines
        } else {
            self.cost < other.cost
        }
    }
}

/// 在给定可用行数内，单轨不可避免的超宽平方和。只保留
/// 多用一行能严格减少超宽的节点，常规可放下的文章无需此表。
#[derive(Clone, Copy, Default)]
struct Need {
    lines: usize,
    overflow: f64,
}

#[derive(Default)]
struct Needs(Vec<Vec<Need>>);

impl Needs {
    fn new(len: usize, active: bool) -> Self {
        if !active {
            return Self::default();
        }
        let mut entries = vec![Vec::new(); len + 1];
        entries[len].push(Need::default());
        Self(entries)
    }

    fn offer(&mut self, from: usize, to: usize, charge: f64) {
        if self.0.is_empty() {
            return;
        }
        let (earlier, later) = self.0.split_at_mut(to);
        let frontier = &mut earlier[from];
        for n in &later[0] {
            let step = Need {
                lines: n.lines + 1,
                overflow: n.overflow + charge,
            };
            let i = frontier.partition_point(|p| p.lines < step.lines);
            if (i > 0 && frontier[i - 1].overflow <= step.overflow)
                || frontier
                    .get(i)
                    .is_some_and(|p| p.lines == step.lines && p.overflow <= step.overflow)
            {
                continue;
            }
            let j = i + frontier[i..].partition_point(|p| p.overflow >= step.overflow);
            frontier.splice(i..j, [step]);
        }
    }

    fn minimum(&self, starts: &[usize], lines: usize) -> f64 {
        if self.0.is_empty() {
            return 0.;
        }
        let mut best = f64::INFINITY;
        for &i in starts {
            let frontier = &self.0[i];
            let n = frontier.partition_point(|p| p.lines <= lines);
            if n != 0 {
                best = best.min(frontier[n - 1].overflow);
                if best == 0. {
                    break;
                }
            }
        }
        best
    }
}

/// 对每条轨道分别求剩余片段代价的下界。柱内中间行只有当前柱，
/// 末片则可和后文共行，故不对末片收取余白费。
pub(super) struct Suffix {
    cached: RefCell<[Vec<Option<Estimate>>; 2]>,
    prices: [Vec<Estimate>; 3],
    joint: Joint,
    head: Head,
    needs: [Needs; 3],
    spans: Vec<Span>,
}

/// 基文上的每个可行区间在建下界表时已经测量过。保留最远
/// 可达内部断点和能否走出本柱，不假定其间的前进量单调。
#[derive(Default, Clone, Copy)]
struct Span {
    internal: usize,
    exit: Option<usize>,
}

struct Bounds {
    capacity: f64,
    head: f64,
    tail: f64,
    tail_room: f64,
    regular: bool,
    special: bool,
}

impl Bounds {
    fn new(
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        column: &Column,
        overflow: f64,
        variable: bool,
    ) -> Self {
        let item = &para.items[at];
        let cloned = if para.vertical {
            0.
        } else {
            ctx.cloned_start_size(para.container, para.items, at)
        };
        let simple = item.edges.is_empty() && cloned >= 0.;
        let widest = if variable {
            ctx.line_slots
                .iter()
                .flatten()
                .fold(para.width, |width, s| width.max(s.width))
        } else {
            para.width
        };
        let capacity = if simple {
            widest + 1. / 64. + overflow.sqrt()
        } else {
            f64::INFINITY
        };
        let inter = matches!(item.payload, InlinePayload::RubyColumn {rt_elem:Some(id),..} if ctx.inter_character_enabled(id));
        let (tail, neighbour) = column.tail_limit(ctx, para, at, capacity);
        Self {
            capacity,
            head: column.limit(ctx, para, at, 0..at, capacity),
            tail,
            tail_room: if para.balance {
                (para.width - neighbour).max(0.)
            } else {
                0.
            },
            regular: simple && !variable && cloned == 0.,
            special: column.special && (para.vertical || inter),
        }
    }

    fn limit(&self, first: bool, last: bool) -> f64 {
        match (first, last) {
            (false, false) => self.capacity,
            (true, false) => self.head,
            (false, true) => self.tail,
            (true, true) if self.capacity.is_finite() => {
                self.head + self.tail - self.capacity + 1. / 64.
            }
            _ => f64::INFINITY,
        }
    }

    fn estimate(
        &self,
        para: Paragraph<'_>,
        used: f64,
        ends: (bool, bool),
        free_tail: bool,
        rest: Estimate,
        sharing: Option<Sharing<'_>>,
    ) -> Option<Estimate> {
        let (first, last) = ends;
        let charge = if free_tail && last && !first {
            0.
        } else {
            used
        };
        if used > self.limit(first, last) || !rest.cost.is_finite() {
            return None;
        }
        // 此后每柱的首片可能与上一柱的末片共行。该行固定费只在
        // 前一柱记一次。不能共行时，比较另起一行与缩短首片的最低代价。
        let extra = if !first && last && self.regular {
            sharing.map_or(0., |pair| pair.minimum(used))
        } else {
            0.
        };
        // balance 对末行也收余白费。若末片至多带一个已知宽度的
        // 邻字，只有该字占去的部分可以免收。未知后文按占满整行计。
        let room = if last { self.tail_room } else { para.width };
        let slack = if !first && self.regular {
            (room - used).max(0.)
        } else {
            0.
        };
        Some(Estimate {
            lines: rest.lines + usize::from(!first),
            cost: rest.cost
                + if first { 0. } else { 4. * para.scale }
                + 2. * para.width * charge
                + slack * slack
                + extra,
        })
    }
}

impl Span {
    fn record(&mut self, step: usize, last: bool) {
        if last {
            self.exit = Some(step);
        } else {
            self.internal = step;
        }
    }
}

impl Needs {
    fn add(&mut self, from: usize, to: usize, used: f64, width: f64, shared: bool) {
        if self.0.is_empty() {
            return;
        }
        let over = if shared || used <= width + 1. / 64. {
            0.
        } else {
            used - width
        };
        self.offer(from, to, over * over);
    }
}

struct Axis<'a, 'b> {
    ctx: &'a LayoutContext<'b>,
    para: Paragraph<'a>,
    k: usize,
    column: &'a Column,
    items: &'a [InlineItem],
    with_tail: bool,
    sharing: Option<Sharing<'a>>,
}

impl Axis<'_, '_> {
    fn measure(
        self,
        bounds: &Bounds,
        needs: &mut Needs,
        spans: &mut [Span],
        joint: &mut Joint,
        head: &mut Head,
    ) -> Vec<Estimate> {
        let Self {
            ctx,
            para,
            k,
            column,
            items,
            with_tail,
            sharing,
        } = self;
        let track = &column.tracks[k];
        let mut prices = vec![Estimate::default(); items.len() + 1];
        if bounds.special && k > 0 {
            return prices;
        }
        // 分词读音的末片只按基文收费，读音轨不把这段宽度计入价格下界。
        let free_tail = k > 0 && column.word_tail();
        if k > 0 && !free_tail && bounds.regular && !items.is_empty() {
            let full = track.width(ctx, items, 0, items.len(), para.vertical);
            joint.reading(k, para, bounds.capacity, items.len(), full);
        }
        let n = track.cuts.len() - 1;
        // 固定终点，起点越早是否必然越宽，在求下界时逐区间核验。
        let positive = track
            .advances(ctx, items, para.vertical)
            .is_some_and(super::Advances::independent);
        let mut previous = vec![f64::NEG_INFINITY; prices.len()];
        let mut monotone = true;
        for i in (0..n).rev() {
            let from = track.cuts[i];
            let largest = bounds.limit(i == 0, false).max(bounds.limit(i == 0, true));
            let mut best = Estimate {
                lines: usize::MAX,
                cost: f64::INFINITY,
            };
            for (j, &to) in track.cuts[i + 1..].iter().enumerate() {
                let last = to == items.len();
                let mut w = track.fragment(ctx, items, k, from, to, para.vertical);
                if last && k == 0 {
                    w = w.min(track.width(ctx, items, from, to, para.vertical));
                }
                monotone &= w >= previous[to];
                previous[to] = w;
                let used = ceil_layout_unit(w.max(0.));
                // 每个可切边界都安全且前进量严格为正时，继续延长不可能
                // 再落入中间片或末片的任何可行区间。
                if positive && used > largest {
                    break;
                }
                let Some(next) =
                    bounds.estimate(para, used, (i == 0, last), free_tail, prices[to], sharing)
                else {
                    continue;
                };
                if k == 0 {
                    spans[from].record(j + 1, last);
                }
                if i == 0 {
                    head.record(used, last, next);
                } else {
                    needs.add(from, to, used, para.width, last && with_tail);
                    joint.offer(k, para, from..to, used, last, bounds.tail_room);
                }
                if next.better(best, para.balance) {
                    best = next;
                }
            }
            prices[from] = best;
        }
        let _ = track.monotone.set(monotone);
        prices
    }
}

impl Suffix {
    fn new(
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        column: &Column,
        overflow: f64,
        variable: bool,
        sharing: Option<Sharing<'_>>,
    ) -> Self {
        let bounds = Bounds::new(ctx, para, at, column, overflow, variable);
        let items = tracks(&para.items[at]);
        let mut needs = std::array::from_fn(|k| {
            Needs::new(
                items[k].len(),
                overflow > 0. && bounds.regular && (k == 0 || !bounds.special),
            )
        });
        let mut spans = vec![Span::default(); items[0].len() + 1];
        let mut joint = Joint::default();
        let mut heads: [Head; 3] = Default::default();
        let prices = std::array::from_fn(|k| {
            let axis = Axis {
                ctx,
                para,
                k,
                column,
                items: items[k],
                with_tail: at + 1 < para.items.len(),
                sharing,
            };
            axis.measure(
                &bounds,
                &mut needs[k],
                &mut spans,
                &mut joint,
                &mut heads[k],
            )
        });
        let head = Head::binding(heads, &prices, para.balance);
        Self {
            head,
            prices,
            joint,
            needs,
            spans,
            cached: RefCell::default(),
        }
    }

    /// 每片必须包含基文，每条读音轨也都必须向前推进。用剩余基文
    /// 能提供的最大行数，分别查三轨的最小超宽，三者同时发生时只取最大值。
    fn overflow(&self, base: usize, lines: usize, progress: Progress, sets: &Sets) -> f64 {
        let mut best = self.needs[0].minimum(&[base], lines);
        for (k, &id) in progress.ends.iter().enumerate() {
            best = best.max(self.needs[k + 1].minimum(sets.get(id), lines));
        }
        best
    }

    fn minimum(&self, base: usize, progress: Progress, sets: &Sets, balance: bool) -> Estimate {
        let mut best = self.prices[0][base];
        let mut cache = self.cached.borrow_mut();
        for (k, table) in cache.iter_mut().enumerate() {
            let id = progress.ends[k];
            if id >= table.len() {
                table.resize(id + 1, None);
            }
            let cheapest = *table[id].get_or_insert_with(|| {
                sets.get(progress.ends[k])
                    .iter()
                    .map(|&i| self.prices[k + 1][i])
                    .reduce(|a, b| if a.better(b, balance) { a } else { b })
                    .unwrap()
            });
            if best.better(cheapest, balance) {
                best = cheapest;
            }
            let left = self.prices[0].len() - 1 - base;
            best.cost = best.cost.max(self.joint.minimum(k, id, sets.get(id), left));
        }
        best
    }
}

impl Column {
    /// 只有一个末字时，末片始终以同一个基文字素结尾，后面的文字
    /// 也始终紧邻同一非文本项。直接度量它的实际前进，并分别取借宽、
    /// 悬挂与行末重整形三条规则下的最小占位，不把三份优惠叠加。
    fn tail_limit(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        cap: f64,
    ) -> (f64, f64) {
        if at + 1 == para.items.len() {
            return (cap, 0.);
        }
        let fallback = || {
            (
                self.limit(ctx, para, at, at + 1..para.items.len(), cap),
                f64::INFINITY,
            )
        };
        let [ruby, last] = &para.items[at..] else {
            return fallback();
        };
        let InlinePayload::RubyColumn { ruby_elem, .. } = ruby.payload else {
            unreachable!()
        };
        if !cap.is_finite()
            || !last.is_plain_text()
            || last.is_space()
            || last.is_soft_hyphen()
            || !last.edges.is_empty()
            || ctx.style(ruby_elem).ruby_overhang == crate::style::RubyOverhang::Spaces
            || last.shaped_text.chars().count() != 1
            || crate::layout::tab_stops::is_preserved_tab(last)
        {
            return fallback();
        }
        let ch = last.shaped_text.chars().next().unwrap();
        let pair = &para.items[at..];
        let width = ctx.measure_line_inline_size_at(
            pair,
            para.vertical,
            super::super::ParagraphContext::around(para.items, at, at + 2),
            false,
        );
        let full = ctx.measure_ruby_column(pair, 0, para.vertical, &[]).advance;
        let neighbour = ctx.shape_ruby_run(&pair[1..], para.vertical).advances[0];
        // ruby-overhang:auto 在末侧至多借邻字的一半。行尾重整形和悬挂
        // 都会重新测量去掉末字的前缀，此时柱后已经没有可借的邻字。
        let mut charge = width - full - neighbour.max(0.) * 0.5;
        let hang = ctx.style(para.container).hanging_punctuation;
        if !self.required_tail
            || ((hang.allow_end || hang.force_end)
                && crate::text::cjk_spacing::is_hanging_stop_or_comma(ch))
            || (hang.force_end && crate::text::cjk_spacing::is_hanging_close_punct(ch))
        {
            charge = charge.min(0.);
        }
        if let Some(trimmed) = ctx.trimmed_end_advance(last, para.vertical) {
            // end_trim 的末次相加在 f32 中进行，给两次转换及加法留出误差。
            charge = charge.min(
                f64::from(trimmed)
                    - 4. * f64::from(f32::EPSILON) * (cap + f64::from(trimmed).abs()),
            );
        }
        let margin = (width.abs() + full.abs()) * f64::EPSILON * 8.;
        (cap - charge + margin, (width - full + margin).max(0.))
    }

    fn suffix(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        overflow: f64,
        variable: bool,
        sharing: Option<Sharing<'_>>,
    ) -> &Suffix {
        self.suffix[usize::from(variable)]
            .get_or_init(|| Suffix::new(ctx, para, at, self, overflow, variable, sharing))
    }
}

impl Planner {
    /// 反向累计后续各柱必须支付的宽度和额外行数。首片可与前一柱
    /// 共行，故相邻多柱同处一行时仍是下界。
    fn following(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        overflow: f64,
        variable: bool,
    ) -> Estimate {
        if self.columns.len() < 2 {
            return Estimate::default();
        }
        let cache = self.future[usize::from(variable)].get_or_init(|| {
            let mut future = BTreeMap::new();
            let mut sum = Estimate::default();
            let mut next = None;
            for (&i, col) in self.columns.iter().rev() {
                future.insert(i, sum);
                let sharing = if variable || overflow != 0. {
                    None
                } else {
                    next.and_then(|(at, head)| {
                        let gap = self.fixed_middle(ctx, para, i + 1, at, true, true)?;
                        Some(Sharing::new(head, para, gap))
                    })
                };
                let suffix = col.suffix(ctx, para, i, overflow, variable, sharing);
                let worst = suffix.head.best;
                next = Some((i, &suffix.head));
                sum.lines = sum.lines.saturating_add(worst.lines);
                sum.cost += worst.cost;
            }
            future
        });
        cache[&at]
    }

    pub(in crate::layout::optimal) fn candidates(
        &self,
        point: Point,
        i: usize,
        last: usize,
        terminal_only: bool,
        variable: bool,
    ) -> impl Iterator<Item = usize> {
        let span = point.2.and_then(|c| {
            self.columns.get(&point.0)?.suffix[usize::from(variable)]
                .get()
                .map(|s| s.spans[c.index[0]])
        });
        let begin = if terminal_only { last } else { i + 1 };
        let (stop, tail) = span.map_or((begin, begin), |s| {
            let stop = i + s.internal + 1;
            let tail = s.exit.map_or(last + 1, |n| i + n);
            (stop, tail.max(begin))
        });
        (begin..stop).chain(tail..=last)
    }

    pub(in crate::layout::optimal) fn possible(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        point: Point,
        path: Path,
        sets: &Sets,
        goal: Path,
    ) -> bool {
        if ctx.lines.continuation.is_some() {
            return true;
        }
        let variable = para.base + path.lines < para.slots;
        let col = &self.columns[&point.0];
        let future = self.following(ctx, para, point.0, goal.overflow, variable);
        let estimates = col.suffix(ctx, para, point.0, goal.overflow, variable, None);
        let base = point.2.unwrap().index[0];
        if goal.overflow > 0. {
            let cuts = &col.tracks[0].cuts;
            let lines = cuts.len() - cuts.partition_point(|&p| p <= base);
            let over = path.overflow + estimates.overflow(base, lines, path.progress, sets);
            let margin = goal.overflow * f64::EPSILON * 16. * (path.lines + lines + 1) as f64;
            if over > goal.overflow + margin {
                return false;
            }
        }
        let mut rem = estimates.minimum(base, path.progress, sets, para.balance);
        if !rem.cost.is_finite() || !future.cost.is_finite() {
            return false;
        }
        rem.lines += future.lines;
        rem.cost += future.cost;
        // 上界按正向逐行累加，下界反向累加。给正数和的舍入误差留出裕量。
        let cost = path.cost + rem.cost;
        let margin = cost.abs() * f64::EPSILON * 16. * (path.lines + rem.lines + 1) as f64;
        let bound = Path {
            cost: cost - margin,
            lines: path.lines + rem.lines,
            ..path
        };
        !goal.better(bound, para.balance)
    }
}
