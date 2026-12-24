//! CSS Multi-column Layout 1 §6。跨栏盒独占一行，前后内容分别分栏。
//! 自绘用例只用整数尺寸。所有矩形从原始 DOM 路径读取，不依赖匿名排版盒编号。
use fl_engine::{
    layout::LayoutOutput,
    paged::{PageOptions, PagedOutput},
    render_html, render_html_paged,
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/column-spanners.html".into(),
        viewport_width: 210.,
        viewport_height: 100.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
    }
}

fn source(css: &str, body: &str) -> String {
    format!("<!doctype html><style>body{{margin:0}}section{{columns:2;column-gap:10px}}div{{block-size:20px;break-inside:avoid}}h2{{column-span:all;margin:0;block-size:20px}}{css}</style><body><section>{body}</section>")
}

fn render(css: &str, body: &str) -> LayoutOutput {
    render_html(&source(css, body), Path::new("."), &options()).unwrap()
}

fn pages(css: &str, body: &str) -> PagedOutput {
    render_html_paged(
        &source(css, body),
        Path::new("."),
        &options(),
        &PageOptions::default(),
    )
    .unwrap()
}

fn boxes(out: &LayoutOutput) -> Vec<[f64; 4]> {
    out.layout_dump.root.children[1].children[0]
        .children
        .iter()
        .map(|c| [c.rect.x, c.rect.y, c.rect.width, c.rect.height])
        .collect()
}

fn blocks(n: usize) -> String {
    "<div></div>".repeat(n)
}

#[test]
fn balances_both_sides_and_resolves_percentages_against_full_content() {
    let html = format!("{}<h2><div></div></h2>{}", blocks(4), blocks(2));
    let out = render("h2>div{inline-size:50%}", &html);
    assert_eq!(
        boxes(&out),
        [
            [0., 0., 100., 20.],
            [0., 20., 100., 20.],
            [110., 0., 100., 20.],
            [110., 20., 100., 20.],
            [0., 40., 210., 20.],
            [0., 60., 100., 20.],
            [110., 60., 100., 20.]
        ]
    );
    let section = &out.layout_dump.root.children[1].children[0];
    assert_eq!(section.rect.height, 80.);
    assert_eq!(section.children[4].children[0].rect.width, 105.);
}

#[test]
fn balances_before_a_span_even_with_auto_fill_and_uses_only_the_remaining_height() {
    let html = format!("{}<h2></h2>{}", blocks(4), blocks(4));
    let out = render("section{column-fill:auto;height:100px}", &html);
    let r = boxes(&out);
    assert_eq!(r[2], [110., 0., 100., 20.]);
    assert_eq!(r[4], [0., 40., 210., 20.]);
    assert_eq!(
        r[5..],
        [
            [0., 60., 100., 20.],
            [0., 80., 100., 20.],
            [110., 60., 100., 20.],
            [110., 80., 100., 20.]
        ]
    );
}

#[test]
fn nested_span_splits_the_ancestor_and_preserves_source_geometry_and_hits() {
    let out = render(
        "article{background:#ddd}",
        &format!("<article>{}<h2></h2>{}</article>", blocks(4), blocks(4)),
    );
    let section = &out.layout_dump.root.children[1].children[0];
    assert_eq!(section.children.len(), 1);
    let article = &section.children[0];
    assert_eq!(article.children.len(), 9);
    let h = article.children[4].rect;
    assert_eq!((h.x, h.y, h.width, h.height), (0., 40., 210., 20.));
    assert_eq!(article.fragments.len(), 4);
    let map = &out.hit_map;
    let body = map.hit_test(10., 10.);
    assert!(body.is_some());
    assert_ne!(map.hit_test(10., 50.), body);
}

