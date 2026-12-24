//! CSS Fragmentation 3 §2.2、CSS Multi-column Layout 1 §7.1 / §8.2。
//! 同一页内按行内轴推进，换页后回到页面区域的首栏。
use fl_engine::{
    paged::{PageOptions, PagedOutput},
    render_html_paged,
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/paged.html".into(),
        viewport_width: 200.,
        viewport_height: 100.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

fn pages(css: &str, body: &str) -> PagedOutput {
    let html=format!("<!doctype html><style>body{{margin:0}}section{{columns:2;column-gap:0}}div{{height:20px;break-inside:avoid}}{css}</style><body>{body}");
    render_html_paged(&html, Path::new("."), &options(), &PageOptions::default()).unwrap()
}

fn blocks(count: usize) -> String {
    format!("<section>{}</section>", "<div></div>".repeat(count))
}

fn positions(out: &PagedOutput) -> Vec<(f64, f64)> {
    out.output.layout_dump.root.children[1].children[0]
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect()
}

#[test]
fn last_row_balances_earlier_pages_fill_and_auto_stays_sequential() {
    let body = blocks(14);
    let out = pages("", &body);
    assert_eq!(out.pages.len(), 2);
    let p = positions(&out);
    assert_eq!(p.len(), 14);
    for (i, point) in p[..10].iter().enumerate() {
        assert_eq!(*point, ((i / 5 * 100) as f64, (i % 5 * 20) as f64));
    }
    assert_eq!(p[10..], [(200., 0.), (200., 20.), (300., 0.), (300., 20.)]);
    let section = &out.output.layout_dump.root.children[1].children[0];
    assert_eq!(section.fragments.len(), 2);
    assert_eq!(section.fragments[0].height, 100.);
    assert_eq!(section.fragments[1].height, 40.);
    let out = pages("section{column-fill:auto}", &body);
    assert_eq!(
        &positions(&out)[10..],
        &[(200., 0.), (200., 20.), (200., 40.), (200., 60.)]
    );
}

#[test]
fn forced_column_and_page_choose_different_destinations() {
    let out=pages("section{column-fill:auto}div:nth-child(2),div:nth-child(3){break-before:column}div:nth-child(4){break-before:page}",&blocks(5));
    assert_eq!(out.pages.len(), 3);
    assert_eq!(
        positions(&out),
        [(0., 0.), (100., 0.), (200., 0.), (400., 0.), (400., 20.)]
    );
}

#[test]
fn only_remaining_space_on_first_page_and_following_sibling_uses_last_row() {
    let body = format!(
        "<header style='height:40px'></header>{}<footer style='height:10px'></footer>",
        blocks(9)
    );
    let out = pages("", &body);
    assert_eq!(out.pages.len(), 2);
    let children = &out.output.layout_dump.root.children[1].children;
    let p = &children[1].children;
    assert_eq!((p[0].rect.x, p[0].rect.y), (0., 40.));
    assert_eq!((p[3].rect.x, p[3].rect.y), (100., 40.));
    assert_eq!((p[6].rect.x, p[6].rect.y), (200., 0.));
    assert_eq!((children[2].rect.x, children[2].rect.y), (200., 40.));
}

#[test]
fn rtl_resets_to_inline_start_on_leftward_pages() {
    let out = pages("html{direction:rtl}section{column-fill:auto}", &blocks(12));
    assert_eq!(out.pages.len(), 2);
    let p = positions(&out);
    assert!(out.pages[1].page_area.x < out.pages[0].page_area.x);
    assert_eq!(p[0], (out.pages[0].page_area.x + 100., 0.));
    assert_eq!(p[5], (out.pages[0].page_area.x, 0.));
    assert_eq!(p[10], (out.pages[1].page_area.x + 100., 0.));
}

#[test]
fn vertical_pages_always_restart_at_the_first_column() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let css = format!(
            "html{{writing-mode:{mode}}}section{{column-fill:auto}}div{{height:auto;width:40px}}"
        );
        let out = pages(&css, &blocks(13));
        assert_eq!(out.pages.len(), 2, "{mode}");
        let p = positions(&out);
        let first = if mode == "vertical-rl" { 160. } else { 0. };
        assert_eq!(p[0], (out.pages[0].page_area.x + first, 0.));
        assert_eq!(p[5], (out.pages[0].page_area.x + first, 50.));
        assert_eq!(p[10], (out.pages[1].page_area.x + first, 0.));
    }
}

