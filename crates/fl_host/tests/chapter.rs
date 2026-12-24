use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;

#[path = "chapter/page_origin.rs"]
mod page_origin;

struct Pack;
impl ResourceProvider for Pack {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        match (kind, key) {
            (ResourceKind::Font, "fonts/a.woff") => {
                Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
            }
            _ => None,
        }
    }
}

fn call(host: &mut Endpoint, r: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&r).unwrap())
}
fn version(p: &Reply) -> Value {
    json!({"document":p.metadata["document"],"revision":p.metadata["revision"]})
}
fn settings(mode: &str, size: u32) -> Value {
    json!({"width":240,"height":150,"dpr":1,"font_size":size,"writing_mode":mode,"theme":"light"})
}
fn chapter(body: &str, count: usize) -> Value {
    let html = format!(
        r#"<!doctype html><html data-fl-flow="neutral"><style>@font-face{{font-family:A;src:url(../fonts/a.woff)}}body{{font-family:A;margin:0}}p{{margin:0;line-height:2}}</style><body>{body}"#
    );
    json!({"op":"load_chapter","entry":"book/ch.html","chapter":"v1/3","units":count,"html":html,"view":settings("horizontal-tb",16)})
}
fn locate(host: &mut Endpoint, page: &Reply, unit: usize) -> Value {
    call(
        host,
        json!({"op":"chapter_points","version":version(page),"offsets":[unit]}),
    )
    .unwrap()
    .metadata["points"][0]
        .clone()
}
fn restore(host: &mut Endpoint, p: &Reply, anchor: &Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"restore_anchor","version":version(p),"anchor":anchor}),
    )
}

#[test]
fn repeat_restore_after_reopen_and_axis_change() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let req = chapter(&"<p>word word</p>".repeat(64), 128);
    let page = call(&mut host, req.clone()).unwrap();
    let anchor = json!({"chapter":"v1/3","unit":95,"cp":119});
    let point = locate(&mut host, &page, 95);
    assert!(point["rect"]["y"].as_f64().unwrap() > 150.);
    assert_eq!(point["offset"], 5);
    let moved = restore(&mut host, &page, &anchor).unwrap();
    assert!(matches!(
        restore(&mut host, &page, &anchor),
        Err(Error::Stale)
    ));
    let again = restore(&mut host, &moved, &anchor).unwrap();
    assert_eq!(version(&again), version(&moved));
    assert_eq!(again.png, moved.png);
    let p = &moved.metadata["point"];
    assert_eq!(p["path"], point["path"]);
    let r = &p["rect"];
    let hit=call(&mut host,json!({"op":"hit","version":version(&again),"x":r["x"].as_f64().unwrap()+22.,"y":r["y"].as_f64().unwrap()+5.})).unwrap();
    assert_eq!(hit.metadata["anchor"], anchor);
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&again),"view":settings("vertical-rl",20)}),
    )
    .unwrap();
    let turned = restore(&mut host, &wide, &anchor).unwrap();
    assert!(turned.metadata["scroll"][0].as_f64().unwrap() < 0.);
    assert_eq!(turned.metadata["point"]["path"], point["path"]);
    let reopened = call(&mut host, req).unwrap();
    assert_ne!(version(&reopened), version(&page));
    assert_eq!(
        restore(&mut host, &reopened, &anchor).unwrap().png,
        moved.png
    );
}

#[test]
fn reject_mismatched_invisible_or_foreign_anchors_without_replacing_document() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter("<p>safe <span hidden>hidden</span> end</p>", 3),
    )
    .unwrap();
    assert_eq!(locate(&mut host, &page, 2)["cp"], 101);
    for (key, unit, cp) in [
        ("v1/3", 1, 104),
        ("v1/3", 3, 101),
        ("other", 0, 115),
        ("v1/3", 0, 100),
    ] {
        let anchor = json!({"chapter":key,"unit":unit,"cp":cp});
        assert!(matches!(
            restore(&mut host, &page, &anchor),
            Err(Error::InvalidRange)
        ));
    }
    let mut req = chapter("<p>wrong count</p>", 1);
    assert!(matches!(
        call(&mut host, req.clone()),
        Err(Error::InvalidRange)
    ));
    req["entry"] = json!("../forbidden");
    assert!(matches!(call(&mut host, req), Err(Error::InvalidRequest)));
    for offsets in [json!([]), json!([0, 99]), json!(vec![0; 65])] {
        assert!(matches!(
            call(
                &mut host,
                json!({"op":"chapter_points","version":version(&page),"offsets":offsets})
            ),
            Err(Error::InvalidRequest | Error::InvalidRange)
        ));
    }
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":version(&page)}))
            .unwrap()
            .png,
        page.png
    );
}

#[test]
fn study_units_skip_annotations_and_chrome_use_utf16_and_preserve_words() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let body="<p>。Don't Cafe\u{301} 2026 <ruby>X<rp>(</rp><rt>read</rt><rp>)</rp></ruby><span data-fushi-chrome>UI</span> Z</p><script>throw Error()</script>";
    let page = call(&mut host, chapter(body, 5)).unwrap();
    assert_eq!(locate(&mut host, &page, 0)["offset"], 1);
    assert_eq!(locate(&mut host, &page, 1)["offset"], 7);
    assert_eq!(locate(&mut host, &page, 2)["offset"], 13);
    assert_eq!(locate(&mut host, &page, 3)["cp"], 88);
    assert_eq!(locate(&mut host, &page, 4)["cp"], 90);
    let page = call(&mut host, chapter("<p>𠀀水あア한〇กກកကཀ</p>", 11)).unwrap();
    assert_eq!(page.metadata["units"], 11);
}

#[test]
fn hidden_units_keep_their_index_and_author_display_can_reveal_them() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            "<div hidden>skip</div><p hidden style='display:block'>shown</p>",
            2,
        ),
    )
    .unwrap();
    assert_eq!(page.metadata["semantics"].as_array().unwrap().len(), 1);
    assert_eq!(page.metadata["semantics"][0]["label"], "shown");
    assert_eq!(locate(&mut host, &page, 1)["unit"], 1);
}

fn progress(host: &mut Endpoint, page: &Reply, norm: u16) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"restore_progress","chapter":"v1/3","version":version(page),"norm":norm}),
    )
}

#[test]
fn legacy_right_to_left_bookmark_uses_the_integer_scroll_origin_only_at_the_edge() {
    for fraction in [0.25, 0.5, 0.5625, 0.984375] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let mut req = chapter(
            &format!(
                "<style>html,body{{writing-mode:vertical-rl}}</style><p style='width:{}px'>one</p><p style='width:40px'>two</p>",
                500. + fraction,
            ),
            2,
        );
        req["view"] = settings("vertical-rl", 16);
        let page = call(&mut host, req).unwrap();
        let minimum = -300. - fraction;
        assert_eq!(page.metadata["limits"][0][0], minimum);
        let target = progress(&mut host, &page, 2500).unwrap();
        assert_eq!(target.metadata["point"]["unit"], 1);
        assert_eq!(target.metadata["scroll"], json!([-300., 0.]));
        // 连续滚动本身不作兼容取整，仍可到达物理末边。
        let end = call(
            &mut host,
            json!({"op":"scroll","version":version(&target),"x":-900.,"y":0.}),
        )
        .unwrap();
        assert_eq!(end.metadata["scroll"], json!([minimum, 0.]));
    }
}

#[test]
fn progress_uses_parent_start_and_skips_hidden_text_only_for_estimates() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let body = "<p>one</p><p hidden>two three</p><p style='padding-top:16px'>four five</p><p hidden>six seven</p><aside style='height:500px'></aside>";
    let page = call(&mut host, chapter(body, 7)).unwrap();
    for n in [0, 9900, 10000] {
        assert!(matches!(
            progress(&mut host, &page, n),
            Err(Error::InvalidRange)
        ));
    }
    let p = progress(&mut host, &page, 1000).unwrap();
    assert_eq!(p.metadata["point"]["unit"], 3);
    assert_eq!(p.metadata["scroll"], json!([0., 32.]));
    assert!(matches!(
        progress(&mut host, &page, 5000),
        Err(Error::Stale)
    ));
    for norm in [5000, 7000, 8000] {
        let next = progress(&mut host, &p, norm).unwrap();
        assert_eq!(next.metadata["point"]["unit"], 3);
        assert_eq!(version(&p), version(&next));
    }
    let end = progress(&mut host, &p, 9899).unwrap();
    assert!(end.metadata["point"].is_null());
    assert_eq!(end.png, p.png);
    assert!(matches!(
        restore(&mut host, &p, &json!({"chapter":"v1/3","unit":1,"cp":116})),
        Err(Error::InvalidRange)
    ));
}

#[test]
fn exit_probe_uses_current_view_and_never_invents_a_position() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            &format!(
                "<aside style='height:300px'></aside><p hidden>skip</p>{}",
                "<p>word</p>".repeat(20)
            ),
            21,
        ),
    )
    .unwrap();
    let probe = |h: &mut Endpoint, p: &Reply| {
        call(h, json!({"op":"first_visible_unit","version":version(p)}))
    };
    let empty = probe(&mut host, &page).unwrap();
    assert!(empty.metadata.get("point").unwrap().is_null());
    assert!(empty.png.is_empty());
    let moved = progress(&mut host, &page, 5000).unwrap();
    assert!(matches!(probe(&mut host, &page), Err(Error::Stale)));
    let current = probe(&mut host, &moved).unwrap();
    assert_eq!(version(&current), version(&moved));
    assert_eq!(current.metadata["point"], locate(&mut host, &moved, 11));
}

fn window(host: &mut Endpoint, page: &Reply) -> Result<Value, Error> {
    let reply = call(host, json!({"op":"reading_window","version":version(page)}))?;
    assert_eq!(version(&reply), version(page));
    assert!(reply.png.is_empty());
    Ok(reply.metadata)
}

fn scroll(host: &mut Endpoint, page: &Reply, y: f64) -> Reply {
    call(
        host,
        json!({"op":"scroll","version":version(page),"x":0.,"y":y}),
    )
    .unwrap()
}