#[test]
fn vertical_lines_use_the_block_direction_and_logical_gaps() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let out = render(
            &format!("section{{writing-mode:{mode};height:210px;}}"),
            &format!("{}<h2></h2>{}", blocks(4), blocks(2)),
        );
        let r = boxes(&out);
        let x0 = r[0][0];
        let sign = if mode == "vertical-rl" { -1. } else { 1. };
        assert_eq!(r[0], [x0, 0., 20., 100.], "{mode}");
        assert_eq!(r[2], [x0, 110., 20., 100.], "{mode}");
        assert_eq!(r[4], [x0 + sign * 40., 0., 20., 210.], "{mode}");
        assert_eq!(r[6], [x0 + sign * 60., 110., 20., 100.], "{mode}");
    }
}

#[test]
fn paged_rows_resume_in_the_space_after_the_span() {
    let out = pages("", &format!("{}<h2></h2>{}", blocks(4), blocks(6)));
    let r = boxes(&out.output);
    assert_eq!(out.pages.len(), 2);
    assert_eq!(r[4], [0., 40., 210., 20.]);
    assert_eq!(r[5], [0., 60., 100., 20.]);
    assert_eq!(r[7], [110., 60., 100., 20.]);
    assert_eq!(r[9], [210., 0., 100., 20.]);
    assert_eq!(r[10], [320., 0., 100., 20.]);
}

#[test]
fn anonymous_columns_do_not_escape_into_dom_geometry_or_pointer_targets() {
    let css = "article{background:#fed} article>div{pointer-events:none}";
    let html = format!(
        "<article id=outer>{}<h2 id=span></h2>{}</article>",
        blocks(4),
        blocks(4)
    );
    let dom = fl_engine::dom::DomTree::parse(&source(css, &html));
    let find = |name: &str| {
        dom.nodes
            .iter()
            .position(|n| dom.attr(n.id, "id") == Some(name))
            .unwrap()
    };
    let out = render(css, &html);
    for x in [10., 120.] {
        for y in [10., 30., 70., 90.] {
            assert_eq!(out.hit_map.hit_test(x, y), Some(find("outer")), "({x},{y})");
        }
        assert_eq!(out.hit_map.hit_test(x, 50.), Some(find("span")));
    }
    assert_ne!(out.hit_map.hit_test(105., 10.), Some(find("outer")));
    assert_ne!(out.hit_map.hit_test(105., 80.), Some(find("outer")));
    assert!(out
        .hit_map
        .regions()
        .iter()
        .all(|r| r.node < dom.nodes.len()));
}

#[test]
fn rtl_and_resolved_padding_use_the_same_outer_containing_block() {
    let out = render(
        "section{direction:rtl;padding-inline:10px;border-inline:5px solid;column-gap:20px}",
        &format!("{}<h2></h2>{}", blocks(2), blocks(2)),
    );
    let r = boxes(&out);
    assert_eq!(r[0], [115., 0., 80., 20.]);
    assert_eq!(r[1], [15., 0., 80., 20.]);
    assert_eq!(r[2], [15., 20., 180., 20.]);
    assert_eq!(r[3], [115., 40., 80., 20.]);
    assert_eq!(r[4], [15., 40., 80., 20.]);
}

#[test]
fn two_spanners_collapse_margins_across_out_of_flow_children() {
    for gap in [
        "",
        " \n ",
        "<aside style='position:absolute;height:45px'></aside>",
    ] {
        let out = render(
            "h2{margin:10px 0 15px}",
            &format!("<h2></h2>{gap}<h2></h2>"),
        );
        let r = boxes(&out);
        assert_eq!(r[0], [0., 10., 210., 20.], "{gap:?}");
        assert_eq!(*r.last().unwrap(), [0., 45., 210., 20.], "{gap:?}");
        assert_eq!(
            out.layout_dump.root.children[1].children[0].rect.height,
            80.
        );
    }
}

