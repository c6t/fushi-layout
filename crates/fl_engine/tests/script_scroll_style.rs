//! 脚本同步布局（`script_layout.rs`）的滚动原点、视口滚动与引擎计算样式回归。
//! 只用无文字的盒子，不依赖本机字体。期望值按 Chromium（Blink scroll origin 语义、
//! `ComputedStyleUtils` 序列化）手写。
use std::path::PathBuf;

use std::sync::Arc;

use fl_engine::script_layout::EngineLayout;
use fl_engine::{style::MatrixInjection, RenderOptions};
use fl_script::{LayoutProvider, LayoutSnapshot, ScriptConfig, ScriptSession};

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "script-scroll".into(),
        viewport_width: 400.,
        viewport_height: 300.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

/// 排版 `html`。用例里的 `data-fl-scroll-offset=` / `data-fl-viewport-scroll=` 写的是基础名，这里换成
/// fl_script 写排版快照时用的实际保留名（带进程级随机后缀），模拟脚本快照。
fn layout(html: &str) -> LayoutSnapshot {
    let html = html
        .replace(
            "data-fl-scroll-offset=",
            &format!(
                "{}=",
                fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR)
            ),
        )
        .replace(
            "data-fl-viewport-scroll=",
            &format!(
                "{}=",
                fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR)
            ),
        );
    layout_raw(&html)
}

/// 原样排版 `html`（页面自写的属性不做替换）。
fn layout_raw(html: &str) -> LayoutSnapshot {
    EngineLayout::new(PathBuf::from("."), options())
        .layout(html)
        .unwrap()
}

/// 页面自己写的基础名保留属性只是普通的 `data-*` 属性：引擎只认 fl_script 写出的带随机后缀的名字，
/// 静态页与脚本页都伪造不了滚动位置。
#[test]
fn page_authored_reserved_attributes_are_ignored() {
    let s = layout_raw(
        "<!doctype html><html data-fl-viewport-scroll='0 100'><head></head><body style='margin:0'>\
         <div style='direction:rtl;overflow:hidden;width:100px;height:50px' data-fl-scroll-offset='-40 0'>\
         <div style='width:300px;height:10px'></div></div><div style='height:1000px'></div></body></html>",
    );
    assert_eq!(s.viewport_scroll, [0.0, 0.0]);
    assert_eq!(s.elements["1/0"].scroll_offset, [0.0, 0.0]);
    // 脚本页里页面自写的同名属性不进排版快照，滚动位置只来自节点状态。
    let mut sess = scripted(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div id=c style='overflow:hidden;width:100px;height:50px'><div style='height:300px'></div></div></body></html>",
    );
    sess.eval_script(&format!(
        "var c = document.getElementById('c'); c.setAttribute('{}', '0 90'); \
         document.documentElement.setAttribute('{}', '0 9'); c.scrollTop = 20; c.scrollTop",
        fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR),
        fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR),
    ))
    .unwrap();
    let html = sess.serialize_html().unwrap();
    assert_eq!(
        html.matches(fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR))
            .count(),
        1,
        "{html}"
    );
    assert!(
        !html.contains(fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR)),
        "{html}"
    );
    assert_eq!(layout_raw(&html).elements["1/0"].scroll_offset, [0.0, 20.0]);
}

/// 以引擎排版为同步布局提供者的脚本会话。
fn scripted(html: &str) -> ScriptSession {
    let config = ScriptConfig {
        layout_provider: Some(
            Arc::new(EngineLayout::new(PathBuf::from("."), options())) as Arc<dyn LayoutProvider>
        ),
        ..ScriptConfig::default()
    };
    ScriptSession::new(html, config).unwrap()
}

