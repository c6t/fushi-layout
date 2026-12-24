//! 真实宿主入口。原点和增量均为视口 CSS 像素，JSON 不能选择节点或脚本。
use super::{call, load, version, Assets, Endpoint, Error, Reply, ResourceKind, ResourceProvider};
use serde_json::json;
use std::sync::Arc;

fn scroll(
    host: &mut Endpoint,
    page: &Reply,
    point: [f64; 2],
    delta: [f64; 2],
) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"scroll_at","version":version(page),"x":point[0],"y":point[1],"dx":delta[0],"dy":delta[1]}),
    )
}

fn document(style: &str) -> String {
    format!(
        r#"<!doctype html><style>
        @font-face{{font-family:A;src:url(a.woff)}}body{{font-family:A}}*{{margin:0}}html{{scrollbar-width:none}}#box{{width:120px;height:100px;overflow:auto;scrollbar-width:none;{style}}}
        #child{{width:220px;height:240px;background:linear-gradient(to bottom,orange 50%,blue 50%)}}
        footer{{height:500px}}
    </style><div id=box><div id=child></div></div><footer></footer>"#
    )
}

#[test]
fn active_axis_reaches_parent_without_overriding_the_other_axis() {
    for op in ["load", "load_interactive", "load_realtime"] {
        let mut host = Endpoint::interactive(Arc::new(Assets));
        let page = load(&mut host, op, &document("overscroll-behavior:none auto"));
        let position = [20., 20.];
        let moved = scroll(&mut host, &page, position, [135., 200.]).unwrap();
        assert_eq!(moved.metadata["scroll"], json!([0., 60.]), "{op}");
        assert_eq!(moved.metadata["overscroll"]["remaining"], json!([0., 0.]));
        assert_eq!(
            moved.metadata["overscroll"]["affordance"],
            json!([false, false])
        );
        assert_ne!(moved.png, page.png);
        assert!(scroll(&mut host, &page, position, [0., 1.]).is_err());
        let back = scroll(&mut host, &moved, [15., 12.], [-100., -200.]).unwrap();
        assert_eq!(back.metadata["scroll"], json!([0., 0.]));
        assert_eq!(back.png, page.png, "{op}");
    }
}

#[test]
fn zero_range_still_owns_its_boundary_but_clip_is_not_a_scroll_container() {
    for (style, y, feedback) in [
        ("overflow:auto;overscroll-behavior-y:contain", 0., true),
        ("overflow:hidden;overscroll-behavior-y:none", 0., false),
        ("overflow:clip;overscroll-behavior-y:none", 45., false),
        ("overflow:auto;overscroll-behavior-y:auto", 45., false),
    ] {
        let mut host = Endpoint::package(Arc::new(Assets));
        let page = load(&mut host, "load", &document(style).replace("240px", "50px"));
        let next = scroll(&mut host, &page, [20., 20.], [0., 45.]).unwrap();
        assert_eq!(next.metadata["scroll"][1], y, "{style}");
        assert_eq!(
            next.metadata["overscroll"]["affordance"][1], feedback,
            "{style}"
        );
    }
}

#[test]
fn root_controls_external_feedback_and_invalid_points_never_change_the_frame() {
    let mut host = Endpoint::package(Arc::new(Assets));
    let page=load(&mut host,"load","<!doctype html><style>html{overscroll-behavior:contain auto}body{margin:0;overscroll-behavior:none}</style>");
    let next = scroll(&mut host, &page, [10., 10.], [-31., 18.]).unwrap();
    assert_eq!(version(&next), version(&page));
    assert_eq!(
        next.metadata["overscroll"],
        json!({"remaining":[0.,18.],"affordance":[true,true]})
    );
    assert!(scroll(&mut host, &page, [-1., 0.], [1., 0.]).is_err());
    assert!(scroll(&mut host, &page, [300., 10.], [1., 0.]).is_err());
    assert!(call(
        &mut host,
        json!({"op":"scroll_at","version":version(&page),"x":1,"y":1,"dx":0,"dy":50,"node":42})
    )
    .is_err());
    assert_eq!(
        page.png,
        call(&mut host, json!({"op":"frame","version":version(&page)}))
            .unwrap()
            .png
    );
}