#[test]
fn each_spanner_establishes_a_formatting_context_and_can_contain_columns() {
    let html="<h2 style='block-size:auto'><div style='margin-block:10px'></div></h2><h2 style='columns:2;column-gap:10px;block-size:auto'><div></div><div></div></h2>";
    let out = render("", html);
    let h = &out.layout_dump.root.children[1].children[0].children;
    assert_eq!(boxes(&out), [[0., 0., 210., 40.], [0., 40., 210., 20.]]);
    assert_eq!(h[1].children[1].rect.x, 110.);
}

#[test]
fn intermediate_formatting_contexts_and_fixed_position_containers_stop_spanning() {
    for property in [
        "display:flow-root",
        "overflow:hidden",
        "position:absolute;width:100px",
        "transform:translateX(0)",
        "contain:layout",
        "float:left;width:100px",
    ] {
        let out = render(
            &format!("article{{{property}}}"),
            "<article><h2></h2></article>",
        );
        let h = &out.layout_dump.root.children[1].children[0].children[0].children[0];
        // 空的定高块可以被外层栏均分。外接矩形跨过栏距不表示生成了跨栏盒。
        for part in h.fragment_rects() {
            assert_eq!(part.width, 100., "{property}");
        }
        assert_eq!(
            h.fragment_rects().iter().map(|r| r.height).sum::<f64>(),
            20.,
            "{property}"
        );
    }
    for css in [
        "h2{column-span:none}",
        "h2{float:left;width:100%}",
        "h2{display:inline-block;width:100%}",
    ] {
        let out = render(css, "<h2></h2>");
        let h = &out.layout_dump.root.children[1].children[0].children[0];
        for part in h.fragment_rects() {
            assert_eq!(part.width, 100., "{css}");
        }
    }
}

#[test]
fn contents_is_transparent_and_the_nearest_multicol_wins() {
    let body = format!(
        "<article style='display:contents'>{}<h2></h2>{}</article>",
        blocks(2),
        blocks(2)
    );
    let out = render("", &body);
    let a = &out.layout_dump.root.children[1].children[0].children[0];
    let h = a.children[2].rect;
    assert_eq!((h.x, h.y, h.width, h.height), (0., 20., 210., 20.));
    let out = render(
        "article{columns:2;column-gap:10px}",
        &format!("<article>{}<h2></h2>{}</article>", blocks(2), blocks(2)),
    );
    let a = &out.layout_dump.root.children[1].children[0].children[0];
    let rects = |b: &fl_tree::BoxNode| {
        b.fragment_rects()
            .iter()
            .map(|r| [r.x, r.y, r.width, r.height])
            .collect::<Vec<_>>()
    };
    assert_eq!(rects(a), [[0., 0., 100., 30.], [110., 0., 100., 30.]]);
    assert_eq!(
        rects(&a.children[2]),
        [[0., 20., 100., 10.], [110., 0., 100., 10.]]
    );
    assert_eq!(a.children[1].rect.width, 45.);
    assert_eq!(a.children[1].rect.x - a.children[0].rect.x, 55.);
}

#[test]
fn a_first_child_spanner_leaves_an_empty_fragment_with_real_top_edges() {
    let html = "<article><h2></h2><div></div><div></div></article>";
    let css = "article{margin-top:11px;padding-top:7px;border:2px solid red}";
    for out in [render(css, html), pages(css, html).output] {
        let a = &out.layout_dump.root.children[1].children[0].children[0];
        assert_eq!(a.children[0].rect.y, 20.);
        assert_eq!(a.children[0].rect.width, 210.);
        assert_eq!(a.fragments[0].y, 11.);
        assert_eq!(a.fragments[0].height, 9.);
        assert_eq!(a.children[1].rect.y, 40.);
        assert_eq!(a.children[2].rect.y, 40.);
        assert_eq!(a.children[2].rect.x, 112.);
        assert_eq!(a.fragments.len(), 3);
        assert_eq!(a.fragments[1].height, 22.);
        assert_eq!(a.fragments[2].height, 22.);
        assert_eq!(
            out.layout_dump.root.children[1].children[0].rect.height,
            62.
        );
    }
}