#[test]
fn column_span_geometry_and_cssom_follow_live_changes() {
    let mut s=scripted("<!doctype html><html><head><style>\
        body{margin:0}section{width:210px;columns:2;column-gap:10px}\
        div,h2{break-inside:avoid;height:20px;margin:0}h2{-webkit-column-span:all}\
        </style></head><body><section id=s><article id=a><div></div><div></div><h2 id=h></h2><div></div><div></div></article></section></body></html>");
    let out=s.eval_script(r#"
        var sec=document.getElementById('s'),hd=document.getElementById('h'),art=document.getElementById('a');
        var c=getComputedStyle(sec),hStyle=getComputedStyle(hd);
        var out=[c.columns,c.columnWidth,c.columnCount,c.columnFill,c.columnGap,c.columnSpan,
                 hStyle.columnSpan,hStyle.webkitColumnSpan,hd.offsetWidth,hd.offsetTop,sec.offsetHeight,
                 Array.from(art.getClientRects(),r=>[r.x,r.y,r.width,r.height].join(',')).join('/')];
        hd.style.columnSpan='none';
        out.push(hStyle.columnSpan,hd.offsetWidth,sec.offsetHeight);
        sec.style.cssText='columns: 5em 2;column-gap:10%;font-size:16px;column-fill:auto';
        out.push(c.columns,c.columnGap,c.columnFill,c.webkitColumnCount);
        out.join('|')
    "#).unwrap();
    assert_eq!(out,"2|auto|2|balance|10px|none|all|all|210|20|60|0,0,100,20/110,0,100,20/0,40,100,20/110,40,100,20|none|100|60|80px 2|10%|auto|2");
}

#[test]
fn column_defaults_and_dynamic_inheritance_do_not_leak_anonymous_styles() {
    let mut s=scripted("<!doctype html><style>main{columns:10em 3;column-gap:0;column-span:all}section{columns:inherit;column-gap:inherit;column-span:inherit}</style><main><section id=s></section></main>");
    let out = s
        .eval_script(
            r#"
        var sec=document.getElementById('s'),c=getComputedStyle(sec);
        var result=[c.columns,c.columnGap,c.columnSpan];
        sec.style.cssText='columns:unset;column-span:initial;column-gap:unset';
        result.push(c.columns,c.columnWidth,c.columnCount,c.columnGap,c.columnSpan,c.columnFill);
        result.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(out, "160px 3|0px|all|auto|auto|auto|normal|none|balance");
}

#[test]
fn rtl_container_scrolls_with_negative_scroll_left() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='direction:rtl;overflow:hidden;width:100px;height:50px' data-fl-scroll-offset='-40 0'>\
         <div style='width:300px;height:10px'></div></div></body></html>",
    );
    let c = &s.elements["1/0"];
    // 内容向左溢出 200：scrollLeft 取 [−200, 0]；写入 −40 后内容右移 40。
    assert_eq!(c.scroll_range, [[-200.0, 0.0], [0.0, 0.0]]);
    assert_eq!(c.scroll_offset, [-40.0, 0.0]);
    assert_eq!(c.scroll_size, [300.0, 50.0]);
    assert_eq!(s.elements["1/0/0"].border_box.x, -160.0);
}

#[test]
fn rtl_offsets_are_clamped_into_the_origin_side() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='direction:rtl;overflow:hidden;width:100px;height:50px' data-fl-scroll-offset='30 0'>\
         <div style='width:300px;height:10px'></div></div></body></html>",
    );
    // 正值超出 [−200, 0]，夹取为 0：内容不动。
    assert_eq!(s.elements["1/0"].scroll_offset, [0.0, 0.0]);
    assert_eq!(s.elements["1/0/0"].border_box.x, -200.0);
}

#[test]
fn vertical_rl_container_maps_block_overflow_to_negative_scroll_left() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='writing-mode:vertical-rl;overflow:hidden;width:100px;height:50px' data-fl-scroll-offset='-30 0'>\
         <div style='width:250px;height:10px'></div></div></body></html>",
    );
    // vertical-rl 的块流自右向左，溢出在左侧：scrollLeft 取 [−150, 0]。
    let c = &s.elements["1/0"];
    assert_eq!(c.scroll_range, [[-150.0, 0.0], [0.0, 0.0]]);
    assert_eq!(c.scroll_offset, [-30.0, 0.0]);
    assert_eq!(s.elements["1/0/0"].border_box.x, -120.0);
}

