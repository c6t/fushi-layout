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
