use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;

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

#[test]
fn every_unit_has_a_page_after_nested_fragmentation() {
    for mode in ["horizontal-tb", "vertical-lr", "vertical-rl"] {
        let mut host = Endpoint::package(Arc::new(Pack));
        let body=format!("<style>body{{columns:2;column-gap:4px;font-size:14px}}p{{line-height:22px;overflow-wrap:anywhere}}</style>{}","<p>a <ruby>bc<rt>z</rt></ruby> def gh i</p>".repeat(10));
        let mut input = chapter(&body, 50);
        input["view"] = settings(mode, 16);
        input["view"]["width"] = json!(160);
        input["view"]["height"] = json!(110);
        let page = call(&mut host, input).unwrap();
        let mut n = 0;
        let mut total = 0;
        loop {
            let reply=call(&mut host,json!({"op":"native_page","version":version(&page),"target":{"kind":"page","index":n}})).unwrap();
            let meta = &reply.metadata;
            assert_eq!(meta["unplaced"], 0, "{mode} 页 {n}");
            assert!(!reply.png.is_empty());
            total += meta["count"].as_u64().unwrap();
            n += 1;
            if n == meta["pages"].as_u64().unwrap() {
                break;
            }
        }
        assert!(n > 1, "{mode}");
        assert_eq!(total, 50);
    }
}
