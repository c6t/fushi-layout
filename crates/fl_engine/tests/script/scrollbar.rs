//! CSS Scrollbars 1 §2、§3。来自 Chrome 158 的声明、继承与能力查询对照。
use super::scripted;

#[test]
fn scrollbar_color_resolves_current_color_on_each_element() {
    let mut session = scripted(
        r#"<!doctype html>
    <style>
        html {color:red;scrollbar-color:currentColor transparent;scrollbar-width:thin;scrollbar-gutter:stable both-edges}
        body {color:blue}
        div {color:lime;scrollbar-color:red;scrollbar-color:blue red green}
        #a {scrollbar-color:unset;scrollbar-width:inherit}
        #b {scrollbar-color:initial}
        #c {scrollbar-color:#11223380 transparent;scrollbar-width:none;scrollbar-gutter:both-edges stable}
        #d {scrollbar-color:blue white;scrollbar-color:var(--missing)}
        @supports (scrollbar-color: green rgba(10,20,30,.5)) and (scrollbar-width: auto) {
          #e {scrollbar-color:green rgba(10,20,30,.5)}
        }
        @supports (scrollbar-color: red auto) or (scrollbar-color: red)
            or (scrollbar-width: wide) or (scrollbar-gutter: both-edges) {
          #e {scrollbar-color:auto}
        }
    </style>
    <div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div>"#,
    );
    let result = session
        .eval_script(
            r#"
        ['html','body','#a','#b','#c','#d','#e'].map(k=>{
           const c=getComputedStyle(document.querySelector(k));
           return [c.scrollbarColor,c.scrollbarWidth,c.scrollbarGutter].join('/');
        }).join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "rgb(255, 0, 0) rgba(0, 0, 0, 0)/thin/stable both-edges|",
            "rgb(0, 0, 255) rgba(0, 0, 0, 0)/auto/auto|",
            "rgb(0, 255, 0) rgba(0, 0, 0, 0)/auto/auto|",
            "auto/auto/auto|rgba(17, 34, 51, 0.5) rgba(0, 0, 0, 0)/none/stable both-edges|",
            "rgb(0, 255, 0) rgba(0, 0, 0, 0)/auto/auto|",
            "rgb(0, 128, 0) rgba(10, 20, 30, 0.5)/auto/auto"
        )
    );
}

#[test]
fn cssom_color_pairs_are_indivisible_and_follow_layer_rollback() {
    let mut s = scripted(
        r#"<!doctype html><style>
    @layer a,b;
    @layer a { div {scrollbar-color:red white} }
    @layer b { div {scrollbar-color:auto;scrollbar-color:revert-layer} }
    </style><div></div>"#,
    );
    let result = s
        .eval_script(
            r#"
      const e=document.querySelector('div'), a=e.style, c=getComputedStyle(e);
      const vals=[c.scrollbarColor];
      a.scrollbarColor='#11223380 transparent';
      a.scrollbarColor='blue';
      vals.push(a.scrollbarColor,c.scrollbarColor);
      a.cssText='color:blue;scrollbar-color:currentColor red;scrollbar-color:green wrong';
      vals.push(a.scrollbarColor,c.scrollbarColor);
      a.scrollbarColor='auto'; vals.push(c.scrollbarColor);
      a.removeProperty('scrollbar-color'); vals.push(c.scrollbarColor);
      vals.join('/');
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "rgb(255, 0, 0) rgb(255, 255, 255)/",
            "rgba(17, 34, 51, 0.5) transparent/rgba(17, 34, 51, 0.5) rgba(0, 0, 0, 0)/",
            "currentcolor red/rgb(0, 0, 255) rgb(255, 0, 0)/auto/rgb(255, 0, 0) rgb(255, 255, 255)"
        )
    );
}

#[test]
fn hidden_reference_theme_preserves_layout_and_reports_only_invalid_values() {
    use fl_engine::{
        dom::DomTree,
        pipeline::{render_frame, Axes},
        style::unsupported,
    };
    use std::path::Path;
    let run = |extra: &str| {
        let text=format!("<!doctype html><style>div{{overflow:auto;width:120px;height:80px;scrollbar-gutter:stable;{extra}}}main{{height:260px;background:red}}</style><div><main></main></div>");
        let (_, _, frame) = render_frame(
            DomTree::parse(&text),
            Path::new("."),
            &super::options(),
            &Axes::default(),
        )
        .unwrap();
        frame.commands
    };
    let baseline = run("");
    let (paint, report) = unsupported::collect(|| {
        run("scrollbar-color:blue green;scrollbar-color:red;scrollbar-width:40px;scrollbar-gutter:both-edges")
    });
    assert_eq!(baseline, paint);
    assert!(report.unknown_properties.is_empty());
    assert_eq!(report.unsupported_values.len(), 3);
    for name in ["scrollbar-width", "scrollbar-gutter", "scrollbar-color"] {
        assert_eq!(report.unsupported_values.get(name), Some(&1));
    }
}
