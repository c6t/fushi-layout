//! 两组独立注音共行时，前柱末片越宽，后柱首片可用的空间越小。
//! 对后柱决定下界的轨道，按首片所需宽度记录剩余段落的最小代价。
//! 跨柱查询只需一次二分，无需将两柱的末片、首片逐对组合。
use super::{Estimate, Paragraph};

#[derive(Default)]
pub(super) struct Head {
    pub best: Estimate,
    options: Vec<(f64, Estimate)>,
}

impl Head {
    pub fn record(&mut self, width: f64, last: bool, price: Estimate) {
        // 整柱还有机会向后借宽，保守地允许它在任意剩余空间中开始。
        self.options.push((if last { 0. } else { width }, price));
    }

    pub fn binding(mut heads: [Head; 3], prices: &[Vec<Estimate>; 3], balance: bool) -> Self {
        let mut axis = 0;
        for k in 1..3 {
            if prices[axis][0].better(prices[k][0], balance) {
                axis = k;
            }
        }
        let mut head = std::mem::take(&mut heads[axis]);
        head.best = prices[axis][0];
        head.options.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<Estimate> = None;
        head.options.retain(|&(_, e)| {
            if best.is_some_and(|b| !e.better(b, balance)) {
                return false;
            }
            best = Some(e);
            true
        });
        head
    }
}

#[derive(Clone, Copy)]
pub(super) struct Sharing<'a> {
    head: &'a Head,
    room: f64,
    new_line: f64,
}

impl<'a> Sharing<'a> {
    pub fn new(head: &'a Head, para: Paragraph<'_>, gap: f64) -> Self {
        let margin = 8. * f64::EPSILON * (para.width.abs() + gap.abs());
        Self {
            head,
            room: para.width + 1. / 64. - gap + margin,
            new_line: 4. * para.scale,
        }
    }

    /// 若未共行，后柱至少另付一行固定费。共行则只补首片容量
    /// 受限后不得不增加的代价，已计入后柱下界的费用不再重复收取。
    pub fn minimum(self, used: f64) -> f64 {
        let n = self
            .head
            .options
            .partition_point(|&(w, _)| w <= self.room - used);
        if n == 0 {
            return self.new_line;
        }
        let choice = self.head.options[n - 1].1;
        (choice.cost - self.head.best.cost).clamp(0., self.new_line)
    }
}