#[test]
fn translated_hit_consumes_negative_rtl_input_and_reports_one_scroll_event() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html=format!(r#"{}<script>
        let count=0;
        const box=document.querySelector('#box'),statusNode=document.querySelector('#status');
        box.scrollTo=()=>{{throw Error('覆盖')}};
        box.addEventListener('scroll',()=>statusNode.textContent=[++count,box.scrollLeft,box.scrollTop].join('/'));
    </script>"#,document("transform:translateX(130px);direction:rtl;overscroll-behavior:contain;scroll-behavior:smooth").replace("<footer></footer>","<footer><p id=status>start</p></footer>"));
    let page = load(&mut host, "load_interactive", &html);
    assert_eq!(super::label(&page), "start");
    let next = scroll(&mut host, &page, [160., 50.], [-70., 42.]).unwrap();
    assert!(
        next.metadata["semantics"].to_string().contains("1/-70/42"),
        "{}",
        next.metadata
    );
    let outside = scroll(&mut host, &next, [20., 50.], [0., 24.]).unwrap();
    assert_eq!(outside.metadata["scroll"], json!([0., 24.]));
}

struct Frames;
impl ResourceProvider for Frames {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        if key == "child.html" && kind == ResourceKind::Frame {
            Some(b"<!doctype html><style>html{overscroll-behavior-y:none}body{margin:0;height:300px;background:linear-gradient(red,blue)}</style>".to_vec())
        } else {
            None
        }
    }
}

#[test]
fn only_the_authorized_frame_can_block_the_parent_scroll() {
    for (sandbox, y) in [("", 0.), ("sandbox='allow-scripts'", 80.)] {
        let mut host = Endpoint::interactive(Arc::new(Frames));
        let html=format!("<!doctype html><body style='margin:0;height:700px'><iframe src='child.html' {sandbox} style='border:0;width:120px;height:100px'></iframe>");
        let page=call(&mut host,json!({"op":"load_interactive","frame_document":"index.html","html":html,"view":super::settings([300,200,1])})).unwrap();
        let next = scroll(&mut host, &page, [25., 20.], [0., 80.]).unwrap();
        assert_eq!(next.metadata["scroll"][1], y, "{sandbox} {}", next.metadata);
        assert_ne!(next.png, page.png);
    }
}

#[test]
fn the_containing_block_chain_skips_unrelated_scrollports() {
    for (position, ancestor, expected) in [
        ("absolute", "", 37.),
        ("absolute", "position:relative", 0.),
        ("fixed", "position:relative", 37.),
        ("fixed", "transform:translate(0)", 0.),
    ] {
        let mut host = Endpoint::package(Arc::new(Assets));
        let html = format!(
            r#"<!doctype html><style>
            body{{height:800px;margin:0}}
            section{{width:130px;height:100px;overflow:auto;overscroll-behavior:none;{ancestor}}}
            aside{{position:{position};inset:0 auto auto 0;z-index:2;width:50px;height:50px;background:teal}}
        </style><section><aside></aside></section>"#
        );
        let page = load(&mut host, "load", &html);
        let next = scroll(&mut host, &page, [15., 15.], [0., 37.]).unwrap();
        assert_eq!(
            next.metadata["scroll"][1], expected,
            "{position} {ancestor}"
        );
    }
}

