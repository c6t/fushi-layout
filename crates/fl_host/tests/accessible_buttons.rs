//! 从宿主的实际协议核验按钮名称、朗读顺序、交互权限和布局修订。
use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;

struct Package;
impl ResourceProvider for Package {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        match (kind, key) {
            (ResourceKind::Font, "a.woff") => {
                Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
            }
            _ => None,
        }
    }
}

fn dispatch(host: &mut Endpoint, req: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&req).unwrap())
}

fn load(host: &mut Endpoint, body: &str) -> Reply {
    load_with_frames(host, body, None)
}

fn load_with_frames(host: &mut Endpoint, body: &str, frame_document: Option<&str>) -> Reply {
    let html = format!(
        r#"<!doctype html><style>
        @font-face{{font-family:A;src:url(a.woff)}}
        body,button,input{{font:16px/20px A;margin:0}}
        button,input,div[role=button]{{display:block;width:140px;height:28px}}
        iframe{{border:0;width:230px;height:94px}}
        </style><body>{body}"#
    );
    dispatch(host,json!({"op":"load_interactive","frame_document":frame_document,"html":html,"view":{
        "width":450,"height":550,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"
    }})).unwrap()
}

fn buttons(page: &Reply) -> Vec<&Value> {
    page.metadata["semantics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["control"]["kind"] == "button")
        .collect()
}

fn press(page: &Reply, node: &Value) -> Value {
    json!({"op":"activate_button","version":{"document":page.metadata["document"],
       "revision":page.metadata["revision"]},"path":node["path"]})
}

#[test]
fn names_are_resolved_in_dom_order_and_spoken_once() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let frame = load(
        &mut host,
        r#"
        <button id="a" aria-label="override">skip</button>
        <button>Send <span>now</span><span aria-hidden="true">omit</span></button>
        <button aria-labelledby="s1 s2 s1" aria-label="ignore">x</button>
        <span id="s1" hidden>Save</span><span id="s2" hidden>  copy </span>
        <button id=b title="fallback"></button>
        <button aria-labelledby="self" id="self" aria-label="Self"></button>
        <input type="submit" value="Post"><input type="reset">
        <button><img alt="Map" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw=="></button>
        <div role="button" aria-label="Open"></div>
        <button aria-hidden="true">Hidden</button>
        <button inert>Inert</button><button style="display:none">None</button>
        <button style="visibility:hidden">Invisible</button>
        <input type=password value="secret">"#,
    );
    let items = buttons(&frame);
    let labels: Vec<_> = items.iter().map(|n| n["label"].as_str().unwrap()).collect();
    assert_eq!(
        labels,
        [
            "override",
            "Send now",
            "Save copy",
            "fallback",
            "Self",
            "Post",
            "Reset",
            "Map",
            "Open"
        ]
    );
    for node in items {
        assert_eq!(node["role"], "text");
        assert_eq!(node["control"]["enabled"], true);
        assert!(node["rect"]["width"].as_f64().unwrap() > 0.);
        assert!(node["rect"]["height"].as_f64().unwrap() > 0.);
    }
    let raw = frame.metadata["semantics"].to_string();
    for forbidden in [
        "secret",
        "omit",
        "skip",
        "ignore",
        "Hidden",
        "Inert",
        "Invisible",
    ] {
        assert!(!raw.contains(forbidden), "{raw}");
    }
    assert_eq!(raw.matches("Send").count(), 1);
    assert_eq!(raw.matches("Map").count(), 1);
}

