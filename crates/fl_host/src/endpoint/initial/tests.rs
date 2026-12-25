use super::*;
use crate::{endpoint::PROTOCOL, Input, ResourceKind, ResourceProvider};
use serde_json::Value;
use std::sync::{Arc, Mutex};

const HTML: &str = r#"<!doctype html><link href="a.css" rel="stylesheet"><body>A B C"#;
const CSS: &str =
    "@font-face{font-family:A;src:url(a.woff)}body{margin:0;font:24px A;background:green}";
const FONT: &[u8] = include_bytes!("../../../../fl_engine/tests/corpus/assets/ahem.woff");

#[derive(Default)]
struct Book {
    calls: Mutex<Vec<(ResourceKind, String, u64)>>,
    css: Mutex<Option<String>>,
    font: Mutex<bool>,
    image: Mutex<Option<String>>,
}

impl ResourceProvider for Book {
    fn read(&self, kind: ResourceKind, key: &str, max: u64) -> Option<Vec<u8>> {
        self.calls.lock().unwrap().push((kind, key.into(), max));
        let data = match (kind, key) {
            (ResourceKind::Image, "c/art.svg") => {
                self.image.lock().unwrap().as_ref()?.as_bytes().to_vec()
            }
            (ResourceKind::Stylesheet, "c/a.css") => {
                self.css.lock().unwrap().as_ref()?.as_bytes().to_vec()
            }
            (ResourceKind::Stylesheet, "c/other.css") => b"body{background:blue}".to_vec(),
            (ResourceKind::Font, "c/a.woff") if *self.font.lock().unwrap() => FONT.to_vec(),
            _ => return None,
        };
        assert!(data.len() as u64 <= max);
        Some(data)
    }
}
impl Book {
    fn fixture() -> Arc<Self> {
        Arc::new(Self {
            css: Mutex::new(Some(CSS.into())),
            font: Mutex::new(true),
            ..Self::default()
        })
    }
    fn take(&self) -> Vec<(ResourceKind, String, u64)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

fn request(chapter: bool) -> Value {
    let mut r = json!({"op":"load","entry":"c/page.html","html":HTML,"view":{
        "width":190,"height":120,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"
    }});
    if chapter {
        r["op"] = json!("load_chapter");
        r["chapter"] = json!("book/1");
        r["units"] = json!(3);
    }
    r
}

fn run(host: &mut Endpoint, req: &Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(req).unwrap())
}

fn version(p: &Reply) -> Version {
    Version {
        document: p.metadata["document"].as_u64().unwrap(),
        revision: p.metadata["revision"].as_u64().unwrap(),
    }
}

fn eq_reply(a: &Reply, b: &Reply) {
    let mut expected = a.metadata.clone();
    expected["document"] = b.metadata["document"].clone();
    assert_eq!(expected, b.metadata);
    assert_eq!(a.png, b.png);
}

#[test]
fn identical_input_reuses_geometry_and_renews_ids_and_input_queue() {
    for chapter in [false, true] {
        let book = Book::fixture();
        let mut host = Endpoint::package(book.clone());
        let request = request(chapter);
        let first = run(&mut host, &request).unwrap();
        let recorded = book.take();
        assert_eq!(recorded.len(), 2);
        let old = version(&first);
        let source = host.session.current(old).unwrap().parsed.dom.nodes.as_ptr();
        host.session
            .enqueue(old, Input::Tap { x: 1., y: 2. })
            .unwrap();
        if chapter {
            run(
                &mut host,
                &json!({"op":"native_page","version":{"document":old.document,"revision":0},
              "target":{"kind":"page","index":0}}),
            )
            .unwrap();
            assert!(host.session.current(old).unwrap().pages.is_some());
            book.take();
        }
        let second = run(&mut host, &request).unwrap();
        let new = version(&second);
        assert_ne!(old.document, new.document);
        assert_eq!(new.revision, 0);
        assert!(matches!(host.session.current(old), Err(Error::Stale)));
        assert_eq!(host.session.next_input(new).unwrap(), None);
        let doc = host.session.current(new).unwrap();
        assert!(doc.pages.is_none());
        assert_eq!(source, doc.parsed.dom.nodes.as_ptr());
        let id = format!("host/{}", new.document);
        assert_eq!(doc.snapshot.layout.layout_dump.meta.case_id, id);
        if let Some(base) = &doc.base {
            assert_eq!(base.layout.layout_dump.meta.case_id, id);
        }
        assert_eq!(book.take(), recorded);
        eq_reply(&first, &second);
    }
}