#[test]
fn window_probe_separates_caret_line_and_glyph_and_terminal_progress() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(&"<p>word</p>".repeat(20), 20)).unwrap();
    let first = window(&mut host, &page).unwrap();
    assert_eq!(first["read"], 0);
    assert_eq!(first["end"], 4);
    assert_eq!(first["point"]["unit"], 0);
    let moved = scroll(&mut host, &page, 22.);
    assert!(matches!(window(&mut host, &page), Err(Error::Stale)));
    let partial = window(&mut host, &moved).unwrap();
    assert_eq!(partial["point"]["unit"], 0);
    assert_eq!(partial["read"], 0);
    assert_eq!(partial["end"], 5);
    let end = scroll(&mut host, &moved, 5000.);
    let terminal = window(&mut host, &end).unwrap();
    assert_eq!(terminal["at_end"], true);
    assert_eq!(terminal["read"], 20);
    assert_eq!(terminal["end"], 20);
    assert_eq!(terminal["point"]["unit"], 15);
    let back = scroll(&mut host, &end, 0.);
    let reflow = call(
        &mut host,
        json!({"op":"reflow","version":version(&back),"view":settings("horizontal-tb",20)}),
    )
    .unwrap();
    assert_eq!(window(&mut host, &reflow).unwrap()["end"], 4);
    let resized = scroll(&mut host, &reflow, 40.);
    assert_eq!(window(&mut host, &resized).unwrap()["read"], 1);
}

#[test]
fn wrapped_word_is_read_at_its_last_letter_and_media_never_fabricates_text() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<p style='word-break:break-all;width:64px'>abcdefgh</p><p>stop</p><div style='height:600px'></div>",2)).unwrap();
    let middle = scroll(&mut host, &page, 32.);
    assert_eq!(window(&mut host, &middle).unwrap()["read"], 0);
    let next = scroll(&mut host, &middle, 64.);
    assert_eq!(window(&mut host, &next).unwrap()["read"], 1);
    let mut blank = call(&mut host, chapter("<div style='height:600px'></div>", 0)).unwrap();
    for (y, done) in [(0., false), (150., false), (450., true)] {
        blank = scroll(&mut host, &blank, y);
        let probe = window(&mut host, &blank).unwrap();
        assert_eq!(probe["at_end"], done);
        assert_eq!(probe["total"], 0);
        assert!(probe["point"].is_null());
    }
}

fn native(host: &mut Endpoint, page: &Reply, target: Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"native_page","version":version(page),"target":target}),
    )
}
fn by_page(n: usize) -> Value {
    json!({"kind":"page","index":n})
}
fn by_unit(n: usize, cp: u32) -> Value {
    json!({"kind":"anchor","anchor":{"chapter":"v1/3","unit":n,"cp":cp}})
}

#[test]
fn native_forced_break_blank_page_and_byte_exact_repeated_paint() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<style>body{background:#efefef}p{background:green}</style><p>one</p><div style='break-before:right;height:2px'></div><p style='break-before:page'>one</p>",2)).unwrap();
    let first = native(&mut host, &page, by_page(0)).unwrap();
    // 仓库按 Blink 的断页规则，right 只换页。中间页由空块显式占用。
    assert_eq!(first.metadata["pages"], 3);
    assert_eq!(first.metadata["count"], 1);
    assert_eq!(first.metadata["side"], "right");
    let blank = native(&mut host, &page, by_page(1)).unwrap();
    assert_eq!(blank.metadata["side"], "left");
    assert!(blank.metadata["first"].is_null() && blank.metadata["last"].is_null());
    assert_eq!(blank.metadata["count"], 0);
    assert_ne!(first.png, blank.png);
    let last = native(&mut host, &page, by_unit(1, 111)).unwrap();
    assert_eq!(last.metadata["page"], 2);
    assert_eq!(last.metadata["first"], last.metadata["selected"]);
    assert_eq!(last.png, first.png);
    assert_eq!(native(&mut host, &page, by_page(0)).unwrap().png, first.png);
    assert!(matches!(
        native(&mut host, &page, by_unit(1, 112)),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        native(&mut host, &page, by_page(3)),
        Err(Error::InvalidRange)
    ));
    assert_eq!(window(&mut host, &page).unwrap()["point"]["unit"], 0);
}

#[test]
fn native_reflow_preserves_exact_unit_across_axes_and_rejects_stale_pages() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(&"<p>one two</p>".repeat(40), 80)).unwrap();
    let anchor = by_unit(55, 116);
    let before = native(&mut host, &page, anchor.clone()).unwrap();
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":settings("vertical-rl",20)}),
    )
    .unwrap();
    assert!(matches!(
        native(&mut host, &page, by_page(0)),
        Err(Error::Stale)
    ));
    let after = native(&mut host, &wide, anchor).unwrap();
    assert_eq!(after.metadata["reverse"], true);
    assert_ne!(after.metadata["page"], before.metadata["page"]);
    for k in ["path", "node_index", "unit", "offset", "cp"] {
        assert_eq!(
            after.metadata["selected"][k],
            before.metadata["selected"][k]
        );
    }
    let mut unit = 0;
    let pages = after.metadata["pages"].as_u64().unwrap() as usize;
    for n in 0..pages {
        let p = native(&mut host, &wide, by_page(n)).unwrap();
        assert_eq!(p.metadata["ordered"], true);
        assert_eq!(p.metadata["unplaced"], 0);
        assert_eq!(p.metadata["first"]["unit"], unit);
        unit += p.metadata["count"].as_u64().unwrap();
        assert_eq!(p.metadata["last"]["unit"], unit - 1);
        let r = &p.metadata["first"]["rect"];
        assert!((0. ..240.).contains(&r["x"].as_f64().unwrap()));
    }
    assert_eq!(unit, 80);
    for (offset, norm, landing, n) in [
        (0, 10000, "start", 0),
        (-1, 9900, "end", pages - 1),
        (80, 2000, "invalid_start", 0),
        (
            55,
            0,
            "exact",
            after.metadata["page"].as_u64().unwrap() as usize,
        ),
    ] {
        let p = native(
            &mut host,
            &wide,
            json!({"kind":"bookmark","chapter":"v1/3","char_offset":offset,"norm":norm}),
        )
        .unwrap();
        assert_eq!(p.metadata["page"], n);
        assert_eq!(p.metadata["landing"], landing);
    }
    let approx = native(
        &mut host,
        &wide,
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":-1,"norm":5000}),
    )
    .unwrap();
    assert_eq!(approx.metadata["landing"], "approximate");
    assert_eq!(approx.metadata["selected"]["unit"], 40);
}

#[test]
fn native_vertical_page_paint_keeps_shifted_text_visible() {
    let mut host = Endpoint::package(Arc::new(Pack));
    for css in [
        "",
        "html{overflow-y:hidden}",
        "body{overflow-y:clip}",
        "body{clip-path:inset(0)}",
        "body{isolation:isolate;position:relative}",
        "html{overflow-y:hidden}body{overflow-y:clip;clip-path:inset(0);isolation:isolate;position:relative}",
    ]{
        let mut req=chapter(&format!("<style>html,body{{writing-mode:vertical-rl;background:white}}{css}</style><p>one</p><p style='break-before:page'>one</p>"),2);
        req["view"]=settings("vertical-rl",16);
        let page=call(&mut host,req).unwrap();
        let a=native(&mut host,&page,by_page(0)).unwrap();
        let b=native(&mut host,&page,by_page(1)).unwrap();
        assert_eq!(a.metadata["first"]["rect"],b.metadata["first"]["rect"]);
        assert!(a.png==b.png,"竖排后续页与首页不一致 {css} {} {}",a.png.len(),b.png.len());
    }
}

#[test]
fn native_insets_do_not_map_hidden_units_to_another_page() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<style>@page{size:200px 100px;margin:10px 20px}</style><p>first</p><p hidden>secret</p><p style='break-before:page'>last</p>",3)).unwrap();
    let last = native(&mut host, &page, by_unit(2, 108)).unwrap();
    assert_eq!(last.metadata["viewport"], json!([200., 100.]));
    assert_eq!(
        last.metadata["area"],
        json!({"x":20.,"y":10.,"width":160.,"height":80.})
    );
    assert_eq!(last.metadata["unplaced"], 1);
    assert_eq!(last.metadata["selected"]["rect"]["x"], 20.);
    for bad in [
        by_unit(1, 115),
        json!({"kind":"bookmark","chapter":"other","char_offset":0,"norm":0}),
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":1,"norm":5000}),
    ] {
        assert!(matches!(
            native(&mut host, &page, bad),
            Err(Error::InvalidRange)
        ));
    }
    let estimate = native(
        &mut host,
        &page,
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":-1,"norm":2500}),
    )
    .unwrap();
    assert_eq!(estimate.metadata["selected"], last.metadata["selected"]);
    assert_eq!(estimate.png, last.png);
}

fn center(p: &Reply, which: &str) -> Value {
    let rect = &p.metadata[which]["rect"];
    json!({"page":p.metadata["page"],"x":rect["x"].as_f64().unwrap()+rect["width"].as_f64().unwrap()/2.,
        "y":rect["y"].as_f64().unwrap()+rect["height"].as_f64().unwrap()/2.})
}
fn pick(
    host: &mut Endpoint,
    p: &Reply,
    n: usize,
    origin: &Value,
    focus: Option<&Value>,
) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"page_pick","version":version(p),"page":n,"origin":origin,"focus":focus}),
    )
}

