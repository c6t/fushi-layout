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
    req["report_console"] = json!(true);
    let page = call(&mut host, req).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Original");
    assert_eq!(page.metadata["diagnostics"]["static_fallback"], true);
    assert_eq!(page.metadata["diagnostics"]["script_errors"], 1);
    assert!(page.metadata["diagnostics"].get("console_errors").is_none());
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

#[test]
fn navigation_replaces_the_realm_and_cancels_previous_tasks() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let page = call(&mut host, request(r#"
        <div id=log></div><script>
          function add(s){document.getElementById("log").textContent+=s}
          function change(){
            const f=document.getElementById("f");
            f.srcdoc="<body id=new><script>parent.add('B')<\/script>";
            setTimeout(()=>add(frames.length===1 && f.contentWindow===frames[0] &&
              frames[0].document.body.id==="new" ? "C" : "wrong"), 1);
          }
        </script>
        <iframe id=f srcdoc="<script>parent.add('A');setTimeout(()=>parent.add('stale'),50)</script>"></iframe>
        <script>setTimeout(change,0)</script>"#)).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "ABC");
}

#[test]
fn detach_and_reinsert_preserves_the_element_but_creates_a_new_document() {
    for detach in [
        "wrap.removeChild(f)",
        "wrap.textContent=''",
        "wrap.innerHTML=''",
        "document.body.removeChild(wrap);document.body.appendChild(wrap)",
    ] {
        let mut host = Endpoint::interactive(Arc::new(Package::default()));
        let source = r#"<div id=log></div><script>
            function note(v){document.getElementById('log').textContent+=v}
            function move(){
              const f = document.getElementById('frame'), wrap=document.getElementById('wrap');
              const old=f.contentWindow;
              DETACH;
              if(f.parentNode!==wrap)wrap.appendChild(f);
              setTimeout(()=>note(old!==f.contentWindow && old.frameElement===null ? "N":"wrong"), 5);
            }
          </script><div id=wrap><iframe id=frame srcdoc="<script>parent.note('L');setTimeout(()=>parent.note('T'),25)</script>"></iframe></div><script>setTimeout(move,2)</script>"#;
        let page = call(&mut host, request(&source.replace("DETACH", detach))).unwrap();
        assert_eq!(page.metadata["semantics"][0]["label"], "LLNT", "{detach}");
    }
}

#[test]
fn only_effective_source_changes_navigate_and_use_the_new_sandbox() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let page = call(
        &mut host,
        request(
            r#"
        <div id=log></div><script>
          function add(s){document.getElementById("log").textContent+=s}
          function change(){
            const f=document.getElementById('f'), old=f.contentWindow;
            f.src='docs/child.html';
            f.setAttribute('sandbox','allow-same-origin');
            setTimeout(()=>{
              add(old===f.contentWindow?'A':'wrong');
              f.srcdoc=f.srcdoc;
              setTimeout(()=>add(old!==f.contentWindow?'B':'wrong'),1);
            },1);
          }
        </script>
        <iframe id=f srcdoc="<script>parent.add('L')</script>"></iframe>
        <script>setTimeout(change,0)</script>"#,
        ),
    )
    .unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "LAB");
}

#[test]
fn child_load_that_replaces_itself_does_not_publish_a_stale_load_event() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let html = r#"<div id=log></div><script>
        function note(){document.getElementById('log').textContent+=frames[0].document.body.id}
        </script><iframe onload="note()" srcdoc="<body id=old><script>frameElement.srcdoc='<body id=next>'</script>"></iframe>"#;
    let page = call(&mut host, request(html)).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "next");
}

#[test]
fn blocked_navigation_detaches_the_old_window_and_does_not_repeat_loads() {
    let pkg = Arc::new(Package::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let html = r#"<div id=log></div><script>
        function note(){document.getElementById('log').textContent+='L'}
        function replace(){
          const f=document.getElementById('f');
          f.src='../bad';
          setTimeout(()=>{if(!f.contentWindow && frames.length===0)note()},1);
        }</script><iframe id=f src="docs/child.html"></iframe><script>setTimeout(replace,0)</script>"#;
    let page = call(&mut host, request(html)).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "LL");
    assert_eq!(
        pkg.0
            .lock()
            .unwrap()
            .iter()
            .filter(|k| k.as_str() == "docs/child.html")
            .count(),
        1
    );
}