#[test]
fn changed_resource_is_not_retried_and_obsolete_dependencies_are_not_read() {
    let book = Book::fixture();
    let mut host = Endpoint::package(book.clone());
    let request = request(false);
    let original = run(&mut host, &request).unwrap();
    let recorded = book.take();
    assert_eq!(recorded.len(), 2);
    *book.font.lock().unwrap() = false;
    let no_font = run(&mut host, &request).unwrap();
    assert_eq!(book.take(), recorded);
    assert_ne!(original.png, no_font.png);
    let denied_again = run(&mut host, &request).unwrap();
    eq_reply(&no_font, &denied_again);
    assert_eq!(book.take(), recorded);
    *book.font.lock().unwrap() = true;
    eq_reply(&original, &run(&mut host, &request).unwrap());
    assert_eq!(book.take(), recorded);
    *book.css.lock().unwrap() = Some("@import 'other.css';".into());
    let changed = run(&mut host, &request).unwrap();
    let css_calls = book.take();
    assert_eq!(css_calls.len(), 2);
    assert_eq!(css_calls[0], recorded[0]);
    assert_eq!(css_calls[1].1, "c/other.css");
    assert_ne!(changed.png, original.png);
    let mut other = Endpoint::package(book.clone());
    eq_reply(&changed, &run(&mut other, &request).unwrap());
    assert_eq!(book.take(), css_calls);
    *book.css.lock().unwrap() = None;
    let denied = run(&mut host, &request).unwrap();
    assert_eq!(book.take(), recorded[..1]);
    assert_ne!(changed.png, denied.png);
    eq_reply(&denied, &run(&mut other, &request).unwrap());
    assert_eq!(book.take(), recorded[..1]);
}

#[test]
fn viewport_base_dir_and_document_kind_are_inputs_and_failure_is_atomic() {
    let book = Book::fixture();
    let mut host = Endpoint::package(book.clone());
    let mut r = request(false);
    let first = run(&mut host, &r).unwrap();
    let mut invalid = request(true);
    invalid["units"] = json!(17);
    assert!(run(&mut host, &invalid).is_err());
    assert!(host.session.current(version(&first)).is_ok());
    let again = run(&mut host, &r).unwrap();
    eq_reply(&first, &again);
    r["view"]["width"] = json!(212);
    assert_ne!(first.png, run(&mut host, &r).unwrap().png);
    r["entry"] = json!("b/page.html");
    book.take();
    let outside = run(&mut host, &r).unwrap();
    let calls = book.take();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "b/a.css");
    r["op"] = json!("load_chapter");
    r["chapter"] = json!("doc");
    r["units"] = json!(3);
    let chapter = run(&mut host, &r).unwrap();
    assert_eq!(chapter.png, outside.png);
    assert_eq!(chapter.metadata["units"], 3);
    assert!(outside.metadata.get("units").is_none());
    run(&mut host, &json!({"op":"close"})).unwrap();
    assert!(host.session.recorded.is_none());
    assert!(matches!(run(&mut host, &r), Err(Error::Closed)));
}

#[test]
fn diagnostics_script_execution_and_subframes_are_not_short_circuited() {
    use fl_engine::style::unsupported;
    let mut host = Endpoint::interactive(Book::fixture());
    let mut r = request(false);
    r["html"] = json!("<style>body{unrecognized-setting:yes}</style><body>abc");
    run(&mut host, &r).unwrap();
    assert!(host.session.recorded.is_some());
    let (reply, report) = unsupported::collect(|| run(&mut host, &r));
    reply.unwrap();
    assert!(report
        .unknown_properties
        .contains_key("unrecognized-setting"));
    assert!(host.session.recorded.is_none());
    for html in [
        "<iframe src='sub.html'></iframe>",
        "<iframe srcdoc='<p>AB</p>'></iframe>",
        "<iframe src='data:text/html,ABC'></iframe>",
        "<iframe></iframe>",
    ] {
        r["html"] = json!(html);
        let first = run(&mut host, &r).unwrap();
        assert!(host.session.recorded.is_none(), "{html}");
        let next = run(&mut host, &r).unwrap();
        assert_ne!(version(&first), version(&next));
        eq_reply(&first, &next);
    }
    r.as_object_mut().unwrap().remove("entry");
    r["html"] = json!("<body>abc<script>document.body.textContent='new'</script>");
    r["op"] = json!("load_interactive");
    let a = run(&mut host, &r).unwrap();
    let b = run(&mut host, &r).unwrap();
    assert_ne!(version(&a), version(&b));
    eq_reply(&a, &b);
    assert!(host
        .session
        .recorded
        .as_ref()
        .is_some_and(|r| r.loaded.is_none() && r.current.script.is_some()));
    assert!(matches!(host.scripts, Scripts::Running(..)));
}