#[test]
fn split_syllable_reports_both_dom_boundaries_in_continuous_and_paged_hits() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let html = r#"<!doctype html><html data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-devanagari);margin:0}p{margin:0;line-height:2}</style><p>क्<span>ष</span></p>"#;
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut host = Endpoint::new(&root).unwrap();
        let page=call(&mut host,json!({"op":"load_chapter","chapter":"test","units":2,"html":html,"view":settings(mode,32)})).unwrap();
        let first = locate(&mut host, &page, 0);
        let sheet = native(&mut host, &page, by_page(0)).unwrap();
        for paged in [false, true] {
            let rect = if paged {
                &sheet.metadata["first"]["rect"]
            } else {
                &first["rect"]
            };
            for edge in [0.25, 0.75] {
                let (u, w) = if mode == "horizontal-tb" {
                    (edge, 0.5)
                } else {
                    (0.5, edge)
                };
                let x = rect["x"].as_f64().unwrap() + rect["width"].as_f64().unwrap() * u;
                let y = rect["y"].as_f64().unwrap() + rect["height"].as_f64().unwrap() * w;
                let result = if paged {
                    pick(&mut host, &page, 0, &json!({"page":0,"x":x,"y":y}), None)
                } else {
                    call(
                        &mut host,
                        json!({"op":"hit","version":version(&page),"x":x,"y":y}),
                    )
                }
                .unwrap();
                let hit = &result.metadata;
                assert_eq!(
                    hit["position"],
                    json!({"path":"1/0","node_index":0,"offset":0}),
                    "{mode} {paged} {hit}"
                );
                assert_eq!(
                    hit["cluster_end"],
                    json!({"path":"1/0/0","node_index":0,"offset":1})
                );
                assert_eq!(
                    hit["caret"],
                    hit[if edge < 0.5 {
                        "position"
                    } else {
                        "cluster_end"
                    }]
                );
                assert_eq!(hit["anchor"]["unit"], 0);
                if paged {
                    assert_eq!(hit["selection"]["text"], "क्ष");
                } else {
                    assert_eq!(hit["matches"], 1);
                }
            }
        }
    }
}

#[test]
fn native_selection_is_bidirectional_and_page_local() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let mut req=chapter("<p><a href='#end'>abc</a><span style='user-select:none'>skip</span></p><p id=end style='break-before:page'>def</p>",3);
        req["view"] = settings(mode, 16);
        let page = call(&mut host, req).unwrap();
        let first = native(&mut host, &page, by_page(0)).unwrap();
        let last = native(&mut host, &page, by_page(1)).unwrap();
        let a = center(&first, "first");
        let b = center(&last, "first");
        let h = pick(&mut host, &page, 0, &a, None).unwrap();
        assert_eq!(h.metadata["href"], "#end");
        assert_eq!(h.metadata["selection"]["text"], "abc");
        assert_eq!(h.metadata["anchor"]["unit"], 0);
        assert!(h.png.is_empty());
        let skip = center(&first, "last");
        let none = pick(&mut host, &page, 0, &skip, None).unwrap();
        assert!(none.metadata["selection"].is_null());
        assert!(none.metadata["anchor"].is_null());
        for (from, to, backward) in [(&a, &b, false), (&b, &a, true)] {
            for (n, num) in [(0, 3), (1, 1)] {
                let reply = pick(&mut host, &page, n, from, Some(to)).unwrap();
                let s = &reply.metadata["selection"];
                assert_eq!(s["backward"], backward);
                assert_eq!(s["text"], "abcd");
                assert_eq!(s["ranges"], json!([[0, 3], [7, 8]]));
                assert_eq!(s["rects"].as_array().unwrap().len(), num);
                for r in s["rects"].as_array().unwrap() {
                    assert!((0. ..240.).contains(&r["x"].as_f64().unwrap()));
                    assert!((0. ..150.).contains(&r["y"].as_f64().unwrap()));
                }
            }
        }
        assert!(matches!(
            pick(&mut host, &page, 1, &a, Some(&skip)),
            Err(Error::InvalidRange)
        ));
        assert!(matches!(
            pick(&mut host, &page, 0, &json!({"page":0,"x":240,"y":0}), None),
            Err(Error::InvalidPoint)
        ));
        let replaced = call(&mut host, chapter("new", 1)).unwrap();
        assert!(matches!(
            pick(&mut host, &page, 0, &a, None),
            Err(Error::Stale)
        ));
        assert!(matches!(
            pick(&mut host, &replaced, 0, &a, None),
            Err(Error::InvalidRequest)
        ));
    }
}

#[test]
fn native_wrapped_word_hit_uses_original_unit_and_clips_on_each_page() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let doc = call(
        &mut host,
        chapter(
            "<style>@page{size:64px 32px}</style><p style='word-break:break-all'>abcdefgh</p>",
            1,
        ),
    )
    .unwrap();
    let p = native(&mut host, &doc, by_page(0)).unwrap();
    assert_eq!(p.metadata["pages"], 2);
    let next = native(&mut host, &doc, by_page(1)).unwrap();
    assert_eq!(next.metadata["count"], 0);
    let a = center(&p, "first");
    let edge = pick(&mut host, &doc, 1, &json!({"page":1,"x":0,"y":16}), None).unwrap();
    assert_eq!(edge.metadata["position"]["offset"], 4);
    let b = json!({"page":1,"x":55,"y":16});
    let h = pick(&mut host, &doc, 1, &b, None).unwrap();
    assert_eq!(h.metadata["anchor"]["unit"], 0);
    assert_eq!(h.metadata["position"]["offset"], 7);
    assert_eq!(h.metadata["selection"]["text"], "abcdefgh");
    for n in 0..2 {
        let drag = pick(&mut host, &doc, n, &a, Some(&b)).unwrap();
        let selection = &drag.metadata["selection"];
        assert_eq!(selection["text"], "abcdefgh");
        assert_eq!(
            selection["rects"].as_array().unwrap().len(),
            4,
            "页 {n} 选区 {selection}"
        );
        assert_eq!(selection["ranges"], json!([[0, 8]]));
    }
}

#[test]
fn native_ruby_and_body_keep_distinct_tracks_and_select_all_expands() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let doc = call(
        &mut host,
        chapter(
            "<p><ruby>X<rt>r</rt></ruby></p><p style='user-select:all'>a b</p>",
            3,
        ),
    )
    .unwrap();
    let page = native(&mut host, &doc, by_page(0)).unwrap();
    let x = center(&page, "first");
    let all = center(&page, "last");
    let whole = pick(&mut host, &doc, 0, &all, Some(&all)).unwrap();
    assert_eq!(whole.metadata["selection"]["text"], "a b");
    let annotation = (0..32)
        .find_map(|y| {
            let q = json!({"page":0,"x":x["x"],"y":y});
            let h = pick(&mut host, &doc, 0, &q, None).unwrap();
            if h.metadata["selection"]["ruby"] != true {
                return None;
            }
            assert!(h.metadata["anchor"].is_null());
            assert_eq!(h.metadata["selection"]["text"], "r");
            Some(q)
        })
        .expect("应可单独点中注音");
    assert!(matches!(
        pick(&mut host, &doc, 0, &x, Some(&annotation)),
        Err(Error::InvalidRange)
    ));
    assert_eq!(
        pick(&mut host, &doc, 0, &x, None).unwrap().metadata["selection"]["text"],
        "X"
    );
}

#[test]
fn native_fragment_uses_first_fragment_and_id_before_named_anchor() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let body="<p><a name='end'>first</a><a name='legacy'>old</a></p><div style='break-before:page' id='end'><p>second</p><p style='break-before:page' id='中文'>third</p></div><p hidden id='hidden'>hidden</p>";
        let mut req = chapter(body, 5);
        req["view"] = settings(mode, 16);
        let page = call(&mut host, req).unwrap();
        let fragment = |name: &str| json!({"kind":"fragment","chapter":"v1/3","fragment":name});
        for (id, n) in [("legacy", 0), ("end", 1), ("中文", 2)] {
            let p = native(&mut host, &page, fragment(id)).unwrap();
            assert_eq!(p.metadata["page"], n, "{id} {mode}");
            assert_eq!(p.metadata["landing"], "fragment");
            assert_eq!(p.png, native(&mut host, &page, by_page(n)).unwrap().png);
        }
        for missing in ["", "hidden", "absent"] {
            assert!(matches!(
                native(&mut host, &page, fragment(missing)),
                Err(Error::InvalidRange)
            ));
        }
    }
}

#[test]
fn native_split_paragraph_does_not_cover_another_page_fragment() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let mut request=chapter("<style>@page{size:96px 96px}p{orphans:1;widows:1}</style><p>aa<br>bb<br>cc<br>dd</p><p>ee<br>ff<br>gg<br>hh</p>",8);
        request["view"] = settings(mode, 16);
        let doc = call(&mut host, request).unwrap();
        let middle = native(&mut host, &doc, by_page(1)).unwrap();
        assert_eq!(middle.metadata["pages"], 3);
        assert_eq!(middle.metadata["first"]["unit"], 3);
        let hit = pick(&mut host, &doc, 1, &center(&middle, "first"), None).unwrap();
        assert_eq!(
            hit.metadata["anchor"]["unit"], 3,
            "{mode} {:?}",
            hit.metadata["path"]
        );
        assert_eq!(
            hit.metadata["position"]["path"],
            middle.metadata["first"]["path"]
        );
    }
}

#[test]
fn clipped_reading_window_counts_only_visible_chapter_slice() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(&"<p>word</p>".repeat(10), 10)).unwrap();
    let extent = call(
        &mut host,
        json!({"op":"chapter_extent","version":version(&page)}),
    )
    .unwrap();
    assert_eq!(extent.metadata["extent"], 320.);
    let read = |host: &mut Endpoint, p: &Reply, a: f64, b: f64| {
        call(
            host,
            json!({"op":"reading_window","version":version(p),"visible":[a,b]}),
        )
    };
    let slice = read(&mut host, &page, 32., 96.).unwrap();
    assert_eq!(slice.metadata["read"], 1);
    assert_eq!(slice.metadata["point"]["unit"], 1);
    assert_eq!(slice.metadata["end"], 3);
    assert_eq!(slice.metadata["at_end"], false);
    for (a, b) in [(-1., 10.), (2., 2.), (12., 3.), (0., 151.)] {
        assert!(matches!(
            read(&mut host, &page, a, b),
            Err(Error::InvalidRange)
        ));
    }
    let tail = scroll(&mut host, &page, 170.);
    let cut = read(&mut host, &tail, 0., 54.).unwrap();
    assert_eq!(cut.metadata["at_end"], false);
    assert_eq!(cut.metadata["end"], 7);
    let short = call(&mut host, chapter("<p>one</p><p>two</p>", 2)).unwrap();
    let extent = call(
        &mut host,
        json!({"op":"chapter_extent","version":version(&short)}),
    )
    .unwrap();
    assert_eq!(extent.metadata["extent"], 64.);
    assert_eq!(
        read(&mut host, &short, 0., 64.).unwrap().metadata["at_end"],
        true
    );
    assert_eq!(
        read(&mut host, &short, 0., 32.).unwrap().metadata["read"],
        0
    );
}