#[test]
fn labelled_controls_follow_html_association_and_disabled_fieldsets() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let page = load(
        &mut host,
        r#"
       <label for="run">Start</label><label for=run>task</label>
       <button id=run>ignored</button>
       <label>Wrapped<button>ignored</button></label>
       <fieldset disabled><legend><button>First</button></legend>
           <legend><button>Second</button></legend><button>Child</button></fieldset>
       <button disabled>Disabled</button>
       <div aria-disabled="true"><div role="button">Custom</div></div>"#,
    );
    let items = buttons(&page);
    let actual: Vec<_> = items
        .iter()
        .map(|n| {
            (
                n["label"].as_str().unwrap(),
                n["control"]["enabled"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            ("Start task", true),
            ("Wrapped", true),
            ("First", true),
            ("Second", false),
            ("Child", false),
            ("Disabled", false),
            ("Custom", false)
        ]
    );
    for n in items.iter().skip(3) {
        assert!(matches!(
            dispatch(&mut host, press(&page, n)),
            Err(Error::InvalidRequest)
        ));
    }
}

#[test]
fn a_semantic_action_uses_the_verified_button_and_current_version() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let frame = load(
        &mut host,
        r#"
        <button id="tap" aria-label="old">A</button>
        <button id="other" aria-label="other" style="position:absolute;inset:0">B</button>
        <p>Plain</p><button aria-hidden=true>Hidden</button><script>
          let el=document.getElementById("tap");
          el.onclick=()=>{el.setAttribute("aria-label","new"); location.href="entry://tapped"};
          document.getElementById("other").onclick=()=>{location.href="entry://wrong"};
        </script>"#,
    );
    let items = buttons(&frame);
    assert_eq!(items.len(), 2);
    let request = press(&frame, items[0]);
    for bad in [
        "",
        "1/2",
        "1/3",
        "1/0/..",
        "1/0/::document/1/0",
        "#tap",
        "1/0, script",
    ] {
        let mut q = request.clone();
        q["path"] = json!(bad);
        assert!(
            matches!(dispatch(&mut host, q), Err(Error::InvalidRequest)),
            "{bad}"
        );
    }
    let next = dispatch(&mut host, request.clone()).unwrap();
    assert_eq!(next.metadata["action"]["target"], "tapped");
    assert_eq!(buttons(&next)[0]["label"], "new");
    assert_eq!(next.png, frame.png);
    assert!(matches!(dispatch(&mut host, request), Err(Error::Stale)));
}

#[test]
fn same_origin_frame_buttons_keep_the_route_and_never_grant_a_top_level_action() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let body = r#"
        <iframe srcdoc="<button id='key' aria-label='child'>X</button><script>document.getElementById('key').onclick=function(){this.setAttribute('aria-label','done')}</script>"></iframe>
        <iframe sandbox="allow-scripts" srcdoc="<button aria-label='opaque'>X</button>"></iframe>"#;
    let without_grant = load(&mut host, body);
    assert!(buttons(&without_grant).is_empty());
    let page = load_with_frames(&mut host, body, Some("index.html"));
    let list = buttons(&page);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["label"], "child");
    assert!(list[0]["path"].as_str().unwrap().contains("/::document/"));
    let after = dispatch(&mut host, press(&page, list[0])).unwrap();
    assert_eq!(buttons(&after)[0]["label"], "done");
    assert!(after.metadata["action"].is_null());
}

#[test]
fn generated_text_and_block_children_name_buttons_without_duplication() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let page = load(
        &mut host,
        r#"
      <style>
        .act::before{content:"+" / attr(data-name)}
        .act::after{content:"!" / ""}
        .foot::after{content:"]"}
        .foot::before{content:"["}
      </style>
      <button class="act" data-name="Add"></button>
      <button class="act" data-name="Hide" aria-label="Explicit">ignore</button>
      <button class="foot">Go</button>
      <div role="button"><div>First</div><div>Second</div></div>
      <div role="button">Go<span>od</span><span style="display:none">Skip</span></div>"#,
    );
    let items = buttons(&page);
    let labels: Vec<_> = items.iter().map(|n| n["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Add", "Explicit", "[Go]", "First Second", "Good"]);
    let raw = page.metadata["semantics"].to_string();
    for forbidden in ["Hide", "ignore", "Skip"] {
        assert!(!raw.contains(forbidden), "{raw}");
    }
}