#[test]
fn forced_page_breaks_stay_on_the_spanner() {
    let out = pages(
        "h2{break-before:page;break-after:page}",
        &format!("{}<h2></h2>{}", blocks(2), blocks(2)),
    );
    assert_eq!(out.pages.len(), 3);
    assert_eq!(
        boxes(&out.output),
        [
            [0., 0., 100., 20.],
            [110., 0., 100., 20.],
            [210., 0., 210., 20.],
            [420., 0., 100., 20.],
            [530., 0., 100., 20.]
        ]
    );
}

#[test]
fn alternating_page_sizes_preserve_every_cluster_across_anonymous_column_lines() {
    for size in [10, 15] {
        alternating_heading(size);
    }
}

fn alternating_heading(size: usize) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let css="@font-face{font-family:T;src:url(assets/ahem.woff)}@page{size:210px 100px;margin:0}@page:left{size:170px 80px}section{font:10px/20px T;word-break:break-all;orphans:1;widows:1;text-wrap-style:stable}h2{font:SIZEpx/20px T;block-size:auto}".replace("SIZE",&size.to_string());
    let a = "X".repeat(140);
    let b = "Y".repeat(160);
    let out = render_html_paged(
        &source(&css, &format!("{a}<h2>ZZZZZZZZZZZZZ</h2>{b}")),
        &path,
        &options(),
        &PageOptions::default(),
    )
    .unwrap();
    let section = &out.output.layout_dump.root.children[1].children[0];
    assert_eq!(section.children.len(), 1);
    assert_eq!(section.texts.len(), 2);
    assert!(out.pages.len() >= 4);
    let heading = section.children[0]
        .fragment_rects()
        .iter()
        .map(|r| [r.x, r.y, r.width, r.height])
        .collect::<Vec<_>>();
    if size == 10 {
        assert_eq!(heading, [[210., 60., 170., 20.]]);
    } else {
        assert_eq!(heading, [[210., 60., 170., 20.], [380., 0., 210., 20.]]);
    }
    for (run, expected) in [
        (&section.texts[0], a.as_str()),
        (&section.texts[1], b.as_str()),
        (&section.children[0].texts[0], "ZZZZZZZZZZZZZ"),
    ] {
        assert_eq!(
            run.clusters
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>(),
            expected
        );
        for (i, c) in run.clusters.iter().enumerate() {
            assert_eq!(c.rects.len(), 1, "{i} {c:?}");
            let r = c.rects[0];
            assert!(
                out.pages.iter().any(|p| {
                    let a = p.page_box;
                    r.x >= a.x
                        && r.y >= a.y
                        && r.x + r.width <= a.x + a.width
                        && r.y + r.height <= a.y + a.height
                }),
                "{i} {r:?}"
            );
        }
    }
}

#[test]
fn a_spanning_style_establishes_a_context_even_without_a_multicol_ancestor() {
    for columns in ["auto", "1", "2"] {
        let css =
            format!("section{{columns:{columns}}}h2{{block-size:auto}}div{{margin-block:10px}}");
        let out = render(&css, "<h2><div></div></h2>");
        let h = &out.layout_dump.root.children[1].children[0].children[0];
        assert_eq!(h.rect.height, 40., "{columns}");
        assert_eq!(h.children[0].rect.y - h.rect.y, 10., "{columns}");
    }
}

