use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::{process::Command, sync::Arc};

struct Assets;
impl ResourceProvider for Assets {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        (kind == ResourceKind::Font && key == "a.woff")
            .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
    }
}
fn call(host: &mut Endpoint, request: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
}
fn settings([width, height, dpr]: [u32; 3]) -> Value {
    json!({"width":width,"height":height,"dpr":dpr,"font_size":16,"theme":"light","writing_mode":"horizontal-tb"})
}
fn version(page: &Reply) -> Value {
    json!({"document":page.metadata["document"],"revision":page.metadata["revision"]})
}
fn label(page: &Reply) -> &str {
    page.metadata["semantics"][0]["label"].as_str().unwrap()
}
fn load(host: &mut Endpoint, op: &str, html: &str) -> Reply {
    call(
        host,
        json!({"op":op,"html":html,"view":settings([300,200,1])}),
    )
    .unwrap()
}
fn resize(host: &mut Endpoint, page: &Reply, axes: [u32; 3]) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"reflow","view":settings(axes),"version":version(page)}),
    )
}

const CASE: &str = include_str!("viewport.html");
const VIEWS: [[u32; 3]; 8] = [
    [300, 200, 1],
    [400, 200, 2],
    [400, 200, 2],
    [410, 210, 2],
    [410, 210, 3],
    [400, 210, 1],
    [300, 200, 1],
    [400, 200, 1],
];
fn replay() -> Vec<String> {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let mut page = load(&mut host, "load_interactive", CASE);
    let mut logs = vec![label(&page).to_owned()];
    for (i, &axes) in VIEWS.iter().enumerate().skip(1) {
        let next = resize(&mut host, &page, axes).unwrap();
        let changed = VIEWS[i - 1] != axes;
        assert_eq!(
            next.metadata["revision"],
            page.metadata["revision"].as_u64().unwrap() + u64::from(changed)
        );
        assert_eq!(next.metadata["document"], page.metadata["document"]);
        assert!(next.metadata.get("action").is_none());
        if changed {
            assert!(matches!(resize(&mut host, &page, axes), Err(Error::Stale)));
        }
        logs.push(label(&next).to_owned());
        page = next;
    }
    logs
}

#[test]
fn resize_dispatches_only_breakpoint_crossings_in_creation_order() {
    let rows = replay();
    assert_eq!(rows[0], "start");
    assert_eq!(rows[1], rows[2]);
    assert_eq!(rows[3], rows[4]);
    assert_eq!(rows.last().unwrap(),"start|r400,200,200,1|w1,1,1|once|d1,2|r410,210,205,1|r400,210,200,1|d0,1|r300,200,150,0|w0,1,1|r400,200,200,1|w1,1,1");
}

#[test]
fn dpr_only_change_updates_media_without_resize() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let first = load(&mut host, "load_interactive", CASE);
    let dense = resize(&mut host, &first, [300, 200, 2]).unwrap();
    assert_eq!(label(&dense), "start|d1,2");
    let plain = resize(&mut host, &dense, [300, 200, 1]).unwrap();
    assert_eq!(label(&plain), "start|d1,2|d0,1");
}

#[test]
fn resize_keeps_realtime_deadlines_and_cannot_activate_links() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page=load(&mut host,"load_realtime",&format!("{CASE}<script>addEventListener('resize',()=>{{location.href='entry://blocked';setTimeout(()=>record('timer'),25)}})</script>"));
    let next = resize(&mut host, &page, [310, 200, 1]).unwrap();
    assert!(next.metadata.get("action").is_none());
    assert_eq!(next.metadata["timeline"]["next_ms"], 25);
    let after = call(
        &mut host,
        json!({"op":"tick","version":version(&next),"elapsed_ms":25}),
    )
    .unwrap();
    assert_eq!(label(&after), "start|r310,200,155,0|timer");
}

#[test]
fn listener_failure_preserves_prior_bitmap_and_version() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page = load(
        &mut host,
        "load_interactive",
        &format!("{CASE}<script>wide.onchange=()=>{{throw Error('private')}}</script>"),
    );
    assert!(matches!(
        resize(&mut host, &page, [400, 200, 1]),
        Err(Error::Render(_))
    ));
    let old = call(&mut host, json!({"op":"frame","version":version(&page)})).unwrap();
    assert_eq!(old.png, page.png);
}