#[test]
fn nested_routes_do_not_grant_button_privileges_to_an_opaque_frame() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let body = r#"
      <iframe srcdoc="<body style='margin:0'><iframe style='border:0;width:172px;height:62px' srcdoc='&lt;button aria-label=Nest id=k&gt;X&lt;/button&gt;&lt;script&gt;document.getElementById(&quot;k&quot;).onclick=function(){this.setAttribute(&quot;aria-label&quot;,&quot;OK&quot;)}&lt;/script&gt;'></iframe></body>"></iframe>
      <iframe sandbox="allow-scripts" srcdoc="<button aria-label='opaque'>X</button>"></iframe>"#;
    let page = load_with_frames(&mut host, body, Some("index.html"));
    let list = buttons(&page);
    assert_eq!(list.len(), 1);
    let path = list[0]["path"].as_str().unwrap();
    assert_eq!(path.matches("/::document/").count(), 2);
    let mut forged = press(&page, list[0]);
    forged["path"] = json!("1/1/::document/1/0");
    assert!(matches!(
        dispatch(&mut host, forged),
        Err(Error::InvalidRequest)
    ));
    let after = dispatch(&mut host, press(&page, list[0])).unwrap();
    assert_eq!(buttons(&after)[0]["label"], "OK");
    assert!(after.metadata["action"].is_null());
}

#[test]
fn restored_descendants_and_explicit_empty_values_follow_name_precedence() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let page = load(
        &mut host,
        r#"
        <button>Read <span style="visibility:hidden">omit<span style="visibility:visible">me</span></span></button>
        <button aria-labelledby="bad bad leaf" aria-label="Skip">ignore</button>
        <span hidden id="leaf"> one <b hidden>two</b></span>
        <input type=submit value="" title="Custom"><input type=submit>
        <input type=image title="Image"><input type=image alt="Icon" title="Skip">
        <label hidden title="Skip" for=t>Other <span hidden>Name</span></label><button id=t>Own</button>
        <label for=v>Visible <span hidden>omit</span>label</label><button id=v>Own</button>
        <button aria-labelledby="wrapper sub"></button>
        <span id=wrapper hidden>Outer <span id=sub>inner</span></span>
        <button>Open <span aria-labelledby="dialog">skip</span></button><span id="dialog" hidden>Dialog</span>
        <button><ruby>字<rp>(</rp><rt>omit</rt><rp>)</rp></ruby><br>Stroke</button>
        <button>First<input type="password" value="private"> last</button>
        <button aria-labelledby="a b a" title="Skip"></button>
        <span id="a" hidden aria-labelledby="b">A</span>
        <span id="b" hidden aria-labelledby="a">B</span>
    "#,
    );
    let got: Vec<_> = buttons(&page)
        .into_iter()
        .map(|n| n["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        got,
        [
            "Read me",
            "one two",
            "Custom",
            "Submit",
            "Image",
            "Icon",
            "Other Name",
            "Visible label",
            "Outer inner",
            "Open Dialog",
            "字 Stroke",
            "First last",
            "A B"
        ]
    );
    assert!(!page.metadata["semantics"].to_string().contains("private"));
}

#[test]
fn a_script_cannot_reuse_a_published_control_after_disabling_or_replacing_it() {
    let mut host = Endpoint::interactive(Arc::new(Package));
    let page = load(
        &mut host,
        r#"
        <button aria-label="Turn" id="turn">A</button><script>
          document.getElementById("turn").onclick=function(){this.setAttribute('disabled','');this.setAttribute('aria-label','Turned')};
        </script>
    "#,
    );
    let action = press(&page, buttons(&page)[0]);
    let after = dispatch(&mut host, action.clone()).unwrap();
    let disabled = buttons(&after)[0];
    assert_eq!(disabled["label"], "Turned");
    assert_eq!(disabled["control"]["enabled"], false);
    assert!(matches!(
        dispatch(&mut host, action.clone()),
        Err(Error::Stale)
    ));
    assert!(matches!(
        dispatch(&mut host, press(&after, disabled)),
        Err(Error::InvalidRequest)
    ));
    let other = load(&mut host, "<button aria-label='Other' id='turn'>B</button>");
    assert_eq!(buttons(&other)[0]["path"], buttons(&page)[0]["path"]);
    assert!(matches!(dispatch(&mut host, action), Err(Error::Stale)));
}
