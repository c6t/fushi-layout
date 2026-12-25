use super::{Endpoint, Error, Point, Version};
use crate::endpoint::PROTOCOL;
use crate::{ResourceKind, ResourceProvider, View};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
struct Package {
    changed: AtomicBool,
    deny_font: AtomicBool,
    fonts: AtomicUsize,
}

impl ResourceProvider for Package {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        match (kind, key) {
            (ResourceKind::Stylesheet, "sheet.css") => {
                let style = if self.changed.load(Ordering::Relaxed) {
                    "p{color:green;font-size:20px;line-height:32px}"
                } else {
                    "p{color:blue}"
                };
                Some(style.as_bytes().to_vec())
            }
            (ResourceKind::Font, "a.woff") => {
                self.fonts.fetch_add(1, Ordering::Relaxed);
                (!self.deny_font.load(Ordering::Relaxed)).then(|| {
                    include_bytes!("../../../../fl_engine/tests/corpus/assets/ahem.woff").to_vec()
                })
            }
            _ => None,
        }
    }
}

fn chapter(package: Arc<Package>, mode: &str, theme: &str, css: &str) -> (Endpoint, Version) {
    let mut host = Endpoint::package(package);
    let view = View {
        width: 160.,
        height: 110.,
        writing_mode: mode.into(),
        theme: theme.into(),
        dpr: 1.5,
        ..View::default()
    };
    let body = "<p>a <ruby>bc<rt>z</rt></ruby> def gh i</p>".repeat(10);
    let html=format!("<!doctype html><html data-fl-flow='neutral'><link rel='stylesheet' href='sheet.css'><style>@font-face{{font-family:A;src:url(a.woff)}}body{{margin:0;font:14px/22px A}}p{{margin:0}}{css}</style><body>{body}");
    host.load_chapter(&html, view, "book".into(), 50, None)
        .unwrap();
    let doc = host.session.document.as_ref().unwrap();
    assert!(doc.snapshot.chapter_flow.is_some());
    let version = doc.snapshot.version;
    (host, version)
}

#[derive(PartialEq)]
struct Page {
    image: Vec<u8>,
    info: Value,
    hits: Vec<Value>,
    selections: Vec<Result<Value, Error>>,
}

fn read(host: &mut Endpoint, version: Version) -> Vec<Page> {
    let mut result = Vec::new();
    loop {
        let page = result.len();
        let request = json!({"op":"native_page","version":{"document":version.document,"revision":version.revision},"target":{"kind":"page","index":page}});
        let reply = host
            .dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
            .unwrap();
        assert!(!reply.png.is_empty());
        let count = reply.metadata["pages"].as_u64().unwrap() as usize;
        assert!(count > 1 && page < count);
        let mut hits = Vec::new();
        let mut selections = Vec::new();
        for x in [6., 52., 94., 144.] {
            for y in [7., 39., 83.] {
                let p = Point { page, x, y };
                let focus = Point {
                    page,
                    x: x + 6.,
                    y: y + 4.,
                };
                hits.push(
                    host.page_pick(version, page, Point { page, x, y }, None)
                        .unwrap()
                        .metadata,
                );
                // 空白、同一插入点或跨越注音边界时选区无效。完整比较每个拒绝与成功结果。
                let selection = host
                    .page_pick(version, page, p, Some(focus))
                    .map(|reply| reply.metadata);
                assert!(matches!(selection, Ok(_) | Err(Error::InvalidRange)));
                selections.push(selection);
            }
        }
        result.push(Page {
            image: reply.png,
            info: reply.metadata,
            hits,
            selections,
        });
        if result.len() == count {
            return result;
        }
    }
}

fn compare(host: &mut Endpoint, version: Version) -> Vec<Page> {
    let warm = read(host, version);
    let doc = host.session.document.as_mut().unwrap();
    doc.pages = None;
    doc.snapshot.chapter_flow = None;
    doc.snapshot.rasters = Default::default();
    let fresh = read(host, version);
    assert_eq!(warm.len(), fresh.len());
    for (i, (a, b)) in warm.iter().zip(&fresh).enumerate() {
        assert_eq!(a.info, b.info, "页 {i} 定位或语义");
        assert_eq!(a.hits, b.hits, "页 {i} 命中");
        assert_eq!(a.selections, b.selections, "页 {i} 选择");
        assert!(a.image == b.image, "页 {i} 像素");
    }
    warm
}

#[test]
fn page_positions_selections_and_pixels_match_fresh_layout() {
    for (mode,theme,css) in [
        ("horizontal-tb","light","p:first-child::first-letter{float:left;font-size:20px}p:nth-child(4){transform:rotate(5deg)}"),
        ("vertical-rl","dark","p::before{content:'xy'}p:nth-child(6){break-before:page}"),
        ("vertical-lr","sepia","p{border-inline-start:1px solid red;text-decoration:underline wavy}"),
        ("horizontal-tb","dark","body{columns:2;column-gap:4px}p{overflow-wrap:anywhere}"),
        ("horizontal-tb","sepia","@page:right{margin:4px 12px}@page:left{margin:8px 4px}"),
    ] {
        let (mut host,version)=chapter(Arc::default(),mode,theme,css);
        let pages=compare(&mut host,version);
        let mut located=0;
        for page in &pages {
            assert_eq!(page.info["unplaced"],0,"{mode} {css}");
            located+=page.info["count"].as_u64().unwrap();
        }
        assert_eq!(located,50,"{mode} {css}");
        assert!(pages.iter().flat_map(|p|&p.hits).any(|hit|hit.get("position").is_some()));
        assert!(pages.iter().flat_map(|p|&p.selections).any(Result::is_ok),"{mode} {css}");
    }
}