fn drag(host: &mut Endpoint, page: &Reply, origin: &Value, focus: &Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"flow_select","version":version(page),"origin":origin,"focus":focus}),
    )
}

#[test]
fn continuous_selection_keeps_dom_boundaries_and_user_select() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<p><span style='user-select:all'>a b</span><span style='user-select:none'>no</span>cd</p>",4)).unwrap();
    let point = |x: i32| json!({"kind":"point","x":x,"y":16});
    let head = json!({"kind":"head"});
    let tail = json!({"kind":"tail"});
    let whole = drag(&mut host, &page, &head, &tail).unwrap();
    assert_eq!(whole.metadata["selection"]["text"], "a bcd");
    assert_eq!(
        whole.metadata["selection"]["ranges"],
        json!([[0, 3], [5, 7]])
    );
    assert!(whole.png.is_empty());
    let end = drag(&mut host, &page, &point(40), &tail).unwrap();
    assert_eq!(end.metadata["selection"], whole.metadata["selection"]);
    let first = drag(&mut host, &page, &head, &point(8)).unwrap();
    assert_eq!(first.metadata["selection"]["text"], "a b");
    let back = drag(&mut host, &page, &point(104), &point(40)).unwrap();
    assert_eq!(back.metadata["selection"]["backward"], true);
    assert_eq!(back.metadata["selection"]["text"], "a bcd");
    assert!(matches!(
        drag(&mut host, &page, &point(56), &tail),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        drag(&mut host, &page, &tail, &head),
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        drag(&mut host, &page, &point(-1), &tail),
        Err(Error::InvalidPoint)
    ));
    let empty = call(&mut host, chapter("<p style='user-select:none'>no</p>", 1)).unwrap();
    assert!(matches!(
        drag(&mut host, &page, &head, &tail),
        Err(Error::Stale)
    ));
    assert!(drag(&mut host, &empty, &head, &tail).unwrap().metadata["selection"].is_null());
}

#[test]
fn continuous_selection_keeps_annotations_separate() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter("<p><ruby>X<rt>r</rt></ruby></p>", 1)).unwrap();
    let head = json!({"kind":"head"});
    let tail = json!({"kind":"tail"});
    let value = drag(&mut host, &page, &head, &tail).unwrap();
    assert_eq!(value.metadata["selection"]["text"], "X");
    let annotation = (0..32)
        .find_map(|y| {
            let p = json!({"kind":"point","x":8,"y":y});
            let r = drag(&mut host, &page, &p, &p).ok()?;
            (r.metadata["selection"]["ruby"] == true).then_some(p)
        })
        .unwrap();
    assert!(matches!(
        drag(&mut host, &page, &annotation, &tail),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        drag(&mut host, &page, &head, &annotation),
        Err(Error::InvalidRange)
    ));
}

fn nodes(host: &mut Endpoint, doc: &Reply, a: f64, b: f64) -> Result<Value, Error> {
    let r = call(
        host,
        json!({"op":"reading_nodes","version":version(doc),"visible":[a,b]}),
    )?;
    assert!(r.png.is_empty());
    Ok(r.metadata["semantics"].clone())
}

#[test]
fn generated_labels_are_clipped_to_their_page_and_never_count_as_bookmark_units() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let mut req = chapter(
            r#"<style>
            @page{size:64px 64px}p{orphans:1;widows:1}
            p::before {content:"+" / "前"}
            p::after {content:"-" / "後"}
            </style><p>ab<br>cd<br>ef<br>gh</p>"#,
            4,
        );
        req["view"] = settings(mode, 16);
        let doc = call(&mut host, req).unwrap();
        for (index, text) in ["前ab\ncd\n", "ef\ngh後"].iter().enumerate() {
            let page = native(&mut host, &doc, by_page(index)).unwrap();
            assert_eq!(page.metadata["count"], 2, "{mode} {index}");
            let entries = page.metadata["semantics"].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{mode} {index}");
            assert_eq!(entries[0]["label"], *text, "{mode} {index}");
        }
    }
}

#[test]
fn spoken_text_is_split_by_actual_page_and_link_activation_is_scoped() {
    let mut host = Endpoint::package(Arc::new(Pack));
    for mode in ["horizontal-tb", "vertical-rl"] {
        let mut req=chapter("<style>@page{size:64px 64px}p{orphans:1;widows:1}</style><p>ab<br>cd<br>ef<br>gh</p><p style='break-before:page'><a href='other.xhtml#part' aria-label='next'>x</a><span aria-hidden='true'>h</span></p>",6);
        req["view"] = settings(mode, 16);
        let doc = call(&mut host, req.clone()).unwrap();
        let mut path = Value::Null;
        for (i, label) in ["ab\ncd\n", "ef\ngh", "next"].iter().enumerate() {
            let page = native(&mut host, &doc, by_page(i)).unwrap();
            let entries = page.metadata["semantics"].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{mode} {i} {entries:?}");
            assert_eq!(entries[0]["label"], *label);
            assert_eq!(entries[0]["role"], if i == 2 { "link" } else { "text" });
            assert!(entries[0].get("href").is_none());
            let r = &entries[0]["rect"];
            for (a, len) in [("x", "width"), ("y", "height")] {
                assert!(r[a].as_f64().unwrap() >= 0.);
                assert!(r[a].as_f64().unwrap() + r[len].as_f64().unwrap() <= 64.);
            }
            path = entries[0]["path"].clone();
        }
        let link = |n| json!({"op":"reading_link","version":version(&doc),"page":n,"path":path});
        assert!(matches!(call(&mut host, link(0)), Err(Error::InvalidRange)));
        assert_eq!(
            call(&mut host, link(2)).unwrap().metadata["href"],
            "other.xhtml#part"
        );
        call(&mut host, req).unwrap();
        assert!(matches!(call(&mut host, link(2)), Err(Error::Stale)));
    }
}

#[test]
fn spoken_segments_follow_projected_scroll_and_actual_slice() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter("<p>aa<br>bb<br>cc<br>dd<br>ee<br>ff<br>gg</p>", 7),
    )
    .unwrap();
    assert_eq!(
        nodes(&mut host, &page, 32., 96.).unwrap()[0]["label"],
        "bb\ncc\n"
    );
    let moved = scroll(&mut host, &page, 64.);
    assert_eq!(
        nodes(&mut host, &moved, 32., 96.).unwrap()[0]["label"],
        "dd\nee\n"
    );
    assert!(matches!(
        nodes(&mut host, &page, 32., 96.),
        Err(Error::Stale)
    ));
    assert!(matches!(
        nodes(&mut host, &moved, 32., 32.),
        Err(Error::InvalidRange)
    ));
}

#[test]
fn author_vertical_writing_mode_and_short_chapter_floats_stay_unclipped() {
    let mut host = Endpoint::package(Arc::new(Pack));
    // 作者正文显式声明竖排，即使宿主 view 传入 horizontal-tb，滚动轴与阅读范围也必须跟随文档实际书写模式。
    let vertical_html = format!(
        r#"<!doctype html><html style="writing-mode:vertical-rl"><style>@font-face{{font-family:A;src:url(../fonts/a.woff)}}body{{font-family:A;margin:0;writing-mode:vertical-rl}}p{{margin:0;line-height:2}}</style><body>{}</body></html>"#,
        "<p>word word word</p>".repeat(24)
    );
    let page = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "book/vert.html",
            "chapter": "v1/vert",
            "units": 72,
            "html": vertical_html,
            "view": settings("horizontal-tb", 16),
        }),
    )
    .unwrap();
    let limits = &page.metadata["limits"];
    assert!(
        limits[0][0].as_f64().unwrap() < 0.,
        "竖排文档在横排宿主设置下也必须保留向左滚动空间：{limits}"
    );

    // 短章节包含超出正文高度的浮动块：阅读范围不应被 body 流高度截断。
    let float_html = r#"<!doctype html><html data-fl-flow="neutral"><style>@font-face{font-family:A;src:url(../fonts/a.woff)}body{font-family:A;margin:0}p{margin:0;line-height:1}</style><body><div style="float:left;width:80px;height:120px">F</div><p>short</p></body></html>"#;
    let short = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "book/float.html",
            "chapter": "v1/float",
            "units": 2,
            "html": float_html,
            "view": settings("horizontal-tb", 16),
        }),
    )
    .unwrap();
    let sem = nodes(&mut host, &short, 0., 120.).unwrap();
    assert!(
        sem.as_array().is_some_and(|a| !a.is_empty()),
        "短章节浮动内容窗口应保持可读"
    );

    // 单轴 overflow-x:hidden 长章节滚动到首屏之外时，底部文字必须正常绘出像素而不被首屏裁剪截断。
    let long_clip_html = format!(
        r#"<!doctype html><html data-fl-flow="neutral"><style>@font-face{{font-family:A;src:url(../fonts/a.woff)}}html,body{{margin:0;overflow-x:hidden;font-family:A;font-size:16px;line-height:1}}p{{margin:0;height:30px;color:#c00}}</style><body><div style="overflow-x:hidden;overflow-y:visible">{}</div></body></html>"#,
        "<p>AAAA</p>".repeat(20)
    );
    let loaded = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "book/scroll_x_hidden.html",
            "chapter": "v1/scroll_x_hidden",
            "units": 20,
            "html": long_clip_html,
            "view": settings("horizontal-tb", 16),
        }),
    )
    .unwrap();
    let max_y = loaded.metadata["limits"][1][1].as_f64().unwrap();
    assert!(
        max_y >= 400.,
        "overflow-x:hidden 长章节必须保留完整纵向滚动范围：{max_y}"
    );
    let scrolled = scroll(&mut host, &loaded, 360.);
    let blank = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "book/blank.html",
            "chapter": "v1/blank",
            "units": 0,
            "html": "<!doctype html><html data-fl-flow=\"neutral\"><style>body{margin:0}</style><body></body></html>",
            "view": settings("horizontal-tb", 16),
        }),
    )
    .unwrap();
    assert_ne!(
        scrolled.png, blank.png,
        "滚动到 y=360 后单轴 overflow-x:hidden 容器内正文仍必须绘出"
    );
    assert_eq!(
        scrolled.png, loaded.png,
        "重复 30px 行高滚动 360px（整 12 行）后渲染画面应与首屏一致"
    );
}

