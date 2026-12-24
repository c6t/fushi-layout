//! 原生分页入口（新增 API，需 Maintainer 评审）：`@page` 的 size / margin、页面区域的碎片化、
//! 左右页、行内尺寸不同的页逐页重排。第 i 页的内容与页面区域等大的分栏容器第 i 栏只差
//! 同一个平移。
use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_engine::paged::{PageOptions, PageSide};
use fl_engine::{render_html_paged, style::MatrixInjection, RenderOptions};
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

fn paged(head: &str, body: &str, page: &PageOptions) -> fl_engine::paged::PagedOutput {
    let html = format!("<!doctype html><style>body{{margin:0}} {head}</style><body>{body}</body>");
    render_html_paged(&html, Path::new("."), &options(), page).unwrap()
}

/// 以确定的字体渲染回归语料的分页结果：把锁定字体表（是否已下载因机器而异，缺了就落到系统
/// 字体）换成随库提供的 Ahem（每字前进 = 字号），并固定 DirectWrite 的整数前进宽度。
fn corpus_paged(name: &str, width: f64, height: f64) -> fl_engine::paged::PagedOutput {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = std::fs::read_to_string(base.join(name)).unwrap();
    let link = r#"<link rel="stylesheet" href="../../../../conformance/fonts/fonts.css">"#;
    assert!(html.contains(link), "{name} 应引用锁定字体表");
    let html = html.replace(
        link,
        "<style>@font-face{font-family:Test;src:url(assets/ahem.woff)} :root{--fl-font-latin:Test}</style>",
    );
    let mut opts = options();
    opts.viewport_width = width;
    opts.viewport_height = height;
    with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html_paged(&html, &base, &opts, &PageOptions::default())
    })
    .unwrap()
}

#[test]
fn page_rule_size_and_margin_define_the_page_area() {
    let out = paged(
        "@page { size: 200px 100px; margin: 10px 20px }",
        &"<div style='height:30px'></div>".repeat(5),
        &PageOptions::default(),
    );
    // 只有高度的空块按块向尺寸拆开（Blink 的 consumed block size）：第三、第五个盒跨页，
    // 150px 的内容占满第 0 页的 80px，余下 70px 落在第 1 页。
    assert_eq!(out.pages.len(), 2);
    let area = out.pages[1].page_area;
    assert_eq!(
        (area.x, area.y, area.width, area.height),
        (220., 10., 160., 80.)
    );
    assert_eq!(out.pages[0].side, PageSide::Right);
    assert_eq!(out.pages[1].side, PageSide::Left);
    let body = &out.output.layout_dump.root.children[1];
    let p: Vec<_> = body.children.iter().map(|c| (c.rect.x, c.rect.y)).collect();
    // 跨页盒的矩形是各段的并集：第三个盒从第 0 页 y=70 到第 1 页 y=20，并集顶边取第 1 页的 10。
    assert_eq!(
        p,
        vec![(20., 10.), (20., 40.), (20., 10.), (220., 20.), (220., 50.)]
    );
}

#[test]
fn caller_margins_and_gap_override_the_page_rule() {
    let out = paged(
        "@page { margin: 30px }",
        // break-inside: avoid 让第二个盒整体移到下一页，便于读出页间距。
        &"<div style='height:60px;break-inside:avoid'></div>".repeat(2),
        &PageOptions::new()
            .with_page_gap(8.)
            .with_margin(Some([0., 0., 0., 0.])),
    );
    assert_eq!(out.pages.len(), 2);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (208., 0.)
    );
}

#[test]
fn side_breaks_insert_exactly_the_required_blank_pages() {
    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:page'></div><div style='height:10px;break-before:right'></div>",
        &PageOptions::default(),
    );
    // 第 0 页是右页；page 断到第 1 页（左页）；right 断到第 2 页（右页）。
    assert_eq!(out.pages.len(), 3);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(body.children[1].rect.x, 200.);
    assert_eq!(body.children[2].rect.x, 400.);

    // 两次右页之间补一个左页。空白页占据胶片带位置，但不生成正文或父盒装饰片段。
    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:right'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 3);
    assert_eq!(out.pages[1].side, PageSide::Left);
    assert_eq!(out.pages[2].side, PageSide::Right);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(body.children[1].rect.x, 400.);
    assert_eq!(body.fragment_rects().len(), 2);
    assert_eq!(body.fragment_rects()[1].x, 400.);
}

