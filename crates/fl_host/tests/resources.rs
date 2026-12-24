use fl_host::{ResourceKind as Kind, ResourceProvider, Session, View};
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Book {
    files: BTreeMap<String, Vec<u8>>,
    calls: Mutex<Vec<(Kind, String)>>,
}

impl ResourceProvider for Book {
    fn read(&self, kind: Kind, key: &str, max: u64) -> Option<Vec<u8>> {
        self.calls.lock().unwrap().push((kind, key.into()));
        let data = self.files.get(key)?;
        assert!(data.len() as u64 <= max);
        Some(data.clone())
    }
}

#[path = "resources/css_images.rs"]
mod css_images;

const HTML: &str = r#"<!doctype html><link rel="stylesheet" href="css/book.css">
<body>ABC<img srcset="art/red%20box.svg?v 1x, unused.svg 2x">
<iframe src="sub/doc.html" width="90" height="60"></iframe>"#;

#[test]
fn package_matches_disk_through_reflow_and_replacement() {
    let mut book = Book::default();
    for (name, text) in [
        ("css/book.css", "@import 'nested/text.css';"),
        ("css/nested/text.css", "@font-face{font-family:Test;src:url(../../a.woff)}body{font:24px Test;background:lime image-set(url(../../art/bg.svg) 1x, url(unused.svg) 2x)}iframe{border:5px solid;border-image:url(../../art/border.svg) 4}p{background:url(unused.svg)}"),
        ("art/red box.svg", "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='40'><rect width='30' height='40' fill='red'/></svg>"),
        ("sub/doc.html", "<img src='../art/red%20box.svg'>"),
        ("clip.ogg", "audio"),
        ("app.js", "script"),
    ] { book.files.insert(name.into(), text.as_bytes().to_vec()); }
    for key in ["art/bg.svg", "art/border.svg"] {
        book.files
            .insert(key.into(), book.files["art/red box.svg"].clone());
    }
    book.files.insert(
        "a.woff".into(),
        include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec(),
    );
    let dir = std::env::temp_dir().join(format!("fl-provider-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (key, bytes) in &book.files {
        let path = dir.join(key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let book = Arc::new(book);
    let mut disk = Session::default();
    let mut package = Session::default();
    let mut view = View::default();
    let mut a = disk.load(HTML, &dir, view.clone()).unwrap();
    let mut b = package
        .load_package(HTML, book.clone(), view.clone())
        .unwrap();
    for width in [360., 250.] {
        if width != view.width {
            view.width = width;
            a = disk.reflow(a, view.clone()).unwrap();
            b = package.reflow(b, view.clone()).unwrap();
        }
        let left = disk.snapshot(a).unwrap();
        let right = package.snapshot(b).unwrap();
        let mut dump = left.layout.layout_dump.clone();
        dump.meta
            .case_id
            .clone_from(&right.layout.layout_dump.meta.case_id);
        assert_eq!(dump.to_json(), right.layout.layout_dump.to_json());
        assert_eq!(left.frame, right.frame);
        assert_eq!(left.png().unwrap(), right.png().unwrap());
    }
    for (kind, key) in [(Kind::Audio, "clip.ogg"), (Kind::Script, "app.js")] {
        let bytes = package.media(b, kind, key).unwrap().unwrap();
        assert_eq!(bytes, book.files[key]);
        assert_eq!(disk.media(a, kind, key).unwrap().unwrap(), bytes);
    }
    let calls = book.calls.lock().unwrap().clone();
    for (kind, key) in [
        (Kind::Stylesheet, "css/nested/text.css"),
        (Kind::Font, "a.woff"),
        (Kind::Image, "art/red box.svg"),
        (Kind::Image, "art/bg.svg"),
        (Kind::Image, "art/border.svg"),
        (Kind::Frame, "sub/doc.html"),
    ] {
        assert!(calls.contains(&(kind, key.into())), "{calls:?}");
    }
    assert!(calls.iter().all(|(_, key)| !key.ends_with("unused.svg")));
    let mut missing = Book {
        files: book.files.clone(),
        ..Book::default()
    };
    missing.files.remove("art/red box.svg");
    let next = package.load_package(HTML, Arc::new(missing), view).unwrap();
    assert!(package.media(b, Kind::Audio, "clip.ogg").is_err());
    assert_ne!(
        disk.snapshot(a).unwrap().png().unwrap(),
        package.snapshot(next).unwrap().png().unwrap()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn package_rejects_escaping_and_remote_keys_before_callback() {
    let book = Arc::new(Book::default());
    let mut session = Session::default();
    let v = session.load_package("<link rel=stylesheet href='../secret'><iframe src='file:///secret'></iframe><img src='https://example.org/a.png'>", book.clone(), View::default()).unwrap();
    for href in [
        "../secret",
        "%2e%2e/secret",
        "a/../../secret",
        "/etc/f",
        "file:///tmp/f",
        "https://example.org",
        "//server/file",
        "%00x",
        "C:/a",
    ] {
        assert!(session.media(v, Kind::Script, href).unwrap().is_none());
    }
    assert!(book.calls.lock().unwrap().is_empty());
}

#[test]
fn host_fallback_rescues_missing_families_without_overriding_author_fonts() {
    use fl_engine::fonts::{FontRegistry, LoadedFont};
    struct Package(Vec<LoadedFont>);
    impl ResourceProvider for Package {
        fn fallback_fonts(&self) -> &[LoadedFont] {
            &self.0
        }
        fn read(&self, kind: Kind, key: &str, _: u64) -> Option<Vec<u8>> {
            (kind == Kind::Font && key == "author.woff")
                .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
        }
    }
    let mut registry = FontRegistry::new();
    registry
        .load_bytes(
            "host",
            include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec(),
        )
        .unwrap();
    let fallback = Arc::new(Package(vec![registry.get("host").unwrap().clone()]));
    let render = |family: &str, package: Arc<Package>| {
        let mut s = Session::default();
        let v=s.load_package(&format!("<!doctype html><style>@font-face{{font-family:Author;src:url(author.woff)}}p{{font:24px {family}}}p::after{{content:'B'}}</style><p>A</p>"),package,View::default()).unwrap();
        let page = s.snapshot(v).unwrap();
        (
            page.text.body.value.clone(),
            page.png().unwrap(),
            page.frame.clone(),
        )
    };
    let named = render("Author", Arc::new(Package(vec![])));
    let missing = render("Unavailable, sans-serif", fallback.clone());
    assert!(missing.0.contains('A'));
    assert_eq!(named.1, missing.1);
    assert_eq!(named.2, render("Author", fallback).2);
    assert_ne!(
        missing.1,
        render("Unavailable, sans-serif", Arc::new(Package(vec![]))).1
    );
}

#[test]
fn a_float_is_above_in_flow_block_backgrounds_but_below_positioned_content() {
    let mut s = Session::default();
    let v = s
        .load_package(
            include_str!("float_hit.html"),
            Arc::new(Book::default()),
            View::default(),
        )
        .unwrap();
    let hit = |x, y| s.hit(v, x, y).unwrap().unwrap().path.to_owned();
    assert_eq!(hit(165., 25.), "1/0/0");
    assert_eq!(hit(140., 12.), "1/0/2");
    assert_eq!(hit(50., 30.), "1/0/1");
}

#[test]
fn cached_rasters_match_direct_paint_after_reflow_and_document_replacement() {
    fn compare(s: &Session, v: fl_host::Version) -> Vec<u8> {
        let snap = s.snapshot(v).unwrap();
        let direct = fl_engine::rasterize(&snap.frame, &snap.fonts)
            .unwrap()
            .encode_png()
            .unwrap();
        assert!(snap.png().unwrap() == direct);
        assert!(snap.png().unwrap() == direct);
        direct
    }
    let mut s = Session::default();
    let html = r#"<!doctype html><style>body{margin:0;height:800px;background:linear-gradient(#023,#fa7)}img{width:50vw;height:35px;opacity:.65}</style>
        <img src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='30' height='30'%3E%3Crect width='20' height='20' fill='red'/%3E%3C/svg%3E">"#;
    let mut view = View {
        width: 180.,
        height: 150.,
        ..Default::default()
    };
    let v = s
        .load_package(html, Arc::new(Book::default()), view.clone())
        .unwrap();
    let first = compare(&s, v);
    let v = s.scroll_to(v, [0., 12.]).unwrap();
    assert!(first != compare(&s, v));
    let v = s.scroll_to(v, [0., 0.]).unwrap();
    assert!(first == compare(&s, v));
    view.dpr = 2.;
    let v = s.reflow(v, view.clone()).unwrap();
    let red = compare(&s, v);
    let v = s
        .load_package(
            &html.replace("red", "blue"),
            Arc::new(Book::default()),
            view,
        )
        .unwrap();
    assert!(red != compare(&s, v));
}

#[test]
fn live_package_font_reuse_still_requires_a_fresh_grant_on_reflow() {
    struct Font(Mutex<bool>);
    impl ResourceProvider for Font {
        fn read(&self, kind: Kind, key: &str, _: u64) -> Option<Vec<u8>> {
            assert_eq!((kind, key), (Kind::Font, "font.woff"));
            (*self.0.lock().unwrap())
                .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
        }
    }
    let mut session = Session::default();
    let provider = Arc::new(Font(Mutex::new(true)));
    let html="<!doctype html><style>@font-face{font-family:T;src:url(font.woff)}body{font:1rem T}</style>ABC";
    let version = session
        .load_package(html, provider.clone(), View::default())
        .unwrap();
    let get = |s: &Session, v| {
        s.snapshot(v)
            .unwrap()
            .fonts
            .get("T")
            .map(|f| f.data.clone())
    };
    let original = get(&session, version).unwrap();
    let next = session
        .reflow(
            version,
            View {
                font_size: 18.,
                ..View::default()
            },
        )
        .unwrap();
    assert!(Arc::ptr_eq(&get(&session, next).unwrap(), &original));
    *provider.0.lock().unwrap() = false;
    let revoked = session
        .reflow(
            next,
            View {
                font_size: 20.,
                ..View::default()
            },
        )
        .unwrap();
    assert!(get(&session, revoked).is_none());
    *provider.0.lock().unwrap() = true;
    let other = session
        .load_package(html, provider, View::default())
        .unwrap();
    assert!(!Arc::ptr_eq(&get(&session, other).unwrap(), &original));
}
