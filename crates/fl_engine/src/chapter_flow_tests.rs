use super::{ChapterFlow, DomTree, HITS, MAX_SOURCE_BYTES};
use crate::glyph_metrics::{with_backend, GlyphMetricsBackend};
use crate::local_resource::ResourceRoot;
use crate::paged::PageOptions;
use crate::pipeline::{render_host_pages, render_host_tree_with_pointers, Axes, HostPages};
use crate::style::{MatrixInjection, Pointers};
use crate::RenderOptions;
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/flow.html".into(),
        viewport_width: 200.,
        viewport_height: 100.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: None,
    }
}

fn book(content: &str) -> String {
    format!("<!doctype html><html data-fl-flow='neutral'><style>@font-face{{font-family:A;src:url(assets/ahem.woff)}}body{{font:14px/20px A;margin:0}}p{{margin:0}}</style><body>{content}")
}

fn open(flow: &ChapterFlow, html: &str, opts: &RenderOptions) {
    frame(flow, html, opts);
    assert!(flow.flow.lock().unwrap().is_some());
}

fn pages(
    flow: &ChapterFlow,
    html: &str,
    opts: &RenderOptions,
    page: &PageOptions,
    expected: usize,
) -> HostPages {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let root = ResourceRoot::new(&dir).with_chapter_flow(flow.clone());
    HITS.set(0);
    let output = render_host_pages(
        DomTree::parse_document_scripting(html, false),
        &dir,
        opts,
        &Axes::default(),
        root,
        Pointers::file_input(),
        page,
    )
    .unwrap();
    assert_eq!(HITS.get(), expected);
    output
}

fn scroll(flow: &ChapterFlow, html: &str, opts: &RenderOptions, y: f64, expected: usize) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let root = ResourceRoot::new(&dir).with_chapter_flow(flow.clone());
    let mut parsed = DomTree::parse_document_scripting(html, false);
    parsed.set_viewport_scroll([0., y]).unwrap();
    HITS.set(0);
    let frame = render_host_tree_with_pointers(
        parsed,
        &dir,
        opts,
        &Axes::default(),
        root,
        None,
        Pointers::file_input(),
    )
    .unwrap();
    assert_eq!(frame.layout.script_geometry.viewport_scroll, [0., y]);
    assert_eq!(HITS.get(), expected, "视口位置 {y}");
}