#[test]
fn equal_length_image_substitution_and_denial_change_the_pixels() {
    let book = Book::fixture();
    let mut host = Endpoint::package(book.clone());
    let mut r = request(false);
    r["html"] = json!("<!doctype html><body><img width=48 height=48 src='art.svg'>");
    let image = |color: &str| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><rect width="48" height="48" fill="{color}"/></svg>"#
        )
    };
    let mut last = None;
    for color in [Some("blue"), Some("lime"), None, Some("lime")] {
        *book.image.lock().unwrap() = color.map(image);
        let response = run(&mut host, &r).unwrap();
        let calls = book.take();
        assert!(!calls.is_empty());
        assert!(calls
            .iter()
            .all(|(k, key, _)| *k == ResourceKind::Image && key == "c/art.svg"));
        eq_reply(&response, &run(&mut host, &r).unwrap());
        assert_eq!(calls, book.take());
        eq_reply(
            &response,
            &run(&mut Endpoint::package(book.clone()), &r).unwrap(),
        );
        assert_eq!(calls, book.take());
        if let Some(old) = last {
            assert_ne!(old, response.png);
        }
        last = Some(response.png);
    }
}

#[test]
fn retained_scroll_disposes_only_the_record_of_a_replaced_view() {
    let mut r = request(false);
    r["html"] = json!(
        "<!doctype html><body style='margin:0'><div style='height:85px;background:green'></div><div style='height:600px;background:blue'></div>"
    );
    let mut host = Endpoint::package(Book::fixture());
    let first = run(&mut host, &r).unwrap();
    let v = version(&first);
    assert_eq!(first.metadata["generation"], v.revision);
    let at = |revision: u64, y: u64| {
        json!({"op":"scroll","version":{"document":v.document,"revision":revision},
        "x":0,"y":y,"retained":{"generation":first.metadata["generation"],"offsets":[[0,0]]}})
    };
    assert!(matches!(run(&mut host, &at(1, 30)), Err(Error::Stale)));
    assert!(host.session.recorded.is_some());
    let kept = run(&mut host, &at(0, 0)).unwrap();
    assert!(kept.png.is_empty());
    assert_eq!(version(&kept), v);
    assert!(host.session.recorded.is_some());
    let moved = run(&mut host, &at(0, 30)).unwrap();
    assert_eq!(moved.metadata["reuse"]["index"], 0);
    assert_eq!(version(&moved).revision, v.revision + 1);
    assert!(host.session.recorded.is_none());
    eq_reply(&first, &run(&mut host, &r).unwrap());
}

#[test]
fn changing_view_or_scroll_invalidates_the_initial_state() {
    let mut r = request(false);
    r["html"] = json!(concat!(
        "<!doctype html><style>body{margin:0}p{height:180px;margin:0;background:lime}",
        "p+p{background:blue}</style><p></p><p></p>"
    ));
    let mut host = Endpoint::package(Book::fixture());
    let first = run(&mut host, &r).unwrap();
    assert!(host.session.recorded.is_some());
    let scroll = json!({"op":"scroll","version":{"document":version(&first).document,"revision":0},"x":0,"y":180});
    let moved = run(&mut host, &scroll).unwrap();
    assert_eq!(moved.metadata["scroll"], json!([0.0, 180.0]));
    assert_ne!(moved.png, first.png);
    assert!(host.session.recorded.is_none());
    let next = run(&mut host, &r).unwrap();
    eq_reply(&first, &next);
    let mut v = r["view"].clone();
    v["width"] = json!(281);
    let reflow = json!({
        "op":"reflow", "version":{"document":version(&next).document,"revision":0},
        "view":v
    });
    let changed = run(&mut host, &reflow).unwrap();
    assert_ne!(changed.png, next.png);
    assert!(host.session.recorded.as_ref().unwrap().loaded.is_none());
    eq_reply(&first, &run(&mut host, &r).unwrap());
}
fn reflow(host: &mut Endpoint, last: &Reply, width: u64) -> Result<Reply, Error> {
    let v = version(last);
    let mut view = request(false)["view"].clone();
    view["width"] = json!(width);
    run(
        host,
        &json!({
            "op":"reflow","version":{"document":v.document,"revision":v.revision},"view":view
        }),
    )
}

fn geometry(host: &Endpoint, reply: &Reply) -> *const fl_engine::frame::Command {
    host.session
        .snapshot(version(reply))
        .unwrap()
        .frame
        .commands
        .as_ptr()
}