#[test]
#[ignore = "需提供 FL_CHROME 和 Node"]
fn chrome_viewport_log() {
    let output = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/viewport.mjs"))
        .arg(serde_json::to_string(&VIEWS).unwrap())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<(String, u32, bool)> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), VIEWS.len());
    for ((log, axes), (reference, dpr, dense)) in replay().iter().zip(VIEWS).zip(expected) {
        assert_eq!(log, &reference, "{axes:?}");
        assert_eq!((dpr, dense), (axes[2], axes[2] >= 2));
    }
}

#[test]
fn changes_are_snapshotted_and_handlers_can_replace_or_remove_each_other() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = r#"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A;font-size:8px}</style>
    <body><div id=log>start</div><script>
    const log=document.getElementById('log');
    const a=matchMedia('(min-width: 350px)'),b=matchMedia('(min-width: 350px)');
    for(let i=0;i<550;i++)matchMedia('(min-width: '+i+'px)');
    onresize=e=>{if(e instanceof UIEvent && e.view===window && e.target===window) log.textContent+='R'};
    a.onchange=()=>{log.textContent+='bad'};
    a.onchange=e=>{
      if(e instanceof MediaQueryListEvent && !e.bubbles && !e.cancelable && e.target===a)log.textContent+='A';
      b.onchange=null;
      a.onchange=null;
      matchMedia('(min-width: 350px)').onchange=()=>{log.textContent+='C'};
    };
    b.onchange=()=>{log.textContent+='bad'};
    b.addListener(()=>{log.textContent+='B'});
    </script>"#;
    let page = load(&mut host, "load_interactive", html);
    let large = resize(&mut host, &page, [400, 200, 1]).unwrap();
    assert_eq!(label(&large), "startRAB");
    let small = resize(&mut host, &large, [300, 200, 1]).unwrap();
    assert_eq!(label(&small), "startRABRBC");
}

#[test]
fn inactive_queries_are_collectable_while_listeners_stay_live() {
    let mut js = fl_script::ScriptSession::new(
        "<body></body>",
        fl_script::ScriptConfig {
            live_viewport: true,
            ..Default::default()
        },
    )
    .unwrap();
    let observed = js
        .eval_script(
            r#"
    function probe(active) {
      let query=matchMedia('(min-width: 300px)');
      const weak=new WeakRef(query);
      const listener=()=>{};
      query.addListener(listener);
      if (!active) query.removeListener(listener);
      query=null;
      return weak;
    }
    const gone=probe(false),kept=probe(true);
    const make=[];
    for(let i=0;i<50000 && gone.deref()!==undefined;i++)make.push({i});
    String(gone.deref()===undefined && kept.deref()!==undefined)
    "#,
        )
        .unwrap();
    assert_eq!(observed, "true");
}

fn pointer_view(devices: Value) -> Value {
    let mut value = settings([300, 200, 1]);
    value["pointers"] = devices;
    value
}

