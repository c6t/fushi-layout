//! CSS Multi-column Layout 1 §4。分栏线只占墨迹，不改变栏盒或命中。
//! 连续布局检查完整像素集合，分页检查各个页盒中的绘制命令。
use fl_engine::{
    display_list::DisplayItem,
    dom::DomTree,
    layout::LayoutOutput,
    paged::PageOptions,
    pipeline::{render_frame, Axes},
    rasterize, render_html_paged,
    script_layout::EngineLayout,
    style::MatrixInjection,
    RenderOptions,
};
use fl_script::{LayoutProvider, ScriptConfig, ScriptSession};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/column-rules.html".into(),
        viewport_width: 320.,
        viewport_height: 320.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
    }
}
fn source(css: &str, body: &str) -> String {
    format!("<!doctype html><style>body{{margin:0;background:white}}section{{inline-size:210px;columns:2;column-gap:10px;column-rule:4px solid red}}div{{block-size:20px;break-inside:avoid}}h2{{column-span:all;margin:0;block-size:20px}}{css}</style><body><section id=s>{body}</section></body>")
}
fn blocks(n: usize) -> String {
    "<div></div>".repeat(n)
}
fn run(html: &str) -> (LayoutOutput, tiny_skia::Pixmap) {
    let (out, fonts, frame) = render_frame(
        DomTree::parse(html),
        Path::new("."),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    (out, rasterize(&frame, &fonts).unwrap())
}
fn render(css: &str, body: &str) -> tiny_skia::Pixmap {
    run(&source(css, body)).1
}

fn expect_red(p: &tiny_skia::Pixmap, expected: &[[u32; 4]]) {
    let mut red = vec![false; (p.width() * p.height()) as usize];
    for &[x, y, w, h] in expected {
        for j in y..(y + h).min(p.height()) {
            for i in x..(x + w).min(p.width()) {
                red[(j * p.width() + i) as usize] = true;
            }
        }
    }
    for (i, (v, r)) in p.pixels().iter().zip(red).enumerate() {
        assert_eq!(
            [v.red(), v.green(), v.blue(), v.alpha()] == [255, 0, 0, 255],
            r,
            "({},{}) {v:?} {expected:?}",
            i as u32 % p.width(),
            i as u32 / p.width()
        );
    }
}

#[test]
fn centered_on_the_gap_between_occupied_columns_only() {
    for dir in ["ltr", "rtl"] {
        let css = format!(
            "section{{columns:3;inline-size:320px;column-fill:auto;height:40px;direction:{dir}}}"
        );
        for n in 0..=6 {
            let mut expected = Vec::new();
            if n > 2 {
                expected.push([if dir == "ltr" { 103 } else { 213 }, 0, 4, 40]);
            }
            if n > 4 {
                expected.push([if dir == "ltr" { 213 } else { 103 }, 0, 4, 40]);
            }
            expect_red(&render(&css, &blocks(n)), &expected);
        }
    }
}

#[test]
fn rules_reach_both_content_edges_and_do_not_change_geometry() {
    let body = blocks(3);
    let css = "section{border:2px solid black;padding:5px 8px;column-rule-width:16px}";
    let (a, p) = run(&source(css, &body));
    let (b, _) = run(&source(&format!("{css}section{{column-rule:none}}"), &body));
    assert_eq!(a.layout_dump.root, b.layout_dump.root);
    expect_red(&p, &[[107, 7, 16, 40]]);
}

#[test]
fn spans_interrupt_rules_and_restart_at_the_new_line() {
    let body = format!("{}<h2></h2>{}<h2></h2>{}", blocks(4), blocks(2), blocks(1));
    expect_red(&render("", &body), &[[103, 0, 4, 40], [103, 60, 4, 20]]);
    for mode in ["vertical-rl", "vertical-lr"] {
        let css = format!("section{{writing-mode:{mode}}}");
        let expected = if mode == "vertical-lr" {
            [[0, 103, 40, 4], [60, 103, 20, 4]]
        } else {
            [[80, 103, 40, 4], [40, 103, 20, 4]]
        };
        expect_red(&render(&css, &body), &expected);
    }
}

#[test]
fn child_backgrounds_cover_the_overlapping_parts_of_wide_rules() {
    let css = "section{column-rule-width:30px;background:green}div{background:blue}";
    expect_red(&render(css, &blocks(4)), &[[100, 0, 10, 40]]);
}

#[test]
fn sequential_overflow_columns_and_split_empty_boxes_are_occupied() {
    let css = "section{height:40px;column-fill:auto}";
    expect_red(
        &render(css, &blocks(5)),
        &[[103, 0, 4, 40], [213, 0, 4, 40]],
    );
    expect_red(
        &render(css, "<div style='height:100px;break-inside:auto'></div>"),
        &[[103, 0, 4, 40], [213, 0, 4, 40]],
    );
}

#[test]
fn avoids_both_artificial_rules_and_artificial_columns() {
    for extra in [
        "column-rule-style:none",
        "column-rule:hidden",
        "column-rule-width:0",
        "visibility:hidden",
        "columns:auto",
    ] {
        expect_red(&render(&format!("section{{{extra}}}"), &blocks(4)), &[]);
    }
    let html = source("", "<div style='height:40px'></div>");
    expect_red(&run(&html).1, &[]);
}

#[test]
fn currentcolor_resolves_after_cascade_and_follows_explicit_inheritance() {
    let css =
        "body{column-rule:solid currentColor 4px;color:blue}section{column-rule:inherit;color:red}";
    expect_red(&render(css, &blocks(2)), &[[103, 0, 4, 20]]);
    let css="section{-webkit-column-rule:solid 0.25em;color:red;font-size:16px;column-rule:5px 8px dotted blue}";
    expect_red(&render(css, &blocks(2)), &[[103, 0, 4, 20]]);
}

#[test]
fn scrolling_and_visual_transforms_move_rule_with_content() {
    let html = source(
        "section{column-fill:auto;height:40px;overflow:hidden}",
        &blocks(6),
    )
    .replace(
        "id=s",
        &format!(
            "id=s {}='30 0'",
            fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR)
        ),
    );
    let (out, p) = run(&html);
    assert!(out
        .script_geometry
        .scroll_offsets
        .values()
        .any(|o| *o == [30., 0.]));
    expect_red(&p, &[[73, 0, 4, 40], [183, 0, 4, 40]]);
    let css = "section{transform-origin:0 0;transform:translate(20px, 10px) scale(.5, 2)}";
    // 先按布局区间 [103,107) 缩放再平移，得到 [71.5,73.5)。
    // 两边各覆盖半个像素，不能把变换后的左边界先取整。
    let p = render(css, &blocks(4));
    for y in 0..p.height() {
        for x in 0..p.width() {
            let side = match (x, y) {
                (72, 10..=89) => 0,
                (71 | 73, 10..=89) => 127,
                _ => 255,
            };
            let v = p.pixel(x, y).unwrap();
            assert_eq!(
                [v.red(), v.green(), v.blue(), v.alpha()],
                [255, side, side, 255],
                "{x},{y}"
            );
        }
    }
}