#[test]
fn page_reads_new_styles_and_honours_revoked_font_access() {
    let package = Arc::new(Package::default());
    let (mut host, version) = chapter(package.clone(), "horizontal-tb", "light", "");
    let baseline = read(&mut host, version);
    for change_css in [true, false] {
        let package = Arc::new(Package::default());
        let (mut host, version) = chapter(package.clone(), "horizontal-tb", "light", "");
        let reads = package.fonts.load(Ordering::Relaxed);
        assert!(reads > 0);
        package.changed.store(change_css, Ordering::Relaxed);
        package.deny_font.store(!change_css, Ordering::Relaxed);
        let changed = compare(&mut host, version);
        assert!(package.fonts.load(Ordering::Relaxed) > reads);
        assert!(baseline[0].image != changed[0].image);
    }
}

#[test]
fn fractional_scroll_preserves_pagination_and_rechecks_chapter_resources() {
    for change_css in [true, false] {
        let package = Arc::new(Package::default());
        let (mut host, mut version) = chapter(package.clone(), "horizontal-tb", "light", "");
        for y in [20.4, 33.125] {
            version = host.session.scroll_to(version, [0., y]).unwrap();
            let page = host.session.snapshot(version).unwrap();
            assert_eq!(page.layout.script_geometry.viewport_scroll, [0., y]);
            assert!(page.chapter_flow.is_some());
        }
        let before = host.session.snapshot(version).unwrap().png().unwrap();
        let reads = package.fonts.load(Ordering::Relaxed);
        package.changed.store(change_css, Ordering::Relaxed);
        package.deny_font.store(!change_css, Ordering::Relaxed);
        version = host.session.scroll_to(version, [0., 33.126]).unwrap();
        assert!(package.fonts.load(Ordering::Relaxed) > reads);
        let changed = host.session.snapshot(version).unwrap();
        assert!(changed.chapter_flow.is_some());
        let image = changed.png().unwrap();
        assert!(before != image);
        let (mut fresh, version2) = chapter(package, "horizontal-tb", "light", "");
        let version2 = fresh.session.scroll_to(version2, [0., 33.126]).unwrap();
        assert!(image == fresh.session.snapshot(version2).unwrap().png().unwrap());
        compare(&mut host, version);
    }
}

// 独立宿主拥有不同文档代号。先逐条校验回执绑定的实际版本，再在同一个代号下比较内容。
fn same_document(info: &mut Value, version: Version, expected: Version) {
    assert_ne!(version.document, expected.document);
    assert_eq!(version.revision, expected.revision);
    assert_eq!(info["document"], version.document);
    assert_eq!(info["revision"], version.revision);
    info["document"] = json!(expected.document);
}

fn pages_for_document(host: &mut Endpoint, version: Version, expected: Version) -> Vec<Page> {
    let mut pages = read(host, version);
    for page in &mut pages {
        same_document(&mut page.info, version, expected);
        for hit in page
            .hits
            .iter_mut()
            .chain(page.selections.iter_mut().flatten())
        {
            same_document(hit, version, expected);
        }
    }
    pages
}

#[test]
fn reflow_after_pagination_publishes_only_a_complete_view() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let css =
            "p{width:86px;height:auto}@media(min-height:130px){p:nth-child(3){font-size:21px}}";
        let (mut host, version) = chapter(Arc::default(), mode, "light", css);
        let original = read(&mut host, version);
        let mut view = host.session.snapshot(version).unwrap().view.clone();
        view.height += 24.;
        let error = || Error::Render("中止换帧".into());
        let result = host
            .session
            .reflow_with(version, view.clone(), |_| Err::<(), _>(error()));
        assert_eq!(result, Err(error()));
        assert!(read(&mut host, version) == original);

        let next = host.session.reflow(version, view.clone()).unwrap();
        assert!(matches!(host.session.snapshot(version), Err(Error::Stale)));
        let (mut fresh, key) = chapter(Arc::default(), mode, "light", css);
        fresh
            .session
            .document
            .as_mut()
            .unwrap()
            .snapshot
            .chapter_flow = None;
        let cold = fresh.session.reflow(key, view).unwrap();
        assert_eq!(next, version.next().unwrap());
        assert_eq!(cold, key.next().unwrap());
        let png = |e: &Endpoint, v| e.session.snapshot(v).unwrap().png().unwrap();
        assert!(png(&host, next) == png(&fresh, cold));
        assert!(
            read(&mut host, next) == pages_for_document(&mut fresh, cold, next),
            "{mode}"
        );
    }
}

#[test]
fn refreshing_a_retained_chapter_rechecks_resources_after_its_first_page() {
    for change_css in [true, false] {
        let package = Arc::new(Package::default());
        let css = "p{width:86px}";
        let (mut host, version) = chapter(package.clone(), "horizontal-tb", "light", css);
        let before = read(&mut host, version);
        let reads = package.fonts.load(Ordering::Relaxed);
        package.changed.store(change_css, Ordering::Relaxed);
        package.deny_font.store(!change_css, Ordering::Relaxed);
        let update = host.refresh_chapter(version, None).unwrap();
        assert!(package.fonts.load(Ordering::Relaxed) > reads);
        let next = version.next().unwrap();
        let (mut fresh, key) = chapter(package, "horizontal-tb", "light", css);
        fresh
            .session
            .document
            .as_mut()
            .unwrap()
            .snapshot
            .chapter_flow = None;
        let mut cold = fresh.refresh_chapter(key, None).unwrap();
        let other = key.next().unwrap();
        same_document(&mut cold.metadata, other, next);
        assert!(update.png == cold.png);
        assert_eq!(update.metadata, cold.metadata);
        let pages = read(&mut host, next);
        assert!(before[0].image != pages[0].image);
        assert!(pages == pages_for_document(&mut fresh, other, next));
    }
}
