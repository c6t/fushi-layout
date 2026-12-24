//! 单轨切片的实际度量。安全区间复用字形，非安全边缘按片段重新整形。
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
};

use super::{InlineItem, LayoutContext};
use crate::layout::{breaking::mark_safe_boundaries, trim_trailing_spaces};

pub(super) struct Track {
    pub(super) cuts: Vec<usize>,
    direct: [OnceCell<Option<Advances>>; 2],
    pub(super) monotone: OnceCell<bool>,
    period: usize,
    widths: RefCell<BTreeMap<(bool, usize, usize), f64>>,
}

/// 同一轨的首行和常规样式分别整形。逐字独立且二进制有效位足够
/// 容纳整轨时才使用前缀差，否则按与落位相同的顺序从零累加。
pub(super) struct Advances {
    widths: Vec<f64>,
    prefix: Option<Vec<f64>>,
    safe: Vec<usize>,
    running: Cell<(usize, usize, f64, f64)>,
    trailing: Vec<OnceCell<Vec<f64>>>,
}

impl Advances {
    fn new(ctx: &LayoutContext<'_>, items: &[InlineItem], vertical: bool) -> Option<Self> {
        // 整轨注音字母之间没有中西文自动间距，也没有标点挤压。
        // 单音节的专列宽度仍在切片后按对应基文另算。
        let phonetic = items
            .iter()
            .all(|it| it.shaped_text.chars().all(crate::ruby::is_bopomofo_letter));
        if !items.iter().all(|it| {
            it.is_plain_text()
                && it.edges.is_empty()
                && (phonetic
                    || it
                        .shaped_text
                        .chars()
                        .all(|ch| matches!(ch, '一'..='鿿'|'ぁ'..='ゖ'|'ァ'..='ヺ')))
        }) {
            return None;
        }
        let run = ctx.shape_ruby_run(items, vertical);
        if !run.advances.iter().all(|&w| w > 0. && w.is_finite()) {
            return None;
        }
        let mut safe = vec![true; items.len() + 1];
        for (run, shaped) in &run.shaped {
            mark_safe_boundaries(run, shaped, &mut safe);
        }
        safe[0] = true;
        let safe = safe
            .iter()
            .enumerate()
            .filter_map(|(i, &ok)| ok.then_some(i))
            .collect();
        let widths = run.advances;
        let exact = widths.iter().all(|w| (w * 65536.).fract() == 0.)
            && widths.iter().sum::<f64>() < (1u64 << 36) as f64;
        let prefix = exact.then(|| {
            let mut sums = vec![0.];
            for w in &widths {
                sums.push(sums.last().unwrap() + w);
            }
            sums
        });
        Some(Self {
            widths,
            prefix,
            safe,
            running: Cell::default(),
            trailing: (0..=items.len()).map(|_| OnceCell::new()).collect(),
        })
    }

    pub(super) fn independent(&self) -> bool {
        self.safe.len() == self.widths.len() + 1
    }

    /// 只累计两侧都可独立切开的正前进量。其余整形段可能被两端
    /// 截断，逐一验证头尾片不会抵消内部宽度后，才允许使用下界。
    pub(super) fn lower(
        &self,
        ctx: &LayoutContext<'_>,
        items: &[InlineItem],
        vertical: bool,
    ) -> Option<Vec<f64>> {
        let mut lower = vec![0.; items.len() + 1];
        for pair in self.safe.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            for i in a + 1..b {
                for part in [&items[a..i], &items[i..b]] {
                    if ctx
                        .shape_ruby_run(part, vertical)
                        .advances
                        .iter()
                        .any(|&w| w < 0. || !w.is_finite())
                    {
                        return None;
                    }
                }
            }
            let prev = lower[a];
            lower[a + 1..=b].fill(prev);
            if b == a + 1 {
                lower[b] += crate::text::floor_layout_unit(self.widths[a]);
            }
        }
        (lower[items.len()] < (1u64 << 46) as f64).then_some(lower)
    }

    /// 宽度表按同一起点递增终点填充。保留精确的累加器，避免从
    /// 已含舍入误差的两项相减，也不必为每个终点从头遍历。
    fn extend(&self, left: f64, start: usize, end: usize) -> f64 {
        if let Some(v) = &self.prefix {
            if left.abs() < (1u64 << 36) as f64 && (left * 65536.).fract() == 0. {
                return left + (v[end] - v[start]);
            }
        }
        let (a, b, initial, total) = self.running.get();
        let (lo, pen) = if a == start && initial == left && b <= end {
            (b, total)
        } else {
            (start, left)
        };
        let sum = self.widths[lo..end].iter().fold(pen, |v, w| v + w);
        self.running.set((start, end, left, sum));
        sum
    }

    /// 不安全边界仅影响到最近的安全边界。首尾可能落在同一整形段内，
    /// 此时必须对整个片段重新整形。精度不足时也走原测量路径。
    fn interior(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        if self.independent() {
            return Some((start, end));
        }
        let a = self.safe[self.safe.partition_point(|&i| i < start)];
        let b = self.safe[self.safe.partition_point(|&i| i <= end) - 1];
        (a < b).then_some((a, b))
    }
}