#[test]
fn only_a_row_boundary_is_a_page_or_spread_break_for_hyphens() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    for (prefix, at, edge) in [
        ("", 6, 60.),
        ("zzzzz yyyyy ", 18, 120.),
        ("zzzzz yyyyy wwwww vvvvv ttttt sssss ", 42, 240.),
    ] {
        for rule in ["none", "column", "page", "spread", "always"] {
            let html=format!("<!doctype html><style>@font-face{{font-family:T;src:url(assets/ahem.woff)}}@page{{size:120px 40px;margin:0}}body{{margin:0;columns:2;column-gap:0;column-fill:auto;font:10px/20px T;orphans:1;widows:1;text-wrap-style:stable;hyphenate-limit-last:{rule}}}</style><body>{prefix}aaaaa bbbb&shy;cccc ddddd eeeee</body>");
            let out = render_html_paged(&html, &base, &options(), &PageOptions::default()).unwrap();
            let rect = out.output.layout_dump.root.children[1].texts[0].clusters[at].rects[0];
            let avoid = matches!(rule, "always" | "column")
                || rule == "page" && edge >= 120.
                || rule == "spread" && edge == 120.;
            assert_eq!(rect.x >= edge, avoid, "{rule} 栏尾 {edge}，实际 {rect:?}");
        }
    }
}

#[test]
fn a_new_page_width_reflows_columns_from_the_correct_first_block() {
    let css = "@page{size:200px 100px}@page:left{size:160px 80px}section{column-fill:auto}";
    let out = pages(css, &blocks(22));
    assert_eq!(out.pages.len(), 3);
    let p = positions(&out);
    assert_eq!(p[9], (100., 80.));
    assert_eq!(p[10], (200., 0.));
    assert_eq!(p[14], (280., 0.));
    assert_eq!(p[18], (360., 0.));
    for (i, block) in out.output.layout_dump.root.children[1].children[0]
        .children
        .iter()
        .enumerate()
    {
        assert_eq!(
            block.rect.width,
            if (10..18).contains(&i) { 80. } else { 100. },
            "块 {i}"
        );
    }
}

#[test]
fn balance_all_redistributes_only_within_each_forced_page() {
    let css = "div:nth-child(4){break-before:page}";
    let body = blocks(6);
    let normal = pages(css, &body);
    assert_eq!(
        positions(&normal),
        [
            (0., 0.),
            (0., 20.),
            (0., 40.),
            (200., 0.),
            (200., 20.),
            (300., 0.)
        ]
    );
    let all = pages(&format!("{css}section{{column-fill:balance-all}}"), &body);
    assert_eq!(
        positions(&all),
        [
            (0., 0.),
            (0., 20.),
            (100., 0.),
            (200., 0.),
            (200., 20.),
            (300., 0.)
        ]
    );
}

#[test]
fn nested_columns_consume_outer_columns_before_the_next_page() {
    let html = format!("<section>{}</section>", blocks(23));
    let out = pages("section{column-fill:auto}", &html);
    assert_eq!(out.pages.len(), 2);
    let inner = &out.output.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(inner.children.len(), 23);
    for (i, c) in inner.children.iter().enumerate() {
        assert_eq!(
            (c.rect.x, c.rect.y),
            ((i / 5 * 50) as f64, (i % 5 * 20) as f64),
            "块 {i}"
        );
    }
}

#[test]
fn repeating_decoration_reserves_the_correct_space_on_every_page() {
    let out = pages(
        "section{box-decoration-break:clone;padding:10px 0;column-fill:auto}",
        &blocks(17),
    );
    assert_eq!(out.pages.len(), 3);
    for (i, (x, y)) in positions(&out).iter().enumerate() {
        assert_eq!(
            (*x, *y),
            ((i / 4 * 100) as f64, (i % 4 * 20 + 10) as f64),
            "块 {i}"
        );
    }
    let section = &out.output.layout_dump.root.children[1].children[0];
    assert_eq!(
        section
            .fragments
            .iter()
            .map(|f| f.height)
            .collect::<Vec<_>>(),
        [100., 100., 40.]
    );
}

#[test]
fn definite_block_size_can_cross_a_page_boundary() {
    let out = pages("section{height:160px;column-fill:auto}", &blocks(16));
    assert_eq!(out.pages.len(), 2);
    assert_eq!(
        &positions(&out)[10..],
        &[
            (200., 0.),
            (200., 20.),
            (200., 40.),
            (300., 0.),
            (300., 20.),
            (300., 40.)
        ]
    );
    let section = &out.output.layout_dump.root.children[1].children[0];
    assert_eq!(
        section
            .fragments
            .iter()
            .map(|f| f.height)
            .collect::<Vec<_>>(),
        [100., 60.]
    );
}

#[test]
fn constrained_block_size_keeps_inline_overflow_columns() {
    for rule in ["height:40px", "max-height:40px"] {
        let out = pages(&format!("section{{{rule};column-fill:auto}}"), &blocks(6));
        assert_eq!(out.pages.len(), 1);
        assert_eq!(
            positions(&out),
            [
                (0., 0.),
                (0., 20.),
                (100., 0.),
                (100., 20.),
                (200., 0.),
                (200., 20.)
            ],
            "{rule}"
        );
    }
}