#[test]
fn revisiting_a_view_restores_geometry_with_a_new_generation_after_revalidation() {
    for chapter in [false, true] {
        let book = Book::fixture();
        let mut host = Endpoint::package(book.clone());
        let mut r = request(chapter);
        r["html"] = json!(format!("{HTML}<div style='height:400px'></div>"));
        let first = run(&mut host, &r).unwrap();
        let calls = book.take();
        let first_geometry = geometry(&host, &first);
        let larger = reflow(&mut host, &first, 241).unwrap();
        let larger_geometry = geometry(&host, &larger);
        assert_ne!(first_geometry, larger_geometry);
        assert_eq!(book.take(), calls);
        assert_ne!(larger.png, first.png);
        let mut last = larger;
        for i in 0..6 {
            let old = version(&last);
            host.session
                .enqueue(old, Input::Tap { x: 11., y: 1. })
                .unwrap();
            if chapter {
                run(&mut host,&json!({
                    "op":"native_page","version":{"document":old.document,"revision":old.revision},
                    "target":{"kind":"page","index":0}
                })).unwrap();
                assert!(host.session.current(old).unwrap().pages.is_some());
                book.take();
            }
            let narrow = i % 2 == 0;
            let width = if narrow { 190 } else { 241 };
            let changed = reflow(&mut host, &last, width).unwrap();
            assert_eq!(book.take(), calls);
            let v = version(&changed);
            assert_eq!(v.document, old.document);
            assert_eq!(v.revision, old.revision + 1);
            assert!(matches!(host.session.current(old), Err(Error::Stale)));
            assert!(host.session.current(v).unwrap().pages.is_none());
            assert!(host.session.next_input(v).unwrap().is_none());
            assert_eq!(changed.metadata["generation"], v.revision);
            assert_eq!(
                geometry(&host, &changed),
                if narrow {
                    first_geometry
                } else {
                    larger_geometry
                }
            );
            let mut independent = Endpoint::package(book.clone());
            let mut other = r.clone();
            other["view"]["width"] = json!(width);
            let direct = run(&mut independent, &other).unwrap();
            assert_eq!(book.take(), calls);
            assert_eq!(changed.png, direct.png);
            for key in ["semantics", "viewport", "limits", "scroll"] {
                assert_eq!(changed.metadata[key], direct.metadata[key]);
            }
            last = changed;
        }
        let fresh = run(&mut host, &r).unwrap();
        assert_ne!(version(&fresh).document, version(&last).document);
        eq_reply(&first, &fresh);
    }
}

#[test]
fn revisit_respects_changed_resources_and_failure_keeps_the_active_view() {
    let book = Book::fixture();
    let mut host = Endpoint::package(book.clone());
    let r = request(false);
    let a = run(&mut host, &r).unwrap();
    let calls = book.take();
    let b = reflow(&mut host, &a, 241).unwrap();
    assert_eq!(book.take(), calls);
    assert!(reflow(&mut host, &b, 0).is_err());
    assert!(book.take().is_empty());
    assert!(host.session.current(version(&b)).is_ok());
    *book.font.lock().unwrap() = false;
    let a2 = reflow(&mut host, &b, 190).unwrap();
    assert_eq!(book.take(), calls);
    assert_ne!(a.png, a2.png);
    let direct = run(&mut Endpoint::package(book.clone()), &r).unwrap();
    assert_eq!(book.take(), calls);
    assert_eq!(direct.png, a2.png);
    *book.css.lock().unwrap() = None;
    let b2 = reflow(&mut host, &a2, 241).unwrap();
    assert_eq!(book.take(), calls[..1]);
    assert_ne!(b2.png, b.png);
    let a3 = reflow(&mut host, &b2, 190).unwrap();
    assert_eq!(book.take(), calls[..1]);
    assert_ne!(a2.png, a3.png);
}
#[test]
fn changes_of_theme_and_pointer_settings_require_their_own_layout() {
    let book = Book::fixture();
    let mut host = Endpoint::package(book.clone());
    let mut req = request(false);
    *book.css.lock().unwrap() = Some("body{background:blue}@media (prefers-color-scheme: dark){body{background:red}} @media(pointer:coarse){body{background:lime}}".into());
    let a = run(&mut host, &req).unwrap();
    let css = book.take();
    assert_eq!(css.len(), 1);
    let b = reflow(&mut host, &a, 241).unwrap();
    assert_eq!(book.take(), css);
    let mut last = b;
    for (theme, pointers) in [
        ("dark", json!([])),
        ("light", json!(["coarse"])),
        ("light", json!([])),
    ] {
        let v = version(&last);
        req["view"]["theme"] = json!(theme);
        req["view"]["pointers"] = pointers;
        let changed=run(&mut host,&json!({
            "op":"reflow","view":req["view"], "version":{"document":v.document,"revision":v.revision}
        })).unwrap();
        assert_eq!(book.take(), css);
        let independent = run(&mut Endpoint::package(book.clone()), &req).unwrap();
        assert_eq!(book.take(), css);
        assert_eq!(changed.png, independent.png);
        assert_ne!(changed.png, last.png);
        last = changed;
    }
    assert_eq!(a.png, last.png);
}