#[test]
fn column_values_do_not_force_page_breaks() {
    let out = paged(
        "",
        "<div style='height:10px'></div><div style='height:10px;break-before:column'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 1);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (0., 10.)
    );
}

#[test]
fn corpus_page_rule_document_paginates() {
    let out = corpus_paged("fragmentation-page-rule.html", 420., 300.);
    // 语料的 @page 把页盒定为 360×240、页边距 20px 30px；`@page :first` 把首页上边距改为 60px。
    let first = &out.pages[0];
    assert_eq!((first.page_box.width, first.page_box.height), (360., 240.));
    assert_eq!(
        (first.page_area.x, first.page_area.y, first.page_area.width),
        (30., 60., 300.)
    );
    assert_eq!(out.pages[1].page_area.y, 20.);
    assert!(out.pages.len() >= 3);
    // h2 的 break-before: right 只强制分页、不插空白页（Blink `IsForcedBreakValue`）：
    // 两个章节标题各自是新一页的第一个盒。
    let body = &out.output.layout_dump.root.children[1];
    let heading_pages: Vec<usize> = [2, 7]
        .iter()
        .map(|&i| {
            let x = body.children[i].rect.x;
            out.pages
                .iter()
                .position(|p| p.page_area.x <= x && x < p.page_area.x + p.page_area.width)
                .unwrap()
        })
        .collect();
    for (&i, &page) in [2, 7].iter().zip(&heading_pages) {
        let area = out.pages[page].page_area;
        assert_eq!(body.children[i].rect.y, area.y, "第 {i} 个盒应在页首");
    }
    assert!(heading_pages[0] >= 1 && heading_pages[1] > heading_pages[0]);
}

#[test]
fn page_selectors_give_each_page_its_own_area() {
    // :first 加大首页上边距，:left 把左页的版心右移；各页的块向尺寸与位置随之不同。
    let out = paged(
        "@page { size: 200px 100px; margin: 10px }
         @page :first { margin-top: 40px }
         @page :left { margin-left: 20px; margin-right: 0 }
         div { height: 25px; break-inside: avoid }",
        &"<div></div>".repeat(7),
        &PageOptions::default(),
    );
    let areas: Vec<_> = out
        .pages
        .iter()
        .map(|p| {
            (
                p.page_area.x,
                p.page_area.y,
                p.page_area.width,
                p.page_area.height,
            )
        })
        .collect();
    assert_eq!(
        areas,
        vec![
            (10., 40., 180., 50.),
            (220., 10., 180., 80.),
            (410., 10., 180., 80.)
        ]
    );
    let body = &out.output.layout_dump.root.children[1];
    let p: Vec<_> = body.children.iter().map(|c| (c.rect.x, c.rect.y)).collect();
    assert_eq!(
        p,
        vec![
            (10., 40.),
            (10., 65.),
            (220., 10.),
            (220., 35.),
            (220., 60.),
            (410., 10.),
            (410., 35.)
        ]
    );
}

