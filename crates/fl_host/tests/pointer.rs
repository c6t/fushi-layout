//! 指针命中使用绘制区域。脚本和光标的权限都绑定当前帧。
use fl_host::{
    endpoint::{Endpoint, PROTOCOL},
    ResourceKind, ResourceProvider, Session, View,
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

fn page(html: &str) -> Value {
    let mut host = Session::default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    let v=host.load(&format!("<!doctype html><style>@font-face{{font-family:A;src:url(ahem.woff)}}body{{margin:0;font:16px/1 A}}</style>{html}"), &root,View::default()).unwrap();
    host.snapshot(v).unwrap().metadata()
}

fn by_cursor<'a>(layer: &'a Value, cursor: &str) -> &'a Value {
    layer["areas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cursor"] == cursor)
        .unwrap_or_else(|| panic!("命中层 {layer} 缺少 {cursor}"))
}

#[test]
fn default_pages_stay_small_and_invalid_values_never_become_pointer_overrides() {
    for html in [
        "<p>plain</p>",
        "<p style='cursor:invalid;touch-action:pan-up pan-y'>plain</p>",
        "<div style='display:none;cursor:wait'></div>",
        "<div style='pointer-events:none;cursor:help'></div>",
    ] {
        assert!(page(html).get("pointer").is_none(), "{html}");
    }
}

#[test]
fn pan_stops_at_scroll_container_but_zoom_checks_hidden_hit_ancestors() {
    let source = page(
        r#"<div style="touch-action:none;pointer-events:none">
        <div style="overflow:auto;touch-action:pan-y pinch-zoom;height:50px;width:50px">
        <div style="cursor:crosshair;pointer-events:auto;width:100px;height:100px"></div>
        </div></div>"#,
    );
    let layer = &source["pointer"];
    let area = by_cursor(layer, "crosshair");
    let rule = &layer["axes"][area["pan"].as_u64().unwrap() as usize];
    assert!(rule.get("parent").is_none());
    assert_eq!(rule["action"], "pan-y pinch-zoom");
    assert_eq!(area["zoom"], false);
    assert_eq!(area["clips"][0]["rect"], json!([0., 0., 50., 50.]));
}

#[test]
fn transformed_rules_follow_the_declaring_box_and_an_overlay_resets_the_cursor() {
    let source = page(
        r#"<div style="transform:rotate(90deg);pointer-events:none;touch-action:pan-x pinch-zoom;width:20px;height:20px">
        <div style="cursor:pointer;pointer-events:auto;touch-action:pan-down;height:10px;-webkit-touch-callout:none;color:red;-webkit-tap-highlight-color:currentcolor" draggable=true></div></div>
        <div style="position:absolute;z-index:2;top:0;left:0;width:14px;height:10px"></div>"#,
    );
    let layer = &source["pointer"];
    let button = by_cursor(layer, "pointer");
    let child = &layer["axes"][button["pan"].as_u64().unwrap() as usize];
    let parent = &layer["axes"][child["parent"].as_u64().unwrap() as usize];
    assert_eq!(child["action"], "pan-down");
    assert_eq!(parent["action"], "pan-x pinch-zoom");
    assert_eq!(
        parent["inverse"],
        json!([0., 1., 0., -1., 0., 20., 0., 0., 1.])
    );
    assert_eq!(button["zoom"], false);
    assert_eq!(button["drag"], true);
    assert_eq!(button["callout"], false);
    assert_eq!(button["highlight"], json!([255, 0, 0, 255]));
    let cover = layer["areas"].as_array().unwrap().last().unwrap();
    assert_eq!(cover["rect"], json!([0., 0., 14., 10.]));
    assert!(cover.get("cursor").is_none());
}

#[test]
fn inline_pan_does_not_block_text_and_drag_is_independent_from_callouts() {
    let source = page(
        r#"<span style="touch-action:none;cursor:text">a</span>
    <a href="private.html" style="-webkit-user-drag:none;-webkit-tap-highlight-color:transparent"><b>link</b></a>
    <div style="user-drag:element;cursor:move;height:30px"></div>"#,
    );
    let layer = &source["pointer"];
    let span = by_cursor(layer, "text");
    assert!(span.get("zoom").is_none() && span.get("pan").is_none());
    let link = by_cursor(layer, "pointer");
    assert!(link.get("drag").is_none() && link.get("callout").is_none());
    assert_eq!(link["highlight"], json!([0, 0, 0, 0]));
    assert!(!layer.to_string().contains("private"));
    assert_eq!(by_cursor(layer, "move")["drag"], true);
}

