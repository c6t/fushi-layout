//! 样式表启停必须同时作用于脚本读布局和最终渲染，不能靠删除标签改变 DOM 顺序。
use super::{layout, scripted};
use fl_engine::dom::{DomTree, StyleSource};
use fl_script::{ScriptConfig, ScriptSession};

#[test]
fn style_disabled_toggles_the_associated_sheet_without_content_attributes() {
    let mut s = scripted(
        "<!doctype html><style>#box{width:19px}</style>\
        <style id=first>#box{width:31px}</style><style id=second>#box{width:73px}</style>\
        <body><div id=box></div></body>",
    );
    let out = s
        .eval_script(
            r#"
        const a = document.getElementById('first'), b = document.getElementById('second');
        const box = document.getElementById('box');
        const observer = new MutationObserver(() => {});
        observer.observe(document.head, {attributes: true, subtree:true});
        const fields = [box.offsetWidth, b.disabled];
        b.disabled = true;
        fields.push(box.offsetWidth, b.disabled, b.hasAttribute('disabled'));
        a.disabled = true;
        fields.push(box.offsetWidth);
        b.disabled = false;
        fields.push(box.offsetWidth);
        b.disabled = true; a.disabled = false;
        fields.push(box.offsetWidth, observer.takeRecords().length,
            document.head.innerHTML.includes('data-fl-sheet-disabled'));
        fields.join()
        "#,
        )
        .unwrap();
    assert_eq!(out, "73,false,31,true,false,19,73,31,0,false");
    let html = s.serialize_html().unwrap();
    assert_eq!(layout(&html).elements["1/0"].border_box.width, 31.);
}

#[test]
fn child_mutation_or_reconnection_replaces_the_old_sheet() {
    let mut s = scripted("<!doctype html><body><div id=box></div></body>");
    let out = s
        .eval_script(
            r#"
        const box = document.getElementById('box');
        const sheet = document.createElement('style');
        sheet.textContent = '#box{width:16px}';
        sheet.disabled = true;
        const fields = [sheet.disabled];
        document.head.appendChild(sheet);
        fields.push(sheet.disabled, box.offsetWidth);
        sheet.disabled = true;
        sheet.firstChild.nodeValue = '#box{width:32px}';
        fields.push(sheet.disabled, box.offsetWidth);
        sheet.disabled = true;
        sheet.innerHTML = '#box{width:64px}';
        fields.push(sheet.disabled, box.offsetWidth);
        sheet.disabled = true;
        sheet.remove();
        document.head.appendChild(sheet);
        fields.push(sheet.disabled, box.offsetWidth);
        const link = document.createElement('link');
        link.disabled = true;
        fields.push(link.hasAttribute('disabled'));
        link.disabled = false;
        fields.push(link.hasAttribute('disabled'));
        fields.join()
        "#,
        )
        .unwrap();
    assert_eq!(out, "false,false,16,false,32,false,64,false,64,true,false");
}

#[test]
fn disabled_links_are_excluded_before_resource_requests_and_style_uses_its_own_flag() {
    let html = r#"<!doctype html>
        <link rel="stylesheet" disabled href="does-not-load.css">
        <style disabled type="TEXT/CSS">.a{height:40px}</style>
        <style type="text/css;charset=utf-8">.a{height:60px}</style>
        <style type="text/plain">.a{height:80px}</style>
        <link rel="stylesheet" href="normal.css">
    "#;
    let dom = DomTree::parse_document(html).dom;
    assert_eq!(
        dom.stylesheet_sources(),
        [
            StyleSource::Inline(".a{height:40px}".into()),
            StyleSource::Link("normal.css".into())
        ]
    );
}

#[test]
fn standalone_script_cascade_ignores_disabled_and_non_css_blocks() {
    let mut s = ScriptSession::new(
        "<style>p{color:red}</style><style id=s>p{color:blue}</style>\
        <style type='text/x-template'>p{color:green}</style><p id=x></p>",
        ScriptConfig::default(),
    )
    .unwrap();
    let out = s
        .eval_script(
            r#"
        const p = document.getElementById('x');
        const before = getComputedStyle(p).color;
        document.getElementById('s').disabled = true;
        [before, getComputedStyle(p).color].join()
        "#,
        )
        .unwrap();
    assert_eq!(out, "rgb(0, 0, 255),rgb(255, 0, 0)");
}

#[test]
fn transitions_observe_media_supports_and_disabled_sheets_in_source_order() {
    let mut page = scripted(
        r#"<!doctype html>
        <style>#box {opacity:1;transition:opacity .1s} #box.on{opacity:0}</style>
        <style id="effects" media="(min-width:300px)">
            @media (width > 320px) {
                @supports (transition: opacity .5s) {
                    #box {transition-duration:.5s;}
                }
                @supports (transition-duration:-2s) {
                    #box {transition-duration:10s;}
                }
            }
            @media (max-width:200px) { #box {transition:none} }
        </style>
        <style media="print">#box {transition-duration:9s}</style>
        <div id="box"></div>"#,
    );
    let actual = page
        .eval_script(
            r#"
        const b=document.getElementById('box'),sheet=document.getElementById('effects');
        const time=()=>getComputedStyle(b).transitionDuration;
        const rows=[time()];
        sheet.disabled=true;rows.push(time());
        sheet.disabled=false;rows.push(time());
        b.getAnimations();b.className='on';
        rows.push(b.getAnimations()[0].effect.getTiming().duration);
        rows.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(actual, "0.5s|0.1s|0.5s|500");
}

#[test]
fn changing_viewport_updates_transition_selection_without_a_dom_write() {
    let mut page = scripted(
        r#"<!doctype html><style>
        #box{opacity:1;transition:opacity .25s linear}
        @media (max-width:350px){#box{opacity:0;transition-duration:.45s}}
        </style><div id="box"></div>"#,
    );
    assert_eq!(
        page.eval_script("const b=document.getElementById('box');b.getAnimations().length")
            .unwrap(),
        "0"
    );
    let mut options = super::options();
    options.viewport_width = 300.;
    let provider = super::EngineLayout::new(std::path::PathBuf::from("."), options);
    page.sync_layout(std::sync::Arc::new(provider), 1.).unwrap();
    assert_eq!(
        page.eval_script("getComputedStyle(b).transitionDuration")
            .unwrap(),
        "0.45s"
    );
    assert_eq!(
        page.eval_script("b.getAnimations().map(a=>a.effect.getTiming().duration).join()")
            .unwrap(),
        "450"
    );
}
