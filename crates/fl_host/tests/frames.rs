use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Package(Mutex<Vec<String>>);
impl ResourceProvider for Package {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        self.0.lock().unwrap().push(key.to_string());
        match (kind,key) {
            (ResourceKind::Font,"a.woff")=>Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec()),
            (ResourceKind::Frame,"docs/child.html")=>Some(b"<body style='margin:0;background:red'><script>parent.note();document.body.style.background='green'</script>".to_vec()),
            _=>None,
        }
    }
}

fn view(width: u32) -> Value {
    json!({"width":width,"height":210,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"})
}
fn call(host: &mut Endpoint, req: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&req).unwrap())
}
fn request(body: &str) -> Value {
    let html=format!("<!doctype html><style>@font-face{{font-family:A;src:url(a.woff)}}body{{font-family:A;margin:0}}iframe{{border:0;display:block;width:70px;height:40px}}</style><body>{body}");
    json!({"op":"load_interactive","frame_document":"index.html","html":html,"view":view(210)})
}
fn version(frame: &Reply) -> Value {
    json!({"document":frame.metadata["document"],"revision":frame.metadata["revision"]})
}

#[test]
fn child_mutations_survive_reflow_and_input() {
    let pkg = Arc::new(Package::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let page=call(&mut host,request(r#"<script>function note(){document.getElementById('msg').textContent='Loaded'}</script><div id=msg>Start</div><iframe src="docs/child.html"></iframe><div style="width:60px;height:60px" onclick="frames[0].document.body.style.background='blue'">Click</div>"#)).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Loaded");
    let resized = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":view(260)}),
    )
    .unwrap();
    let restored = call(
        &mut host,
        json!({"op":"reflow","version":version(&resized),"view":view(210)}),
    )
    .unwrap();
    assert_eq!(page.png, restored.png);
    let changed = call(
        &mut host,
        json!({"op":"activate","version":version(&restored),"x":12,"y":82}),
    )
    .unwrap();
    assert_ne!(page.png, changed.png);
    assert_eq!(
        pkg.0
            .lock()
            .unwrap()
            .iter()
            .filter(|key| key.as_str() == "docs/child.html")
            .count(),
        1
    );
}

#[test]
fn nested_permissions_and_budgets() {
    let pkg = Arc::new(Package::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let mut req = request(
        r#"<div id=msg>Safe</div><iframe sandbox="allow-same-origin" srcdoc="<iframe srcdoc=&quot;<script>top.document.getElementById('msg').textContent='Changed'</script>&quot;></iframe>"></iframe><iframe sandbox="allow-scripts" srcdoc="<script>try{parent.document.getElementById('msg').textContent='Changed'}catch(e){if(e.name!='SecurityError')throw e}</script>"></iframe><iframe src='../escape'></iframe><iframe src='https://example.invalid'></iframe>"#,
    );
    let page = call(&mut host, req.clone()).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Safe");
    assert!(pkg.0.lock().unwrap().iter().all(|key| key == "a.woff"));
    req["op"] = json!("load_resilient");
    req["scripts"] = json!(false);
    assert!(matches!(call(&mut host, req), Err(Error::InvalidRequest)));
    let too_many = "<iframe></iframe>".repeat(17);
    assert!(matches!(
        call(&mut host, request(&too_many)),
        Err(Error::Render(_))
    ));
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":version(&page)}))
            .unwrap()
            .png,
        page.png
    );
}

#[test]
fn frame_errors_revert_the_entire_tree() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let mut req = request(
        r#"<div id=msg>Original</div><iframe srcdoc="<script>parent.document.getElementById('msg').textContent='Partial';throw Error('private')</script>"></iframe>"#,
    );
    req["op"] = json!("load_resilient");
    req["scripts"] = json!(true);
    let page = call(&mut host, req).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Original");
    assert_eq!(page.metadata["diagnostics"]["static_fallback"], true);
    assert_eq!(page.metadata["diagnostics"]["script_errors"], 1);
}

#[test]
fn scripts_in_children_require_explicit_opt_in_and_no_disk_fallback() {
    let pkg = Arc::new(Package::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let mut req = request(
        r#"<div id=msg>Start</div><iframe srcdoc="<script>parent.document.getElementById('msg').textContent='Loaded'</script>"></iframe>"#,
    );
    req["frame_document"] = Value::Null;
    let plain = call(&mut host, req.clone()).unwrap();
    assert_eq!(plain.metadata["semantics"][0]["label"], "Start");
    req["frame_document"] = json!("index.html");
    let scripted = call(&mut host, req).unwrap();
    assert_eq!(scripted.metadata["semantics"][0]["label"], "Loaded");
    let failed =
        request(r#"<iframe srcdoc="<script src='file:///outside.js'></script>"></iframe>"#);
    assert!(matches!(call(&mut host, failed), Err(Error::Render(_))));
    assert!(pkg.0.lock().unwrap().iter().all(|s| s == "a.woff"));
    let old = call(
        &mut host,
        json!({"op":"frame","version":version(&scripted)}),
    )
    .unwrap();
    assert_eq!(old.png, scripted.png);
}

#[test]
fn top_level_key_counts_toward_the_recursion_limit() {
    #[derive(Default)]
    struct Recursive(Mutex<usize>);
    impl ResourceProvider for Recursive {
        fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            if kind != ResourceKind::Frame {
                return None;
            }
            assert_eq!(key, "dict/card.html");
            *self.0.lock().unwrap() += 1;
            Some(b"<iframe src='card.html#again'></iframe>".to_vec())
        }
    }
    let pkg = Arc::new(Recursive::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let mut req =
        request("<iframe src='./card.html#first'></iframe><iframe src='card.html'></iframe>");
    for key in [
        "",
        "../card.html",
        "/card.html",
        "a//b",
        "file:///card.html",
        "a/../card.html",
        "card.html#fragment",
    ] {
        req["frame_document"] = json!(key);
        assert!(matches!(
            call(&mut host, req.clone()),
            Err(Error::InvalidRequest)
        ));
    }
    req["frame_document"] = json!("dict/card.html");
    call(&mut host, req).unwrap();
    assert_eq!(*pkg.0.lock().unwrap(), 2);
}

#[test]
fn same_font_crosses_the_package_boundary_once_per_tree() {
    let pkg = Arc::new(Package::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let html = r#"<iframe srcdoc="<style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}</style>child"></iframe>"#;
    let req = request(&html.repeat(4));
    for n in 1..=2 {
        call(&mut host, req.clone()).unwrap();
        assert_eq!(*pkg.0.lock().unwrap(), vec!["a.woff"; n]);
    }
}

#[test]
fn activate_targets_painted_child_across_hidden_frames_and_transforms() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let page=call(&mut host,request(r#"<iframe style="display:none" srcdoc="hidden"></iframe><iframe style="border:6px solid red;transform:translateX(32px)" srcdoc="<body style='margin:0'><div style='width:60px;height:35px;background:blue' onclick='parent.note()'></div></body>"></iframe><div id="msg">start</div><script>function note(){document.getElementById('msg').textContent='clicked'}</script>"#)).unwrap();
    let changed = call(
        &mut host,
        json!({"op":"activate","version":version(&page),"x":50,"y":15}),
    )
    .unwrap();
    assert!(
        changed.metadata["semantics"]
            .to_string()
            .contains("clicked"),
        "{}",
        changed.metadata["semantics"]
    );
    assert!(call(
        &mut host,
        json!({"op":"activate","version":version(&page),"x":50,"y":15})
    )
    .is_err());
}

#[test]
fn child_input_uses_live_field_and_rejects_password_and_opaque_origins() {
    for (sandbox, kind, allowed) in [
        ("", "text", true),
        ("", "password", false),
        ("sandbox='allow-scripts'", "text", false),
        ("sandbox='allow-same-origin'", "text", false),
    ] {
        let mut host = Endpoint::interactive(Arc::new(Package::default()));
        let html = format!(
            r#"<iframe {sandbox} srcdoc="<body style='margin:0'><input type='{kind}' style='width:54px;height:24px' oninput='parent.note(this.value)'></body>"></iframe><div id="msg">before</div><script>function note(s){{document.getElementById('msg').textContent=s}}</script>"#
        );
        let page = call(&mut host, request(&html)).unwrap();
        let hit = call(
            &mut host,
            json!({"op":"hit","version":version(&page),"x":12,"y":12}),
        )
        .unwrap();
        assert_eq!(hit.metadata["field"] == "text", allowed, "{sandbox} {kind}");
        let reply = call(
            &mut host,
            json!({"op":"set_value","version":version(&page),"x":12,"y":12,"value":"updated"}),
        );
        if allowed {
            let changed = reply.unwrap();
            assert!(
                changed.metadata["semantics"]
                    .to_string()
                    .contains("updated"),
                "{}",
                changed.metadata["semantics"]
            );
        } else {
            assert!(matches!(reply, Err(Error::InvalidRequest)));
        }
    }
}

#[test]
fn nested_child_receives_input_only_inside_rounded_content() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let html = r#"<iframe style="border-radius:18px" srcdoc="<body style='margin:0'><iframe style='border:0;width:70px;height:40px' srcdoc='&lt;body style=margin:0&gt;&lt;div style=width:70px;height:40px;background:red onclick=parent.parent.note()&gt;&lt;/div&gt;'></iframe></body>"></iframe><div id="msg">before</div><script>function note(){document.getElementById('msg').textContent='nested'}</script>"#;
    let page = call(&mut host, request(html)).unwrap();
    let corner = call(
        &mut host,
        json!({"op":"activate","version":version(&page),"x":1,"y":1}),
    )
    .unwrap();
    assert!(!corner.metadata["semantics"].to_string().contains("nested"));
    let changed = call(
        &mut host,
        json!({"op":"activate","version":version(&corner),"x":20,"y":20}),
    )
    .unwrap();
    assert!(
        changed.metadata["semantics"].to_string().contains("nested"),
        "{}",
        changed.metadata["semantics"]
    );
}
