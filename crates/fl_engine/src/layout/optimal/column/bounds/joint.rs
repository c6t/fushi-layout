//! 窄栏下，基文与注音会交替决定柱宽。分别取两轨最低代价再取大值，
//! 没有计入基文必须占满若干行的开销。以每个基文字素为单位给出
//! 同一笔折价，沿注音轨求折价后最小代价，再加回剩余基文的总折价。
//! 不需要构造两轨切片的组合，也不假定同一字形在不同位置等宽。

use super::Paragraph;

/// 在所有真实可行的基文切片中，记录最多的原文项数 N，以及
/// 放下 N 项时的最小宽度。中间片与可能共享后文的末片分别计算。
#[derive(Default, Clone, Copy)]
struct Full {
    count: usize,
    width: f64,
}

impl Full {
    fn record(&mut self, count: usize, width: f64) {
        if count > self.count || count == self.count && width < self.width {
            *self = Self { count, width };
        }
    }
}

#[derive(Default)]
pub(super) struct Joint {
    full: [Full; 2],
    readings: [Option<Rebate>; 2],
}

struct Rebate {
    rate: f64,
    costs: Vec<f64>,
    cache: std::cell::RefCell<Vec<Option<f64>>>,
}

fn fee(para: Paragraph<'_>, room: f64, used: f64) -> f64 {
    let slack = (room - used).max(0.);
    4. * para.scale + 2. * para.width * used + slack * slack
}

impl Joint {
    pub fn reading(&mut self, k: usize, para: Paragraph<'_>, limit: f64, n: usize, width: f64) {
        let base = self.full[0];
        if base.count < 2 || n == 0 || width <= 0. {
            return;
        }
        // 任意非负折价都安全。只用平均宽度选取折价，不用于测量或
        // 排除断点。限制折价使每步余下的费用非负，避免大数相消。
        let unit = width / n as f64;
        let typical = (limit / unit).floor() * unit;
        let fee_at = |w| fee(para, para.width, w);
        let max_count = base.count.max(self.full[1].count);
        let rate = (fee_at(base.width) - fee_at(typical)).min(4. * para.scale / max_count as f64);
        if rate > 0. {
            let mut costs = vec![f64::INFINITY; n + 1];
            costs[n] = 0.;
            self.readings[k - 1] = Some(Rebate {
                rate,
                costs,
                cache: Default::default(),
            });
        }
    }

    pub fn offer(
        &mut self,
        k: usize,
        para: Paragraph<'_>,
        range: std::ops::Range<usize>,
        used: f64,
        last: bool,
        tail_room: f64,
    ) {
        let full = &mut self.full[usize::from(last)];
        let (from, to) = (range.start, range.end);
        if k == 0 {
            full.record(to - from, used);
            return;
        }
        let Some(data) = &mut self.readings[k - 1] else {
            return;
        };
        if full.count == 0 {
            return;
        }
        let room = if last { tail_room } else { para.width };
        // 基文不足 N 项时至多折 N−1 项。恰有 N 项时，柱宽还必须
        // 覆盖 N 项基文的最小宽度。两种情况取小即为本行下界。
        let short = fee(para, room, used) - data.rate * (full.count - 1) as f64;
        let wide = fee(para, room, used.max(full.width)) - data.rate * full.count as f64;
        let cost = data.costs[to] + wide.min(short);
        data.costs[from] = data.costs[from].min(cost);
    }

    pub fn minimum(&self, axis: usize, id: usize, starts: &[usize], remaining: usize) -> f64 {
        let Some(data) = &self.readings[axis] else {
            return 0.;
        };
        let mut table = data.cache.borrow_mut();
        if id >= table.len() {
            table.resize(id + 1, None);
        }
        let cost = *table[id].get_or_insert_with(|| {
            starts
                .iter()
                .map(|&i| data.costs[i])
                .fold(f64::INFINITY, f64::min)
        });
        cost + data.rate * remaining as f64
    }
}
