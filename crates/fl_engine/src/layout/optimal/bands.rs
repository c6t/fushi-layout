//! 一次断行转移中的两条注音轨。只要本行外包宽度、决定探出的轨道与
//! 基文切片相同，行外无法区分另一轨的进度。分别保存两组可达位置及
//! 每个位置的一条前驱。在选出整段路径之前不把两组位置展开为坐标对。

use std::{collections::BTreeMap, rc::Rc};

/// 轨道位置使用合法断点的序号，0 是柱首。第 0 号集合只有柱首。
#[derive(Default)]
pub(super) struct Sets {
    values: Vec<Rc<[usize]>>,
    ids: BTreeMap<Rc<[usize]>, usize>,
}

impl Sets {
    pub fn get(&self, id: usize) -> &[usize] {
        if id == 0 {
            &[0]
        } else {
            &self.values[id - 1]
        }
    }

    fn intern(&mut self, items: Vec<usize>) -> usize {
        if items == [0] {
            return 0;
        }
        if let Some(id) = self.ids.get(items.as_slice()) {
            return *id;
        }
        let key: Rc<[usize]> = items.into();
        self.values.push(key.clone());
        let id = self.values.len();
        self.ids.insert(key, id);
        id
    }

    fn includes(&self, a: usize, b: usize) -> bool {
        if a == b {
            return true;
        }
        let (sup, sub) = (self.get(a), self.get(b));
        if sub.len() > sup.len() || sub[0] < sup[0] || sub.last() > sup.last() {
            return false;
        }
        if sup[sup.len() - 1] - sup[0] + 1 == sup.len() {
            return true;
        }
        let mut it = sup.iter();
        sub.iter().all(|v| it.any(|p| p == v))
    }