/// 稳定槽计入滚动原点（Blink `PaintLayerScrollableArea::UpdateScrollOrigin` 的
/// `OriginAdjustmentForScrollbars`），可见尺寸不扣槽（`ComputeScrollableSize`）。期望值为
/// CfT 158（--hide-scrollbars）实测：没写过偏移时的 scrollLeft / scrollTop、写入 ±1e5 夹得的
/// 最小 / 最大值、scrollWidth / scrollHeight。容器都是 overflow:hidden、border:5px。
/// 竖排的稳定槽（上下两侧）见 `vertical_stable_gutters_enter_the_scroll_origin`。
#[test]
fn stable_gutters_enter_the_scroll_origin() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid'><div style='width:190px;height:10px'></div></div>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid'><div style='width:250px;height:10px'></div></div>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;border:5px solid'><div style='width:250px;height:10px'></div></div>\
         <div dir=ltr style='overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;border:5px solid'><div style='width:250px;height:10px'></div></div>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid;padding:0 7px'><div style='width:190px;height:10px'></div></div>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;border:5px solid' data-fl-scroll-offset='0 0'><div style='width:250px;height:10px'></div></div>\
         </body></html>",
    );
    let c = |i: usize| &s.elements[&format!("1/{i}")];
    // (初始偏移, 区间, 可滚动溢出尺寸)
    type Expect = ([f64; 2], [[f64; 2]; 2], [f64; 2]);
    let want: [Expect; 6] = [
        ([-5., 0.], [[-5., -5.], [0., 0.]], [190., 10.]),
        ([-15., 0.], [[-65., -15.], [0., 0.]], [250., 10.]),
        ([-30., 0.], [[-80., -30.], [0., 0.]], [250., 10.]),
        ([0., 0.], [[0., 50.], [0., 0.]], [250., 10.]),
        ([-5., 0.], [[-5., -5.], [0., 0.]], [204., 10.]),
        // 脚本写入 scrollLeft = 0 同样夹到 −15。
        ([-15., 0.], [[-65., -15.], [0., 0.]], [250., 10.]),
    ];
    for (i, (offset, range, size)) in want.into_iter().enumerate() {
        assert_eq!(c(i).scroll_offset, offset, "第 {i} 个容器的偏移");
        assert_eq!(c(i).scroll_range, range, "第 {i} 个容器的区间");
        assert_eq!(
            c(i).scroll_size,
            size,
            "第 {i} 个容器的 scrollWidth / scrollHeight"
        );
    }
}