impl Track {
    pub(super) fn advances(
        &self,
        ctx: &LayoutContext<'_>,
        items: &[InlineItem],
        vertical: bool,
    ) -> Option<&Advances> {
        self.direct[usize::from(ctx.lines.continuation.is_some())]
            .get_or_init(|| Advances::new(ctx, items, vertical))
            .as_ref()
    }

    pub(super) fn new(items: &[InlineItem], cuts: &[(usize, f64)]) -> Self {
        let mut at = vec![0];
        if !items.is_empty() {
            at.extend(cuts.iter().map(|p| p.0));
            at.push(items.len());
        }
        Self {
            cuts: at,
            direct: Default::default(),
            monotone: OnceCell::new(),
            period: period(items),
            widths: RefCell::default(),
        }
    }

    pub(super) fn width(
        &self,
        ctx: &LayoutContext<'_>,
        items: &[InlineItem],
        start: usize,
        end: usize,
        vertical: bool,
    ) -> f64 {
        if start == end {
            return 0.;
        }
        let raw = |start: usize, end: usize| {
            if start == end {
                return 0.;
            }
            let key = (
                ctx.lines.continuation.is_some(),
                if ctx.lines.alternate.is_some() && ctx.lines.continuation.is_some() {
                    start
                } else {
                    start % self.period
                },
                end - start,
            );
            *self.widths.borrow_mut().entry(key).or_insert_with(|| {
                ctx.shape_ruby_run(&items[start..end], vertical)
                    .advances
                    .into_iter()
                    .sum()
            })
        };
        if let Some(advances) = self.advances(ctx, items, vertical) {
            if let Some((a, b)) = advances.interior(start, end) {
                let pen = advances.extend(raw(start, a), a, b);
                if end == b {
                    return pen;
                }
                let tail = advances.trailing[end]
                    .get_or_init(|| ctx.shape_ruby_run(&items[b..end], vertical).advances);
                return tail.iter().fold(pen, |v, w| v + w);
            }
        }
        raw(start, end)
    }
}

/// 重复音节只需整形一次。只在所属样式、DOM 文本、内容与空格标记
/// 完全相等时复用，绝不跨原子盒或样式边界假定等宽。
fn period(items: &[InlineItem]) -> usize {
    let n = items.len();
    if n < 2
        || items
            .iter()
            .any(|p| !p.is_plain_text() || !p.edges.is_empty())
    {
        return n.max(1);
    }
    let same = |a: &InlineItem, b: &InlineItem| {
        a.shaped_text == b.shaped_text
            && a.owner_elem == b.owner_elem
            && a.paint_owner() == b.paint_owner()
            && a.is_space() == b.is_space()
            && a.is_soft_hyphen() == b.is_soft_hyphen()
    };
    let mut prefix = vec![0; n];
    for i in 1..n {
        let mut j = prefix[i - 1];
        while j > 0 && !same(&items[i], &items[j]) {
            j = prefix[j - 1];
        }
        prefix[i] = j + usize::from(same(&items[i], &items[j]));
    }
    n - prefix[n - 1]
}

impl Track {
    pub(super) fn fragment(
        &self,
        ctx: &LayoutContext<'_>,
        items: &[InlineItem],
        k: usize,
        mut a: usize,
        b: usize,
        vertical: bool,
    ) -> f64 {
        if k > 0 {
            while a < b && items[a].is_space() {
                a += 1;
            }
        }
        let b = trim_trailing_spaces(items, a, b);
        self.width(ctx, items, a, b, vertical)
    }
}