#[test]
fn fractional_scroll_restores_flow_before_snapping_and_keeps_pagination_input() {
    let flow = ChapterFlow::default();
    let html = book(&"<p>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(16));
    let opts = options();
    open(&flow, &html, &opts);
    for y in [23.25, 69.4, 0.125, 19.0078125, 0.] {
        scroll(&flow, &html, &opts, y, 1);
    }
    let first = pages(&flow, &html, &opts, &PageOptions::default(), 1);
    assert!(first.paint.pages().len() > 1);
    pages(&flow, &html, &opts, &PageOptions::default(), 0);
}

#[test]
fn scroll_rechecks_text_viewport_and_author_attributes() {
    let flow = ChapterFlow::default();
    let html = book(&"<p>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(16));
    let mut opts = options();
    open(&flow, &html, &opts);
    let changed = html.replace("xyz", "123");
    scroll(&flow, &changed, &opts, 77.25, 0);
    opts.viewport_width += 1.;
    scroll(&flow, &changed, &opts, 77.25, 0);
    let changed = changed.replace("data-fl-flow", "data-note");
    scroll(&flow, &changed, &opts, 77.25, 0);
    scroll(&flow, &changed, &opts, 42.5, 1);
}

#[test]
fn exactly_one_use_after_the_same_cascade_and_geometry() {
    let flow = ChapterFlow::default();
    let html = book(&"<p>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(8));
    let opts = options();
    open(&flow, &html, &opts);
    let first = pages(&flow, &html, &opts, &PageOptions::default(), 1);
    assert!(first.paint.pages().len() > 1);
    assert!(flow.flow.lock().unwrap().is_none());
    pages(&flow, &html, &opts, &PageOptions::default(), 0);
}

#[test]
fn document_viewport_margin_and_metrics_are_inputs() {
    let flow = ChapterFlow::default();
    let html = book("<p>abc</p>");
    let opts = options();
    let page = PageOptions::default();
    open(&flow, &html, &opts);
    pages(&flow, &book("<p>xyz</p>"), &opts, &page, 0);
    open(&flow, &html, &opts);
    pages(
        &flow,
        &html,
        &RenderOptions {
            viewport_width: 190.,
            ..options()
        },
        &page,
        0,
    );
    open(&flow, &html, &opts);
    pages(
        &flow,
        &html,
        &RenderOptions {
            device_pixel_ratio: 2.,
            ..options()
        },
        &page,
        0,
    );
    open(&flow, &html, &opts);
    pages(
        &flow,
        &html,
        &opts,
        &PageOptions::new().with_margin(Some([5.; 4])),
        0,
    );
    with_backend(GlyphMetricsBackend::Exact, || open(&flow, &html, &opts));
    with_backend(GlyphMetricsBackend::FreeType, || {
        pages(&flow, &html, &opts, &page, 0)
    });
}

#[test]
fn large_source_only_bypasses_retention_and_still_paginates() {
    let flow = ChapterFlow::default();
    let html = book(&format!(
        "<p data-note='{}'>abc</p><p style='break-before:page'>def</p>",
        "x".repeat(MAX_SOURCE_BYTES)
    ));
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let root = ResourceRoot::new(&dir).with_chapter_flow(flow.clone());
    render_host_tree_with_pointers(
        DomTree::parse_document_scripting(&html, false),
        &dir,
        &options(),
        &Axes::default(),
        root,
        None,
        Pointers::file_input(),
    )
    .unwrap();
    assert!(flow.flow.lock().unwrap().is_none());
    let result = pages(&flow, &html, &options(), &PageOptions::default(), 0);
    assert_eq!(result.paint.pages().len(), 2);
}

#[test]
fn display_list_and_page_tree_match_for_multicol_text_and_generated_content() {
    let opts = options();
    for css in [
        "body{columns:2;column-gap:4px}p{overflow-wrap:anywhere}",
        "body{writing-mode:vertical-rl}p::before{content:'z'}",
        "p::first-letter{color:red}p{transform:translateX(2px)}",
    ] {
        let html = book(&format!(
            "<style>{css}</style>{}",
            "<p>aa <ruby>bc<rt>xy</rt></ruby> de fg hi</p>".repeat(9)
        ));
        let flow = ChapterFlow::default();
        open(&flow, &html, &opts);
        let warm = pages(&flow, &html, &opts, &PageOptions::default(), 1);
        let cold = pages(&flow, &html, &opts, &PageOptions::default(), 0);
        assert_eq!(warm.paint.pages(), cold.paint.pages(), "{css}");
        assert_eq!(warm.layout.layout_dump, cold.layout.layout_dump, "{css}");
        assert_eq!(warm.layout.display_list, cold.layout.display_list, "{css}");
    }
}

fn frame(flow: &ChapterFlow, html: &str, opts: &RenderOptions) -> crate::pipeline::HostFrame {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    frame_at(flow, html, opts, &dir)
}

fn frame_at(
    flow: &ChapterFlow,
    html: &str,
    opts: &RenderOptions,
    dir: &Path,
) -> crate::pipeline::HostFrame {
    let root = ResourceRoot::new(dir).with_chapter_flow(flow.clone());
    render_host_tree_with_pointers(
        DomTree::parse_document_scripting(html, false),
        dir,
        opts,
        &Axes::default(),
        root,
        None,
        Pointers::file_input(),
    )
    .unwrap()
}

fn recheck(prior: &ChapterFlow, html: &str, opts: &RenderOptions, expected: usize) -> ChapterFlow {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    recheck_at(prior, html, opts, expected, &dir)
}

fn recheck_at(
    prior: &ChapterFlow,
    html: &str,
    opts: &RenderOptions,
    expected: usize,
    dir: &Path,
) -> ChapterFlow {
    let next = prior.for_reflow();
    super::paragraphs::HITS.set(0);
    let actual = frame_at(&next, html, opts, dir);
    let count = super::paragraphs::HITS.get();
    let fresh = frame_at(&ChapterFlow::default(), html, opts, dir);
    assert!(actual.frame == fresh.frame, "复用断点改变绘制命令");
    assert_eq!(actual.layout.layout_dump, fresh.layout.layout_dump);
    assert_eq!(actual.layout.display_list, fresh.layout.display_list);
    let paint = |f: &crate::pipeline::HostFrame| crate::rasterize(&f.frame, &f.fonts).unwrap();
    assert!(
        paint(&actual).data() == paint(&fresh).data(),
        "复用断点改变实际像素"
    );
    assert_eq!(count, expected, "{html}");
    next
}

#[test]
fn reflow_reuses_only_unchanged_paragraphs_after_pagination() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let mut opts = options();
        let original = ChapterFlow::default();
        let html = book(&"<p>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(4));
        open(&original, &html, &opts);
        let pages = pages(&original, &html, &opts, &PageOptions::default(), 1);
        assert!(pages.paint.pages().len() > 1);
        assert!(original.flow.lock().unwrap().is_none());
        opts.viewport_height += 13.;
        let next = recheck(&original, &html, &opts, 4);
        let content = html.replacen("abc de", "xy z01", 1);
        let modified = recheck(&next, &content, &opts, 3);
        let styled = content.replacen("<p>", "<p style='letter-spacing:2px'>", 1);
        let styled_flow = recheck(&modified, &styled, &opts, 3);
        recheck(&styled_flow, &styled, &opts, 4);
        // 新视图获得自己的槽位。旧视图仍然可以发布，不受另一份重排的影响。
        recheck(&next, &html, &opts, 4);
        opts.viewport_width += 1.;
        recheck(&next, &html, &opts, 0);
        opts.viewport_width -= 1.;
        opts.device_pixel_ratio = 2.;
        recheck(&next, &html, &opts, 0);
    });
}

#[test]
fn paragraph_inputs_include_language_font_and_vertical_measure() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let html = book(&"<p lang=de>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(3));
        let opts = options();
        let flow = ChapterFlow::default();
        open(&flow, &html, &opts);
        recheck(&flow, &html.replacen("lang=de", "lang=nl", 1), &opts, 2);
        let font = html.replace("ahem.woff", "missing.woff");
        recheck(&flow, &font, &opts, 0);
        for mode in ["vertical-rl", "vertical-lr"] {
            let vertical = html.replace("font:14px", &format!("writing-mode:{mode};font:14px"));
            let v = recheck(&flow, &vertical, &opts, 0);
            let mut changed = options();
            changed.viewport_width += 3.;
            recheck(&v, &vertical, &changed, 3);
            changed.viewport_height += 3.;
            recheck(&v, &vertical, &changed, 0);
        }
    });
}