    pub fn covers(&self, a: [usize; 2], b: [usize; 2]) -> bool {
        self.includes(a[0], b[0]) && self.includes(a[1], b[1])
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Progress {
    pub ends: [usize; 2],
    pub(super) parents: [usize; 2],
    /// 若一行从前一柱尾片走到另一柱或普通正文，记下尾片的起点。
    pub tail: [usize; 2],
}

impl Progress {
    pub fn previous(self, sets: &Sets, positions: [usize; 2]) -> [usize; 2] {
        std::array::from_fn(|k| {
            let i = sets.get(self.ends[k]).binary_search(&positions[k]).unwrap();
            sets.get(self.parents[k])[i]
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Step {
    pub from: usize,
    pub to: usize,
    pub width: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Band {
    pub progress: Progress,
    pub start: [usize; 2],
    pub end: [usize; 2],
    pub peak: f64,
}

#[derive(Default)]
struct Reach {
    positions: BTreeMap<usize, usize>,
    stored: Option<(usize, usize)>,
}

impl Reach {
    fn add(&mut self, steps: &[Step]) {
        for step in steps {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.positions.entry(step.to)
            {
                entry.insert(step.from);
                self.stored = None;
            }
        }
    }

    fn record(&mut self, sets: &mut Sets) -> (usize, usize) {
        *self.stored.get_or_insert_with(|| {
            let (ends, parents) = self.positions.iter().map(|(&a, &b)| (a, b)).unzip();
            (sets.intern(ends), sets.intern(parents))
        })
    }
}

fn emit(sets: &mut Sets, mut rows: [&mut Reach; 2], peak: f64, out: &mut Vec<Band>) {
    if rows.iter().any(|row| row.positions.is_empty()) {
        return;
    }
    let mut progress = Progress::default();
    let mut start = [0; 2];
    let mut end = [0; 2];
    for (k, row) in rows.iter_mut().enumerate() {
        (progress.ends[k], progress.parents[k]) = row.record(sets);
        let (&to, &from) = row.positions.first_key_value().unwrap();
        end[k] = to;
        start[k] = from;
    }
    out.push(Band {
        progress,
        start,
        end,
        peak,
    });
}

/// 两列事件只按宽度合并一次。首尾片需要准确知道哪条轨道最长，
/// 等宽时与 measure_ruby_column 一致，主注音优先。内部独占一行时，
/// 给定容量 w，余白平方加 2*栏宽*w 随 w 不减，可把两轨都表示成
/// 不超过该容量的集合。每个组合在自己的实际宽度处一定也会参选。
pub(super) fn sweep(
    sets: &mut Sets,
    events: [&[Step]; 2],
    base: f64,
    capacity: bool,
    neutral: Option<f64>,
) -> Vec<Band> {
    let [mut a, mut b] = events;
    let mut out = Vec::new();
    let (mut left, mut right) = (Reach::default(), Reach::default());
    // 不向同一熟语的兄弟柱借宽时，读音均未超出基文的片段也可合并。
    if let Some(floor) = if capacity { Some(base) } else { neutral } {
        let (x, y) = (
            a.partition_point(|p| p.width <= floor),
            b.partition_point(|p| p.width <= floor),
        );
        left.add(&a[..x]);
        right.add(&b[..y]);
        a = &a[x..];
        b = &b[y..];
        emit(sets, [&mut left, &mut right], base, &mut out);
    }
    while !a.is_empty() || !b.is_empty() {
        let next = |v: &[Step]| v.first().map_or(f64::INFINITY, |p| p.width);
        let width = next(a).min(next(b));
        let x = a.partition_point(|p| p.width <= width);
        let y = b.partition_point(|p| p.width <= width);
        let peak = base.max(width);
        let changed = (left.positions.len(), right.positions.len());
        // 副轨胜出只允许主轨严格更窄，主轨胜出允许副轨同宽。
        if !capacity && y > 0 {
            let mut winner = Reach::default();
            winner.add(&b[..y]);
            emit(sets, [&mut left, &mut winner], peak, &mut out);
        }
        right.add(&b[..y]);
        if !capacity && x > 0 {
            let mut winner = Reach::default();
            winner.add(&a[..x]);
            emit(sets, [&mut winner, &mut right], peak, &mut out);
        }
        left.add(&a[..x]);
        if capacity && changed != (left.positions.len(), right.positions.len()) {
            emit(sets, [&mut left, &mut right], peak, &mut out);
        }
        a = &a[x..];
        b = &b[y..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(widths: &[i32]) -> Vec<Step> {
        let mut events = Vec::new();
        for i in 0..widths.len() {
            for j in i + 1..=widths.len() {
                events.push(Step {
                    from: i,
                    to: j,
                    width: widths[i..j].iter().sum::<i32>() as f64,
                });
            }
        }
        events.sort_by(|a, b| a.width.total_cmp(&b.width));
        events
    }

    #[test]
    fn sweep_matches_all_pairs_and_reconstructs_witnesses() {
        let samples: &[&[i32]] = &[
            &[0],
            &[1, 2, 3],
            &[1, 1, 1],
            &[4, -2, 0, 3],
            &[1, 5, 1, -1, 2],
        ];
        for a in samples.iter().map(|w| steps(w)) {
            for b in samples.iter().map(|w| steps(w)) {
                for capacity in [false, true] {
                    for base in [0., 2., 7.] {
                        check_pairs(&a, &b, base, capacity);
                    }
                }
            }
        }
    }

    fn check_pairs(a: &[Step], b: &[Step], base: f64, capacity: bool) {
        let mut sets = Sets::default();
        let bands = sweep(&mut sets, [a, b], base, capacity, None);
        assert!(bands.len() <= a.len() + b.len() + 1);
        let mut expected = BTreeMap::new();
        for x in a {
            for y in b {
                let key = (x.to, y.to, !capacity && x.width >= y.width);
                let peak = base.max(x.width).max(y.width);
                expected
                    .entry(key)
                    .and_modify(|v: &mut f64| *v = v.min(peak))
                    .or_insert(peak);
            }
        }
        let mut actual = BTreeMap::new();
        for band in bands {
            let progress = band.progress;
            for &x in sets.get(progress.ends[0]) {
                for &y in sets.get(progress.ends[1]) {
                    let [i, j] = progress.previous(&sets, [x, y]);
                    let width = |track: &[Step], from, to| {
                        track
                            .iter()
                            .find(|p| p.from == from && p.to == to)
                            .unwrap()
                            .width
                    };
                    let left = width(a, i, x);
                    let right = width(b, j, y);
                    let peak = base.max(left).max(right);
                    assert!(peak <= band.peak);
                    if !capacity {
                        assert_eq!(peak, band.peak);
                    }
                    let key = (x, y, !capacity && left >= right);
                    actual
                        .entry(key)
                        .and_modify(|v: &mut f64| *v = v.min(band.peak))
                        .or_insert(band.peak);
                }
            }
        }
        assert_eq!(expected, actual);
    }

    #[test]
    fn irregular_tracks_grow_by_width_events_not_pairs() {
        for n in [6, 20, 80, 200, 1024] {
            let track = |count, step| {
                (1..=count)
                    .map(|i| Step {
                        from: 0,
                        to: i,
                        width: i as f64 * step,
                    })
                    .collect::<Vec<_>>()
            };
            let a = track(2 * n, 8.6);
            let b = track(2 * n + 1, 9.3);
            let mut sets = Sets::default();
            let bands = sweep(&mut sets, [&a, &b], 16., false, None);
            assert!(bands.len() <= 4 * n + 1);
            assert!(sets.values.len() <= 3 * (4 * n + 1));
        }
    }
}