#[test]
fn large_document_changes_view_without_keeping_the_previous_geometry() {
    let mut host = Endpoint::package(Book::fixture());
    let mut req = request(false);
    req["html"] = json!(format!("{HTML}{}", "<!--c-->".repeat(4097)));
    let first = run(&mut host, &req).unwrap();
    let b = reflow(&mut host, &first, 241).unwrap();
    assert!(host.session.recorded.is_none());
    assert_ne!(first.png, b.png);
    let a = reflow(&mut host, &b, 190).unwrap();
    assert_eq!(first.png, a.png);
    assert_eq!(version(&a).revision, 2);
}
fn scripted_request() -> Value {
    let mut req = request(false);
    req["op"] = json!("load_interactive");
    req.as_object_mut().unwrap().remove("entry");
    req["html"] = json!(
        r#"<!doctype html><link rel="stylesheet" href="c/a.css"><body>
        <div id="tap" style="width:90px;height:64px">A</div>
        <script>
        let n=0;
        let tap=document.getElementById("tap");
        tap.onclick=()=>{
            n++;
            tap.textContent=n%2?"AAA":"A";
            location.href="entry://press"+n;
        }
        </script>"#
    );
    req
}

fn tap(host: &mut Endpoint, page: &Reply, index: u64) -> Reply {
    let before = version(page);
    let changed = run(
        host,
        &json!({"op":"activate",
        "version":{"document":before.document,"revision":before.revision},
        "x":12,"y":12}),
    )
    .unwrap();
    assert_eq!(
        changed.metadata["action"],
        json!({"kind":"entry","target":format!("press{index}")})
    );
    assert_eq!(version(&changed).document, before.document);
    assert_eq!(version(&changed).revision, before.revision + 1);
    assert!(matches!(host.session.current(before), Err(Error::Stale)));
    changed
}

fn tree(host: &Endpoint, page: &Reply) -> *const fl_engine::dom::DomNode {
    host.session
        .current(version(page))
        .unwrap()
        .parsed
        .dom
        .nodes
        .as_ptr()
}

#[test]
fn revisiting_a_script_result_moves_the_original_tree_and_still_renews_documents() {
    let book = Book::fixture();
    let mut host = Endpoint::interactive(book.clone());
    let req = scripted_request();
    let front = run(&mut host, &req).unwrap();
    let base = geometry(&host, &front);
    let original = tree(&host, &front);
    let back = tap(&mut host, &front, 1);
    let reverse = tree(&host, &back);
    assert_ne!(reverse, original);
    let mut last = back;
    for step in 2..=6 {
        last = tap(&mut host, &last, step);
        assert_eq!(
            tree(&host, &last),
            if step % 2 == 0 { original } else { reverse }
        );
    }
    let loaded = run(&mut host, &req).unwrap();
    assert_ne!(version(&loaded).document, version(&last).document);
    assert_ne!(tree(&host, &loaded), original);
    assert_eq!(geometry(&host, &loaded), base);
    eq_reply(&front, &loaded);
}

#[test]
fn long_markup_with_a_small_tree_still_renders_without_retaining_script_results() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut req = scripted_request();
    let html = req["html"].as_str().unwrap();
    let build =
        "<script>document.body.appendChild(document.createComment('x'.repeat(1048576)))</script>";
    req["html"] = json!(format!("{html}{build}"));
    let first = run(&mut host, &req).unwrap();
    assert!(host.session.recorded.is_none());
    let second = tap(&mut host, &first, 1);
    assert_ne!(first.png, second.png);
    assert!(host.session.recorded.is_none());
    let third = tap(&mut host, &second, 2);
    assert_eq!(first.png, third.png);
    assert!(host.session.recorded.is_none());
}

#[test]
fn identical_script_results_keep_layout_but_each_click_and_load_really_executes() {
    let book = Book::fixture();
    let mut host = Endpoint::interactive(book.clone());
    let req = scripted_request();
    let first = run(&mut host, &req).unwrap();
    let calls = book.take();
    assert_eq!(calls.len(), 2);
    let a = geometry(&host, &first);
    let second = run(&mut host, &req).unwrap();
    assert_eq!(book.take(), calls);
    assert_ne!(version(&first), version(&second));
    assert_eq!(geometry(&host, &second), a);
    eq_reply(&first, &second);
    let odd = tap(&mut host, &second, 1);
    assert_eq!(book.take(), calls);
    let b = geometry(&host, &odd);
    assert_ne!(a, b);
    assert_ne!(odd.png, first.png);
    let mut even = tap(&mut host, &odd, 2);
    assert_eq!(book.take(), calls);
    assert_eq!(even.png, first.png);
    assert_eq!(geometry(&host, &even), a);
    for i in [3, 5, 7] {
        let next = tap(&mut host, &even, i);
        assert_eq!(book.take(), calls);
        assert_eq!(geometry(&host, &next), b);
        assert_eq!(next.png, odd.png);
        even = tap(&mut host, &next, i + 1);
        assert_eq!(book.take(), calls);
        assert_eq!(geometry(&host, &even), a);
        assert_eq!(even.png, first.png);
    }
    let fresh = run(&mut host, &req).unwrap();
    assert_eq!(book.take(), calls);
    assert_ne!(version(&fresh).document, version(&even).document);
    assert_eq!(geometry(&host, &fresh), a);
    assert!(host.session.recorded.as_ref().unwrap().previous.is_none());
    eq_reply(&first, &fresh);
    assert_eq!(tap(&mut host, &fresh, 1).png, odd.png);
}

