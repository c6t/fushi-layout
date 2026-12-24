//! 正文与学习单位都按 DOM 文本节点、节点内 UTF-16 偏移排序。
//! 一个节点只检索一次路径。首字与末字分别向前扫描，避免对每个字素重复散列和二分。
use super::{Index, Unit};
use crate::text::{Model, Span};
use fl_tree::Rect;
use std::{collections::HashMap, ops::Range};

pub(super) struct Placement<'a> {
    /// 精确起点不得顺延到下一个可见字素。
    pub(super) head: Option<(usize, Rect)>,
    /// 已读进度看末码点实际落入的字素。单词跨行或字素含组合符时首末都不能互相代替。
    pub(super) tail: Option<&'a Span>,
}

fn runs(spans: &[Span]) -> HashMap<(&str, u32), Range<usize>> {
    let mut runs = HashMap::new();
    let mut base = 0;
    for group in spans.chunk_by(|a, b| {
        a.source.node_index == b.source.node_index && a.source.path == b.source.path
    }) {
        let source = &group[0].source;
        let end = base + group.len();
        runs.insert((source.path.as_str(), source.node_index), base..end);
        base = end;
    }
    runs
}

/// 同一个簇可能容纳多个学习单位。末码点尚未走出当前簇时不能提前丢弃它。
fn in_node<'a>(
    units: &'a [Unit],
    spans: &'a [Span],
    base: usize,
) -> impl Iterator<Item = Placement<'a>> {
    let mut first = 0;
    let mut last = 0;
    units.iter().map(move |unit| {
        while first < spans.len() && spans[first].source.offset < unit.start {
            first += 1;
        }
        let head = spans
            .get(first)
            .filter(|s| s.source.offset == unit.start)
            .and_then(|s| s.rects.iter().find(|r| r.width > 0. && r.height > 0.))
            .map(|&r| (base + first, r));
        while last < spans.len() && spans[last].source.offset <= unit.tail {
            last += 1;
        }
        let tail = spans[..last]
            .last()
            .filter(|s| ((unit.tail - s.source.offset) as usize) < s.range.len());
        Placement { head, tail }
    })
}

impl Index {
    /// 不依赖视觉顺序、页号或书写模式。隐藏的节点保留单位在原文中的位置。
    pub(super) fn placements<'a>(
        &'a self,
        model: &'a Model,
    ) -> impl Iterator<Item = Placement<'a>> {
        let spans = &model.body.spans;
        let runs = runs(spans);
        self.units
            .chunk_by(|a, b| a.parent == b.parent && a.node == b.node)
            .flat_map(move |units| {
                let key = &units[0];
                let range = model
                    .paths
                    .get(&key.parent)
                    .and_then(|path| runs.get(&(path.as_str(), key.node)))
                    .cloned()
                    .unwrap_or_default();
                let start = range.start;
                in_node(units, &spans[range], start)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{runs, Index};
    use crate::{endpoint::Endpoint, text::Model, ResourceKind, ResourceProvider, View};
    use fl_engine::dom::DomTree;
    use std::sync::Arc;

    struct Package;
    impl ResourceProvider for Package {
        fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            (kind == ResourceKind::Font && key == "a.woff").then(|| {
                include_bytes!("../../../../fl_engine/tests/corpus/assets/ahem.woff").to_vec()
            })
        }
    }

    /// 不依赖节点排序或扫描游标，逐个单位在模型中独立查找所有候选。
    fn check(index: &Index, model: &Model) {
        let placements = index.placements(model).collect::<Vec<_>>();
        assert_eq!(placements.len(), index.units.len());
        for (i, (unit, result)) in index.units.iter().zip(placements).enumerate() {
            let eligible = || {
                model.body.spans.iter().enumerate().filter(|(_, span)| {
                    model.paths.get(&unit.parent) == Some(&span.source.path)
                        && unit.node == span.source.node_index
                })
            };
            let first = eligible()
                .filter(|(_, span)| span.source.offset == unit.start)
                .find_map(|(n, span)| {
                    span.rects
                        .iter()
                        .find(|r| r.width > 0. && r.height > 0.)
                        .map(|r| (n, *r))
                });
            assert_eq!(result.head, first, "首簇 {i}");
            let last = eligible().find(|(_, span)| {
                let start = span.source.offset as usize;
                (start..start + span.range.len()).contains(&(unit.tail as usize))
            });
            assert_eq!(
                result.tail.map(std::ptr::from_ref),
                last.map(|(_, s)| std::ptr::from_ref(s)),
                "末簇 {i}"
            );
        }
    }

    fn chapter(body: &str, mode: &str) -> Endpoint {
        let mut host = Endpoint::package(Arc::new(Package));
        let html=format!("<!doctype html><style>@font-face{{font-family:A;src:url(a.woff)}}body{{margin:0;font:14px/20px A;word-break:break-all}}p{{margin:0}}</style><body>{body}");
        let dom = DomTree::parse_document_scripting(&html, false);
        let count = Index::new(&dom.dom, "x".into(), None).unwrap().units.len();
        host.load_chapter(
            &html,
            View {
                width: 64.,
                height: 70.,
                writing_mode: mode.into(),
                ..View::default()
            },
            "x".into(),
            count,
            None,
        )
        .unwrap();
        host
    }

    #[test]
    fn offsets_follow_the_source_through_hidden_runs_annotations_and_wraps() {
        let body = r#"<p>A👩‍💻x̄ y é'longword<span hidden>absent</span>z</p>
            <p><ruby>本文<rt>reading</rt></ruby><br>AB<br> CD<b>ef</b><!--gap--> gh</p>
            <p style='direction:rtl'>وا ABC <span style='visibility:hidden'>XYZ</span> סוף</p>
            <p data-fushi-chrome>skip</p><p>𠀀一二 3.4 <i>word</i> 漢字</p>"#;
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            let host = chapter(body, mode);
            let doc = host.session.document.as_ref().unwrap();
            let index = doc.chapter.as_ref().unwrap();
            let text = &doc.snapshot.text;
            check(index, text);
            assert!(index.placements(text).any(|p| p.head.is_none()));
            assert!(index.placements(text).any(|p| p.head.is_some()));
            assert!(index.placements(text).any(|p| p
                .head
                .zip(p.tail)
                .is_some_and(|((n, _), t)| t.source.offset > text.body.spans[n].source.offset)));
        }
    }

    #[test]
    fn a_long_text_node_needs_one_run_even_when_its_rects_are_sparse() {
        let host = chapter(&"abc ".repeat(320), "horizontal-tb");
        let doc = host.session.document.as_ref().unwrap();
        let index = doc.chapter.as_ref().unwrap();
        let mut text = doc.snapshot.text.clone();
        assert_eq!(index.units.len(), 320);
        assert_eq!(runs(&text.body.spans).len(), 1);
        for (n, span) in text.body.spans.iter_mut().enumerate() {
            if n % 13 == 0 {
                span.rects.clear();
            } else if n % 17 == 0 {
                span.rects[0].width = 0.;
            }
        }
        check(index, &text);
        text.body.spans.clear();
        check(index, &text);
    }
}