/// 竖排的稳定槽在上下两侧（行内轴两端），同样计入滚动原点：竖排 RTL 的 scrollTop 原点在下侧。
/// 期望值为 CfT 158（--hide-scrollbars）实测，口径同上；另记子元素相对容器边框盒的 y。
#[test]
fn vertical_stable_gutters_enter_the_scroll_origin() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='writing-mode:vertical-lr;direction:rtl;overflow:hidden;scrollbar-gutter:stable;height:200px;border:5px solid'><div style='width:10px;height:190px'></div></div>\
         <div style='writing-mode:vertical-lr;direction:rtl;overflow:hidden;scrollbar-gutter:stable;height:200px;border:5px solid'><div style='width:10px;height:250px'></div></div>\
         <div style='writing-mode:vertical-lr;direction:rtl;overflow:hidden;scrollbar-gutter:stable both-edges;height:200px;border:5px solid'><div style='width:10px;height:250px'></div></div>\
         <div style='writing-mode:vertical-lr;direction:ltr;overflow:hidden;scrollbar-gutter:stable both-edges;height:200px;border:5px solid'><div style='width:10px;height:250px'></div></div>\
         <div style='writing-mode:vertical-rl;overflow:hidden;scrollbar-gutter:stable;height:200px;width:100px;border:5px solid;padding:3px 7px'><div style='width:10px;height:250px'></div></div>\
         </body></html>",
    );
    let c = |i: usize| &s.elements[&format!("1/{i}")];
    // (初始偏移, 区间, 可滚动溢出尺寸, 子元素相对容器的 y)
    type Expect = ([f64; 2], [[f64; 2]; 2], [f64; 2], f64);
    let want: [Expect; 5] = [
        ([0., -5.], [[0., 0.], [-5., -5.]], [10., 190.], 5.),
        ([0., -15.], [[0., 0.], [-65., -15.]], [10., 250.], -45.),
        ([0., -30.], [[0., 0.], [-80., -30.]], [10., 250.], -30.),
        ([0., 0.], [[0., 0.], [0., 50.]], [10., 250.], 20.),
        ([0., 0.], [[0., 0.], [0., 50.]], [114., 256.], 8.),
    ];
    for (i, (offset, range, size, y)) in want.into_iter().enumerate() {
        assert_eq!(c(i).scroll_offset, offset, "第 {i} 个容器的偏移");
        assert_eq!(c(i).scroll_range, range, "第 {i} 个容器的区间");
        assert_eq!(
            c(i).scroll_size,
            size,
            "第 {i} 个容器的 scrollWidth / scrollHeight"
        );
        let child = &s.elements[&format!("1/{i}/0")];
        assert_eq!(child.border_box.y - c(i).border_box.y, y, "第 {i} 个子元素");
    }
}

/// `clientWidth` / `clientHeight` 是内边距盒扣掉滚动条与稳定槽（Blink `LayoutBox::ClientWidth` /
/// `ClientHeight` 用 `ComputeScrollbarsInternal`，含 scrollbar-gutter）。期望值为 CfT 158
/// （--hide-scrollbars）实测的 `clientWidth clientHeight offsetWidth offsetHeight`。
#[test]
fn client_size_excludes_scrollbar_gutters() {
    let mut sess = scripted(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='overflow:hidden;scrollbar-gutter:stable;width:200px;height:50px'></div>\
         <div style='overflow:auto;scrollbar-gutter:stable both-edges;width:200px;height:50px;border:5px solid;padding:3px'></div>\
         <div style='overflow:visible;scrollbar-gutter:stable;width:200px;height:50px'></div>\
         <div style='overflow:auto;width:200px;height:50px'><div style='height:100px'></div></div>\
         <div style='overflow:hidden;scrollbar-gutter:stable;scrollbar-width:thin;width:200px;height:50px'></div>\
         <div style='overflow:hidden;scrollbar-gutter:stable;width:10px;height:50px'></div>\
         <div dir=rtl style='overflow:hidden;scrollbar-gutter:stable;width:200px;height:50px;border-left:3px solid'></div>\
         <div style='writing-mode:vertical-lr;overflow:hidden;scrollbar-gutter:stable;width:100px;height:120px;border:5px solid;padding:3px'></div>\
         <div style='writing-mode:vertical-rl;overflow:hidden;scrollbar-gutter:stable both-edges;width:100px;height:120px'></div>\
         <div style='overflow-x:hidden;overflow-y:visible;scrollbar-gutter:stable;width:200px;height:50px'></div>\
         <div style='overflow:clip;scrollbar-gutter:stable;width:200px;height:50px'></div>\
         <div style='display:flex;overflow:hidden;scrollbar-gutter:stable both-edges;width:200px;height:50px'></div>\
         </body></html>",
    );
    let got = sess
        .eval_script(
            "JSON.stringify(Array.from(document.body.children, c => \
             [c.clientWidth, c.clientHeight, c.offsetWidth, c.offsetHeight].join(' ')))",
        )
        .unwrap();
    let want = [
        "185 50 200 50",
        "176 56 216 66",
        "200 50 200 50",
        "200 50 200 50",
        "190 50 200 50",
        "0 50 10 50",
        "185 50 203 50",
        "106 111 116 136",
        "100 90 100 120",
        "185 50 200 50",
        "200 50 200 50",
        "170 50 200 50",
    ];
    let got: Vec<String> = serde_json::from_str(&got).unwrap();
    assert_eq!(got, want);
}