#[test]
fn first_line_styles_floats_and_ruby_do_not_reuse_plain_breaks() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let flow = ChapterFlow::default();
        let opts = options();
        let html = book("<div></div><p>abc de fgh ijk lmn opq rst uvw xyz</p>");
        open(&flow, &html, &opts);
        recheck(&flow, &html, &opts, 1);
        for changed in [
            html.replace("p{margin:0}", "p{margin:0}p::first-line{font-size:32px}"),
            html.replace("<div>", "<div style='float:left;width:48px;height:60px'>"),
            html.replace("abc de", "<ruby>abc<rt>abcdef</rt></ruby> de"),
            html.replace("fgh", "<span style='font-weight:bold'>fgh</span>"),
            html.replace("abc", "a&shy;bc"),
        ] {
            recheck(&flow, &changed, &opts, 0);
        }
    });
}

#[test]
fn unchanged_siblings_keep_breaks_through_a_media_query() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let flow = ChapterFlow::default();
        let html = book(&"<p>abc de fgh ijk lmn opq rst uvw xyz</p>".repeat(5)).replace(
            "p{margin:0}",
            "p{margin:0}@media(min-height:120px){p:nth-child(3){font-size:18px}}",
        );
        let mut opts = options();
        open(&flow, &html, &opts);
        opts.viewport_height = 140.;
        let moved = recheck(&flow, &html, &opts, 4);
        let warm = pages(&moved, &html, &opts, &PageOptions::default(), 1);
        let cold = pages(
            &ChapterFlow::default(),
            &html,
            &opts,
            &PageOptions::default(),
            0,
        );
        assert_eq!(warm.paint.pages(), cold.paint.pages());
        assert_eq!(warm.layout.layout_dump, cold.layout.layout_dump);
        assert_eq!(warm.layout.display_list, cold.layout.display_list);
    });
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn multilingual_break_plans_match_fresh_shaping_on_each_axis() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
    with_backend(GlyphMetricsBackend::Exact, || {
        for (lang, font, phrase, vertical) in [
            ("ja", "NotoSansJP", "この文の行末に、句読点を置く。", true),
            (
                "zh-Hans",
                "NotoSansSC",
                "窗外的雨停了，路面映着灯光。",
                true,
            ),
            ("zh-HK", "NotoSansHK", "屋簷下的紅燈籠，亮了起來。", true),
            ("ko", "NotoSansKR", "작은 배가 강을 건너고 있어요. ", true),
            ("ar", "NotoNaskhArabic", "تشرق الشمس على الطريق. ", false),
            ("th", "NotoSansThai", "หนังสือเล่มนี้มีหลายภาษา", false),
            ("lo", "NotoSansLao", "ພາສາລາວມີຕົວໜັງສື", false),
            ("hi", "NotoSansDevanagari", "नदी के किनारे एक घर है। ", false),
        ] {
            for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
                if !vertical && mode != "horizontal-tb" {
                    continue;
                }
                let style =
                    format!("writing-mode:{mode};text-align:justify;text-wrap-style:pretty");
                let html = book(&format!(
                    "<p lang='{lang}' style='{style}'>{}</p>",
                    phrase.repeat(4)
                ))
                .replace("assets/ahem.woff", &format!("{font}.ttf"));
                let opts = options();
                let flow = ChapterFlow::default();
                let initial = frame_at(&flow, &html, &opts, &dir);
                assert!(!initial.frame.fonts.is_empty(), "{font}");
                recheck_at(&flow, &html, &opts, 1, &dir);
            }
        }
    });
}

