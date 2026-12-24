//! 分栏试排的输入由外层实际提供的空间决定。重复平衡外栏时，同一内栏往往递归地
//! 遇到相同输入。只在当前 PageChain 内共用干排的段末与续排记号，真正安放仍走原过程。
use super::{BreakAt, Group, NodeId, Row, Rows};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

/// 按实际查询记录各排的可用空间。只有跨页禁断等需要页边界时才记录页侧。
#[derive(Default)]
pub(super) struct Observations {
    heights: RefCell<BTreeMap<usize, u64>>,
    edges: RefCell<BTreeMap<usize, Option<usize>>>,
    pub(super) forced: Cell<bool>,
}

impl Observations {
    pub(super) fn record_height(&self, n: usize, height: f64) {
        self.heights.borrow_mut().insert(n, height.to_bits());
    }
}

struct Trial {
    early: BTreeSet<BreakAt>,
    heights: BTreeMap<usize, u64>,
    edges: BTreeMap<usize, Option<usize>>,
    shortage: Option<f64>,
    bands: Vec<Row>,
}

#[derive(Default)]
pub(in super::super) struct Trials {
    nodes: BTreeMap<NodeId, Vec<Trial>>,
    entries: usize,
}

impl Rows<'_> {
    pub(super) fn edge(&self, outer: usize) -> Option<usize> {
        let edge = self.parent.page_edge(outer);
        self.observations
            .edges
            .borrow_mut()
            .insert(outer - self.first.column, edge);
        edge
    }

    fn trials(&self) -> Option<&RefCell<Trials>> {
        // 有名页和前导段影响页面链的建立，显式换页还可能改变外层的栏序。
        // 固定块向约束按排消耗，本次实现仅共享自动尺寸子树。
        #[cfg(test)]
        if BYPASS.get() {
            return None;
        }
        self.parent.rows?;
        let mut cursor = Some(self);
        while let Some(rows) = cursor {
            if rows.bounds.max.is_some() {
                return None;
            }
            cursor = rows.parent.rows;
        }
        self.parent.chain()?.column_trials.as_ref()
    }

    pub(super) fn replay(&self, g: &Group) -> Option<(Vec<Row>, Option<f64>)> {
        let trials = self.trials()?.borrow();
        let records = trials.nodes.get(&g.id)?;
        let first = g.first.column;
        let found = records.iter().rev().find(|r| {
            r.early == g.early
                && r.heights
                    .iter()
                    .all(|(&i, &h)| self.unconstrained(first + i).to_bits() == h)
                && r.edges
                    .iter()
                    .all(|(&i, &page)| self.edge(first + i) == page)
        });
        // 未命中的探测也可能触及尚未使用的页。外层只应看到本次实际结果。
        self.reset();
        let mut bands = found?.bands.clone();
        for row in &mut bands {
            row.outer += first;
            self.parent.claim(row.outer, None);
        }
        #[cfg(test)]
        REPLAYS.set(REPLAYS.get() + 1);
        Some((bands, found?.shortage))
    }

    pub(super) fn remember(&self, g: &Group, bands: &[Row], shortage: Option<f64>) {
        if self.observations.forced.get() {
            return;
        }
        let Some(trials) = self.trials() else {
            return;
        };
        let heights = self.observations.heights.borrow();
        let edges = self.observations.edges.borrow();
        let weight = bands.len() + heights.len() + edges.len() + g.early.len();
        let mut trials = trials.borrow_mut();
        // 预算仅限制试排结果的驻留。未记录的子树仍逐项完整求解。
        if trials.entries + weight > 65536 {
            return;
        }
        trials.entries += weight;
        let mut relative = bands.to_vec();
        for row in &mut relative {
            row.outer -= g.first.column;
        }
        trials.nodes.entry(g.id).or_default().push(Trial {
            early: g.early.clone(),
            heights: heights.clone(),
            edges: edges.clone(),
            shortage,
            bands: relative,
        });
    }
}

#[cfg(test)]
thread_local! {
    static SOLVES: Cell<usize> = const { Cell::new(0) };
    static REPLAYS: Cell<usize> = const { Cell::new(0) };
    static BYPASS: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
pub(super) fn record_solve() {
    SOLVES.set(SOLVES.get() + 1);
}

#[cfg(test)]
mod tests {
    use super::{BYPASS, REPLAYS, SOLVES};
    use crate::{
        paged::{PageOptions, PagedOutput},
        render_html_paged,
        style::MatrixInjection,
        RenderOptions,
    };
    use std::path::Path;

    fn layout(levels: usize, count: usize, extra: &str, bypass: bool) -> PagedOutput {
        let opts = RenderOptions {
            case_id: "column-trials".into(),
            viewport_width: 200.,
            viewport_height: 100.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: None,
        };
        let html=format!("<!doctype html><style>body{{margin:0}}section{{columns:2;column-gap:0}}div{{height:20px;break-inside:avoid}}{extra}</style><body>{}{}{}",
            "<section>".repeat(levels),"<div></div>".repeat(count),"</section>".repeat(levels));
        SOLVES.set(0);
        REPLAYS.set(0);
        BYPASS.set(bypass);
        let out = render_html_paged(&html, Path::new("."), &opts, &PageOptions::default());
        BYPASS.set(false);
        out.unwrap()
    }

    #[test]
    fn same_pages_and_fragments_with_and_without_trial_sharing() {
        for css in [
            "",
            "section{column-fill:balance-all}",
            "div:nth-child(3n){height:12.5px}",
            "section{padding:3px;box-decoration-break:clone}",
            "div:nth-child(6){break-before:page}",
            "div:nth-child(7n){break-before:avoid-page}",
            "@page:left{size:200px 80px}",
        ] {
            let reused = layout(3, 43, css, false);
            if css.is_empty() {
                assert!(REPLAYS.get() > 0);
            }
            let fresh = layout(3, 43, css, true);
            assert_eq!(reused.pages, fresh.pages, "{css}");
            assert_eq!(reused.output.layout_dump, fresh.output.layout_dump, "{css}");
        }
    }

    #[test]
    fn repeated_nested_balancing_has_a_bounded_number_of_solves() {
        for (levels, count) in [(5, 6), (12, 200), (15, 10)] {
            let out = layout(levels, count, "", false);
            assert_eq!(out.pages.len(), 1);
            let mut node = &out.output.layout_dump.root.children[1];
            for _ in 0..levels {
                node = &node.children[0];
            }
            assert_eq!(node.children.len(), count);
            let solves = SOLVES.get();
            assert!(
                REPLAYS.get() > 0 && solves <= levels * 24,
                "{levels} 层试排了 {solves} 次"
            );
        }
    }
}