#[test]
fn viewport_scroll_moves_everything_but_fixed_boxes() {
    let s = layout(
        "<!doctype html><html data-fl-viewport-scroll='0 100'><head></head><body style='margin:0'>\
         <div style='height:1000px'></div>\
         <div style='position:fixed;top:0;left:0;width:5px;height:5px'></div>\
         <div style='position:absolute;top:20px;left:0;width:5px;height:5px'></div></body></html>",
    );
    assert_eq!(s.viewport_scroll_range, [[0.0, 0.0], [0.0, 700.0]]);
    assert_eq!(s.viewport_scroll, [0.0, 100.0]);
    assert_eq!(s.elements[""].border_box.y, -100.0);
    assert_eq!(s.elements["1/0"].border_box.y, -100.0);
    assert_eq!(s.elements["1/1"].border_box.y, 0.0, "fixed 不随视口滚动");
    assert_eq!(
        s.elements["1/2"].border_box.y, -80.0,
        "初始包含块随文档滚动"
    );
    // 超出范围的请求夹取到 700。
    let s = layout(
        "<!doctype html><html data-fl-viewport-scroll='0 5000'><head></head><body style='margin:0'>\
         <div style='height:1000px'></div></body></html>",
    );
    assert_eq!(s.viewport_scroll, [0.0, 700.0]);
}

#[test]
fn border_styles_and_font_style_come_from_the_engine_cascade() {
    let s = layout(
        "<!doctype html><html><head><style>.k { border-left-style: inset !important }</style></head>\
         <body style='margin:0'>\
         <p class=k style='border-top:2px dashed red;border-left-style:solid;font-style:oblique 20deg'></p>\
         <em></em>\
         <div style='font:italic bold 12px/20px serif'><i style='font-style:inherit'></i></div>\
         <div style='font-style:oblique'></div></body></html>",
    );
    let p = &s.elements["1/0"].style;
    assert_eq!(p["border-top-style"], "dashed");
    assert_eq!(p["border-top-width"], "2px");
    assert_eq!(p["border-left-style"], "inset", "!important 层叠来自引擎");
    assert_eq!(p["border-right-style"], "none");
    assert_eq!(p["font-style"], "oblique 20deg");
    // UA 样式表的 em { font-style: italic }。
    assert_eq!(s.elements["1/1"].style["font-style"], "italic");
    // font 简写在引擎里展开成长属性。
    let d = &s.elements["1/2"].style;
    assert_eq!(d["font-style"], "italic");
    assert_eq!(d["font-weight"], "700");
    assert_eq!(d["font-size"], "12px");
    assert_eq!(d["line-height"], "20px");
    assert_eq!(s.elements["1/2/0"].style["font-style"], "italic", "继承");
    assert_eq!(s.elements["1/3"].style["font-style"], "oblique");
}

/// 粘性定位在脚本滚动之后按实际滚动位置求偏移（Blink StickyTranslation 挂在滚动容器的
/// ScrollTranslation 之下，`ComputeStickyOffset(scroll_position)`）。期望值为 Chrome（CfT 158，
/// --hide-scrollbars）实测的 `粘性元素.getBoundingClientRect().y − 容器.getBoundingClientRect().y`：
/// a（scrollTop 50）0、b（scrollTop 70，受 section 末端限制）−10、c（scrollTop 5，未粘住）25。
#[test]
fn sticky_boxes_follow_the_script_scroll_position() {
    let s = layout(
        "<!doctype html><html><head></head><body style='margin:0'>\
         <div style='overflow:hidden;width:100px;height:100px' data-fl-scroll-offset='0 50'>\
         <div style='position:sticky;top:0;height:20px'></div><div style='height:300px'></div></div>\
         <div style='overflow:hidden;width:100px;height:100px' data-fl-scroll-offset='0 70'>\
         <section style='height:80px'><div style='position:sticky;top:0;height:20px'></div></section>\
         <div style='height:300px'></div></div>\
         <div style='overflow:hidden;width:100px;height:100px' data-fl-scroll-offset='0 5'>\
         <div style='height:30px'></div><div style='position:sticky;top:10px;height:20px'></div>\
         <div style='height:300px'></div></div></body></html>",
    );
    let rel = |container: &str, sticky: &str| {
        s.elements[sticky].border_box.y - s.elements[container].border_box.y
    };
    assert_eq!(s.elements["1/0"].scroll_offset, [0.0, 50.0]);
    assert_eq!(rel("1/0", "1/0/0"), 0.0);
    assert_eq!(rel("1/1", "1/1/0/0"), -10.0);
    assert_eq!(rel("1/2", "1/2/1"), 25.0);
}