#[test]
fn each_cluster_survives_alternating_page_widths_once() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let text = "abcdefghij".repeat(28);
    let html=format!("<!doctype html><style>@font-face{{font-family:T;src:url(assets/ahem.woff)}}@page{{size:200px 100px;margin:0}}@page:left{{size:160px 80px}}body{{margin:0}}section{{columns:2;column-gap:0;column-fill:auto;font:10px/20px T;orphans:1;widows:1;word-break:break-all;text-wrap-style:stable}}</style><body><section>{text}</section></body>");
    let out = render_html_paged(&html, &base, &options(), &PageOptions::default()).unwrap();
    assert_eq!(out.pages.len(), 4);
    let run = &out.output.layout_dump.root.children[1].children[0].texts[0];
    assert_eq!(
        run.clusters
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>(),
        text
    );
    let mut i = 0;
    for page in &out.pages {
        let rect = page.page_area;
        let columns = 2;
        let lines = (rect.height / 20.) as usize;
        let chars = (rect.width / 20.) as usize;
        for col in 0..columns {
            for line in 0..lines {
                for j in 0..chars {
                    if i >= text.len() {
                        break;
                    }
                    let boxes = &run.clusters[i].rects;
                    assert_eq!(boxes.len(), 1, "簇 {i}");
                    let r = boxes[0];
                    assert_eq!(r.x, rect.x + (col * chars + j) as f64 * 10., "簇 {i}");
                    assert!(
                        r.y >= rect.y + line as f64 * 20.
                            && r.y + r.height <= rect.y + (line + 1) as f64 * 20.,
                        "簇 {i} {r:?}"
                    );
                    i += 1;
                }
            }
        }
    }
    assert_eq!(i, text.len());
}

#[test]
fn inner_page_break_escapes_all_ordinary_column_boundaries() {
    let body = format!("<section>{}</section>", blocks(8));
    let out = pages(
        "section{column-fill:auto}div:nth-child(3){break-before:page}",
        &body,
    );
    assert_eq!(out.pages.len(), 2);
    let innermost = &out.output.layout_dump.root.children[1].children[0].children[0];
    let p: Vec<_> = innermost
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect();
    assert_eq!(&p[0..3], &[(0., 0.), (0., 20.), (200., 0.)]);
    assert_eq!(p[7], (250., 0.));
}

#[test]
fn a_fixed_size_extends_beyond_its_last_line_and_keeps_the_following_flow() {
    let out = pages(
        "section{height:250px;column-fill:auto}",
        &format!("{}<footer style='height:12px'></footer>", blocks(1)),
    );
    assert_eq!(out.pages.len(), 3);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(body.children[0].fragments.len(), 3);
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (400., 50.)
    );
}

#[test]
fn inherited_fill_and_named_page_boundaries_are_preserved() {
    let css="@page part{size:160px 100px}body{column-fill:auto}section{column-fill:inherit}div:nth-child(n+4){page:part}";
    let out = pages(css, &blocks(11));
    assert_eq!(out.pages.len(), 2);
    assert_eq!(out.pages[1].page_area.width, 160.);
    let p = positions(&out);
    assert_eq!(p[2], (0., 40.));
    assert_eq!(p[3], (200., 0.));
    assert_eq!(p[8], (280., 0.));
}

#[test]
fn page_values_propagate_through_the_edges_of_nested_columns() {
    let out=pages("header,footer{height:20px}div:first-child{break-before:page}div:last-child{break-after:page}",&format!("<header></header>{}<footer></footer>",blocks(2)));
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(out.pages.len(), 3);
    assert_eq!(body.children[0].rect.x, 0.);
    assert_eq!(body.children[1].rect.x, 200.);
    assert_eq!(body.children[2].rect.x, 400.);
}

#[test]
fn avoid_page_changes_the_last_column_only() {
    for i in [6, 11] {
        let css =
            format!("section{{column-fill:auto}}div:nth-child({i}){{break-before:avoid-page}}");
        let out = pages(&css, &blocks(13));
        let p = positions(&out);
        assert_eq!(p[4], (0., 80.));
        assert_eq!(p[5], (100., 0.));
        assert_eq!(
            p[9],
            if i == 11 { (200., 0.) } else { (100., 80.) },
            "边界 {i}"
        );
    }
}

#[test]
fn huge_declared_column_count_does_not_allocate_empty_columns() {
    let body = blocks(3);
    let out = pages(
        "section{column-count:1000000;column-fill:auto}div:nth-child(2){break-before:page}",
        &body,
    );
    assert_eq!(out.pages.len(), 2);
    assert_eq!(positions(&out), [(0., 0.), (200., 0.), (200., 20.)]);
}

#[test]
fn every_avoid_page_in_a_long_columns_flow_is_respected() {
    let out = pages(
        "section{column-fill:auto}div{height:50px}div:nth-child(3n+2){break-before:avoid-page}",
        &blocks(241),
    );
    let p = positions(&out);
    for i in 0..79 {
        assert_eq!(p[(i + 1) * 3], ((i + 1) as f64 * 200., 0.), "换页 {i}");
    }
}