#[test]
fn pointer_changes_update_css_and_media_without_resizing() {
    let html = r#"<!doctype html><style>
    @font-face{font-family:A;src:url(a.woff)}
    body{font:8px A;margin:0}#box{width:10px;height:10px}
    @media(pointer:coarse){#box{width:20px}}
    @media(any-hover:hover){#box{width:30px}}
    @media(hover:hover){#box{width:40px}}
    </style><div id=box></div><p id=log></p><script>
    const queries=['(pointer:fine)','(pointer:coarse)','(hover:hover)','(any-pointer:fine)','(any-pointer:coarse)','(any-hover:hover)'].map(s=>matchMedia(s));
    let count=0;
    function paint(){document.getElementById('log').textContent=queries.map(q=>Number(q.matches)).join('')+'/'+document.getElementById('box').offsetWidth+'/'+count}
    for(const q of queries)q.onchange=()=>{count++;paint()};
    onresize=()=>{throw Error('unexpected resize')};paint();
    </script>"#;
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let mut page = load(&mut host, "load_interactive", html);
    assert_eq!(label(&page), "000000/10/0");
    for (pointers, expected) in [
        (json!(["coarse"]), "010010/20/2"),
        (json!(["coarse", "fine_hover"]), "010111/30/4"),
        (json!(["fine_hover", "coarse"]), "101111/40/7"),
        (json!(["fine_hover"]), "101101/40/8"),
        (json!(["fine"]), "100100/10/10"),
        (json!(["coarse_hover"]), "011011/40/16"),
        (json!([]), "000000/10/20"),
    ] {
        page = call(
            &mut host,
            json!({"op":"reflow","version":version(&page),"view":pointer_view(pointers)}),
        )
        .unwrap();
        assert_eq!(label(&page), expected);
        assert!(page.metadata.get("action").is_none());
    }
    for invalid in [json!(["invalid"]), json!([1]), json!("fine")] {
        assert!(matches!(
            call(
                &mut host,
                json!({"op":"reflow","version":version(&page),"view":pointer_view(invalid)})
            ),
            Err(Error::InvalidRequest)
        ));
    }
    let same = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":settings([300,200,1])}),
    )
    .unwrap();
    assert_eq!(version(&same), version(&page));
}

#[test]
fn child_css_and_picture_use_the_same_devices() {
    use std::sync::Mutex;
    #[derive(Default)]
    struct Images(Mutex<Vec<String>>);
    impl ResourceProvider for Images {
        fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            if kind == ResourceKind::Image {
                self.0.lock().unwrap().push(key.into());
            }
            None
        }
    }
    let files = Arc::new(Images::default());
    let mut host = Endpoint::interactive(files.clone());
    let html = r#"<!doctype html><iframe srcdoc="<style>body{background:red}@media(hover:hover){body{background:blue}}</style><body></body>"></iframe><picture><source media="(pointer:fine)" srcset="fine.png"><img src="other.png"></picture>"#;
    let first = load(&mut host, "load_interactive", html);
    let next = call(
        &mut host,
        json!({"op":"reflow","version":version(&first),"view":pointer_view(json!(["fine_hover"]))}),
    )
    .unwrap();
    assert_ne!(first.png, next.png);
    assert_eq!(*files.0.lock().unwrap(), ["other.png", "fine.png"]);
    let static_page = call(
        &mut host,
        json!({"op":"load","html":html,"view":pointer_view(json!(["fine_hover"]))}),
    )
    .unwrap();
    assert_eq!(static_page.png, next.png);
}

#[test]
fn interactive_publish_refreshes_scroll_base_for_subsequent_projection() {
    // 交互变更 DOM 后 `publish()` 必须刷新 `Document::base`；否则脚本会话停用后走静态滚动投影
    // 会退回变更前的初始布局与帧。
    let html = r#"<!doctype html><style>
    @font-face{font-family:A;src:url(a.woff)}
    body{font:16px/20px A;margin:0;background:#fff}
    #btn,#fail{display:block;width:120px;height:20px;border:0;padding:0;background:#111}
    #msg{margin:0;height:40px;background:#fff;color:#000}
    #spacer{height:500px;background:#fff}
    </style><button id=btn>go</button><button id=fail>stop</button><p id=msg>before</p><div id=spacer></div><script>
    const btn=document.getElementById('btn');
    const fail=document.getElementById('fail');
    const msg=document.getElementById('msg');
    btn.onclick=()=>{msg.textContent='after';msg.style.background='#0a0'};
    fail.onclick=()=>{for(;;){}};
    </script>"#;
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let initial = load(&mut host, "load_interactive", html);
    assert!(
        initial.metadata["semantics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["label"] == "before"),
        "初始快照应包含未变更文案 before"
    );
    assert!(initial.metadata.get("generation").is_some());

    // 1. 点击按钮变更 DOM 文案与背景色，发布新快照。
    let mutated = call(
        &mut host,
        json!({"op":"activate","version":version(&initial),"x":20,"y":10}),
    )
    .unwrap();
    assert!(
        mutated.metadata["semantics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["label"] == "after"),
        "点击变更后快照应包含新文案 after"
    );
    let gen_after_mutate = mutated
        .metadata
        .get("generation")
        .and_then(Value::as_u64)
        .expect("变更后的快照应支持滚动投影");

    // 2. 触发脚本超限错误，停用脚本会话但保留最新已发布快照。
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"activate","version":version(&mutated),"x":20,"y":30})
        ),
        Err(Error::Render(_))
    ));

    // 3. 脚本停用后的静态滚动必须基于最新 `Document::base` 投影，保留变更后的 DOM 与画面。
    let projected = call(
        &mut host,
        json!({"op":"scroll","version":version(&mutated),"x":0,"y":20}),
    )
    .unwrap();
    assert_eq!(
        projected.metadata.get("generation").and_then(Value::as_u64),
        Some(gen_after_mutate),
        "静态滚动应命中新快照的投影计划而非整帧重排"
    );
    let labels: Vec<&str> = projected.metadata["semantics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["label"].as_str())
        .collect();
    assert!(
        labels.contains(&"after") && !labels.contains(&"before"),
        "滚动投影不得回退到交互变更前的旧 base：{labels:?}"
    );
    // 变更后 `#msg`（位于 y=40..80，滚下 20px 后位于 y=20..60）背景色为 #0a0，应体现在投影帧中。
    let mut reference_html = html.replace(">before<", ">after<");
    reference_html = reference_html.replace(
        "#msg{margin:0;height:40px;background:#fff;color:#000}",
        "#msg{margin:0;height:40px;background:#0a0;color:#000}",
    );
    let mut ref_host = Endpoint::package(Arc::new(Assets));
    let ref_init = call(
        &mut ref_host,
        json!({"op":"load","html":reference_html,"view":settings([300,200,1])}),
    )
    .unwrap();
    let ref_scrolled = call(
        &mut ref_host,
        json!({"op":"scroll","version":version(&ref_init),"x":0,"y":20}),
    )
    .unwrap();
    assert_eq!(
        projected.png, ref_scrolled.png,
        "滚动投影帧像素必须与变更后 DOM 的静态滚动帧一致"
    );
}