#[test]
fn child_scripts_are_scoped_to_their_document_and_share_the_page_budget() {
    #[derive(Default)]
    struct Assets(Mutex<Vec<(String, u64)>>);
    impl ResourceProvider for Assets {
        fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
            if kind == ResourceKind::Script {
                self.0.lock().unwrap().push((key.into(), limit));
            }
            match (kind, key) {
                (ResourceKind::Font, "a.woff") => {
                    Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
                }
                (ResourceKind::Frame, "parts/view.html") => {
                    Some(b"<script src='js/run.js'></script>".to_vec())
                }
                (ResourceKind::Script, "parts/js/run.js") => {
                    Some(b"parent.document.getElementById('log').textContent='Child'".to_vec())
                }
                (ResourceKind::Script, "js/run.js") => Some(b"void 0".to_vec()),
                _ => None,
            }
        }
    }
    let pkg = Arc::new(Assets::default());
    let mut host = Endpoint::interactive(pkg.clone());
    let page = call(
        &mut host,
        request(
            r#"<div id=log></div><script src='js/run.js'></script>
      <iframe src="parts/view.html"></iframe>
      <iframe sandbox="allow-same-origin" srcdoc="<script src='blocked.js'></script>"></iframe>"#,
        ),
    )
    .unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Child");
    const LIMIT: u64 = fl_engine::local_resource::MAX_DOCUMENT_BYTES;
    assert_eq!(
        pkg.0.lock().unwrap().as_slice(),
        [
            ("js/run.js".into(), LIMIT),
            ("parts/js/run.js".into(), LIMIT)
        ]
    );
    let mut req = request("<iframe src='parts/view.html'></iframe>");
    req["script_preloads"] = json!((0..32).map(|i| format!("{i}.js")).collect::<Vec<_>>());
    assert!(matches!(call(&mut host, req), Err(Error::Render(_))));
    assert_eq!(pkg.0.lock().unwrap().len(), 34);
    let old = call(&mut host, json!({"op":"frame","version":version(&page)})).unwrap();
    assert_eq!(old.png, page.png);
}

#[test]
fn document_script_bytes_include_preloads_and_children_before_decode() {
    struct Assets;
    impl ResourceProvider for Assets {
        fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
            let bytes = match (kind, key) {
                (ResourceKind::Font, "a.woff") => {
                    include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec()
                }
                (ResourceKind::Script, "large.js") => vec![0xff; 4 * 1024 * 1024 - 1],
                (ResourceKind::Script, "empty.js") => Vec::new(),
                (ResourceKind::Script, "huge.js") => vec![0xff; 4 * 1024 * 1024 + 1],
                (ResourceKind::Script, "one.js") => vec![b' '],
                (ResourceKind::Script, "two.js") => vec![b' '; 2],
                _ => return None,
            };
            (bytes.len() as u64 <= limit).then_some(bytes)
        }
    }
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let load = |script: &str| {
        let mut req = request(&format!(
            r#"<iframe srcdoc="<script src='{script}'></script>"></iframe>"#
        ));
        req["script_preloads"] = json!(["large.js", "empty.js"]);
        req
    };
    let current = call(&mut host, load("one.js")).unwrap();
    assert!(matches!(
        call(&mut host, load("two.js")),
        Err(Error::Render(_))
    ));
    let mut single = request("");
    single["script_preloads"] = json!(["huge.js"]);
    assert!(matches!(
        call(&mut host, single),
        Err(Error::InvalidRequest)
    ));
    let old = call(&mut host, json!({"op":"frame","version":version(&current)})).unwrap();
    assert_eq!(old.png, current.png);
}

fn live(host: &mut Endpoint, body: &str) -> Reply {
    let mut req = request(body);
    req["op"] = json!("load_realtime");
    call(host, req).unwrap()
}

fn tick(host: &mut Endpoint, page: &Reply, ms: u64) -> Reply {
    call(
        host,
        json!({"op":"tick","version":version(page),"elapsed_ms":ms}),
    )
    .unwrap()
}

#[test]
fn realtime_uses_one_queue_and_keeps_each_documents_time_origin() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let p = live(
        &mut host,
        r#"
        <div id=log>X</div><script>
         function note(s){document.getElementById('log').textContent+=s}
         setTimeout(()=>note("P"),15);
         setTimeout(()=>document.getElementById("f").srcdoc=
           "<script>setTimeout(()=>parent.note('N'+performance.now()),8)<\/script>",20);
        </script>
        <iframe id=f srcdoc="<script>setTimeout(()=>parent.note('C'),15);
         setTimeout(()=>parent.note('stale'),23)</script>"></iframe>
        <iframe sandbox="allow-scripts" srcdoc="<script>setInterval(()=>{},1)</script>"></iframe>"#,
    );
    assert_eq!(p.metadata["semantics"][0]["label"], "X");
    assert_eq!(p.metadata["timeline"]["next_ms"], 15);
    let p = tick(&mut host, &p, 19);
    assert_eq!(p.metadata["semantics"][0]["label"], "XPC");
    assert_eq!(p.metadata["timeline"]["next_ms"], 20);
    let p = tick(&mut host, &p, 21);
    assert_eq!(p.metadata["timeline"]["next_ms"], 28);
    let p = tick(&mut host, &p, 40);
    assert_eq!(p.metadata["semantics"][0]["label"], "XPCN8");
    assert!(p.metadata["timeline"]["next_ms"].is_null());
}