#[test]
fn hidden_body_overflow_propagates_to_the_view_but_its_boundary_policy_does_not() {
    for (style, expected, remaining) in [
        ("body{overflow:hidden;overscroll-behavior:none}", 0., 22.),
        ("html{overflow:hidden;overscroll-behavior-y:none}", 0., 0.),
        ("body{overscroll-behavior:none}", 22., 0.),
    ] {
        let mut host = Endpoint::package(Arc::new(Assets));
        let page = load(
            &mut host,
            "load",
            &format!("<!doctype html><style>body{{height:800px;margin:0}}{style}</style>"),
        );
        let next = scroll(&mut host, &page, [20., 20.], [0., 22.]).unwrap();
        assert_eq!(next.metadata["scroll"][1], expected, "{style}");
        assert_eq!(
            next.metadata["overscroll"]["remaining"][1], remaining,
            "{style}"
        );
    }
}

fn retained(host: &mut Endpoint, page: &Reply, dx: f64, dy: f64) -> Reply {
    call(host,json!({
        "op":"scroll_at","version":version(page),"x":15,"y":15,"dx":dx,"dy":dy,
        "retained":{"generation":page.metadata["generation"], "offsets":[page.metadata["scroll"]]}
    })).unwrap()
}

#[test]
fn viewport_reuse_checks_the_script_result_and_keeps_the_realtime_clock() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page = super::rolling_page(&mut host, "addEventListener('scroll',()=>void scrollY)");
    let next = retained(&mut host, &page, 0., 27.);
    assert_eq!(
        next.metadata["reuse"]["strip"],
        json!([0., 173., 300., 27.])
    );
    assert_eq!(next.metadata["generation"], page.metadata["generation"]);
    let page = super::rolling_page(
        &mut host,
        "addEventListener('scroll',()=>msg.textContent='changed')",
    );
    let next = retained(&mut host, &page, 0., 27.);
    assert!(next.metadata.get("reuse").is_none());
    assert!(next.metadata["semantics"].to_string().contains("changed"));
    let page = load(
        &mut host,
        "load_realtime",
        "<!doctype html><body style='margin:0;height:700px'><script>setTimeout(()=>{},30)</script>",
    );
    let next = retained(&mut host, &page, 0., -9.);
    assert_eq!(next.metadata["timeline"], page.metadata["timeline"]);
    assert_eq!(next.metadata["overscroll"]["remaining"], json!([0., -9.]));
    assert!(next.png.is_empty());
    assert_eq!(next.metadata["reuse"]["index"], 0);
}

#[test]
fn listeners_observe_a_single_committed_scroll_chain() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = format!(
        r#"{}<script>
      const box = document.getElementById('box'), log=document.getElementById('log');
      function observe(e){{log.textContent+=[e.target===document?'D':'E',box.scrollTop,scrollY].join(':')+';'}}
      box.addEventListener('scroll',observe);
      document.addEventListener('scroll',observe);
    </script>"#,
        document("overscroll-behavior-y:auto")
            .replace("<footer></footer>", "<footer><p id=log></p></footer>")
    );
    let page = load(&mut host, "load_interactive", &html);
    let next = scroll(&mut host, &page, [20., 20.], [0., 167.]).unwrap();
    assert_eq!(super::label(&next), "E:140:27;D:140:27;");
    assert!(next.metadata.get("reuse").is_none());
}

#[test]
fn reusing_a_complete_bitmap_keeps_the_clock_and_pending_deadline() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page=load(&mut host,"load_realtime","<!doctype html><body style='margin:0;height:700px'><script>setTimeout(()=>document.body.style.background='green',35)</script>");
    let same = call(
        &mut host,
        json!({
            "op":"scroll","version":version(&page),"x":0,"y":0,
            "retained":{"generation":page.metadata["generation"],"offsets":[[0,0]]}
        }),
    )
    .unwrap();
    assert!(same.png.is_empty());
    assert_eq!(same.metadata["reuse"]["index"], 0);
    assert_eq!(
        same.metadata["timeline"],
        json!({"elapsed_ms":0,"next_ms":35})
    );
    let painted = call(
        &mut host,
        json!({"op":"tick","version":version(&same),"elapsed_ms":35}),
    )
    .unwrap();
    assert_ne!(painted.png, page.png);
    assert_eq!(
        painted.metadata["timeline"],
        json!({"elapsed_ms":35,"next_ms":null})
    );
}