#[test]
fn no_third_column_for_an_odd_number_of_indivisible_blocks() {
    for n in 1..=9 {
        let html = blocks(n);
        for body in [
            html.clone(),
            format!("{html}<h2></h2>"),
            format!("<h2></h2>{html}"),
        ] {
            let r = boxes(&render("", &body));
            let count = n.div_ceil(2);
            let start = usize::from(body.starts_with("<h2>"));
            for (i, item) in r[start..start + n].iter().enumerate() {
                assert_eq!(
                    *item,
                    [
                        (i / count) as f64 * 110.,
                        (start + i % count) as f64 * 20.,
                        100.,
                        20.
                    ],
                    "{n} {i}"
                );
            }
        }
    }
    // 一个完整栏仍放不下时，定高约束优先，避免断开的块也可以拆分。
    let out = render("section{height:15px}", "<div></div>");
    let parts = &out.layout_dump.root.children[1].children[0].children[0].fragments;
    assert_eq!(
        parts.iter().map(|r| r.height).collect::<Vec<_>>(),
        [15., 5.]
    );
}

#[test]
fn a_vertical_sequential_line_receives_the_space_left_after_spanning() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for dir in ["ltr", "rtl"] {
            let css=format!("section{{writing-mode:{mode};direction:{dir};height:210px;width:100px;column-fill:auto}}");
            let html = format!("{}<h2></h2>{}", blocks(4), blocks(4));
            let rects = boxes(&render(&css, &html));
            assert_eq!(rects.len(), 9);
            for (i, &rect) in rects.iter().enumerate() {
                let (start, rank) = if i == 4 {
                    (40., 0)
                } else {
                    let n = if i < 4 { i } else { i - 5 };
                    ((n % 2) as f64 * 20. + if i < 4 { 0. } else { 60. }, n / 2)
                };
                let x = if mode == "vertical-rl" {
                    80. - start
                } else {
                    start
                };
                let y = if i == 4 {
                    0.
                } else if dir == "ltr" {
                    rank as f64 * 110.
                } else {
                    (1 - rank) as f64 * 110.
                };
                assert_eq!(
                    rect,
                    [x, y, 20., if i == 4 { 210. } else { 100. }],
                    "{mode} {dir} {i}"
                );
            }
        }
    }
}

#[test]
fn a_mixed_run_forms_anonymous_blocks_inside_each_column_line() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let css="@font-face{font-family:T;src:url(assets/ahem.woff)}section{font:10px/20px T;word-break:break-all;orphans:1;widows:1;text-wrap-style:stable}";
    let run = format!("{}<div></div>{}", "X".repeat(20), "Y".repeat(10));
    for wrappers in [
        "",
        "<article>",
        "<article style='display:contents'>",
        "<article><main style='display:contents'>",
    ] {
        let end = match wrappers {
            "" => "",
            s if s.contains("<main") => "</main></article>",
            _ => "</article>",
        };
        let body = format!("{wrappers}{run}<h2></h2>{run}{end}");
        let html = source(css, &body);
        let a = render_html(&html, &path, &options()).unwrap();
        let b = render_html_paged(&html, &path, &options(), &PageOptions::default()).unwrap();
        for out in [&a, &b.output] {
            let mut root = &out.layout_dump.root.children[1].children[0];
            assert_eq!(root.rect.height, 100., "{wrappers}");
            while root.children.len() == 1 {
                root = &root.children[0];
            }
            assert_eq!(root.children.len(), 3, "{wrappers}");
            let rects = root
                .children
                .iter()
                .map(|c| [c.rect.x, c.rect.y, c.rect.width, c.rect.height])
                .collect::<Vec<_>>();
            assert_eq!(
                rects,
                [
                    [110., 0., 100., 20.],
                    [0., 40., 210., 20.],
                    [110., 60., 100., 20.]
                ],
                "{wrappers}"
            );
            assert_eq!(root.texts.len(), 4);
            for (i, t) in root.texts.iter().enumerate() {
                let len = if i % 2 == 0 { 20 } else { 10 };
                assert_eq!(t.clusters.len(), len);
                for (n, c) in t.clusters.iter().enumerate() {
                    assert_eq!(c.rects.len(), 1);
                    let r = c.rects[0];
                    assert_eq!(r.x, (n % 10) as f64 * 10. + (i % 2) as f64 * 110.);
                    assert!((r.y - ((i / 2) * 60 + (i % 2 + n / 10) * 20) as f64).abs() < 10.);
                }
            }
        }
        assert_eq!(b.pages.len(), 1);
    }
}