#[test]
fn viewport_scroll_keeps_axis_origin_and_hit_origin_in_the_same_frame() {
    let mut host = Session::default();
    let v=host.load("<!doctype html><body style='margin:0;height:1200px'><div style='touch-action:pan-x;cursor:help;height:240px'></div>",Path::new("."),View::default()).unwrap();
    let mut now = v;
    for y in [25., 100., 20.] {
        now = host.scroll_to(now, [0., y]).unwrap();
        let source = host.snapshot(now).unwrap().metadata();
        let layer = &source["pointer"];
        let area = by_cursor(layer, "help");
        let rule = &layer["axes"][area["pan"].as_u64().unwrap() as usize];
        assert_eq!(rule["inverse"], area["inverse"]);
        let screen_y =
            area["rect"][1].as_f64().unwrap() - area["inverse"][5].as_f64().unwrap_or(0.);
        assert_eq!(screen_y, -y);
    }
}

struct Child;
impl ResourceProvider for Child {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        (matches!(kind, ResourceKind::Frame) && key=="child.html").then(||
            b"<body style='margin:0;cursor:zoom-in'><div style='height:80px;touch-action:pan-x pinch-zoom'></div></body>".to_vec())
    }
}

#[test]
fn nested_pointer_layer_obeys_access_and_has_its_own_axes_and_rounded_viewport() {
    for sandbox in ["", "sandbox='allow-scripts'"] {
        let mut host = Endpoint::interactive(Arc::new(Child));
        let html=format!("<!doctype html><body style='margin:0;touch-action:none'><iframe {sandbox} src='child.html' style='display:block;border:2px solid;width:60px;height:40px;border-radius:10px'></iframe>");
        let request = json!({"op":"load_interactive","frame_document":"index.html","html":html,
            "view":{"width":160,"height":120,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"}});
        let response = host
            .dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
            .unwrap();
        let layer = &response.metadata["pointer"];
        if !sandbox.is_empty() {
            assert!(!layer.to_string().contains("zoom-in"));
            continue;
        }
        let frame = layer["areas"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|a| a.get("frame"))
            .unwrap();
        assert_eq!(frame["viewport"], json!([60., 40.]));
        assert!(frame["radii"][0][0].as_f64().unwrap() > 0.);
        assert_eq!(frame["layer"]["axes"][0]["action"], "pan-x pinch-zoom");
        assert!(by_cursor(&frame["layer"], "zoom-in").get("zoom").is_none());
    }
}
#[test]
fn unpainted_inline_has_no_phantom_hit_but_real_glyphs_keep_the_link_target() {
    let mut host = Session::default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    let html="<body style='margin:0;font:16px/1 A'><span style='cursor:text'>a</span><a href='private.html' style='-webkit-user-drag:none'>link</a></body>";
    for (font, painted) in [
        ("", false),
        (
            "<style>@font-face{font-family:A;src:url(ahem.woff)}</style>",
            true,
        ),
    ] {
        let v = host
            .load(
                &format!("<!doctype html>{font}{html}"),
                &root,
                View::default(),
            )
            .unwrap();
        let meta = host.snapshot(v).unwrap().metadata();
        if painted {
            assert_eq!(
                by_cursor(&meta["pointer"], "text")["rect"],
                json!([0., 0., 16., 16.])
            );
            assert_eq!(
                by_cursor(&meta["pointer"], "pointer")["rect"],
                json!([16., 0., 64., 16.])
            );
            assert_eq!(
                host.hit(v, 20., 5.).unwrap().unwrap().href,
                Some("private.html")
            );
        } else {
            assert!(meta.get("pointer").is_none());
            assert!(host.hit(v, 20., 5.).unwrap().and_then(|h| h.href).is_none());
        }
    }
}

#[test]
fn pointer_axes_account_for_signed_sizing_even_without_a_transform_group() {
    let data = page(
        r#"<div style="width:120px;height:80px;cursor:copy;transform:scale(-2,0.5);touch-action:pan-left">
       <div style="cursor:help;width:40px;height:80px;touch-action:pan-up;transform:scale(0.5,-2)"></div></div>"#,
    );
    let layer = &data["pointer"];
    let rule = |name| &layer["axes"][by_cursor(layer, name)["pan"].as_u64().unwrap() as usize];
    let outer = rule("copy");
    let child = rule("help");
    let matrix = |m: &Value, i: usize| m["inverse"][i].as_f64().unwrap_or_else(|| panic!("{m}"));
    assert_eq!((matrix(outer, 0), matrix(outer, 4)), (-0.5, 2.));
    assert_eq!((matrix(child, 0), matrix(child, 4)), (-1., -1.));
}

#[test]
fn adjacent_targets_share_the_same_rounded_overflow_and_path() {
    let data = page(
        r#"<div style="border-radius:50%;overflow:hidden;transform:rotate(15deg);width:120px;height:100px">
        <div style="clip-path:polygon(0 0,100% 0,0 100%);height:100px">
        <div style="cursor:help;height:40px"></div><div style="cursor:move;height:60px"></div></div></div>"#,
    );
    let layer = &data["pointer"];
    let group = &by_cursor(layer, "help")["mask"];
    assert_eq!(group, &by_cursor(layer, "move")["mask"]);
    let mask = &layer["masks"][group.as_u64().unwrap() as usize];
    let chain = mask.as_array().unwrap();
    assert!(chain.iter().any(|c| c["op"] == "push_transform"), "{mask}");
    assert!(chain.iter().any(|c|c["op"]=="push" && c["clip"]["radii"][0][0].as_f64().is_some_and(|v|v>0.)),"{mask}");
    assert!(chain.iter().any(|c| c["op"] == "push_path"), "{mask}");
}

#[test]
fn vector_clips_are_shared_and_the_script_sees_the_same_target() {
    let html = r##"<!doctype html><style>body{margin:0}svg{display:block;transform:translateX(10px);pointer-events:none}circle{pointer-events:fill}</style>
    <svg width="140" height="100" viewBox="0 0 70 50">
    <clipPath id="window"><rect x="10" y="10" width="45" height="20"/></clipPath>
    <g clip-path="url(#window)">
     <circle id="a" cx="20" cy="25" r="12" style="cursor:pointer"/>
     <circle id="b" cx="45" cy="25" r="12" style="cursor:help"/>
    </g></svg>
    <script>document.onclick=e=>{if(e.target.id)location.href="entry://"+e.target.id}</script>"##;
    let mut host = Endpoint::interactive(Arc::new(Child));
    let mut call = |value: Value| {
        host.dispatch(PROTOCOL, &serde_json::to_vec(&value).unwrap())
            .unwrap()
            .metadata
    };
    let loaded = call(
        json!({"op":"load_interactive","html":html,"view":{"width":160,"height":120,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"}}),
    );
    let layer = &loaded["pointer"];
    let table = layer["vectors"].as_array().unwrap();
    let clip = |name| {
        let index = by_cursor(layer, name)["vector"].as_u64().unwrap() as usize;
        let operands = table[index]["intersection"].as_array().unwrap();
        assert!(operands
            .iter()
            .all(|p| p.as_u64().unwrap() < (index as u64)));
        let parent = operands[0].as_u64().unwrap() as usize;
        assert!(table[parent]["path"].is_array());
        parent
    };
    assert_eq!(clip("pointer"), clip("help"));
    assert_eq!(table.len(), 5);
    let mut version = json!({"document":loaded["document"],"revision":loaded["revision"]});
    for (x, y, want) in [
        (50, 50, Some("a")),
        (50, 66, None),
        (100, 50, Some("b")),
        (29, 29, None),
    ] {
        let reply = call(json!({"op":"activate","version":version,"x":x,"y":y}));
        assert_eq!(reply["action"]["target"].as_str(), want, "{x},{y}");
        version["revision"] = reply["revision"].clone();
    }
}

#[test]
fn svg_input_data_only_travels_in_interactive_layers() {
    let simple = page(r#"<svg><circle cx="20" cy="20" r="10"/></svg>"#);
    assert!(simple.get("pointer").is_none());
    let layer = &page(
        r#"<svg><g style="cursor:help;pointer-events:bounding-box" transform="translate(25 30) rotate(30)"><rect width="10" height="20" style="pointer-events:none"/></g></svg>"#,
    )["pointer"];
    let shape = by_cursor(layer, "help")["vector"].as_u64().unwrap() as usize;
    assert_eq!(layer["vectors"][shape]["bounds"], json!([0., 0., 10., 20.]));
    assert!(
        layer["vectors"][shape]["inverse"][1]
            .as_f64()
            .unwrap()
            .abs()
            > 0.4
    );
}