#[test]
fn page_rules_cascade_by_specificity_before_source_order() {
    // Blink SpecificityForPage：:right（1）高于无选择器（0），即使后者出现在后面。
    let out = paged(
        "@page :right { margin-top: 1px } @page { margin-top: 2px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 1.);
    // :first（2）高于 :right（1）。
    let out = paged(
        "@page :first { margin-top: 3px } @page :right { margin-top: 1px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 3.);
    // 选择器非法时整条规则无效。
    let out = paged(
        "@page :nth(1) { margin-top: 9px }",
        "<div style='height:10px'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 0.);
}

#[test]
fn page_selector_lists_match_per_page_and_reject_invalid_members() {
    let two = "<div style='height:10px'></div><div style='height:10px;break-before:page'></div>";
    for (selector, expected) in [
        (":blank", [0., 0.]),
        (":first, :blank", [20., 0.]),
        (":left, :right", [20., 20.]),
        (":first:right", [20., 0.]),
        (":left:right", [0., 0.]),
        (":first, :unknown", [0., 0.]),
        (":right,", [0., 0.]),
        (",:left", [0., 0.]),
    ] {
        let head = format!("@page {selector} {{ margin-top: 20px }}");
        let out = paged(&head, two, &PageOptions::default());
        assert_eq!(
            out.pages.iter().map(|p| p.page_area.y).collect::<Vec<_>>(),
            expected,
            "{head}"
        );
    }
    // 单个伪类照常生效：第 1 页是左页，匹配 :left。
    let out = paged(
        "@page :left { margin-top: 20px }",
        two,
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].page_area.y, 0.);
    assert_eq!(out.pages[1].page_area.y, 20.);
}

#[test]
fn page_sides_follow_the_principal_writing_mode() {
    let out = paged(
        "@page { size: 100px 100px } @page :right { margin-top: 7px }
         html { writing-mode: vertical-rl } div { width: 30px }",
        "<div></div><div style='break-before:right'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 2);
    assert_eq!(out.pages[0].side, PageSide::Left);
    assert_eq!(out.pages[0].page_area.y, 0.);
    assert_eq!(out.pages[1].side, PageSide::Right);
    assert_eq!(out.pages[1].page_area.y, 7.);
    assert_eq!(out.pages[1].page_box.x, -100.);

    let out = paged(
        "@page { size: 100px 100px } @page :left { margin-top: 7px }
         html { direction: rtl }",
        "<div style='height:10px'></div><div style='height:10px;break-before:page'></div>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages[0].side, PageSide::Left);
    assert_eq!(out.pages[0].page_area.y, 7.);
    assert_eq!(out.pages[1].side, PageSide::Right);
    assert_eq!(out.pages[1].page_area.y, 0.);
}

#[test]
fn pages_with_a_different_inline_size_lay_out_blocks_again() {
    // 首页左边距 100px，页面区域宽 100；其后各页宽 200。Blink 逐页按页面区域排版：
    // 移到第 1 页的块按 200 的可用宽度求宽，而不是沿用首页的 100。
    let out = paged(
        "@page { size: 200px 100px } @page :first { margin-left: 100px }
         div { height: 60px; break-inside: avoid }",
        &"<div></div>".repeat(3),
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 3);
    assert_eq!(out.pages[0].page_area.width, 100.);
    assert_eq!(out.pages[1].page_area.width, 200.);
    let body = &out.output.layout_dump.root.children[1];
    let rects: Vec<_> = body
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y, c.rect.width))
        .collect();
    assert_eq!(
        rects,
        vec![(100., 0., 100.), (200., 0., 200.), (400., 0., 200.)]
    );
}

#[test]
fn paragraphs_resume_at_the_break_offset_with_the_new_width() {
    use fl_engine::display_list::DisplayItem;
    // Ahem 10px：每个字与空格都是 10px。首页宽 100，每行两个词；后面的页宽 200，每行四个词。
    // 首页 10 行放下前 20 个词，第 21 个词起在第 1 页按 200 重新断行：4、4、2 三行。
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let words = vec!["XXXX"; 30].join(" ");
    let html = format!(
        r#"<!doctype html><style>
      @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
      @page {{ size: 200px 100px }} @page :first {{ margin-left: 100px }}
      body {{ margin: 0; font-family: Test; font-size: 10px; line-height: 10px }}
    </style><div>{words}</div>"#
    );
    let out = render_html_paged(&html, &base, &options(), &PageOptions::default()).unwrap();
    assert_eq!(out.pages.len(), 2);
    let mut second = Vec::new();
    let mut first = Vec::new();
    for item in &out.output.display_list.items {
        if let DisplayItem::GlyphRun {
            glyphs, baseline_y, ..
        } = item
        {
            for g in glyphs {
                if g.x >= 200. {
                    second.push((g.x, *baseline_y));
                } else {
                    first.push((g.x, *baseline_y));
                }
            }
        }
    }
    let lines = |glyphs: &[(f64, f64)]| {
        let mut ys: Vec<f64> = glyphs.iter().map(|g| g.1).collect();
        ys.sort_by(f64::total_cmp);
        ys.dedup();
        ys.len()
    };
    assert_eq!(lines(&first), 10);
    assert_eq!(lines(&second), 3);
    // 第 1 页的行宽到 190（四个词），首页的行宽不超过 90。
    assert!(second.iter().any(|g| g.0 >= 200. + 150.));
    assert!(first.iter().all(|g| g.0 < 100. + 90.));
    // 每个字只画一次：30 个词共 120 个字形（空格不出字形或出零个可见字形）。
    let letters = first.len() + second.len();
    assert!(letters >= 120);
}

#[test]
fn named_pages_force_breaks_and_select_their_rules() {
    let out = paged(
        "@page wide { size: 300px 100px } section { page: wide }",
        "<div style='height:20px'></div><section style='height:20px'></section><div style='height:20px'></div>",
        &PageOptions::default(),
    );
    // 页名改变处强制分页（css-page-3 §4.2）；回到无名页时再分页一次。
    assert_eq!(out.pages.len(), 3);
    assert_eq!(out.pages[0].name, None);
    assert_eq!(out.pages[1].name.as_deref(), Some("wide"));
    assert_eq!(out.pages[2].name, None);
    assert_eq!(out.pages[1].page_box.width, 300.);
    assert_eq!(out.pages[2].page_box.x, 500.);
    let body = &out.output.layout_dump.root.children[1];
    assert_eq!(
        (body.children[1].rect.x, body.children[1].rect.y),
        (200., 0.)
    );
    assert_eq!(
        (body.children[2].rect.x, body.children[2].rect.y),
        (500., 0.)
    );
}

#[test]
fn root_with_vertical_body_paginates_as_a_whole() {
    // html 为初始的 horizontal-tb、body 为 vertical-rl：根元素按传播来的主书写模式（CSS Writing
    // Modes 3 §8）参与分页，不再被当作正交的不可分盒、只拆子盒。页面向左推进。
    let out = paged(
        "@page { size: 100px 100px } body { writing-mode: vertical-rl }
         div { width: 30px; break-inside: avoid }",
        &"<div></div>".repeat(5),
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 2);
    assert_eq!(out.pages[0].side, PageSide::Left);
    assert_eq!(out.pages[1].page_box.x, -100.);
    let html = &out.output.layout_dump.root;
    // 根元素跨两页，并集伸进第 1 页（x < 0）。
    assert!(html.rect.x < 0.);
    let body = &html.children[1];
    let x: Vec<_> = body.children.iter().map(|c| c.rect.x).collect();
    assert_eq!(x, vec![70., 40., 10., -30., -60.]);
}

#[test]
fn margin_boxes_are_laid_out_per_page_with_page_counters() {
    use fl_engine::display_list::DisplayItem;
    // Ahem 10px：每个字 10px 宽。@top-center 只有居中盒时占满整条上边（x 20..180），
    // 文字按 UA 的 text-align: center 居中，vertical-align: middle 在 20px 高的盒里居中。
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      @page { size: 200px 100px; margin: 20px;
        @top-center { content: "P" counter(page) "/" counter(pages);
          font-family: Test; font-size: 10px; line-height: 10px }
        @bottom-left-corner { content: none } }
      body { margin: 0 }
    </style><div style="height:10px"></div><div style="height:10px;break-before:page"></div>"#;
    // 期望值按 DirectWrite 的整数前进宽度推导（FreeType 下 Ahem 10px 每字 10 − 2^-16，见
    // tests/glyph_metrics.rs）。
    let out = with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html_paged(html, &base, &options(), &PageOptions::default())
    })
    .unwrap();
    assert_eq!(out.pages.len(), 2);
    let mut glyphs = Vec::new();
    for item in &out.output.display_list.items {
        if let DisplayItem::GlyphRun { glyphs: g, .. } = item {
            glyphs.extend(g.iter().map(|g| (g.x, g.y)));
        }
    }
    // 每页 "P1/2"、"P2/2" 四个字，居中：起点 20 + (160 - 40) / 2 = 80；第 1 页再右移 200。
    let xs: Vec<f64> = glyphs.iter().map(|g| g.0).collect();
    assert_eq!(xs, vec![80., 90., 100., 110., 280., 290., 300., 310.]);
    // 基线在上边距盒内（0..20）。
    assert!(glyphs.iter().all(|g| g.1 > 0. && g.1 < 20.));
}