#[test]
fn annotated_and_styled_paragraphs_restore_original_cuts_and_collapse_log() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let ruby = format!(
            "a  <ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>  b  c ",
            "ab".repeat(12),
            "mn".repeat(24),
            "uv".repeat(24)
        );
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            let mut opts = options();
            opts.viewport_width = 122.;
            opts.viewport_height = 138.;
            let html=book(&format!(
                "<p style='writing-mode:{mode}'>{ruby}</p><p style='writing-mode:{mode}'>abc  <span lang='en' style='padding:0 1px'>de fgh ijk</span> lmn opq rst uvw xyz</p>"));
            let flow = ChapterFlow::default();
            open(&flow, &html, &opts);
            let next = recheck(&flow, &html, &opts, 2);
            let restyled = html.replace("padding:0 1px", "padding:0 7px");
            recheck(&next, &restyled, &opts, 1);
            recheck(&next, &html.replace("lang='en'", "lang='de'"), &opts, 1);
            recheck(&next, &html.replace("mnmn", "mnmp"), &opts, 1);
            let altered = html.replace("b  c", "b   c");
            recheck(&next, &altered, &opts, 1);
            let warm = pages(&next, &html, &opts, &PageOptions::default(), 1);
            let cold = pages(
                &ChapterFlow::default(),
                &html,
                &opts,
                &PageOptions::default(),
                0,
            );
            assert_eq!(warm.paint.pages(), cold.paint.pages());
            assert_eq!(warm.layout.layout_dump, cold.layout.layout_dump);
            assert_eq!(warm.layout.display_list, cold.layout.display_list);
        }
    });
}

