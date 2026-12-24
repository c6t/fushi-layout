//! CSS Scrollbars 1。核对宿主最终的 RGBA，含继承、传播、滚动后位置和高分屏。
use base64::{engine::general_purpose::STANDARD, Engine};
use fl_engine::images::Image;
use fl_host::endpoint::{Endpoint, Reply, PROTOCOL};
use serde_json::{json, Value};
use std::path::Path;

const THUMB: [u8; 4] = [17, 34, 51, 255];
const TRACK: [u8; 4] = [180, 200, 210, 255];
const PAPER: [u8; 4] = [255; 4];

fn call(host: &mut Endpoint, request: Value) -> Reply {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
        .unwrap()
}

fn open(css: &str, body: &str, dpr: u32) -> (Endpoint, Reply) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut host = Endpoint::new(&dir).unwrap();
    let html = format!(
        "<!doctype html><style>html,body{{margin:0;background:white}} {css}</style><body>{body}"
    );
    let reply = call(
        &mut host,
        json!({"op":"load","html":html,"view":{"width":300,"height":200,
        "font_size":16,"theme":"light","writing_mode":"horizontal-tb","dpr":dpr}}),
    );
    (host, reply)
}

fn pixels(reply: &Reply, dpr: u32) -> impl Fn(u32, u32) -> [u8; 4] {
    let url = format!("data:image/png;base64,{}", STANDARD.encode(&reply.png));
    let image = Image::from_data_url(&url).unwrap();
    let (pm, _) = image.pixels(1.).unwrap();
    assert_eq!((pm.width(), pm.height()), (300 * dpr, 200 * dpr));
    let width = pm.width();
    let data = pm.data().to_vec();
    move |x, y| {
        let start = ((y * width + x) * 4 * dpr) as usize;
        data[start..start + 4].try_into().unwrap()
    }
}

#[test]
fn root_is_stationary_and_updates_the_thumb_when_the_viewport_scrolls() {
    let (mut host, page) = open(
        "html{scrollbar-color:#123 rgb(180 200 210);scrollbar-width:thin}
        body{scrollbar-color:red blue}",
        "<main style='height:600px'></main>",
        2,
    );
    let pixel = pixels(&page, 2);
    assert_eq!(pixel(289, 5), PAPER);
    assert_eq!(pixel(292, 12), THUMB);
    assert_eq!(pixel(292, 90), TRACK);
    let v = json!({"document":page.metadata["document"],"revision":0});
    let end = call(&mut host, json!({"op":"scroll","version":v,"x":0,"y":400}));
    assert_eq!(end.metadata["scroll"], json!([0., 400.]));
    let after = pixels(&end, 2);
    assert_eq!(after(293, 12), TRACK);
    assert_eq!(after(293, 190), THUMB);
    assert_eq!(after(289, 190), PAPER);
}

#[test]
fn only_the_root_propagates_and_hidden_axes_never_paint() {
    for css in [
        "body{scrollbar-color:red blue}",
        "html{scrollbar-color:red blue;scrollbar-width:none}",
        "html{scrollbar-color:red blue;overflow:hidden}",
    ] {
        let (_, page) = open(css, "<main style='height:600px'></main>", 1);
        let pixel = pixels(&page, 1);
        assert_eq!(pixel(295, 5), PAPER, "{css}");
        assert_eq!(pixel(295, 190), PAPER, "{css}");
    }
}

#[test]
fn nested_track_uses_its_own_current_color_inside_the_border_and_rtl_places_it_on_the_left() {
    let css = "body{scrollbar-color:currentColor transparent;color:red}
        div{position:absolute;left:40px;top:10px;width:100px;height:80px;
        background:#b4c8d2;overflow:auto;border:3px solid black;color:#123;direction:rtl}
        section{height:240px}";
    let (_, page) = open(css, "<div><section></section></div>", 1);
    let pixel = pixels(&page, 1);
    assert_eq!(pixel(41, 17), [0, 0, 0, 255]);
    assert_eq!(pixel(46, 15), THUMB);
    assert_eq!(pixel(46, 84), TRACK);
    assert_eq!(pixel(59, 15), TRACK);
    assert_eq!(pixel(135, 15), TRACK);
    assert_eq!(pixel(46, 99), PAPER);
}

#[test]
fn horizontal_bar_has_no_ink_until_there_is_horizontal_overflow() {
    let rule="div{overflow:auto;scrollbar-color:#123 #b4c8d2;scrollbar-width:thin;width:150px;height:60px}";
    for (width, expected) in [(100, PAPER), (450, THUMB)] {
        let (_, page) = open(
            rule,
            &format!("<div><main style='width:{width}px;height:20px'></main></div>"),
            1,
        );
        let pixel = pixels(&page, 1);
        assert_eq!(pixel(6, 55), expected);
        assert_eq!(pixel(6, 45), PAPER);
        assert_eq!(pixel(151, 55), PAPER);
    }
}

struct Assets;
impl fl_host::ResourceProvider for Assets {
    fn read(&self, _: fl_host::ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
        None
    }
}

#[test]
fn script_scroll_inside_a_mirrored_box_keeps_track_and_thumb_in_the_same_plane() {
    let mut host = Endpoint::interactive(std::sync::Arc::new(Assets));
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":r#"<!doctype html><style>
      body{margin:0}div{position:absolute;left:20px;top:40px;overflow:auto;
      width:120px;height:90px;scrollbar-color:#123 #b4c8d2;scrollbar-width:thin;
      transform:scaleX(-1)}main{height:270px;background:white}</style>
      <div><main></main></div><script>document.querySelector('div').scrollTop=180</script>"#,
      "view":{"width":300,"height":200,"font_size":16,"theme":"light","writing_mode":"horizontal-tb","dpr":2}}),
    );
    let pixel = pixels(&page, 2);
    assert_eq!(pixel(22, 48), TRACK);
    assert_eq!(pixel(22, 122), THUMB);
    assert_eq!(pixel(32, 122), PAPER);
    assert_eq!(pixel(137, 122), PAPER);
}

#[test]
fn transparent_colors_never_replace_the_underlying_pixels_and_rounded_corners_clip() {
    let (_,page)=open("div{overflow:auto;scrollbar-color:#123 transparent;width:100px;height:100px;border-radius:30px}
        main{height:300px;background:#b4c8d2}", "<div><main></main></div>", 1);
    let pixel = pixels(&page, 1);
    assert_eq!(pixel(99, 1), PAPER);
    assert_eq!(pixel(93, 28), THUMB);
    assert_eq!(pixel(93, 60), TRACK);
}

#[test]
fn negative_horizontal_range_reverses_the_thumb_position_without_reversing_colors() {
    for (offset, start, end) in [(0, TRACK, THUMB), (-200, THUMB, TRACK)] {
        let mut host = Endpoint::interactive(std::sync::Arc::new(Assets));
        let html = format!(
            r#"<!doctype html><style>
         body{{margin:0}}div{{width:100px;height:90px;overflow:auto;direction:rtl;
         scrollbar-color:#123 #b4c8d2;scrollbar-width:thin}}main{{width:300px;height:20px}}</style>
         <div><main></main></div><script>document.querySelector('div').scrollLeft={offset}</script>"#
        );
        let page = call(
            &mut host,
            json!({"op":"load_interactive","html":html,
          "view":{"width":300,"height":200,"font_size":16,"theme":"light","writing_mode":"horizontal-tb","dpr":1}}),
        );
        let pixel = pixels(&page, 1);
        assert_eq!(pixel(5, 84), start);
        assert_eq!(pixel(95, 84), end);
        assert_eq!(pixel(95, 78), PAPER);
    }
}
