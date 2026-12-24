use super::{by_page, call, chapter, settings, version, Endpoint, Pack, Reply};
use serde_json::{json, Value};
use std::sync::Arc;
use tiny_skia::Pixmap;

fn load(mode: &str, css: &str, rows: usize, dpr: f64) -> (Endpoint, Reply) {
    let mut host = Endpoint::package(Arc::new(Pack));
    let body = format!(
        "<style>p{{line-height:32px}}{css}</style>{}",
        "<p>abcd</p>".repeat(rows)
    );
    let mut input = chapter(&body, rows);
    input["view"] = settings(mode, 16);
    input["view"]["dpr"] = json!(dpr);
    let first = call(&mut host, input).unwrap();
    (host, first)
}

fn retained(first: &Reply) -> Value {
    assert_eq!(first.metadata["page_origin"], true);
    json!({"origin": true,"document":first.metadata["document"],"generation":first.metadata["generation"],"pages":[]})
}

fn page(host: &mut Endpoint, current: &Reply, held: Value) -> Reply {
    call(
        host,
        json!({"op":"native_page","version":version(current),"target":by_page(0),"retained":held}),
    )
    .unwrap()
}

fn verify(first: &Reply, mut delta: Reply, full: &Reply) -> [usize; 4] {
    let [x, y, w, h] =
        serde_json::from_value::<[usize; 4]>(delta.metadata["origin_patch"].take()).unwrap();
    delta
        .metadata
        .as_object_mut()
        .unwrap()
        .remove("origin_patch");
    assert_eq!(delta.metadata, full.metadata);
    let mut original = Pixmap::decode_png(&first.png).unwrap();
    if w == 0 {
        assert_eq!([x, y, w, h], [0; 4]);
        assert!(delta.png.is_empty());
    } else {
        let band = Pixmap::decode_png(&delta.png).unwrap();
        assert_eq!((band.width(), band.height()), (w as u32, h as u32));
        let stride = original.width() as usize;
        assert!(x + w <= stride && y + h <= original.height() as usize);
        for i in 0..h {
            let offset = (y + i) * stride + x;
            original.pixels_mut()[offset..offset + w]
                .copy_from_slice(&band.pixels()[i * w..(i + 1) * w]);
        }
    }
    let expected = Pixmap::decode_png(&full.png).unwrap();
    assert_eq!(original.width(), expected.width());
    assert_eq!(original.height(), expected.height());
    assert!(original.data() == expected.data());
    [x, y, w, h]
}

#[test]
fn first_page_after_scrolling_matches_full_frame_on_both_axes() {
    for (mode, x, y) in [
        ("horizontal-tb", 0, 64),
        ("vertical-lr", 64, 0),
        ("vertical-rl", -64, 0),
    ] {
        for scale in [1., 1.5, 2.] {
            let (mut host, first) = load(mode, "p{widows:1;orphans:1}", 16, scale);
            let held = retained(&first);
            let moved = call(
                &mut host,
                json!({"op":"scroll","version":version(&first),"x":x,"y":y}),
            )
            .unwrap();
            assert_eq!(moved.metadata["generation"], first.metadata["generation"]);
            assert_ne!(moved.metadata["scroll"], first.metadata["scroll"]);
            let delta = page(&mut host, &moved, held.clone());
            let full = page(&mut host, &moved, held);
            assert!(full.metadata.get("origin_patch").is_none());
            assert!(!full.png.is_empty());
            let [_, _, w, h] = verify(&first, delta, &full);
            assert!(w * h > 0, "{mode} {scale}");
        }
    }
}

#[test]
fn identical_page_needs_no_encoded_image() {
    let (mut host, first) = load("horizontal-tb", "p{line-height:30px}", 16, 2.);
    let delta = page(&mut host, &first, retained(&first));
    let full = page(&mut host, &first, Value::Null);
    assert_eq!(verify(&first, delta, &full), [0; 4]);
}

#[test]
fn a_wrong_hint_or_different_page_shape_never_changes_the_full_response() {
    for (css, field, value) in [
        ("", "document", json!(0)),
        ("", "generation", json!(13)),
        ("", "origin", json!(false)),
        ("", "pages", json!([1, 2, 3, 4, 5, 6, 7, 8, 9])),
        ("@page{size:160px 120px}", "origin", json!(true)),
        ("@page{margin:8px 80px}", "origin", json!(true)),
    ] {
        let (mut host, first) = load("horizontal-tb", css, 16, 1.);
        let mut held = retained(&first);
        held[field] = value;
        let plain = page(&mut host, &first, held);
        let full = page(&mut host, &first, Value::Null);
        assert_eq!(plain.metadata, full.metadata, "{css} {field}");
        assert!(plain.png == full.png && !plain.png.is_empty());
    }
}