#[test]
fn script_results_recheck_grants_and_stop_on_new_stylesheet_content() {
    let book = Book::fixture();
    let mut host = Endpoint::interactive(book.clone());
    let req = scripted_request();
    let a = run(&mut host, &req).unwrap();
    let calls = book.take();
    let b = tap(&mut host, &a, 1);
    assert_eq!(book.take(), calls);
    *book.font.lock().unwrap() = false;
    let denied = tap(&mut host, &b, 2);
    assert_eq!(book.take(), calls);
    assert_ne!(denied.png, a.png);
    *book.css.lock().unwrap() = Some("body{margin:0;background:blue}".into());
    let changed = tap(&mut host, &denied, 3);
    assert_eq!(book.take(), calls[..1]);
    assert_ne!(changed.png, b.png);
    let clean = run(&mut host, &req).unwrap();
    assert_eq!(book.take(), calls[..1]);
    assert_eq!(clean.png, changed.png);
    *book.css.lock().unwrap() = None;
    let refused = run(&mut host, &req).unwrap();
    assert_eq!(book.take(), calls[..1]);
    assert_ne!(refused.png, clean.png);
}
#[test]
fn unchanged_pixels_do_not_hide_new_actions_or_accessibility_labels() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut req = scripted_request();
    req["html"] = json!(
        r#"<!doctype html><body style="margin:0">
        <p id="tap" aria-label="old label" style="width:90px;height:64px;margin:0;background:lime"></p>
        <script>
          let n=0;
          let tap=document.getElementById("tap");
          tap.onclick=()=>{
            n++;
            if(n>=3) tap.setAttribute("aria-label","new label");
            location.href="entry://press"+n;
          }
        </script>"#
    );
    let first = run(&mut host, &req).unwrap();
    let original = geometry(&host, &first);
    let old_tree = tree(&host, &first);
    let mut last = tap(&mut host, &first, 1);
    assert_eq!(tree(&host, &last), old_tree);
    for i in 2..=4 {
        assert_eq!(first.png, last.png);
        let current = tap(&mut host, &last, i);
        assert_eq!(current.png, first.png);
        let label = if i < 3 { "old label" } else { "new label" };
        assert!(current.metadata["semantics"].to_string().contains(label));
        if i == 2 {
            assert_eq!(tree(&host, &current), old_tree);
            assert_eq!(geometry(&host, &current), original);
        }
        if i == 3 {
            assert_ne!(tree(&host, &current), old_tree);
            assert_ne!(geometry(&host, &current), original);
        }
        last = current;
    }
}

fn retaining(page: &Reply, older: Option<u64>) -> Value {
    let v = version(page);
    json!({"op":"activate","x":12,"y":12,
        "version":{"document":v.document,"revision":v.revision},
        "retained_views":{"document":v.document,"latest":v.revision,"earlier":older}})
}

fn expect_view(page: &Reply, index: u64, source: Option<u64>) {
    assert_eq!(page.metadata["retain_view"], true);
    assert_eq!(page.metadata["revision"], index);
    assert_eq!(page.metadata["action"]["target"], format!("press{index}"));
    assert_eq!(
        page.metadata.get("reuse_view"),
        source.map(|n| json!(n)).as_ref()
    );
    assert_eq!(page.png.is_empty(), source.is_some());
}

fn retaining_reading(page: &Reply, older: Option<u64>) -> Value {
    let mut req = retaining(page, older);
    req["retained_views"]["reading"] = json!(true);
    req
}