#[test]
fn corpus_page_reflow_document_lays_out_each_page_at_its_width() {
    let out = corpus_paged("fragmentation-page-reflow.html", 360., 240.);
    // 首页左边距 120：页面区域宽 216；普通页宽 312；spread 页 520 − 32 = 488。
    assert_eq!(out.pages[0].page_area.width, 216.);
    let widths: Vec<f64> = out.pages.iter().map(|p| p.page_area.width).collect();
    assert!(widths.contains(&312.));
    assert!(widths.contains(&488.));
    let body = &out.output.layout_dump.root.children[1];
    // 标题在首页，按首页宽度排版；spread 区块与最后一段各按自己那一页的宽度排版。跨页的盒
    // 逐段看（`rect` 是各段的并集）：每一段都取所在页的宽度。
    let widths = |i: usize| -> Vec<f64> {
        body.children[i]
            .fragment_rects()
            .iter()
            .map(|r| r.width)
            .collect()
    };
    assert_eq!(widths(0), vec![216.]);
    assert!(widths(6).iter().all(|&w| w == 488.), "{:?}", widths(6));
    assert!(widths(7).iter().all(|&w| w == 312.), "{:?}", widths(7));
}

#[test]
fn corpus_vertical_rl_respects_the_first_heading_forcing_right() {
    // 首个流内标题声明 break-before:right，传播到根后覆盖 vertical-rl 的默认左页。
    let out = corpus_paged("fragmentation-page-sides.html", 260., 300.);
    assert!(out.pages.len() >= 2);
    assert_eq!(out.pages[0].side, PageSide::Right);
    assert_eq!(out.pages[0].page_area.width, 260. - 20. - 36.);
    assert_eq!(out.pages[0].page_area.x - out.pages[0].page_box.x, 20.);
    assert_eq!(out.pages[1].side, PageSide::Left);
    assert_eq!(out.pages[1].page_area.x - out.pages[1].page_box.x, 36.);
    assert_eq!(out.pages[1].page_box.x, -260.);
}