#[test]
fn realtime_child_animation_wakes_host_and_runs_finished_tasks() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let p = live(
        &mut host,
        r#"
        <div id=log>A</div><script>function note(s){document.getElementById('log').textContent+=s}</script>
        <iframe srcdoc="<body style='margin:0'><div style='background:green;height:40px'></div><script>
           document.querySelector('div').animate([{width:'10px'},{width:'60px'}],{duration:100,fill:'forwards'}).finished.then(()=>{
              parent.note('B');setTimeout(()=>parent.note('C'),20)
           })
        </script>"></iframe>"#,
    );
    assert_eq!(p.metadata["timeline"]["next_ms"], 1);
    let mid = tick(&mut host, &p, 50);
    assert_eq!(mid.metadata["semantics"][0]["label"], "A");
    let reference = |width| {
        call(&mut Endpoint::interactive(Arc::new(Package::default())),request(
        &format!(r#"<div>A</div><iframe srcdoc="<body style='margin:0'><div style='background:green;height:40px;width:{width}px'></div>"></iframe>"#))).unwrap().png
    };
    assert_eq!(p.png, reference(10));
    assert_eq!(mid.png, reference(35));
    assert_ne!(p.png, mid.png);
    let end = tick(&mut host, &mid, 100);
    assert_ne!(mid.png, end.png);
    assert_eq!(end.metadata["semantics"][0]["label"], "AB");
    let after = tick(&mut host, &end, 101);
    assert_eq!(after.metadata["timeline"]["next_ms"], 120);
    let p = tick(&mut host, &after, 120);
    assert_eq!(p.metadata["semantics"][0]["label"], "ABC");
    assert!(p.metadata["timeline"]["next_ms"].is_null());
}

#[test]
fn child_animation_queries_use_the_current_viewport_even_without_a_geometry_read() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let frame = call(&mut host, request(r#"
      <div id=log></div><script>function add(t){document.getElementById('log').textContent+=t+'|'}</script>
      <iframe style="width:100px;height:48px;border:0"
        srcdoc="<style>div{opacity:1;transition:opacity .3s linear}
              @media(min-width:120px){div{opacity:.2;transition-duration:.45s}}
              </style><div></div>
            <script>
              const item=document.querySelector('div');
              function durations(){return item.getAnimations().map(a=>a.effect.getTiming().duration).join(',')||'none'}
              parent.add(durations());
              frameElement.style.width='140px';
              parent.add(durations());
              parent.add(getComputedStyle(item).transitionDuration);
              parent.add(durations());
            </script>"></iframe>"#)).unwrap();
    assert_eq!(
        frame.metadata["semantics"][0]["label"],
        "none|450|0.45s|450|"
    );
}

#[test]
fn child_geometry_tracks_content_box_media_and_same_task_mutations() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let p = call(&mut host, request(r#"
      <div id=log></div><script>function add(t){ document.querySelector('#log').textContent+=t }</script>
      <iframe style="box-sizing:border-box;width:120px;height:60px;border:4px solid;padding:6px;transform:scale(.75)"
        srcdoc="<style>body{margin:0}div{width:50%;height:16px}</style><div></div>
          <script>
            function measure(){
              const box=document.querySelector('div');
              parent.add([innerWidth,innerHeight,box.offsetWidth,box.getBoundingClientRect().height,
                          matchMedia('(min-width: 110px)').matches,devicePixelRatio].join(',')+'|');
            }
            measure();
            frameElement.style.width='140px';
            measure();
          </script>"></iframe>"#)).unwrap();
    assert_eq!(
        p.metadata["semantics"][0]["label"],
        "100,40,50,16,false,1|120,40,60,16,true,1|"
    );
}

#[test]
fn nested_windows_receive_resize_and_media_changes_after_reflow() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let p = call(&mut host, request(r#"
      <div id=log>A</div><script>function add(t){document.getElementById('log').textContent+=t}</script>
      <iframe style="width:50%" srcdoc="<style>body{margin:0}iframe{border:0;width:50%;height:30px}</style>
        <iframe srcdoc=&quot;&lt;script&gt;
          function note(){top.add('N'+innerWidth+'d'+devicePixelRatio)}
          addEventListener('resize',note);note();
        &lt;/script&gt;&quot;></iframe>
        <script>
          addEventListener('resize',()=>parent.add('R'+innerWidth));
          matchMedia('(min-width: 120px)').addEventListener('change',e=>parent.add('M'+e.matches));
        </script>"></iframe>"#)).unwrap();
    assert_eq!(p.metadata["semantics"][0]["label"], "AN53d1");
    let mut resized = view(260);
    resized["dpr"] = json!(2);
    let q = call(
        &mut host,
        json!({"op":"reflow","view":resized,"version":version(&p)}),
    )
    .unwrap();
    assert_eq!(q.metadata["semantics"][0]["label"], "AN53d1R130MtrueN65d2");
}

#[test]
fn realtime_parent_animation_resizes_child_before_snapshot() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let p = live(
        &mut host,
        r#"
      <div id=log>A</div><script>function add(t){document.getElementById('log').textContent+=t}</script>
      <iframe srcdoc="<script>addEventListener('resize',()=>parent.add('R'+innerWidth))</script>"></iframe>
      <script>document.querySelector('iframe').animate([{width:'70px'},{width:'130px'}],{duration:100,fill:'forwards'})</script>"#,
    );
    let q = tick(&mut host, &p, 50);
    assert_eq!(q.metadata["semantics"][0]["label"], "AR100");
    let p = tick(&mut host, &q, 100);
    assert_eq!(p.metadata["semantics"][0]["label"], "AR100R130");
}

#[test]
fn reading_order_follows_child_viewports_without_moving_root_offsets() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let page = call(&mut host,request(r#"
        <div>One</div>
        <iframe style="margin-left:10px;transform:translateX(30px);border:3px solid"
          srcdoc="<style>@font-face{font-family:A;src:url(a.woff)}body,h2{margin:0;font:10px/10px A}</style>
          <h2>Title</h2><a href='local'>Go</a><div aria-hidden='true'>Hidden</div>
          <div style='position:absolute;top:56px'>Beyond</div>"></iframe>
        <div>Two</div>"#)).unwrap();
    let entries = page.metadata["semantics"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| e["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["One", "Title", "Go", "Two"]
    );
    assert_eq!(entries[1]["role"], "heading");
    assert_eq!(entries[1]["level"], 2);
    assert_eq!(entries[2]["role"], "link");
    assert_eq!(entries[1]["rect"]["x"], 43.0);
    assert_eq!(entries[1]["rect"]["width"], 50.0);
    assert!(entries[2]["path"]
        .as_str()
        .unwrap()
        .contains("/::document/"));
    for (key, expected) in [("Title", 0), ("Two", 1)] {
        let result = call(
            &mut host,
            json!({"op":"search","version":version(&page),"query":key}),
        )
        .unwrap();
        assert_eq!(result.metadata["matches"], expected);
    }
}

#[test]
fn semantics_clip_nested_documents_and_follow_loaded_origin() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let html = r#"
        <iframe sandbox="allow-same-origin" style="margin-left:4px"
         srcdoc="<body style='margin:0'>
           <iframe style='margin-left:16px;display:block;border:0;width:100px' srcdoc=&quot;&lt;style&gt;@font-face{font-family:A;src:url(a.woff)}body{margin:0;font:10px/10px A}&lt;/style&gt;1234567890&quot;></iframe>"></iframe>
        <iframe aria-hidden=true srcdoc="<p aria-label='secret1'>A</p>"></iframe>
        <iframe id=opaque sandbox="allow-scripts" srcdoc="<p aria-label='secret2'>B</p>"></iframe>
        <iframe style="display:none" srcdoc="<p aria-label='secret3'>C</p>"></iframe>
        <script>setTimeout(()=>document.getElementById('opaque').removeAttribute('sandbox'),1)</script>"#;
    let p = call(&mut host, request(html)).unwrap();
    let entries = p.metadata["semantics"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["label"], "123456");
    assert_eq!(entries[0]["rect"]["x"], 20.0);
    assert_eq!(entries[0]["rect"]["width"], 54.0);
    assert_eq!(
        entries[0]["path"]
            .as_str()
            .unwrap()
            .matches("/::document/")
            .count(),
        2
    );
}

#[test]
fn reading_bounds_clip_child_against_parent_overflow_and_rounded_corners() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let html = r#"
        <div style="width:36px;overflow:hidden">
          <iframe style="border-radius:20px" srcdoc="<style>@font-face{font-family:A;src:url(a.woff)}body{margin:0;font:10px/10px A}</style>
            <img alt='corner' style='position:absolute;left:0;top:0;width:2px;height:2px'>
            <div style='position:absolute;top:15px'>ABCDEFG</div>"></iframe>
        </div>"#;
    let p = call(&mut host, request(html)).unwrap();
    let entries = p.metadata["semantics"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["label"], "ABCD");
    assert_eq!(entries[0]["rect"]["width"], 36.0);
}

#[test]
fn percent_and_fixed_frame_insets_match_script_paint_and_input() {
    for (parent, owner, expected_x) in [
        ("", "display:block", 22.),
        ("", "display:inline-block", 22.),
        ("", "display:inline", 22.),
        ("display:flex", "display:block", 22.),
        (
            "display:grid;grid-template-columns:200px",
            "display:block",
            22.,
        ),
        ("display:flex;flex-direction:column", "display:block", 22.),
        (
            "display:grid;width:208px;grid-template-columns:8px 200px",
            "grid-column:2",
            30.,
        ),
        ("position:relative", "position:absolute;left:0;top:0", 22.),
        ("", "transform:scale(.5);transform-origin:0 0", 11.),
        (
            "display:flex;writing-mode:vertical-lr;height:200px",
            "display:block",
            22.,
        ),
        (
            "display:grid;writing-mode:vertical-lr;height:200px",
            "display:block",
            22.,
        ),
        (
            "writing-mode:vertical-lr;height:200px",
            "display:block",
            22.,
        ),
    ] {
        let render = |padding: &str| {
            let mut host = Endpoint::interactive(Arc::new(Package::default()));
            let html = format!(
                r#"<div id=log></div>
                <div style="width:200px;{parent}">
                  <iframe style="{owner};box-sizing:border-box;width:180px;height:80px;padding:{padding};border:2px solid"
                    srcdoc="<style>@font-face{{font-family:A;src:url(a.woff)}}body{{margin:0;font:10px A;background:green}}</style>
                    <div onclick='parent.report(1)'>ABC</div>
                    <script>parent.document.getElementById('log').textContent=innerWidth+','+innerHeight</script>"></iframe>
                </div>
                <script>function report(i){{document.getElementById('log').textContent='hit'+i;}}</script>"#
            );
            let page = call(&mut host, request(&html)).unwrap();
            let labels = &page.metadata["semantics"];
            let case = format!("{parent} {owner} {padding}");
            assert_eq!(labels[0]["label"], "136,56", "{case}");
            let rect = &labels[1]["rect"];
            assert_eq!(rect["x"], expected_x, "{case}");
            let clicked = call(
                &mut host,
                json!({"op":"activate","version":version(&page),
                "x":expected_x + 2.,"y":rect["y"].as_f64().unwrap()+2.}),
            )
            .unwrap();
            assert_eq!(clicked.metadata["semantics"][0]["label"], "hit1", "{case}");
            page.png
        };
        assert!(render("10px 20px") == render("5% 10%"), "{parent} {owner}");
    }
}

#[test]
fn aggregate_only_console_failures_from_scripting_contexts() {
    let mut host = Endpoint::interactive(Arc::new(Package::default()));
    let mut req = request(
        r#"<p>Frame</p><script>console.warn('private');console.error('private');console.assert(true)</script>
        <iframe srcdoc="<script>console.assert(false, 'private')</script>"></iframe>"#,
    );
    req["op"] = json!("load_resilient");
    req["scripts"] = json!(true);
    let legacy = call(&mut host, req.clone()).unwrap();
    let diag = legacy.metadata["diagnostics"].as_object().unwrap();
    assert_eq!(diag.len(), 8);
    assert!(!diag.contains_key("console_errors"));
    req["report_console"] = json!(true);
    let page = call(&mut host, req.clone()).unwrap();
    assert_eq!(page.metadata["diagnostics"]["script_errors"], 0);
    assert_eq!(page.metadata["diagnostics"]["console_errors"], 2);
    assert_eq!(page.metadata["diagnostics"]["static_fallback"], false);
    assert!(!page.metadata.to_string().contains("private"));
    req["html"] = json!("<p>Other</p>");
    let clean = call(&mut host, req.clone()).unwrap();
    assert_eq!(clean.metadata["diagnostics"]["console_errors"], 0);
    req.as_object_mut().unwrap().remove("frame_document");
    req["scripts"] = json!(false);
    assert!(matches!(
        call(&mut host, req.clone()),
        Err(Error::InvalidRequest)
    ));
    req.as_object_mut().unwrap().remove("report_console");
    let inert = call(&mut host, req).unwrap();
    assert!(inert.metadata["diagnostics"]
        .get("console_errors")
        .is_none());
}