#[test]
fn native_pixels_reuse_validates_version_and_resolves_the_requested_anchor() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let load = chapter(&"<p>one two</p>".repeat(40), 80);
    let page = call(&mut host, load.clone()).unwrap();
    let first = native(&mut host, &page, by_page(0)).unwrap();
    assert!(!first.png.is_empty());
    let cache = json!({"document":page.metadata["document"],"generation":first.metadata["page_generation"],"pages":[0]});
    let req = |p: &Reply, target: Value, retained: Value| json!({"op":"native_page","version":version(p),"target":target,"retained":retained});
    let hit = call(&mut host, req(&page, by_unit(1, 116), cache.clone())).unwrap();
    assert!(hit.png.is_empty());
    assert_eq!(hit.metadata["reused_page"], 0);
    assert_eq!(hit.metadata["selected"]["unit"], 1);
    assert_eq!(hit.metadata["semantics"], first.metadata["semantics"]);
    assert!(first.metadata["selected"].is_null());
    let second = call(&mut host, req(&page, by_page(1), cache.clone())).unwrap();
    assert!(!second.png.is_empty());
    assert!(second.metadata.get("reused_page").is_none());
    let mut over = cache.clone();
    over["pages"] = json!(vec![0; 9]);
    let uncached = call(&mut host, req(&page, by_page(0), over)).unwrap();
    assert_eq!(first.png, uncached.png);
    let invalid = call(&mut host, req(&page, by_unit(1, 117), cache.clone()));
    assert!(invalid.is_err());
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":settings("vertical-rl",20)}),
    )
    .unwrap();
    assert!(matches!(
        call(&mut host, req(&page, by_page(0), cache.clone())),
        Err(Error::Stale)
    ));
    let different = call(&mut host, req(&wide, by_page(0), cache.clone())).unwrap();
    assert_ne!(
        different.metadata["page_generation"],
        first.metadata["page_generation"]
    );
    assert!(!different.png.is_empty());
    let new_page = call(&mut host, load).unwrap();
    let new_first = call(&mut host, req(&new_page, by_page(0), cache)).unwrap();
    assert_eq!(first.png, new_first.png);
    assert!(new_first.metadata.get("reused_page").is_none());
}

#[test]
fn preview_scroll_only_rasterizes_the_next_exposure_and_never_moves_the_document() {
    for (mode, axis) in [
        ("horizontal-tb", [0., 1.]),
        ("vertical-rl", [-1., 0.]),
        ("vertical-lr", [1., 0.]),
    ] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let mut req = chapter(&"<p>word word</p>".repeat(64), 128);
        req["view"] = settings(mode, 16);
        let mut page = call(&mut host, req).unwrap();
        assert_eq!(page.metadata["preview_scroll"], true, "{mode}");
        for [x, y] in [[0., 0.], [1., 1.], [0., 0.5], [1e5, 0.], [0., -1e5]] {
            let bad = json!({"op":"preview_scroll","version":version(&page),"x":x,"y":y});
            assert!(matches!(call(&mut host, bad), Err(Error::InvalidPoint)));
        }
        for distance in [16., 32., 16., 0.] {
            let from = page.metadata["scroll"].clone();
            let [x, y] = axis.map(|f| f * distance);
            let render = json!({"op":"frame","version":version(&page)});
            let before = call(&mut host, render.clone()).unwrap();
            let pos = locate(&mut host, &page, 2);
            let req = json!({"op":"preview_scroll","version":version(&page),"x":x,"y":y});
            let preview = call(&mut host, req.clone()).unwrap();
            assert_eq!(version(&preview), version(&page));
            assert_eq!(preview.metadata["preview"], true);
            assert_eq!(preview.metadata["scroll"], json!([x, y]));
            assert!(!preview.png.is_empty());
            let after = call(&mut host, render).unwrap();
            assert_eq!(before.png, after.png);
            assert_eq!(before.metadata, after.metadata);
            assert_eq!(pos, locate(&mut host, &page, 2));
            page = call(
                &mut host,
                json!({"op":"scroll","version":version(&page),"x":x,"y":y,
                "retained":{"generation":page.metadata["generation"],"offsets":[from]}}),
            )
            .unwrap();
            assert_eq!(preview.png, page.png);
            assert_eq!(preview.metadata["reuse"], page.metadata["reuse"]);
            assert!(matches!(call(&mut host, req), Err(Error::Stale)));
        }
    }
}

fn clipped_chapter(overflow: &str) -> Value {
    let html = format!(
        r#"<style>
        html{{scroll-padding-block:30px}}
        body{{font-size:16px;line-height:20px}}
        #box{{width:120px;height:90px;overflow:{overflow};scrollbar-width:none;
          scroll-padding:10px 4px;border:2px solid}}
        #mark{{margin-left:330px;width:45px;height:25px;background:red;scroll-margin:3px 2px}}
    </style><div>first</div><div style="height:300px"></div>
    <div id=box><div style="height:210px"></div><div id=mark>AB</div>
    <div style="height:250px;width:620px"></div></div><div style="height:400px">end</div>"#
    );
    chapter(&html, 3)
}

#[test]
fn progress_and_exact_bookmarks_restore_nested_scroll_and_inline_axis_atomically() {
    let anchor = json!({"chapter":"v1/3","unit":1,"cp":65});
    for overflow in ["auto", "hidden", "scroll"] {
        for legacy in [true, false] {
            let mut host = Endpoint::package(Arc::new(Pack));
            let page = call(&mut host, clipped_chapter(overflow)).unwrap();
            let old = locate(&mut host, &page, 1);
            assert_eq!(old["rect"]["x"], 332.);
            assert_eq!(old["rect"]["y"], 534.);
            let moved = if legacy {
                progress(&mut host, &page, 2000)
            } else {
                restore(&mut host, &page, &anchor)
            }
            .unwrap();
            assert_eq!(moved.metadata["revision"], 1);
            assert!(matches!(
                restore(&mut host, &page, &anchor),
                Err(Error::Stale)
            ));
            let point = &moved.metadata["point"];
            assert_eq!(point["path"], old["path"]);
            let (x, y, offset) = if legacy {
                (71., 35., 302.)
            } else {
                (54., 67., 292.)
            };
            assert_eq!(moved.metadata["scroll"], json!([0., offset]));
            assert_eq!(point["rect"]["x"], x);
            assert_eq!(point["rect"]["y"], y);
            let first = call(
                &mut host,
                json!({"op":"first_visible_unit","version":version(&moved)}),
            )
            .unwrap();
            assert_eq!(first.metadata["point"], *point);
            let hit = call(
                &mut host,
                json!({"op":"hit","version":version(&moved),"x":x+5.,"y":y+5.}),
            )
            .unwrap();
            assert_eq!(hit.metadata["anchor"], anchor);
            let again = restore(&mut host, &moved, &anchor).unwrap();
            assert_eq!(version(&again), version(&moved));
            assert_eq!(again.png, moved.png);
            // 滚走后还原，内层位置和原文偏移保持一致。
            let home = scroll(&mut host, &again, 0.);
            let back = if legacy {
                progress(&mut host, &home, 2000)
            } else {
                restore(&mut host, &home, &anchor)
            }
            .unwrap();
            assert_eq!(back.metadata["point"], *point);
            assert_eq!(back.png, moved.png);
        }
    }
}

#[test]
fn unreachable_clipped_bookmark_cannot_replace_the_old_snapshot_or_claim_a_visible_point() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let original = call(&mut host, clipped_chapter("clip")).unwrap();
    let anchor = json!({"chapter":"v1/3","unit":1,"cp":65});
    assert!(matches!(
        restore(&mut host, &original, &anchor),
        Err(Error::InvalidRange)
    ));
    let unchanged = scroll(&mut host, &original, 0.);
    assert_eq!(version(&unchanged), version(&original));
    assert_eq!(unchanged.png, original.png);
    // 中间目标在不可滚动的内容区外，旧进度允许选后一个真正可见的段落。
    let moved = progress(&mut host, &original, 2000).unwrap();
    assert_eq!(moved.metadata["point"]["unit"], 2);
    let first = call(
        &mut host,
        json!({"op":"first_visible_unit","version":version(&moved)}),
    )
    .unwrap();
    assert_eq!(first.metadata["point"]["unit"], 2);
}

#[test]
fn chapter_window_excludes_hidden_text_without_clipping_offscreen_chapters() {
    for mode in ["hidden", "auto", "clip"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let html = format!(
            r#"<div style="overflow:{mode};height:20px;scrollbar-width:none">
            <div style="height:600px"></div><p>outside</p></div>
            <p>visible</p><div style="height:200px"></div><p>later</p><div style="height:300px"></div>"#
        );
        let page = call(&mut host, chapter(&html, 3)).unwrap();
        let first = window(&mut host, &page).unwrap();
        assert_eq!(first["point"]["unit"], 1);
        assert_eq!(first["end"], 2);
        let visible = call(
            &mut host,
            json!({"op":"first_visible_unit","version":version(&page)}),
        )
        .unwrap();
        assert_eq!(visible.metadata["point"]["unit"], 1);
        let moved = scroll(&mut host, &page, 240.);
        let next = window(&mut host, &moved).unwrap();
        assert_eq!(next["read"], 2);
        assert_eq!(next["point"]["unit"], 2);
        assert_eq!(next["end"], 3);
    }
}

// 同一包键在两次宿主通知之间保持稳定，刷新时可以第一次可用、替换或撤权。
#[derive(Default)]
struct Illustration {
    size: std::sync::atomic::AtomicU32,
    reads: std::sync::atomic::AtomicUsize,
}

impl Illustration {
    fn publish(&self, size: u32) {
        self.size.store(size, std::sync::atomic::Ordering::Relaxed);
    }
    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl ResourceProvider for Illustration {
    fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
        if (kind, key) != (ResourceKind::Image, "book/art.svg") {
            return Pack.read(kind, key, limit);
        }
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let n = self.size.load(std::sync::atomic::Ordering::Relaxed);
        (n != 0).then(||format!("<svg xmlns='http://www.w3.org/2000/svg' width='{n}' height='{n}'><rect width='{n}' height='{n}' fill='red'/></svg>").into_bytes())
    }
}