#[test]
fn mixed_inline_runs_keep_source_paths_and_forced_page_boundaries() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        let html=format!("<!doctype html><style>@font-face{{font-family:A;src:url(assets/ahem.woff)}}html,body{{margin:0;writing-mode:{mode}}}body{{font:12px/16px A}}section{{break-before:page;break-after:page}}</style><body>abc<span>de</span><section>xy</section>fg<img style='width:12px;height:12px' alt='icon'></body>");
        let result = render_html_paged(&html, &base, &options(), &PageOptions::new()).unwrap();
        assert_eq!(result.pages.len(), 3, "{mode}");
        let body = &result.output.layout_dump.root.children[1];
        assert_eq!(
            body.children
                .iter()
                .map(|e| e.tag.as_str())
                .collect::<Vec<_>>(),
            ["span", "section", "img"]
        );
        assert_eq!(
            body.texts.iter().map(|t| t.node_index).collect::<Vec<_>>(),
            [0, 3]
        );
        let on = |page: usize, r: &fl_tree::Rect| {
            let b = result.pages[page].page_box;
            assert!(
                (b.x..b.x + b.width).contains(&(r.x + r.width / 2.)),
                "{mode} {page} {r:?}"
            );
        };
        on(0, &body.children[0].rect);
        on(1, &body.children[1].rect);
        on(2, &body.children[2].rect);
        for (run, n) in body.texts.iter().zip([0, 2]) {
            assert!(!run.clusters.is_empty());
            for c in &run.clusters {
                on(n, &c.rects[0]);
            }
        }
    }
}

#[test]
fn hyphenate_limit_last_moves_a_discretionary_break_off_the_page_edge() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    for rule in ["none", "column", "page", "spread", "always"] {
        let html = format!(
            r#"<!doctype html><style>@font-face{{font-family:Test;src:url(assets/ahem.woff)}}
        @page{{size:60px 40px;margin:0}}body{{margin:0;font:10px/20px Test;orphans:1;widows:1;text-wrap-style:stable;hyphenate-limit-last:{rule}}}</style><body>aaaaa bbbb&shy;cccc ddddd eeeee</body>"#
        );
        let out = render_html_paged(&html, &root, &options(), &PageOptions::default()).unwrap();
        let c = &out.output.layout_dump.root.children[1].texts[0].clusters;
        let first = out.pages[0].page_box;
        let b = c[6].rects[0];
        assert_eq!(
            b.x < first.x + first.width,
            rule == "none",
            "{rule} {b:?} {first:?}"
        );
        // 分页边界也取块容器的限制。行内元素只改变其自身的计算值。
        let inline = if rule == "none" { "page" } else { "none" };
        let nested = html.replace(
            "bbbb&shy;cccc",
            &format!(r#"<span style="hyphenate-limit-last:{inline}">bbbb&shy;cccc</span>"#),
        );
        let second =
            render_html_paged(&nested, &root, &options(), &PageOptions::default()).unwrap();
        let run = &second.output.layout_dump.root.children[1].children[0].texts[0];
        assert_eq!(run.clusters[0].rects[0], b, "{rule} / {inline}");
    }
}

