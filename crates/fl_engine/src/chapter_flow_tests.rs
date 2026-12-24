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
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let root = ResourceRoot::new(&dir).with_chapter_flow(flow.clone());
    render_host_tree_with_pointers(
        DomTree::parse_document_scripting(html, false),
        &dir,
        opts,
        &Axes::default(),
        root,
        None,
        Pointers::file_input(),
    )
    .unwrap();
    assert!(flow.0.lock().unwrap().is_some());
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
    assert!(flow.0.lock().unwrap().is_none());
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
    assert!(flow.0.lock().unwrap().is_none());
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