#[test]
fn script_reads_see_animation_state_at_the_current_time() {
    // 与语料 animations-script-sync.html 同一机制：暂停在活动时间 250ms 的 CSS 动画、立即读的负延迟过渡、
    // 设了 currentTime 的 element.animate()。期望值是 Chrome 158 对同样写法的取值（见该语料的参考答案）：
    // getBoundingClientRect 含变换，offset* 与已解析的 width 取变换前的布局盒。
    let mut s = scripted(
        "<!doctype html><html><head><style>\
         body{margin:0} div{height:10px;width:20px}\
         @keyframes grow{from{width:20px;transform:translateX(0px);opacity:1}\
         to{width:220px;transform:translateX(100px);opacity:.2}}\
         #c.on{animation:grow 1000ms linear -250ms paused}\
         #t{transition:width 1000ms linear -400ms} #t.on{width:220px}\
         </style></head><body><div id=c></div><div id=t></div><div id=w></div></body></html>",
    );
    let out = s
        .eval_script(
            "var c = document.getElementById('c'); c.classList.add('on'); \
             var cs = getComputedStyle(c); \
             var r = [cs.width, cs.transform, cs.opacity, c.getBoundingClientRect().left, c.offsetLeft, c.offsetWidth]; \
             var t = document.getElementById('t'); t.offsetWidth; t.classList.add('on'); \
             r.push(getComputedStyle(t).width, t.offsetWidth); \
             var w = document.getElementById('w'); \
             var a = w.animate([{transform: 'rotate(0deg)'}, {transform: 'rotate(90deg)'}], 1000); \
             a.currentTime = 250; \
             r.push(getComputedStyle(w).transform, getComputedStyle(w).width, w.offsetWidth, w.offsetHeight); \
             a.cancel(); r.push(getComputedStyle(w).transform); r.join(' | ')",
        )
        .unwrap();
    assert_eq!(
        out,
        "70px | matrix(1, 0, 0, 1, 25, 0) | 0.8 | 25 | 0 | 70 | 100px | 100 | \
         matrix(0.92388, 0.382683, -0.382683, 0.92388, 0, 0) | 20px | 20 | 10 | none"
    );
}

#[test]
fn match_media_uses_the_cascade_media_environment() {
    // 视口 400×300、DPR 1（options()），环境与样式里的 @media 相同（MediaEnv::reference）。
    let mut s = scripted("<!doctype html><html><head></head><body></body></html>");
    let out = s
        .eval_script(
            "['(min-width: 400px)', '(width > 400px)', '(orientation: landscape)', \
              '(resolution: 1dppx)', '(prefers-color-scheme: dark)', '(hover: hover)', \
              '(pointer: none)', 'print', 'not print', '(unknown)', ''] \
             .map(function (q) { return matchMedia(q).matches ? 1 : 0; }).join('')",
        )
        .unwrap();
    assert_eq!(out, "10110010101");
}