#[test]
fn atomic_box_sizes_do_not_travel_with_a_paragraph() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let mut opts = options();
        let flow = ChapterFlow::default();
        let html=book("<p>abc <span style='display:inline-block;width:25vh'>def</span> ijk lmn opq rst uvw xyz</p>");
        open(&flow, &html, &opts);
        opts.viewport_height += 40.;
        recheck(&flow, &html, &opts, 0);
    });
}

#[test]
fn archive_backends_do_not_consume_or_publish_exact_breaks() {
    let opts = options();
    let html = book("<p>abc de fgh ijk lmn opq rst uvw xyz</p>");
    let original = ChapterFlow::default();
    with_backend(GlyphMetricsBackend::Exact, || open(&original, &html, &opts));
    for backend in [
        GlyphMetricsBackend::FreeType,
        GlyphMetricsBackend::DirectWrite,
    ] {
        let next = with_backend(backend, || recheck(&original, &html, &opts, 0));
        with_backend(GlyphMetricsBackend::Exact, || {
            recheck(&next, &html, &opts, 0);
            recheck(&original, &html, &opts, 1);
        });
    }
}

#[test]
fn retention_budget_limits_only_the_number_of_reused_blocks() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let opts = options();
        let flow = ChapterFlow::default();
        let paragraph = format!(
            "<p><span>{}</span></p>",
            "ab cde fgh ijk lmn opq rst uvw xyz ".repeat(4)
        );
        let count = 144;
        let html = book(&paragraph.repeat(count));
        open(&flow, &html, &opts);
        let kept = flow.blocks.lock().unwrap().as_ref().unwrap().retained();
        assert!(
            kept > 0 && kept < count,
            "仅可在预算内保留一部分段落 {kept}"
        );
        recheck(&flow, &html, &opts, kept);
    });
}

#[test]
fn inherited_language_and_measure_are_checked_inside_a_fixed_width_block() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let mut opts = options();
        let html = book("<article lang='ja'><p style='width:130px'>ab <em>cd ef</em> gh ij kl mn op qr st</p></article><p>ab cd ef gh ij kl mn op qr st</p>");
        let flow = ChapterFlow::default();
        open(&flow, &html, &opts);
        let changed = html.replace("lang='ja'", "lang='ko'");
        recheck(&flow, &changed, &opts, 1);
        opts.viewport_width += 40.;
        recheck(&flow, &html, &opts, 1);
    });
}

// 逐棵树计数，不以机器耗时作为准入断言。
#[test]
fn only_the_matching_first_pass_can_skip_computing_the_tree() {
    use crate::style::TREE_CALLS;
    let flow = ChapterFlow::default();
    let html = book("<style>p{unknown-fl-probe:bar;color:blue}</style><p>abc</p>");
    let opts = options();
    let page = PageOptions::default();
    open(&flow, &html, &opts);
    TREE_CALLS.set(0);
    let warm = pages(&flow, &html, &opts, &page, 1);
    assert_eq!(TREE_CALLS.get(), 0, "同一输入只执行一次初始层叠");
    let cold = pages(&flow, &html, &opts, &page, 0);
    assert_eq!(TREE_CALLS.get(), 1, "槽位只用一次");
    assert_eq!(warm.layout.display_list, cold.layout.display_list);
    open(&flow, &html, &opts);
    TREE_CALLS.set(0);
    pages(
        &flow,
        &html,
        &opts,
        &PageOptions::new().with_margin(Some([5.; 4])),
        0,
    );
    assert_eq!(TREE_CALLS.get(), 1, "页面区域变化须按区域再级联一次");
    open(&flow, &html, &opts);
    TREE_CALLS.set(0);
    let (_, report) = crate::style::unsupported::collect(|| pages(&flow, &html, &opts, &page, 1));
    assert_eq!(TREE_CALLS.get(), 1, "诊断要报告匹配的属性");
    assert!(report.unknown_properties.contains_key("unknown-fl-probe"));
}