#[test]
fn only_collapsible_space_keeps_spanners_adjacent() {
    for (extra, space, height) in [
        ("", " \n ", 0.),
        ("", "<main style='display:contents'> \n </main>", 0.),
        ("", "<main hidden></main>", 0.),
        (
            "",
            "<main style='display:contents'><i style='position:absolute'></i></main>",
            0.,
        ),
        ("", "&#160;", 20.),
        ("", "&#12288;", 20.),
        ("white-space:pre-line", "\n", 20.),
        ("white-space:pre-line;orphans:1;widows:1", "\n\n", 20.),
        ("white-space:pre-line;orphans:1;widows:1", "\n\n\n\n", 40.),
        ("white-space:pre-wrap", " ", 20.),
        ("white-space:pre", "\t", 20.),
        ("white-space:break-spaces", " ", 20.),
    ] {
        let css = format!("section{{font:10px/20px serif;{extra}}}h2{{margin:10px 0 15px}}");
        let body = format!("<h2></h2>{space}<h2></h2>");
        let out = render(&css, &body);
        let r = boxes(&out);
        let y = if height == 0. { 45. } else { 55. + height };
        assert_eq!(r[0], [0., 10., 210., 20.], "{extra} {space:?}");
        assert_eq!(*r.last().unwrap(), [0., y, 210., 20.], "{extra} {space:?}");
        assert_eq!(
            out.layout_dump.root.children[1].children[0].rect.height,
            y + 35.,
            "{extra} {space:?}"
        );
    }
}

#[test]
fn inline_runs_join_through_both_edges_of_contents() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let css="@font-face{font-family:T;src:url(assets/ahem.woff)}section{font:10px/20px T;word-break:break-all;orphans:1;widows:1}";
    let body="AAA<article style='display:contents' lang='nl'>BBBBBBB<div></div><main style='display:contents'>CCCCC</main></article>DDDDD<h2></h2>";
    let html = source(css, body);
    for out in [
        render_html(&html, &path, &options()).unwrap(),
        render_html_paged(&html, &path, &options(), &PageOptions::default())
            .unwrap()
            .output,
    ] {
        let root = &out.layout_dump.root.children[1].children[0];
        assert_eq!(root.rect.height, 60.);
        let art = &root.children[0];
        assert_eq!(art.rect.width, 0.);
        assert_eq!(art.children[0].rect.y, 20.);
        let texts = [
            &root.texts[0],
            &art.texts[0],
            &art.children[1].texts[0],
            &root.texts[1],
        ];
        for (i, (t, x)) in texts.iter().zip([0., 30., 110., 160.]).enumerate() {
            assert_eq!(t.clusters[0].rects[0].x, x, "{i}");
            assert_eq!(t.clusters[0].rects[0].y, texts[0].clusters[0].rects[0].y);
        }
        assert_eq!(root.children[1].rect.y, 40.);
    }
}

#[test]
fn vertical_spanners_contain_both_child_margins_with_propagated_writing_mode() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for columns in ["auto", "1", "2"] {
            let css = format!(
                "body{{writing-mode:{mode};height:210px}}section{{columns:{columns}}}h2{{block-size:auto}}div{{margin-block:7px 13px}}"
            );
            let out = render(&css, "<h2><div></div></h2>");
            let h = &out.layout_dump.root.children[1].children[0].children[0];
            assert_eq!(h.rect.width, 40., "{mode} {columns}");
            let left = if mode == "vertical-rl" { 13. } else { 7. };
            assert_eq!(h.children[0].rect.x - h.rect.x, left, "{mode} {columns}");
        }
    }
}