fn update_images(host: &mut Endpoint, p: &Reply, anchor: Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"refresh_chapter","version":version(p),"anchor":anchor}),
    )
}

fn with_art(mode: &str, nested: bool) -> Value {
    let items = format!(
        "<img style='display:block' src='art.svg'>{}",
        "<p>word</p>".repeat(48)
    );
    let mut load = if nested {
        chapter(
            &format!("<div style='width:200px;height:112px;overflow:auto'>{items}</div>"),
            48,
        )
    } else {
        chapter(&items, 48)
    };
    load["view"] = settings(mode, 16);
    load
}

#[test]
fn refresh_compensates_each_axis_and_invalidates_cached_pages_and_old_requests() {
    for (mode, axis, sign) in [
        ("horizontal-tb", 1, 1.),
        ("vertical-rl", 0, -1.),
        ("vertical-lr", 0, 1.),
    ] {
        let provider = Arc::new(Illustration::default());
        provider.publish(20);
        let mut host = Endpoint::package(provider.clone());
        let page = call(&mut host, with_art(mode, false)).unwrap();
        let anchor = json!({"chapter":"v1/3","unit":23,"cp":119});
        let old = restore(&mut host, &page, &anchor).unwrap();
        let previous = native(&mut host, &old, by_page(0)).unwrap();
        let reads = provider.reads();
        provider.publish(104);
        let updated = update_images(&mut host, &old, anchor.clone()).unwrap();
        assert!(provider.reads() > reads);
        assert_eq!(updated.metadata["point"], old.metadata["point"]);
        assert_eq!(updated.metadata["document"], old.metadata["document"]);
        assert_eq!(
            updated.metadata["revision"].as_u64().unwrap(),
            old.metadata["revision"].as_u64().unwrap() + 1
        );
        let shift = updated.metadata["scroll"][axis].as_f64().unwrap()
            - old.metadata["scroll"][axis].as_f64().unwrap();
        assert_eq!(shift, sign * 84., "{mode}");
        let seen = provider.reads();
        assert!(matches!(
            update_images(&mut host, &old, anchor),
            Err(Error::Stale)
        ));
        assert_eq!(provider.reads(), seen);
        let retained = json!({"document":old.metadata["document"],"generation":previous.metadata["page_generation"],"pages":[0]});
        let cur = call(&mut host,json!({"op":"native_page","version":version(&updated),"target":by_page(0),"retained":retained})).unwrap();
        assert_ne!(
            cur.metadata["page_generation"],
            previous.metadata["page_generation"]
        );
        assert!(!cur.png.is_empty());
        assert_ne!(cur.png, previous.png);
    }
}

#[test]
fn refresh_pins_the_first_visible_word_after_late_load_and_revocation() {
    for nested in [false, true] {
        let provider = Arc::new(Illustration::default());
        let mut host = Endpoint::package(provider.clone());
        let page = call(&mut host, with_art("horizontal-tb", nested)).unwrap();
        let old = restore(
            &mut host,
            &page,
            &json!({"chapter":"v1/3","unit":28,"cp":119}),
        )
        .unwrap();
        let first = call(
            &mut host,
            json!({"op":"first_visible_unit","version":version(&old)}),
        )
        .unwrap();
        let point = &first.metadata["point"];
        assert!(point["unit"].is_number());
        provider.publish(92);
        let loaded = update_images(&mut host, &old, Value::Null).unwrap();
        assert_eq!(loaded.metadata["point"], *point);
        assert_eq!(locate(&mut host, &loaded, 28), old.metadata["point"]);
        if nested {
            assert_eq!(loaded.metadata["scroll"], json!([0., 0.]));
        } else {
            assert_ne!(loaded.metadata["scroll"], old.metadata["scroll"]);
        }
        provider.publish(0);
        let revoked = update_images(&mut host, &loaded, Value::Null).unwrap();
        assert_eq!(revoked.metadata["point"], *point);
        assert_eq!(revoked.metadata["scroll"], old.metadata["scroll"]);
        assert_eq!(revoked.png, old.png);
    }
}

#[test]
fn refresh_stays_at_origin_and_rejects_wrong_or_hidden_anchors_before_reading() {
    let provider = Arc::new(Illustration::default());
    let mut host = Endpoint::package(provider.clone());
    let old = call(&mut host, with_art("horizontal-tb", false)).unwrap();
    let seen = provider.reads();
    provider.publish(98);
    for anchor in [
        json!({"chapter":"other","unit":0,"cp":119}),
        json!({"chapter":"v1/3","unit":0,"cp":65}),
        json!({"chapter":"v1/3","unit":46,"cp":119}),
    ] {
        assert!(matches!(
            update_images(&mut host, &old, anchor),
            Err(Error::InvalidRange)
        ));
    }
    assert_eq!(provider.reads(), seen);
    let fresh = update_images(&mut host, &old, Value::Null).unwrap();
    assert_eq!(fresh.metadata["scroll"], json!([0., 0.]));
    assert!(fresh.metadata["point"].is_null());
    assert_ne!(fresh.png, old.png);
    provider.publish(0);
    let removed = update_images(&mut host, &fresh, Value::Null).unwrap();
    assert_eq!(removed.png, old.png);
}

#[test]
fn refresh_rejects_a_newly_hidden_anchor_without_replacing_the_page_deck() {
    #[derive(Default)]
    struct Style(std::sync::atomic::AtomicBool);
    impl ResourceProvider for Style {
        fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
            if (kind, key) == (ResourceKind::Stylesheet, "book/style.css") {
                return self
                    .0
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .then(|| b"#chosen{display:none}".to_vec());
            }
            Pack.read(kind, key, limit)
        }
    }
    let provider = Arc::new(Style::default());
    let mut host = Endpoint::package(provider.clone());
    let old = call(
        &mut host,
        chapter(
            "<link rel=stylesheet href='style.css'><p id=chosen>word</p><p>next</p>",
            2,
        ),
    )
    .unwrap();
    let page = native(&mut host, &old, by_page(0)).unwrap();
    let point = locate(&mut host, &old, 0);
    let anchor = json!({"chapter":"v1/3","unit":0,"cp":119});
    provider.0.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(
        update_images(&mut host, &old, anchor.clone()),
        Err(Error::InvalidRange)
    ));
    let same = native(&mut host, &old, by_page(0)).unwrap();
    assert_eq!(same.png, page.png);
    assert_eq!(same.metadata, page.metadata);
    assert_eq!(locate(&mut host, &old, 0), point);
    let original = call(&mut host, json!({"op":"frame","version":version(&old)})).unwrap();
    assert_eq!(original.png, old.png);
    let other = call(&mut host, chapter("<p>other</p>", 1)).unwrap();
    assert!(matches!(
        update_images(&mut host, &old, anchor),
        Err(Error::Stale)
    ));
    call(&mut host, json!({"op":"close"})).unwrap();
    assert!(matches!(
        update_images(&mut host, &other, Value::Null),
        Err(Error::Closed)
    ));
}

fn cfi_fragment(host: &mut Endpoint, page: &Reply, id: &str) -> Result<Reply, Error> {
    native(
        host,
        page,
        json!({"kind":"fragment","chapter":"v1/3","fragment":id}),
    )
}

#[test]
fn cfi_follows_source_text_escaped_assertions_and_real_page_breaks() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let body = "<p>start</p><p style='break-before:page' id='a,b'>abc<!--note-->def<span>ghi</span>  jkl</p><p style='break-before:page'>finish</p>";
        let mut req = chapter(body, 6);
        req["view"] = settings(mode, 16);
        let page = call(&mut host, req).unwrap();
        for (fragment, n) in [
            ("epubcfi(/4/2/1)", 0),
            ("epubcfi(/4/4[a^,b]/1:3[abc,def])", 1),
            ("epubcfi(/4/2[a^,b]/1:4[d,efg])", 1),
            ("epubcfi(/4/4/2/1:3[ghi, jkl])", 1),
            ("epubcfi(/4/4/3:2[,jkl])", 1),
            ("epubcfi(/4/2/1:2[ghi, jkl])", 1),
            ("epubcfi(/4/4,/1:2,/3:3)", 1),
            ("epubcfi(/4,/4/1:3,/6/1:4)", 1),
            ("epubcfi(/4/6[;s=b])", 1),
            ("epubcfi(/4/6[;s=a])", 2),
            ("epubcfi(/4/6/1:0[;s=b])", 1),
            ("epubcfi(/4/6/1:0[;s=a])", 2),
            ("epubcfi(/4/4/3:5[;s=b])", 1),
            ("epubcfi(/4/4/3:5[;s=a])", 2),
            ("epubcfi(/4/0)", 0),
            ("epubcfi(/4/8)", 2),
        ] {
            let hit = cfi_fragment(&mut host, &page, fragment)
                .unwrap_or_else(|e| panic!("{fragment} {mode} {e:?}"));
            assert_eq!(hit.metadata["page"], n, "{fragment} {mode}");
            assert_eq!(hit.png, native(&mut host, &page, by_page(n)).unwrap().png);
        }
    }
}

#[test]
fn cfi_rejects_stale_or_ambiguous_claims_and_out_of_bounds_ranges() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            "<p>aaaa</p><p style='break-before:page' id='next'>more</p><p hidden id=off>not</p>",
            3,
        ),
    )
    .unwrap();
    for bad in [
        "epubcfi()",
        "epubcfi(/4/2/1:5)",
        "epubcfi(/4/2/1:5[aa])",
        "epubcfi(/4/4[missing])",
        "epubcfi(/4/2/1:2[,absent])",
        "epubcfi(/4/6[off])",
        "epubcfi(/4/6/1:2)",
        "epubcfi(/4/256)",
        "epubcfi(/4/4:1)",
        "epubcfi(/4/2/1:2[;s=c])",
        "epubcfi(/4/02/1:0)",
        "epubcfi(/4/4[next^a])",
        "epubcfi(/4,/4/1:1,/2/1:2)",
        "epubcfi(/4/2/1,:0,:5)",
        "epubcfi(/4/2/1,:0[;s=b],:2)",
        "epubcfi(/4/2/1:18446744073709551615)",
        "epubcfi(/4/2/1@10:10)",
        "epubcfi(/4/2~0.1)",
    ] {
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, bad),
                Err(Error::InvalidRange)
            ),
            "{bad}"
        );
    }
    assert_eq!(
        cfi_fragment(&mut host, &page, "epubcfi(/4/4/1,:0,:4)")
            .unwrap()
            .metadata["page"],
        1
    );
}