// 对每次请求读取的表逐一核实。相同路径可以换内容，先前失败的导入也可以恢复。
#[test]
fn changing_or_revoking_a_nested_import_recomputes_the_initial_styles() {
    use crate::{
        fonts::FontRegistry,
        local_resource::{ResourceKind, ResourceProvider},
        style::{load_document_styles_in, TREE_CALLS},
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    #[derive(Default)]
    struct Book {
        version: AtomicUsize,
        reads: AtomicUsize,
    }
    impl ResourceProvider for Book {
        fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            assert_eq!(kind, ResourceKind::Stylesheet);
            self.reads.fetch_add(1, Ordering::Relaxed);
            match key {
                "book/outer.css" => Some(b"@import 'theme/inner.css';".to_vec()),
                "book/theme/inner.css" => match self.version.load(Ordering::Relaxed) {
                    0 => None,
                    1 => Some(b"p{font-size:19px}".to_vec()),
                    _ => Some(b"p{font-size:21px}".to_vec()),
                },
                _ => panic!("unexpected {key}"),
            }
        }
    }
    let pkg = Arc::new(Book::default());
    let root = ResourceRoot::package(pkg.clone()).with_chapter_flow(ChapterFlow::default());
    let dom =
        DomTree::parse_document("<!doctype html><link rel=stylesheet href=outer.css><p>abc</p>")
            .dom;
    let p = dom
        .nodes
        .iter()
        .find(|node| dom.tag_name(node.id) == Some("p"))
        .unwrap()
        .id;
    let base = Path::new("book");
    let render = |version, paged| {
        pkg.version.store(version, Ordering::Relaxed);
        TREE_CALLS.set(0);
        pkg.reads.store(0, Ordering::Relaxed);
        let mut engine =
            load_document_styles_in(&dom, base, &root, None, &mut FontRegistry::new()).unwrap();
        let styles = engine.initial_styles(&dom, base, None, [200., 100.], paged);
        assert_eq!(pkg.reads.load(Ordering::Relaxed), 2);
        assert_eq!(styles[&p].font_size, [16., 19., 21.][version]);
    };
    for (first, next) in [(1, 1), (1, 2), (1, 0), (0, 2), (0, 0)] {
        render(first, false);
        render(next, true);
        assert_eq!(TREE_CALLS.get(), usize::from(first != next));
    }
}

#[test]
fn adopted_layer_media_mode_and_container_inputs_are_not_interchangeable() {
    use crate::{
        fonts::FontRegistry,
        style::{load_document_styles_in, AdoptedSheet, Pointer, TREE_CALLS},
    };
    let flow = ChapterFlow::default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = ResourceRoot::new(dir).with_chapter_flow(flow);
    let dom = DomTree::parse_document("<!doctype html><p>abc</p>").dom;
    let p = dom
        .nodes
        .iter()
        .find(|node| dom.tag_name(node.id) == Some("p"))
        .unwrap()
        .id;
    let render = |css: &str, paged: bool, pointers: Pointers, quirks, scripting| {
        TREE_CALLS.set(0);
        let adopted = AdoptedSheet {
            css: css.into(),
            predeclared_layer: Some("test"),
        };
        let mut engine =
            load_document_styles_in(&dom, dir, &root, Some(&adopted), &mut FontRegistry::new())
                .unwrap();
        engine.pointers = pointers;
        engine.quirks = quirks;
        engine.scripting = scripting;
        engine.initial_styles(&dom, dir, Some(&adopted), [200., 100.], paged)[&p].font_size
    };
    let css = "p{font-size:19px}@media (pointer:fine){p{font-size:20px}}";
    let none = Pointers::NONE;
    for (text, pointers, quirks, script, expected) in [
        ("p{font-size:21px}", none, false, true, 21.),
        (css, Pointers::new(&[Pointer::FineHover]), false, true, 20.),
        (css, none, true, true, 19.),
        (css, none, false, false, 19.),
    ] {
        assert_eq!(render(css, false, none, false, true), 19.);
        assert_eq!(render(text, true, pointers, quirks, script), expected);
        assert_eq!(TREE_CALLS.get(), 1);
    }
    let container = "body{container-type:inline-size}p{font-size:19px;width:50cqw}";
    render(container, false, none, false, true);
    render(container, true, none, false, true);
    assert_eq!(TREE_CALLS.get(), 1);
}