#[test]
fn restored_reading_tracks_the_snapshot_even_when_the_pixels_are_identical() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut req = scripted_request();
    req["html"] = json!(
        r#"<!doctype html><body style="margin:0">
        <p id="tap" aria-label="甲" style="margin:0;width:88px;height:64px;background:green"></p>
        <script>
          let n=0, el=document.getElementById("tap");
          el.onclick=()=>{n++; el.setAttribute("aria-label",n%2?"乙":"甲");
                           location.href="entry://press"+n;};
        </script>"#
    );
    let first = run(&mut host, &req).unwrap();
    assert_eq!(first.metadata["retain_reading"], true);
    let second = run(&mut host, &retaining_reading(&first, None)).unwrap();
    expect_view(&second, 1, None);
    assert_eq!(first.png, second.png);
    assert_eq!(first.metadata["semantics"][0]["label"], "甲");
    assert_eq!(second.metadata["semantics"][0]["label"], "乙");
    let mut last = second;
    for i in 2..=9 {
        let held = retaining_reading(&last, Some(i - 2));
        let current = run(&mut host, &held).unwrap();
        expect_view(&current, i, Some(i - 2));
        assert_eq!(current.metadata["retain_reading"], true);
        assert_eq!(current.metadata["reuse_reading"], i - 2);
        assert!(current.metadata.get("semantics").is_none());
        let snap = host.session.snapshot(version(&current)).unwrap();
        let label = if i % 2 == 0 { "甲" } else { "乙" };
        assert_eq!(snap.metadata()["semantics"][0]["label"], label);
        last = current;
    }
    let mut legacy = retaining(&last, Some(8));
    legacy["retained_views"]["reading"] = json!(false);
    let full = run(&mut host, &legacy).unwrap();
    expect_view(&full, 10, Some(8));
    assert_eq!(full.metadata["semantics"], first.metadata["semantics"]);
    assert!(full.metadata.get("reuse_reading").is_none());
    let new_doc = run(&mut host, &req).unwrap();
    assert!(!new_doc.png.is_empty());
    assert!(new_doc.metadata.get("reuse_reading").is_none());
    assert_eq!(new_doc.metadata["semantics"], first.metadata["semantics"]);
}

#[test]
fn malformed_or_outdated_reading_offers_cannot_suppress_nodes() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut page = run(&mut host, &scripted_request()).unwrap();
    page = tap(&mut host, &page, 1);
    let mut invalid = retaining_reading(&page, Some(0));
    invalid["retained_views"]["reading"] = json!(1);
    assert!(matches!(
        run(&mut host, &invalid),
        Err(Error::InvalidRequest)
    ));
    for i in 2..=6 {
        let mut offer = retaining_reading(&page, Some(i - 2));
        let views = &mut offer["retained_views"];
        match i {
            2 => views["latest"] = json!(0),
            3 => views["latest"] = json!(u64::MAX),
            4 => views["document"] = json!(0),
            5 => views["earlier"] = json!(i),
            _ => views["earlier"] = Value::Null,
        }
        page = run(&mut host, &offer).unwrap();
        expect_view(&page, i, None);
        assert!(page.metadata["semantics"].is_array());
        assert!(page.metadata.get("reuse_reading").is_none());
    }
}

#[test]
fn alternating_views_reuse_only_the_image_and_recheck_every_grant() {
    let book = Book::fixture();
    let mut host = Endpoint::interactive(book.clone());
    let mut frame = run(&mut host, &scripted_request()).unwrap();
    let reference = book.take();
    assert_eq!(reference.len(), 2);
    assert_eq!(frame.metadata["retain_view"], true);
    let initial = frame.png.clone();
    let original = geometry(&host, &frame);
    for i in 1_u64..=8 {
        let prior = version(&frame);
        let held = retaining(&frame, i.checked_sub(2));
        frame = run(&mut host, &held).unwrap();
        expect_view(&frame, i, i.checked_sub(2));
        assert_eq!(book.take(), reference);
        assert_eq!(geometry(&host, &frame) == original, i % 2 == 0);
        assert!(matches!(host.session.current(prior), Err(Error::Stale)));
        assert_eq!(
            host.session.recorded.as_ref().unwrap().current.png == initial,
            i % 2 == 0
        );
    }
    *book.font.lock().unwrap() = false;
    let denied = run(&mut host, &retaining(&frame, Some(7))).unwrap();
    expect_view(&denied, 9, None);
    assert_eq!(book.take(), reference);
    *book.css.lock().unwrap() = Some("body{margin:0;background:blue}".into());
    let changed = run(&mut host, &retaining(&denied, Some(8))).unwrap();
    expect_view(&changed, 10, None);
    assert_ne!(changed.png, initial);
    assert_eq!(book.take(), reference[..1]);
}

#[test]
fn missing_or_foreign_view_ids_keep_the_full_reply() {
    let mut host = Endpoint::interactive(Book::fixture());
    let first = run(&mut host, &scripted_request()).unwrap();
    let other = run(&mut host, &scripted_request()).unwrap();
    let mut last = tap(&mut host, &other, 1);
    for i in 2..=5 {
        let mut req = retaining(&last, Some(i - 2));
        match i {
            2 => req["retained_views"]["document"] = first.metadata["document"].clone(),
            3 => req["retained_views"]["earlier"] = Value::Null,
            4 => req["retained_views"]["earlier"] = json!(0),
            _ => {
                req.as_object_mut().unwrap().remove("retained_views");
            }
        }
        last = run(&mut host, &req).unwrap();
        expect_view(&last, i, None);
        assert_eq!(last.png == first.png, i % 2 == 0);
    }
    let mut bad = retaining(&last, Some(4));
    bad["retained_views"]["unexpected"] = json!(true);
    assert!(matches!(run(&mut host, &bad), Err(Error::InvalidRequest)));
    let next = run(&mut host, &retaining(&last, Some(4))).unwrap();
    expect_view(&next, 6, Some(4));
}