#[test]
fn cfi_empty_and_boxless_anchors_follow_visible_content_but_hidden_ones_do_not() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host,chapter("<p>first</p><section style='break-before:page'><a name='zero'></a><span id='point'></span><span style='display:contents' id='boxless'><b>last</b></span><span style='visibility:hidden' id='hidden'>secret</span></section>",3)).unwrap();
    for id in [
        "zero",
        "point",
        "boxless",
        "epubcfi(/4/4/2)",
        "epubcfi(/4/4/4/1:0)",
    ] {
        assert_eq!(
            cfi_fragment(&mut host, &page, id)
                .unwrap_or_else(|e| panic!("{id} {e:?}"))
                .metadata["page"],
            1,
            "{id}"
        );
    }
    assert!(matches!(
        cfi_fragment(&mut host, &page, "hidden"),
        Err(Error::InvalidRange)
    ));
}

#[test]
fn cfi_media_and_alt_text_preserve_the_exact_target_on_a_cached_page() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host,chapter("<p>first</p><p style='break-before:page'><img id='i' width='46' height='32' alt='A𠀀B'><video width='120' height='75'></video></p>",1)).unwrap();
    let alt = cfi_fragment(&mut host, &page, "epubcfi(/4/4/2[i]:3[A𠀀,B])").unwrap();
    assert_eq!(alt.metadata["page"], 1);
    let retained = json!({"document":page.metadata["document"],"generation":alt.metadata["page_generation"],"pages":[1]});
    for (fragment, sec, percent) in [
        ("epubcfi(/4/4/2@20:80.5)", Value::Null, json!([20.0, 80.5])),
        ("epubcfi(/4/4/4~0)", json!(0.0), Value::Null),
        (
            "epubcfi(/4/4/4~5.125@0:100)",
            json!(5.125),
            json!([0.0, 100.0]),
        ),
        (
            "epubcfi(/4/4/4,~1.5@80:20,~1.5@0:30)",
            json!(1.5),
            json!([80.0, 20.0]),
        ),
        ("epubcfi(/4/4/4~1.5[;vendor=xy,z])", json!(1.5), Value::Null),
        ("epubcfi(/4/4/2:4)", Value::Null, Value::Null),
    ] {
        let hit=call(&mut host,json!({"op":"native_page","version":version(&page),"target":{"kind":"fragment","chapter":"v1/3","fragment":fragment},"retained":retained})).unwrap_or_else(|e|panic!("{fragment} {e:?}"));
        assert_eq!(hit.metadata["reused_page"], 1, "{fragment}");
        assert!(hit.png.is_empty());
        assert_eq!(hit.metadata["media_seconds"], sec);
        assert_eq!(hit.metadata["media_percent"], percent);
    }
    for bad in [
        "epubcfi(/4/4/2:5)",
        "epubcfi(/4/4/2@0:100.1)",
        "epubcfi(/4/4/2@1:0[;s=a])",
        "epubcfi(/4/4/2~5)",
        "epubcfi(/4/4/4~1.0)",
        "epubcfi(/4/4/4:1)",
        "epubcfi(/4/4/4~0.2@101:0)",
        "epubcfi(/4/4/4,~5,~4)",
        "epubcfi(/4/4/4,@0:50,@70:20)",
        "epubcfi(/4/4,/2@1:2,/4@2:3)",
    ] {
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, bad),
                Err(Error::InvalidRange)
            ),
            "{bad}"
        );
    }
}

#[test]
fn cfi_duplicate_ids_do_not_guess_and_hidden_empty_descendants_do_not_escape() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<p id='dup'>first</p><p id='dup' style='break-before:page'>last</p><span hidden><a id='no'></a></span><a id='end'></a>",2)).unwrap();
    assert_eq!(
        cfi_fragment(&mut host, &page, "dup").unwrap().metadata["page"],
        0
    );
    assert_eq!(
        cfi_fragment(&mut host, &page, "end").unwrap().metadata["page"],
        1
    );
    for bad in [
        "epubcfi(/4/8[dup])",
        "epubcfi(/4/2[dup])",
        "no",
        "epubcfi(/4/6/2)",
        "epubcfi(/4/6/1:0)",
    ] {
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, bad),
                Err(Error::InvalidRange)
            ),
            "{bad}"
        );
    }
}

fn jump_fragment(host: &mut Endpoint, page: &Reply, name: &str) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"restore_fragment","chapter":"v1/3","version":version(page),"fragment":name}),
    )
}

#[test]
fn cfi_continuous_reveals_all_scrollports_and_rejects_unreachable_or_obsolete_targets() {
    for overflow in ["hidden", "scroll", "auto", "clip"] {
        for fragment in ["mark", "epubcfi(/4/6[box]/4[mark]/1:0)"] {
            let mut host = Endpoint::package(Arc::new(Pack));
            let page = call(&mut host, clipped_chapter(overflow)).unwrap();
            let original = locate(&mut host, &page, 1);
            let moved = jump_fragment(&mut host, &page, fragment);
            if overflow == "clip" {
                assert!(matches!(moved, Err(Error::InvalidRange)));
                assert_eq!(locate(&mut host, &page, 1), original);
                continue;
            }
            let moved = moved.unwrap();
            assert_eq!(moved.metadata["fragment_path"], original["path"]);
            assert!(!moved.png.is_empty());
            let point = locate(&mut host, &moved, 1);
            let r = &point["rect"];
            assert!(r["y"].as_f64().is_some_and(|v| (0.0..135.).contains(&v)));
            assert!(r["x"].as_f64().is_some_and(|v| (0.0..220.).contains(&v)));
            assert!(matches!(
                jump_fragment(&mut host, &page, fragment),
                Err(Error::Stale)
            ));
            assert!(matches!(
                jump_fragment(&mut host, &moved, "epubcfi(/4/6[box]/4[mark]/1:4)"),
                Err(Error::InvalidRange)
            ));
            assert_eq!(locate(&mut host, &moved, 1), point);
        }
    }
}

#[test]
fn cfi_hidden_contents_and_closed_details_do_not_alias_the_next_paragraph() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<div style='content-visibility:hidden'><i id='locked'></i></div><details><summary>title</summary><i id='secret'></i></details><p>next</p>",2)).unwrap();
    for name in ["locked", "secret", "epubcfi(/4/2/2)", "epubcfi(/4/4/4)"] {
        assert!(
            matches!(
                jump_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{name}"
        );
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{name}"
        );
    }
    let end = jump_fragment(&mut host, &page, "epubcfi(/4/6/1:0)").unwrap();
    assert!(end.metadata["fragment_rect"]["width"]
        .as_f64()
        .is_some_and(|x| x > 0.));
}

#[test]
fn cfi_continuous_percent_spot_reveals_the_named_media_location() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<div style='height:475px'></div><video width='220' height='400'></video><div style='height:200px'></div>",0)).unwrap();
    let end = jump_fragment(&mut host, &page, "epubcfi(/4/4~100.125@50:80)").unwrap();
    assert_eq!(end.metadata["fragment_path"], end.metadata["media_path"]);
    assert_eq!(end.metadata["media_seconds"], 100.125);
    assert_eq!(end.metadata["media_percent"], json!([50., 80.]));
    assert!(
        end.metadata["scroll"][1].as_f64().is_some_and(|y| y > 700.),
        "{}",
        end.metadata["scroll"]
    );
    assert_eq!(end.metadata["fragment_rect"]["height"], 1.);
    assert_eq!(end.metadata["fragment_rect"]["y"], 74.5);
    assert_eq!(end.metadata["fragment_rect"]["x"], 109.5);
}

#[test]
fn freeze_chapter_preserves_generated_anchors_adjacent_text_and_nested_links() {
    let mut host = Endpoint::interactive(Arc::new(Pack));
    let html = r##"<!doctype html><style>@font-face{font-family:A;src:url(fonts/a.woff)}body{font:16px/2 A;margin:0}p{margin:0}#zone{break-before:page}</style><body><p>start</p><p id="zone"></p><script>
        const parent=document.getElementById('zone');
        const outer=document.createElement('a');
        outer.id='outer';outer.setAttribute('href','#outside');
        outer.appendChild(document.createTextNode('A'));
        const inner=document.createElement('a');
        inner.id='inner';inner.setAttribute('href','#inside');
        inner.appendChild(document.createTextNode('X'));
        inner.appendChild(document.createTextNode('Y'));
        outer.appendChild(inner);
        parent.appendChild(outer);
        </script>"##;
    let live = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":settings("horizontal-tb",16)}),
    )
    .unwrap();
    let freeze = |p: &Reply, n: Option<usize>| json!({"op":"freeze_chapter","version":version(p),"chapter":"v1/3","units":n});
    assert!(matches!(
        call(&mut host, freeze(&live, Some(3))),
        Err(Error::InvalidRange)
    ));
    let static_doc = call(&mut host, freeze(&live, None)).unwrap();
    assert_ne!(static_doc.metadata["document"], live.metadata["document"]);
    assert_eq!(static_doc.metadata["units"], 4);
    assert_eq!(static_doc.metadata["revision"], 0);
    assert_eq!(static_doc.metadata["chapter"], "v1/3");
    assert!(static_doc.metadata.get("action").is_none());
    assert!(static_doc.metadata.get("timeline").is_none());
    assert!(matches!(
        call(&mut host, freeze(&live, None)),
        Err(Error::Stale)
    ));
    assert!(matches!(
        call(&mut host, freeze(&static_doc, None)),
        Err(Error::InvalidRequest)
    ));
    let target = cfi_fragment(
        &mut host,
        &static_doc,
        "epubcfi(/4/4[zone]/2[outer]/2[inner]/1:1[X,Y])",
    )
    .unwrap();
    assert_eq!(target.metadata["page"], 1);
    let exact = &target.metadata["fragment_point"];
    assert_eq!(exact["node_index"], 1);
    assert_eq!(exact["unit"], 3);
    assert_eq!(exact["cp"], 89);
    let first = pick(&mut host, &static_doc, 1, &center(&target, "first"), None).unwrap();
    assert_eq!(first.metadata["href"], "#outside");
    let inside = pick(
        &mut host,
        &static_doc,
        1,
        &center(&target, "fragment_point"),
        None,
    )
    .unwrap();
    assert_eq!(inside.metadata["href"], "#inside");
    assert_eq!(inside.metadata["anchor"]["unit"], 3);
    let by_name = cfi_fragment(&mut host, &static_doc, "inner").unwrap();
    assert_eq!(by_name.metadata["fragment_point"]["unit"], 2);
    assert_eq!(by_name.png, target.png);
    let fresh = call(
        &mut host,
        json!({"op":"refresh_chapter","version":version(&static_doc)}),
    )
    .unwrap();
    assert_eq!(
        cfi_fragment(&mut host, &fresh, "inner").unwrap().png,
        target.png
    );
}