fn paged(css: &str, body: &str) -> Vec<[f64; 4]> {
    let html = source(&format!("@page{{size:210px 60px;margin:0}}{css}"), body);
    let out =
        render_html_paged(&html, Path::new("."), &options(), &PageOptions::default()).unwrap();
    out.output
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::BorderRect { rect, color, .. } | DisplayItem::FillRect { rect, color }
                if *color == [255, 0, 0, 255] =>
            {
                Some([rect.x, rect.y, rect.width, rect.height])
            }
            _ => None,
        })
        .collect()
}

#[test]
fn page_fragments_start_and_stop_rules_independently() {
    assert_eq!(
        paged("", &blocks(8)),
        [[103., 0., 4., 60.], [313., 0., 4., 20.]]
    );
    assert_eq!(
        paged("section{column-fill:auto}", &blocks(8)),
        [[103., 0., 4., 60.]]
    );
    let body = format!("{}<h2></h2>{}", blocks(4), blocks(8));
    assert_eq!(
        paged("", &body),
        [
            [103., 0., 4., 40.],
            [313., 0., 4., 60.],
            [523., 0., 4., 20.]
        ]
    );
}

#[test]
fn rule_width_style_and_color_roundtrip_without_expanding_the_gap() {
    let mut sess = ScriptSession::new(
        &source("section{color:blue}", &blocks(4)),
        ScriptConfig {
            layout_provider: Some(Arc::new(EngineLayout::new(PathBuf::from("."), options()))
                as Arc<dyn LayoutProvider>),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let out=sess.eval_script(r#"
        const s=document.getElementById('s'), c=getComputedStyle(s);
        function read(){return [c.columnRuleWidth,c.columnRuleStyle,c.columnRuleColor,c.columnGap].join('/')}
        const r=[read()];
        for (let v of ['column-rule:dashed','column-rule:6px hidden','column-rule-width:thick;column-rule-style:double',
            'column-rule:var(--bad,solid 2px);column-rule-color:#f00','column-rule:solid 7px red;column-rule:var(--missing)',
            '-webkit-column-rule:1px dotted red;column-rule:2px 5px solid blue']) {s.style.cssText=v;r.push(read())}
        r.join('|')
    "#).unwrap();
    assert_eq!(out,concat!("4px/solid/rgb(255, 0, 0)/10px|3px/dashed/rgb(0, 0, 255)/10px|0px/hidden/rgb(0, 0, 255)/10px|",
        "5px/double/rgb(255, 0, 0)/10px|2px/solid/rgb(255, 0, 0)/10px|0px/none/rgb(0, 0, 255)/10px|1px/dotted/rgb(255, 0, 0)/10px"));
}

#[test]
fn all_line_styles_match_independent_border_strokes() {
    for (line, used) in [
        ("dotted", "dotted"),
        ("dashed", "dashed"),
        ("double", "double"),
        ("solid", "solid"),
        ("ridge", "ridge"),
        ("groove", "groove"),
        ("inset", "ridge"),
        ("outset", "groove"),
    ] {
        let css = format!("section{{column-rule:6px {line} rgb(140 70 100 / .6)}}");
        let actual = render(&css, &blocks(10));
        let html=format!("<!doctype html><body style='margin:0;background:white'><div style='margin-left:102px;height:100px;width:0;border-left:6px {used} rgb(140 70 100 / .6)'></div></body>");
        let expected = run(&html).1;
        assert!(actual.data() == expected.data(), "{line} 的像素不同");
        assert!(
            actual.pixels().iter().any(|p| p.green() < 250),
            "{line} 没有墨迹"
        );
    }
}

#[test]
fn device_pixel_width_snapping_precedes_centering() {
    for (dpr, width, px) in [
        (1., 0.2, 1),
        (1., 1.9, 1),
        (2., 0.2, 1),
        (2., 1.9, 3),
        (3., 0.9, 2),
        (2., 0., 0),
    ] {
        let css = format!("section{{column-rule-width:{width}px}}");
        let html = source(&css, &blocks(4));
        let opts = RenderOptions {
            device_pixel_ratio: dpr,
            ..options()
        };
        let (out, fonts, frame) = render_frame(
            DomTree::parse(&html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        let pixels = rasterize(&frame, &fonts).unwrap();
        let x = (105. * dpr - px as f64 / 2.).round() as u32;
        expect_red(&pixels, &[[x, 0, px, (40. * dpr) as u32]]);
        let node = &out.layout_dump.root.children[1].children[0];
        assert_eq!(node.rect.width, 210.);
        let snap = EngineLayout::new(PathBuf::from("."), opts)
            .layout(&html)
            .unwrap();
        let s = &snap.elements["1/0"].style;
        let actual = s["column-rule-width"]
            .trim_end_matches("px")
            .parse::<f64>()
            .unwrap();
        assert!(
            (actual * dpr - px as f64).abs() < 0.0001,
            "{dpr} {width} {s:?}"
        );
    }
}

#[test]
fn aliases_layers_and_invalid_computed_values_do_not_resurrect_lower_rules() {
    for raw in ["revert-layer", "var(--absent,revert-layer)"] {
        let css=format!("@layer lower{{section{{column-rule:4px red solid}}}}@layer upper{{section{{column-rule:green dashed 7px;-webkit-column-rule:{raw}}}}}");
        let html = source(&css, &blocks(4)).replace("column-rule:4px solid red", "");
        expect_red(&run(&html).1, &[[103, 0, 4, 40]]);
    }
    for decl in [
        "column-rule:var(--absent)",
        "--bad:4px 2px;column-rule:var(--bad)",
        "column-rule:revert",
        "column-rule-style:var(--missing)",
    ] {
        expect_red(&render(&format!("section{{{decl}}}"), &blocks(4)), &[]);
    }
    let css="section{color:red;column-rule:7px solid green;column-rule-width:4px!important;column-rule:1px currentColor solid}";
    expect_red(&render(css, &blocks(4)), &[[103, 0, 4, 40]]);
}

#[test]
fn queries_validate_every_component_including_duplicates_and_units() {
    let css="section{column-rule:none}@supports (column-rule:0.25em solid currentColor){section{-webkit-column-rule:4px solid red}}";
    for invalid in [
        "solid dashed",
        "5px 8px",
        "red green",
        "4%",
        "-2px red",
        "nonesuch",
        "solid 7abc",
        "revert red",
    ] {
        let combined =
            format!("{css}@supports (column-rule:{invalid}){{section{{column-rule:none}}}}");
        expect_red(&render(&combined, &blocks(2)), &[[103, 0, 4, 20]]);
    }
}

#[test]
fn zero_gap_and_nested_rule_sets_obey_their_own_geometry() {
    expect_red(
        &render("section{columns:2;column-gap:0}", &blocks(4)),
        &[[103, 0, 4, 40]],
    );
    let css = "article{column-count:2;column-gap:8px;column-rule:2px solid red;break-inside:avoid}";
    let body = format!("<article>{}</article>", blocks(4)).repeat(2);
    expect_red(
        &render(css, &body),
        &[[49, 0, 2, 40], [103, 0, 4, 40], [159, 0, 2, 40]],
    );
}

#[test]
fn decorates_text_lines_and_real_float_occupancy() {
    let text = "section{font:10px/20px serif;orphans:1;widows:1}";
    expect_red(&render(text, "a<br>b<br>c<br>d"), &[[103, 0, 4, 40]]);
    expect_red(
        &render(
            "section{height:40px;column-fill:auto}div{float:left;width:100px}",
            &blocks(4),
        ),
        &[[103, 0, 4, 40]],
    );
}

#[test]
fn alternating_page_widths_recompute_the_used_column_gap_and_center() {
    let css =
        "@page:left{size:170px 40px}section{column-fill:auto;inline-size:auto;column-gap:10%}";
    assert_eq!(
        paged(css, &blocks(16)),
        [
            [103., 0., 4., 60.],
            [293., 0., 4., 40.],
            [483., 0., 4., 60.]
        ]
    );
}
#[test]
fn repeated_decoration_shortens_each_rule_to_its_content_box() {
    let css = "section{column-fill:auto;box-decoration-break:clone;border:2px solid;padding:8px}";
    assert_eq!(
        paged(css, &blocks(8)),
        [[113., 10., 4., 40.], [323., 10., 4., 40.]]
    );
}
#[test]
fn a_forced_page_break_does_not_draw_in_a_gap_between_rows() {
    let css = "section{column-fill:auto}div:nth-child(3){break-before:page}";
    assert_eq!(paged(css, &blocks(8)), [[313., 0., 4., 60.]]);
}
#[test]
fn sideways_inline_progression_places_both_first_column_and_gap() {
    for (mode, dir, bottom) in [
        ("sideways-lr", "ltr", true),
        ("sideways-lr", "rtl", false),
        ("sideways-rl", "ltr", false),
        ("vertical-rl", "rtl", true),
    ] {
        let css=format!("section{{writing-mode:{mode};direction:{dir};columns:3;inline-size:320px;block-size:40px;column-fill:auto}}");
        let (out, p) = run(&source(&css, &blocks(4)));
        let children = &out.layout_dump.root.children[1].children[0].children;
        assert_eq!(
            [children[0].rect.y, children[2].rect.y],
            [if bottom { 220. } else { 0. }, 110.],
            "{mode} {dir}"
        );
        expect_red(&p, &[[0, if bottom { 213 } else { 103 }, 40, 4]]);
    }
}
#[test]
fn relative_and_math_widths_are_validated_before_the_real_units_are_known() {
    for width in ["1.25cqw", "calc(1cqi + 0.8px)", "calc(1ch - 0.25em)"] {
        let css=format!("section{{font-size:16px;column-rule:none}}@supports (column-rule:{width} solid){{section{{column-rule:{width} solid red}}}}");
        expect_red(&render(&css, &blocks(4)), &[[103, 0, 4, 40]]);
    }
}
#[test]
fn negative_scale_mirrors_the_gap_without_losing_the_stroke() {
    let css="section{column-fill:auto;columns:3;inline-size:320px;block-size:40px;transform:scaleX(-1)}";
    expect_red(&render(css, &blocks(4)), &[[213, 0, 4, 40]]);
}
#[test]
fn inheritance_of_hidden_width_does_not_resurrect_the_specified_width() {
    let css = "body{column-rule:4px none red}section{column-rule:inherit;column-rule-style:solid}";
    expect_red(&render(css, &blocks(4)), &[]);
}

#[test]
fn gutters_are_outside_the_available_inline_size() {
    for (direction, first, x) in [("ltr", 0., 103), ("rtl", 125., 118)] {
        let css=format!("section{{inline-size:225px;overflow:hidden;scrollbar-gutter:stable;direction:{direction}}}");
        let (out, p) = run(&source(&css, &blocks(4)));
        let r = out.layout_dump.root.children[1].children[0].children[0].rect;
        assert_eq!([r.x, r.width], [first, 100.], "{direction}");
        expect_red(&p, &[[x, 0, 4, 40]]);
    }
    let css="section{overflow:hidden;scrollbar-gutter:stable both-edges;writing-mode:vertical-rl;inline-size:240px}";
    let (out, p) = run(&source(css, &blocks(4)));
    let r = out.layout_dump.root.children[1].children[0].children[0].rect;
    assert_eq!([r.y, r.height], [15., 100.]);
    expect_red(&p, &[[0, 118, 40, 4]]);
}