#[test]
fn changing_page_width_resumes_each_ruby_track_at_its_selected_cluster() {
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !fonts.join("files/NotoSansJP.ttf").exists() {
        return;
    }
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>@page{size:60px 45px;margin:0}@page:left{size:80px 45px}
    body,p{margin:0;font:20px/40px var(--fl-font-japanese);orphans:1;widows:1}
    rt{font-size:10px}p{text-wrap-style:balance}</style><body>
    <p><ruby>東西南北山川森林海空<rt>あいうえおかきくけこさしすせそたちつてと</rt></ruby></p></body>"#;
    let result = render_html_paged(html, &fonts, &options(), &PageOptions::new()).unwrap();
    let ruby = &result.output.layout_dump.root.children[1].children[0].children[0];
    assert!(result.pages.len() >= 3);
    for (track, step) in [(ruby, 1), (&ruby.children[0], 2)] {
        let clusters = &track.texts[0].clusters;
        assert_eq!(clusters.len(), 10 * step);
        for c in clusters {
            assert_eq!(c.rects.len(), 1, "{c:?}");
        }
        for (i, c) in clusters.iter().enumerate() {
            let base = ruby.texts[0].clusters[i / step].rects[0];
            let page_of = |r: fl_tree::Rect| {
                result
                    .pages
                    .iter()
                    .position(|p| {
                        let b = p.page_box;
                        (b.x..b.x + b.width).contains(&(r.x + r.width / 2.))
                            && (b.y..b.y + b.height).contains(&(r.y + r.height / 2.))
                    })
                    .expect("字形必须落在页面内")
            };
            assert_eq!(page_of(c.rects[0]), page_of(base), "{c:?}");
        }
    }
}

#[test]
fn resumed_ruby_uses_original_offsets_after_first_line_full_width_conversion() {
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !fonts.join("files/NotoSansJP.ttf").exists() {
        return;
    }
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>@page{size:60px 48px;margin:0}@page:left{size:90px 48px}
    body,p{margin:0;font:20px/44px var(--fl-font-japanese);orphans:1;widows:1;word-break:break-all}
    rt,rtc{font-size:10px}p::first-line{text-transform:full-width}</style>
    <body><p><ruby>abcdefghij<rt>あいうえおかきくけこさしすせそたちつてと</rt><rtc>いろはにほへとちりぬるをわかよたれそつね</rtc></ruby></p></body>"#;
    let result = render_html_paged(html, &fonts, &options(), &PageOptions::new()).unwrap();
    let ruby = &result.output.layout_dump.root.children[1].children[0].children[0];
    assert!(result.pages.len() >= 3);
    for (track, n) in [(ruby, 10), (&ruby.children[0], 20), (&ruby.children[1], 20)] {
        let cs = &track.texts[0].clusters;
        assert_eq!(cs.len(), n);
        assert!(cs.iter().all(|c| c.rects.len() == 1));
        for c in cs {
            let r = c.rects[0];
            let owners = result
                .pages
                .iter()
                .filter(|p| {
                    let b = p.page_box;
                    (b.x..b.x + b.width).contains(&(r.x + r.width / 2.))
                        && (b.y..b.y + b.height).contains(&(r.y + r.height / 2.))
                })
                .count();
            assert_eq!(owners, 1, "{c:?}");
        }
    }
    let cs = &ruby.texts[0].clusters;
    assert_eq!(cs[0].text, "a");
    assert_eq!(cs[0].rects[0].width, 20.);
    assert!(cs[9].rects[0].width < 20.);
}