#[test]
fn freeze_requires_the_host_to_have_enabled_an_interactive_session() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let p = call(
        &mut host,
        chapter(
            "<p>word</p><script>document.body.innerHTML='other'</script>",
            1,
        ),
    )
    .unwrap();
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"freeze_chapter","version":version(&p),"chapter":"another"})
        ),
        Err(Error::InvalidRequest)
    ));
    assert_eq!(locate(&mut host, &p, 0)["cp"], 119);
}

#[test]
fn cfi_nested_visibility_respects_independent_content_locks() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(concat!(
        "<div style='visibility:hidden;content-visibility:hidden'><i id='locked' style='visibility:visible'></i></div>",
        "<div style='visibility:hidden'><span id='shown' style='visibility:visible'>first</span></div>",
        "<p><span style='content-visibility:hidden'><b id='inline'>next</b></span></p>",
    ), 2)).unwrap();
    for name in ["locked", "epubcfi(/4/2/2)"] {
        assert!(
            matches!(
                jump_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{name}"
        );
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{name}"
        );
    }
    let mut current = page;
    for name in ["shown", "inline", "epubcfi(/4/6/2/2/1:0)"] {
        assert_eq!(
            cfi_fragment(&mut host, &current, name).unwrap().metadata["page"],
            0
        );
        current = jump_fragment(&mut host, &current, name).unwrap();
    }
}

#[test]
fn cfi_zero_size_boxes_keep_their_layout_position() {
    for size in [
        "width:0;height:0",
        "width:0;height:19px",
        "width:42px;height:0",
    ] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let html = format!("<p>first</p><div style='position:relative;break-before:page;height:60px'><a id='spot' style='position:absolute;top:17px;left:47px;{size}'></a></div><p style='break-before:page'>last</p>");
        let page = call(&mut host, chapter(&html, 2)).unwrap();
        let hit = cfi_fragment(&mut host, &page, "spot").unwrap();
        assert_eq!(hit.metadata["page"], 1, "{size}");
        let moved = jump_fragment(&mut host, &page, "epubcfi(/4/4/2[spot])").unwrap();
        let r = &moved.metadata["fragment_rect"];
        assert_eq!(r["x"], 47.0, "{size} {r}");
        assert_eq!(r["y"], 49.0, "{size} {r}");
        assert_eq!(moved.metadata["fragment_path"], "1/1/0");
    }
}

#[derive(Default)]
struct CfiFrames(std::sync::Mutex<Vec<String>>);

impl ResourceProvider for CfiFrames {
    fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
        if kind != ResourceKind::Frame {
            return Pack.read(kind, key, limit);
        }
        self.0.lock().unwrap().push(key.to_owned());
        let body = match key {
            "book/children/one.html" => "<p id='here'>one</p><iframe id='inner' src='../two.html' style='display:block;width:120px;height:50px;border:0'></iframe>",
            "book/two.html" => "<p id='here'>two</p><video id='movie' width='96' height='28'></video><p id='off' hidden>secret</p>",
            _ => return None,
        };
        Some(format!("<!doctype html><style>@font-face{{font-family:A;src:url({}fonts/a.woff)}}html,body,p{{margin:0;font:12px/16px A}}</style><body>{body}", if key.contains("children/") { "../../" } else { "../" }).into_bytes())
    }
}

#[test]
fn cfi_follows_only_rendered_same_origin_documents_and_orders_nested_ranges() {
    let provider = Arc::new(CfiFrames::default());
    let mut host = Endpoint::package(provider.clone());
    let page=call(&mut host,chapter(concat!(
        "<p>start</p><div style='break-before:page'>",
        "<iframe id='one' src='children/one.html' style='width:172px;height:88px;display:block;border:0;margin-left:10px;transform:translate(3px,4px)'></iframe></div>",
        "<p style='break-before:page'>end</p>"), 2)).unwrap();
    const TWO: &str = "/4/4/2[one]!/4/4[inner]!/4";
    let point = format!("epubcfi({TWO}/2[here]/1:1[t,wo])");
    for fragment in [
        "epubcfi(/4/4/2!/4/2[here]/1:1[o,ne])",
        &point,
        &format!("epubcfi({TWO},/2/1:0,/2/1:3)"),
        "epubcfi(/4,/4/2!/4/2/1:1,/4/2!/4/4!/4/2/1:2)",
        "epubcfi(/4,/4/2!/4/4!/4/2/1:2,/6/1:1)",
    ] {
        let hit =
            cfi_fragment(&mut host, &page, fragment).unwrap_or_else(|e| panic!("{fragment} {e:?}"));
        assert_eq!(hit.metadata["page"], 1, "{fragment}");
        assert!(hit.metadata["fragment_point"].is_null());
    }
    let before = provider.0.lock().unwrap().clone();
    for fragment in [
        "epubcfi(/4,/6/1:1,/4/2!/4/4!/4/2/1:2)",
        "epubcfi(/4/4/2!/4/2/1:2[t,wo])",
        &format!("epubcfi({TWO}/6[off]/1:1)"),
        &format!("epubcfi({TWO}/2[absent])"),
        &format!("epubcfi({TWO}/2!/4)"),
        &format!("epubcfi({TWO}/2/1!/4)"),
        &format!("epubcfi({TWO}/4@100.00000000000000001:30)"),
    ] {
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, fragment),
                Err(Error::InvalidRange)
            ),
            "{fragment}"
        );
    }
    assert_eq!(
        *provider.0.lock().unwrap(),
        before,
        "同代查找不得再次读取子文档"
    );
    let moved = jump_fragment(&mut host, &page, &point).unwrap();
    assert_eq!(moved.metadata["fragment_path"], "1/1/0!1/1!1/0");
    let r = &moved.metadata["fragment_rect"];
    assert!(
        r["x"].as_f64().is_some_and(|x| (24.0..26.0).contains(&x)),
        "{r}"
    );
    assert!(
        r["y"].as_f64().is_some_and(|y| (51.0..57.0).contains(&y)),
        "{r}"
    );
    let media = jump_fragment(
        &mut host,
        &moved,
        &format!("epubcfi({TWO}/4[movie]~2.5@50:50)"),
    )
    .unwrap();
    assert_eq!(media.metadata["media_seconds"], 2.5);
    assert_eq!(media.metadata["media_path"], "1/1/0!1/1!1/1");
    assert_eq!(media.metadata["media_percent"], json!([50., 50.]));
    assert_eq!(media.metadata["fragment_rect"]["width"], 1.);
}

#[test]
fn cfi_cannot_enter_opaque_unloaded_or_hyperlinked_documents() {
    for tag in [
        "<iframe sandbox src='two.html'></iframe>",
        "<iframe srcdoc='<p>no</p>' src='two.html'></iframe>",
        "<iframe src='missing.html'></iframe>",
        "<iframe src='https://bad.invalid/two.html'></iframe>",
        "<iframe src='two.html' hidden></iframe>",
        "<a href='two.html'></a>",
        "<iframe src='two.html' style='transform:scale(0)'></iframe>",
    ] {
        let provider = Arc::new(CfiFrames::default());
        let mut host = Endpoint::package(provider.clone());
        let page = call(&mut host, chapter(&format!("{tag}<p>end</p>"), 1)).unwrap();
        let before = provider.0.lock().unwrap().clone();
        let name = "epubcfi(/4/2!/4/2/1:0)";
        assert!(
            matches!(
                jump_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{tag}"
        );
        assert_eq!(*provider.0.lock().unwrap(), before);
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, name),
                Err(Error::InvalidRange)
            ),
            "{tag}"
        );
        assert_eq!(locate(&mut host, &page, 0)["unit"], 0);
    }
}

#[test]
fn cfi_offsets_use_xml_utf16_and_grapheme_coverage_without_rounding() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            "<p>A𠀀B</p><p style='break-before:page'>xy<!--comment-->z<span>q</span>   r</p>",
            7,
        ),
    )
    .unwrap();
    for (location, unit) in [
        ("/4/2/1:0", 0),
        ("/4/2/1:1", 1),
        ("/4/2/1:2", 1),
        ("/4/2/1:3[A𠀀,B]", 2),
        ("/4/2/1:3[;s=b]", 1),
        ("/4/4/1:2[xy,zq r]", 4),
        ("/4/4/1:2[;s=b]", 3),
        ("/4/4/2/1:0[xyz,q r]", 5),
        ("/4/4/3:3[q ,r]", 6),
        ("/4/4/3:3[xyzq ,r;schema=ext,other]", 6),
    ] {
        let hit = cfi_fragment(&mut host, &page, &format!("epubcfi({location})")).unwrap();
        assert_eq!(
            hit.metadata["fragment_point"]["unit"], unit,
            "{location} {:?}",
            hit.metadata["fragment_point"]
        );
    }
    for bad in ["/4/2/1:5", "/4/4/1:4", "/4/4/2/1:2", "/4/2/1,:3,:2"] {
        assert!(
            matches!(
                cfi_fragment(&mut host, &page, &format!("epubcfi({bad})")),
                Err(Error::InvalidRange)
            ),
            "{bad}"
        );
    }
}