#[test]
fn same_layout_replays_actions_and_new_labels_create_new_images() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut req = scripted_request();
    req["html"] = json!(
        r#"<!doctype html><body style="margin:0">
        <p id="tap" aria-label="old" style="margin:0;width:88px;height:64px;background:green"></p>
        <script>
          let n=0, el=document.getElementById("tap");
          el.onclick=()=>{n++; if(n===2)el.setAttribute("aria-label","new");
                           location.href="entry://press"+n;};
        </script>"#
    );
    let original = run(&mut host, &req).unwrap();
    let plain = run(&mut host, &retaining(&original, None)).unwrap();
    expect_view(&plain, 1, Some(0));
    let changed = run(&mut host, &retaining(&plain, None)).unwrap();
    expect_view(&changed, 2, None);
    assert_eq!(original.png, changed.png);
    assert_eq!(original.metadata["semantics"][0]["label"], "old");
    assert_eq!(plain.metadata["semantics"][0]["label"], "old");
    assert_eq!(changed.metadata["semantics"][0]["label"], "new");
    let same = run(&mut host, &retaining(&changed, None)).unwrap();
    expect_view(&same, 3, Some(2));
    assert_eq!(same.metadata["semantics"], changed.metadata["semantics"]);
}

#[test]
fn reused_reading_never_leaks_into_an_unrelated_request() {
    let mut host = Endpoint::interactive(Book::fixture());
    let mut req = scripted_request();
    req["html"] = json!(
        r#"<!doctype html><body style="margin:0">
        <p id="tap" aria-label="same" style="margin:0;width:88px;height:64px;background:green"></p>
        <script>
          let n=0; document.getElementById("tap").onclick=()=>{location.href="entry://press"+(++n);};
        </script>"#
    );
    let first = run(&mut host, &req).unwrap();
    let second = run(&mut host, &retaining_reading(&first, None)).unwrap();
    expect_view(&second, 1, Some(0));
    assert_eq!(second.metadata["reuse_reading"], 0);
    assert!(second.metadata.get("semantics").is_none());
    let v = version(&second);
    let frame = run(
        &mut host,
        &json!({"op":"frame","version":{"document":v.document,"revision":v.revision}}),
    )
    .unwrap();
    let legacy = run(&mut host, &retaining(&second, None)).unwrap();
    expect_view(&legacy, 2, Some(1));
    let fresh = run(&mut host, &req).unwrap();
    for page in [&frame, &legacy, &fresh] {
        assert_eq!(page.metadata["semantics"], first.metadata["semantics"]);
        assert!(page.metadata.get("reuse_reading").is_none());
    }
}

#[test]
fn reflow_restores_the_old_bitmap_with_the_new_geometry_revision() {
    for (chapter, reading) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut host = Endpoint::package(Book::fixture());
        let first = run(&mut host, &request(chapter)).unwrap();
        let first_addr = geometry(&host, &first);
        let larger = reflow(&mut host, &first, 241).unwrap();
        let mut cmd = retaining(&larger, Some(0));
        let v = cmd.as_object_mut().unwrap();
        v.remove("x");
        v.remove("y");
        cmd["op"] = json!("reflow");
        cmd["view"] = request(chapter)["view"].clone();
        if reading {
            cmd["retained_views"]["reading"] = json!(true);
        }
        let restored = run(&mut host, &cmd).unwrap();
        assert!(restored.png.is_empty());
        assert_eq!(restored.metadata["reuse_view"], 0);
        if reading {
            assert_eq!(restored.metadata["reuse_reading"], 0);
            assert!(restored.metadata.get("semantics").is_none());
        } else {
            assert!(restored.metadata.get("reuse_reading").is_none());
            assert_eq!(restored.metadata["semantics"], first.metadata["semantics"]);
        }
        assert_eq!(restored.metadata["revision"], 2);
        assert_eq!(restored.metadata["viewport"], first.metadata["viewport"]);
        assert_eq!(geometry(&host, &restored), first_addr);
        assert!(matches!(run(&mut host, &cmd), Err(Error::Stale)));
        let legacy = reflow(&mut host, &restored, 241).unwrap();
        assert_eq!(legacy.png, larger.png);
        assert_eq!(legacy.metadata["semantics"], larger.metadata["semantics"]);
        assert!(legacy.metadata.get("reuse_view").is_none());
    }
}