#[test]
fn media_text_and_change_use_the_same_private_query_without_rounding_the_threshold() {
    let html = r#"<!doctype html><style>
        @font-face{font-family:A;src:url(a.woff)}
        body{font:8px/12px A;margin:0}
        </style><body><div id=log></div><script>
        const log=document.getElementById('log');
        // 300.015626 正好落在闭区间容差以外；开区间用 299.99999 测舍入反解析。
        const query=matchMedia('  ALL and (MIN-WIDTH:00300.015626pX)  ');
        if(!matchMedia('(width > 299.99999px)').matches) throw new Error('precision');
        Object.defineProperty(query, '_media', {value: 'screen'});
        log.textContent = query.media + '/' + Number(query.matches);
        let failed = 0;
        const get=Object.getOwnPropertyDescriptor(MediaQueryList.prototype,'media').get;
        for(const f of [()=>get.call({}),()=>matchMedia(),()=>matchMedia(Symbol())]){
          try{ f(); }catch(e){ if(e instanceof TypeError)failed++; }
        }
        log.textContent+='/' + failed;
        Object.defineProperty(query, 'media', {value: 'print'});
        query.onchange=e=>{log.textContent+='|'+e.media+'/'+Number(e.matches)+'/'+Number(query.matches);};
        </script>"#;
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let first = load(&mut host, "load_interactive", html);
    let text = "(min-width: 300.016px)";
    assert_eq!(label(&first), format!("{text}/0/3"));
    let wide = resize(&mut host, &first, [301, 200, 1]).unwrap();
    assert_eq!(label(&wide), format!("{text}/0/3|{text}/1/1"));
    let back = resize(&mut host, &wide, [300, 200, 1]).unwrap();
    assert_eq!(label(&back), format!("{text}/0/3|{text}/1/1|{text}/0/0"));
}

#[test]
#[ignore = "需提供 FL_CHROME 和 Node"]
fn chrome_media_query_text_and_matches() {
    let queries: Vec<String> = serde_json::from_str(include_str!("media_queries.json")).unwrap();
    assert!(queries.len() >= 176);
    let output = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/media_text.mjs"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference: Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = reference["results"].as_array().unwrap();
    assert_eq!(queries.len(), expected.len());
    let mut view = settings([800, 600, 1]);
    view["pointers"] = reference["pointers"].clone();
    let mut host = Endpoint::interactive(Arc::new(Assets));
    for (items, rows) in queries.chunks(6).zip(expected.chunks(6)) {
        let queries = serde_json::to_string(items).unwrap().replace("</", "<\\/");
        // 语义节点会折叠可断空白。编码后逐个查询比对，连未识别条件内的空白也不能丢。
        let html = format!(
            r#"<!doctype html><meta charset=utf-8><style>
            @font-face{{font-family:A;src:url(a.woff)}}
            body{{font:6px/9px A;margin:0;overflow-wrap:anywhere}}
            </style><body><div id=log></div><script>
            document.getElementById('log').textContent={queries}.map(q=>{{
                const list=matchMedia(q);
                return encodeURIComponent(JSON.stringify([list.media,list.matches]));
            }}).join('|')</script>"#
        );
        let page = call(
            &mut host,
            json!({"op":"load_interactive","html":html,"view":view}),
        )
        .unwrap();
        let values: Vec<_> = label(&page).split('|').collect();
        assert_eq!(values.len(), rows.len());
        for ((value, row), query) in values.into_iter().zip(rows).zip(items) {
            assert_eq!(value, row.as_str().unwrap(), "{query:?}");
        }
    }
}