#[test]
fn file_pointer_input_is_captured_by_css_and_script_and_restored() {
    use fl_engine::style::{Pointer, Pointers};

    let html = "<!doctype html><style>div{width:1px}@media (pointer:coarse) and (any-hover:hover){div{width:73px}}</style><body><div id=box></div>";
    let mut mixed = Pointers::new(&[Pointer::Coarse, Pointer::FineHover]).with_file_input(|| {
        let mut mouse = Pointers::new(&[Pointer::FineHover]).with_file_input(|| scripted(html));
        assert_eq!(
            mouse
                .eval_script("matchMedia('(hover: hover)').matches")
                .unwrap(),
            "true"
        );
        scripted(html)
    });
    // 退出作用域后，再交替调用脚本同步排版，检查会话值不会被外层或全局默认覆盖。
    let mut plain = scripted(html);
    let query = "[matchMedia('(pointer:coarse)').matches,matchMedia('(hover:hover)').matches,matchMedia('(any-hover:hover)').matches,document.getElementById('box').offsetWidth].join(',')";
    assert_eq!(mixed.eval_script(query).unwrap(), "true,false,true,73");
    assert_eq!(plain.eval_script(query).unwrap(), "false,false,false,1");
    assert_eq!(mixed.eval_script(query).unwrap(), "true,false,true,73");
}

#[test]
fn layout_snapshot_preserves_adjacent_and_empty_text_nodes_without_exposing_metadata() {
    use fl_engine::dom::{DomTree, NodeKind};
    let mut page = scripted("<!doctype html><div id=box>前</div>");
    let visible = page
        .eval_script(
            r#"
      const box=document.getElementById('box');
      function add(s){box.appendChild(document.createTextNode(s));}
      add("🍵"); add(""); add("&<"); box.appendChild(document.createElement("b"));
      add("");box.appendChild(document.createComment("gap"));add("后");add("文");
      box.outerHTML
    "#,
        )
        .unwrap();
    assert_eq!(
        visible,
        r#"<div id="box">前🍵&amp;&lt;<b></b><!--gap-->后文</div>"#
    );
    let html = page.serialize_html().unwrap();
    let marker = fl_script::reserved_name(fl_script::TEXT_RUNS_ATTR);
    assert!(html.contains(marker));
    assert_eq!(page.eval_script("box.outerHTML").unwrap(), visible);
    let dom = DomTree::parse(&html);
    let parent = dom
        .nodes
        .iter()
        .find(|n| dom.attr(n.id, "id") == Some("box"))
        .unwrap();
    assert!(dom.attr(parent.id, marker).is_none());
    let values: Vec<_> = parent
        .children
        .iter()
        .map(|&id| {
            let node = dom.node(id);
            assert_eq!(node.parent, Some(parent.id));
            match &node.kind {
                NodeKind::Text(s) => s.as_str(),
                NodeKind::Comment => "comment",
                NodeKind::Element { tag, .. } => tag.as_str(),
                _ => panic!("意外的子节点"),
            }
        })
        .collect();
    assert_eq!(
        values,
        ["前", "🍵", "", "&<", "b", "", "comment", "后", "文"]
    );
}

#[test]
fn damaged_text_boundary_records_never_split_only_half_a_document_element() {
    use fl_engine::dom::{DomTree, NodeKind};
    let marker = fl_script::reserved_name(fl_script::TEXT_RUNS_ATTR);
    for record in [
        "1,1;1,2",
        "1,1;9",
        "1,1;0,0",
        "1,1;18446744073709551616",
        "1,1;3;",
    ] {
        let html =
            format!(r#"<div {marker}="{record}" data-fl-text-runs="1,1;3">ab<i></i>汉</div>"#);
        let dom = DomTree::parse(&html);
        let parent = dom
            .nodes
            .iter()
            .find(|n| dom.tag_name(n.id) == Some("div"))
            .unwrap();
        assert_eq!(parent.children.len(), 3);
        assert!(matches!(&dom.node(parent.children[0]).kind,NodeKind::Text(s) if s=="ab"));
        assert_eq!(dom.attr(parent.id, "data-fl-text-runs"), Some("1,1;3"));
        assert!(dom.attr(parent.id, marker).is_none());
    }
}