#[test]
fn recto_and_verso_follow_progression_even_with_an_overridden_first_side() {
    use PageSide::{Left, Right};
    for (style, recto, sign) in [
        ("body {direction:ltr}", Right, 1.),
        ("body {direction:rtl}", Left, -1.),
        ("body {writing-mode:vertical-rl;direction:ltr}", Left, -1.),
        ("body {writing-mode:vertical-lr;direction:rtl}", Right, 1.),
        (
            "html {writing-mode:vertical-rl} body {writing-mode:horizontal-tb;direction:ltr}",
            Right,
            1.,
        ),
    ] {
        let verso = if recto == Right { Left } else { Right };
        for (value, side) in [
            ("left", Left),
            ("right", Right),
            ("recto", recto),
            ("verso", verso),
        ] {
            let css=format!("{style} @page {{size:160px 160px}} @page :blank {{margin-top:25px}} div {{width:10px;height:10px}}");
            for start in ["auto", "recto", "verso", "page"] {
                let first = if matches!(start, "verso" | "page") {
                    verso
                } else {
                    recto
                };
                for (a, b) in [("auto", value), (value, "auto")] {
                    let html=format!("<section><div style='break-before:{start};break-after:{a}'></div></section><section><div style='break-before:{b}'></div></section>");
                    let out = paged(&css, &html, &PageOptions::default());
                    let last = if first == side { 2 } else { 1 };
                    let ctx = format!("{style}, {start} -> {a}/{b}");
                    assert_eq!(out.pages.len(), last + 1, "{ctx}");
                    assert_eq!(out.pages[0].side, first, "{ctx}");
                    assert_eq!(out.pages[last].side, side, "{ctx}");
                    assert_eq!(
                        out.pages[last].page_box.x,
                        sign * 160. * last as f64,
                        "{ctx}"
                    );
                    for (i, page) in out.pages.iter().enumerate() {
                        assert_eq!(
                            page.page_area.y,
                            if i == 1 && last == 2 { 25. } else { 0. },
                            "{ctx}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn first_printed_page_is_selected_before_laying_out_its_content() {
    let css = "@page {size:240px 100px} @page chapter:first:left, appendix {margin:5px 40px}
               @page :first:first:first:first {margin-top:14px}
               @page :left:left:left:left:left {margin-top:21px}
               body {break-before:right} div {height:10px;page:chapter;break-before:left}";
    let html = "<aside style='display:none'></aside><section style='display:contents'><div></div></section>";
    let out = paged(css, html, &PageOptions::default());
    assert_eq!(out.pages.len(), 1);
    assert_eq!(out.pages[0].side, PageSide::Left);
    assert_eq!(out.pages[0].name.as_deref(), Some("chapter"));
    assert_eq!(out.pages[0].page_area.y, 5.);
    assert_eq!(out.output.layout_dump.root.rect.width, 160.);
    let out = paged(css, "intro<div></div>", &PageOptions::default());
    assert_eq!(out.pages.len(), 2);
    assert_eq!(out.pages[0].side, PageSide::Right);
    assert_eq!(out.pages[0].name, None);
    assert_eq!(out.pages[1].name.as_deref(), Some("chapter"));
}

#[test]
fn conflicting_side_breaks_and_page_names_share_a_single_boundary() {
    let out = paged(
        r"@page {size:200px 100px} @page :blank:left {size:88px 150px; margin:9px}
          @page :left:left:left {margin:17px} @page part\,two:right {size:132px 100px}
          div {height:20px} section {box-decoration-break:clone; border:1px solid}",
        r"<section><div style='page:one;break-after:left'></div><div style='page:part\,two;break-before:right'></div><div style='page:part\,two;break-before:right'></div></section>",
        &PageOptions::default(),
    );
    assert_eq!(out.pages.len(), 5);
    for (i, p) in out.pages.iter().enumerate() {
        assert_eq!(p.index, i);
        assert_eq!(p.page_box.x, [0., 200., 288., 420., 508.][i]);
        assert_eq!(p.page_area.y, [0., 9., 0., 9., 0.][i]);
        assert_eq!(
            p.name.as_deref(),
            [Some("one"), None, Some("part,two"), None, Some("part,two")][i]
        );
    }
    let dump = &out.output.layout_dump;
    let section = &dump.root.children[1].children[0];
    let xs = section
        .fragment_rects()
        .iter()
        .map(|r| r.x)
        .collect::<Vec<_>>();
    assert_eq!(xs, [0., 288., 508.]);
    assert_eq!(section.children[1].rect.width, 130.);
    // 分段矩形通过公开 L1 输出往返，单独移动中间片段应被几何比较捕获。
    use fl_conformance::diff::{compare, Mismatch};
    let mut stored = fl_tree::LayoutDump::from_json(&dump.to_json()).unwrap();
    assert!(compare(dump, &stored, 0.).is_empty());
    stored.root.children[1].children[0].fragments[1].x += 1.;
    assert!(matches!(
        compare(dump, &stored, 0.).as_slice(),
        [Mismatch::FragmentRect { index: 1, .. }]
    ));
}

#[test]
fn nested_columns_skip_blank_pages_during_trial_and_final_layout() {
    for fill in ["auto", "balance"] {
        for nested in ["", "article {columns:2}"] {
            let css=format!("@page {{size:240px 120px}} @page :blank {{size:80px 80px; margin:10px}} section {{columns:2; column-fill:{fill}}} div {{height:15px}} {nested}");
            let out=paged(&css,"<section><article><div></div><div style='break-before:right'></div><div style='break-before:recto'></div></article></section>",&PageOptions::default());
            assert_eq!(out.pages.len(), 5, "{css}");
            assert_eq!(
                out.pages.iter().map(|p| p.page_box.x).collect::<Vec<_>>(),
                [0., 240., 320., 560., 640.]
            );
            let section = &out.output.layout_dump.root.children[1].children[0];
            for child in [section, &section.children[0]] {
                // 最后一块可以在平衡时拆到同一页的下一栏，但不能进入空白页。
                let mut physical = child
                    .fragment_rects()
                    .iter()
                    .map(|rect| {
                        out.pages
                            .iter()
                            .position(|p| {
                                let b = p.page_box;
                                rect.x >= b.x && rect.x + rect.width <= b.x + b.width
                            })
                            .unwrap()
                    })
                    .collect::<Vec<_>>();
                physical.dedup();
                assert_eq!(physical, [0, 2, 4], "{css}");
            }
        }
    }
}

#[test]
fn blank_margin_content_and_page_counters_use_physical_page_numbers() {
    use fl_engine::display_list::DisplayItem;
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:A;src:url(assets/ahem.woff)}
      @page{size:200px 120px;margin:20px;font-family:A;font-size:10px;@top-center{content:counter(page) "/" counter(pages)}}
      @page :blank{@bottom-center{content:"X"}}
      @page :left{@bottom-center{content:"YY"}}
      body{margin:0;font:10px/10px A} div{height:8px}
    </style><div></div>"#;
    let html = html.to_string() + &r#"<div style="break-before:right"></div>"#.repeat(5);
    let out = with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html_paged(&html, &base, &options(), &PageOptions::default())
    })
    .unwrap();
    assert_eq!(out.pages.len(), 11);
    let glyphs = out
        .output
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    // 第 10 页为空白页。页眉从 9/11 的四个字变成 10/11 的五个字。
    for i in 0..11 {
        let header = glyphs
            .iter()
            .filter(|g| g.y < 20. && (g.x / 200.).floor() == i as f64)
            .collect::<Vec<_>>();
        assert_eq!(
            header.len(),
            format!("{}/11", i + 1).len(),
            "page {}",
            i + 1
        );
    }
    let footers = glyphs.iter().filter(|g| g.y >= 100.).collect::<Vec<_>>();
    let on_pages = footers
        .iter()
        .map(|g| (g.x / 200.).floor() as usize)
        .collect::<Vec<_>>();
    assert_eq!(on_pages, [1, 3, 5, 7, 9]);
}

#[test]
fn out_of_flow_siblings_do_not_create_breaks_or_choose_the_opening_page() {
    for pos in ["absolute", "fixed"] {
        let html=format!("<aside style='position:{pos}'></aside><div></div><aside style='position:{pos}'></aside><div></div>");
        let out = paged(
            "@page {size:200px 140px} @page chapter:first:left {margin-left:40px}
            aside {display:block;page:overlay;break-after:right; width:5px; height:5px}
            div {height:15px; page:chapter} div:first-of-type {break-before:left}",
            &html,
            &PageOptions::default(),
        );
        assert_eq!(out.pages.len(), 1, "{pos}");
        assert_eq!(out.pages[0].name.as_deref(), Some("chapter"));
        assert_eq!(out.pages[0].side, PageSide::Left);
        assert_eq!(out.pages[0].page_area.width, 160.);
    }
}

#[test]
fn break_context_distinguishes_always_from_its_page_alias_and_all() {
    let css="@page {size:200px 140px} article{columns:2;column-gap:20px;column-fill:auto} div{height:20px}";
    for (at, x) in [
        ("break-before:always", 110.),
        ("break-before:column", 110.),
        ("page-break-before:always", 200.),
        ("break-before:all", 200.),
        ("break-before:page", 200.),
    ] {
        let body = format!("<article><div></div><div style='{at}'></div></article>");
        let out = paged(css, &body, &PageOptions::default());
        let child = &out.output.layout_dump.root.children[1].children[0].children[1];
        assert_eq!(child.rect.x, x, "{at}");
        assert_eq!(child.rect.y, 0., "{at}");
    }
}

#[test]
fn nested_first_column_break_stays_local_while_all_reaches_the_page() {
    let css = "@page {size:240px 120px} article{columns:2;column-fill:auto} div{height:15px}";
    for (at, side) in [("always", PageSide::Right), ("all", PageSide::Left)] {
        let body =
            format!("<article><article><div style='break-before:{at}'></div></article></article>");
        let out = paged(css, &body, &PageOptions::default());
        assert_eq!(out.pages.len(), 1, "{at}");
        assert_eq!(out.pages[0].side, side, "{at}");
    }
}
