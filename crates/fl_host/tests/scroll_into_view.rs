//! CSSOM View §6、CSS Scroll Snap 1 §4.2 和 §5.1。布局矩形和异步完成信号均走真实端点。
use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
};

struct Assets;
impl ResourceProvider for Assets {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        (kind == ResourceKind::Font && key == "a.woff")
            .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
    }
}

const HTML: &str = include_str!("scroll_into_view.html");
fn call(host: &mut Endpoint, request: Value) -> Reply {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
        .unwrap()
}
fn open(host: &mut Endpoint, op: &str, html: &str, dpr: u32) -> Reply {
    call(
        host,
        json!({"op":op,"html":html,"view":{"width":300,"height":200,"dpr":dpr,
        "font_size":16,"theme":"light","writing_mode":"horizontal-tb"}}),
    )
}
fn label(page: &Reply) -> &str {
    page.metadata["semantics"][0]["label"].as_str().unwrap()
}

fn axes(mode: &str, direction: &str) -> String {
    HTML.replace("horizontal-tb", mode)
        .replace("ltr", direction)
}
fn coordinates(host: &mut Endpoint, mode: &str, dir: &str, options: &Value, dpr: u32) -> String {
    let html = axes(mode, dir).replace("OPTIONS", &options.to_string());
    label(&open(host, "load_interactive", &html, dpr)).to_owned()
}
fn script(body: &str) -> String {
    let template = axes("horizontal-tb", "ltr");
    let (head, _) = template.split_once("const result=").unwrap();
    format!(
        r#"{head}
      const out=document.getElementById('log');
      const log=x=>out.textContent+='|'+x;
      const coords=()=>[box.scrollLeft,box.scrollTop,scrollX,scrollY].join('/');
      const run=(target,opts)=>target.scrollIntoView(opts)
        .then(o=>log(o.interrupted+';'+coords()),e=>log(e.name));
      const go=()=>run(mark,{{container:'nearest',behavior:'smooth'}});
      {body}
    </script>"#
    )
}
fn eval(body: &str) -> String {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    label(&open(&mut host, "load_interactive", &script(body), 1)).to_owned()
}

#[test]
fn scrolling_uses_private_queues_and_ignores_page_array_hooks() {
    let body = r#"
      box.addEventListener('scroll',()=>log('scroll'));
      box.addEventListener('scrollend',()=>log('done'));
      run(mark,{container:'nearest',block:'center',inline:'start'});"#;
    let expected = eval(body);
    assert!(expected.contains("false;"));
    assert!(expected.ends_with("|scroll|done"), "{expected}");
    let altered = format!(
        r#"
        function trap(){{throw Error('page hook')}}
        Array.prototype[Symbol.iterator]=trap;
        Array.prototype.includes=trap;
        {body}"#
    );
    assert_eq!(eval(&altered), expected);
}

#[test]
fn scroll_chain_accounts_for_borders_insets_directions_and_nearest_container() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    // 纵向内层从 y=224 开始，先扣除 6px 目标边距和 100px 高滚动口的 10%。
    // 外层 y=320 + 2 + 224 - 208，扣除根滚动口的 24px 和 6px 后还要移动 308px。
    for (wm, dir, options, expected) in [
        (
            "horizontal-tb",
            "ltr",
            json!(true),
            "208|208|0|308|68|30|44|24",
        ),
        (
            "horizontal-tb",
            "ltr",
            json!(false),
            "208|160|0|236|68|150|44|24",
        ),
        (
            "horizontal-tb",
            "ltr",
            json!({"inline":"start","container":"nearest"}),
            "260|208|0|0|16|338|44|24",
        ),
        (
            "horizontal-tb",
            "rtl",
            json!({}),
            "-156|208|0|308|12|30|44|24",
        ),
        (
            "vertical-rl",
            "ltr",
            json!(true),
            "-210|160|0|236|66|150|44|24",
        ),
        (
            "vertical-rl",
            "rtl",
            json!(true),
            "-210|-158|0|184|66|150|44|24",
        ),
        (
            "vertical-lr",
            "rtl",
            json!({"block":"center","inline":"start","container":"nearest"}),
            "235|-211|0|0|41|387|44|24",
        ),
    ] {
        assert_eq!(coordinates(&mut host, wm, dir, &options, 2), expected);
    }
    assert_eq!(
        eval(
            r#"mark.style.writingMode="vertical-rl";mark.style.direction="rtl";
        run(mark,{block:"start",inline:"end"});"#
        ),
        "-|false;210/212/0/308"
    );
}

#[test]
fn promises_validate_options_in_dictionary_order_and_skip_missing_boxes() {
    assert_eq!(
        eval(
            r#"run(mark,{block:"bad"});run(mark,{container:"none"});
        run(mark,{behavior:'fast'});run(mark,{inline:Symbol()});"#
        ),
        "-|TypeError|TypeError|TypeError|TypeError"
    );
    assert_eq!(
        eval(
            r#"run(mark,{get behavior(){log('behavior')},get block(){log('block')},
        get inline(){log('inline')},get container(){log('container')}});"#
        ),
        "-|behavior|block|container|inline|false;208/208/0/308"
    );
    assert_eq!(
        eval("mark.style.display='none';run(mark,{});"),
        "-|false;0/0/0/0"
    );
    assert_eq!(eval("mark.remove();run(mark,{});"), "-|false;0/0/0/0");
    assert_eq!(eval("run(mark,null);"), "-|false;208/208/0/308");
}

#[test]
fn resolved_insets_follow_cssom_shorthands_and_computed_inheritance() {
    assert_eq!(
        eval(
            r#"const css=getComputedStyle(mark),outer=getComputedStyle(box),d=getComputedStyle(document.body);
        log([css.scrollMargin,css.scrollMarginBlock,css.scrollMarginInline,outer.scrollPadding,
             outer.scrollPaddingInline,outer.scrollBehavior,d.scrollMargin,d.scrollPadding].join(';'));"#
        ),
        "-|6px 4px 2px;6px 2px;4px;10% 6px 10% calc(5% + 4px);calc(5% + 4px) 6px;auto;0px;auto"
    );
    assert_eq!(
        eval(
            r#"box.style.fontSize="10px";box.style.scrollPadding="calc(1em + 2% + 3%) min(5%, 1em)";
        box.firstElementChild.style.cssText="font-size:30px;scroll-padding:inherit;position:relative;width:540px;height:470px";
        log(getComputedStyle(box.firstElementChild).scrollPadding);"#
        ),
        "-|calc(5% + 10px) min(5%, 10px)"
    );
    assert_eq!(
        eval(r#"box.style.scrollPadding="max(8px, 12%) 0";run(mark,{container:'nearest'});"#),
        "-|false;202/206/0/0"
    );
}

#[test]
fn smooth_motion_respects_user_and_style_overrides_and_event_order() {
    assert_eq!(eval("go();log(coords());"), "-|0/0/0/0|false;208/208/0/0");
    assert_eq!(
        eval("box.style.scrollBehavior='smooth';run(mark,{});log(coords());"),
        "-|0/0/0/308|false;208/208/0/308"
    );
    assert_eq!(
        eval("box.style.scrollBehavior='smooth';run(mark,{behavior:'instant'});log(coords());"),
        "-|208/208/0/308|false;208/208/0/308"
    );
    assert_eq!(
        eval(
            r#"box.addEventListener('scroll',()=>log('b'+coords()));
        addEventListener('scroll',()=>log('s'+coords()));run(mark,{});log(coords());"#
        ),
        "-|208/208/0/308|false;208/208/0/308|b208/208/0/308|s208/208/0/308"
    );
}

#[test]
fn cancellation_includes_zero_delta_and_detached_or_reinserted_containers() {
    assert_eq!(
        eval("go();setTimeout(()=>box.scrollTo(15,55),31);"),
        "-|true;15/55/0/0"
    );
    assert_eq!(
        eval("go();run(box.firstElementChild,{block:'start',inline:'start',container:'nearest'});"),
        "-|true;0/0/0/0|false;0/0/0/0"
    );
    for change in [
        "box.remove()",
        "box.remove();document.body.appendChild(box)",
        "document.body.appendChild(box)",
    ] {
        assert_eq!(
            eval(&format!("go();setTimeout(()=>{{{change}}},31);")),
            "-|true;0/0/0/0"
        );
    }
    assert_eq!(
        eval("go();setTimeout(()=>mark.remove(),31);"),
        "-|false;208/208/0/0"
    );
}

#[test]
fn realtime_clock_publishes_partial_motion_and_settles_at_exact_target() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = script("go();setTimeout(()=>log(0<box.scrollTop && box.scrollTop<208),90);");
    let mut page = open(&mut host, "load_realtime", &html, 1);
    assert_eq!(label(&page), "-");
    assert_eq!(page.metadata["timeline"]["next_ms"], 16);
    for (ms, expected) in [(120, "-|true"), (256, "-|true|false;208/208/0/0")] {
        page = call(
            &mut host,
            json!({"op":"tick","elapsed_ms":ms,"version":{
            "document":page.metadata["document"],"revision":page.metadata["revision"]}}),
        );
        assert_eq!(label(&page), expected);
    }
}

#[test]
fn scroll_and_scrollend_have_independent_queues_and_dispatch_before_raf() {
    let listen = r#"
        for (const type of ['scroll','scrollend']) {
          box.addEventListener(type,e=>log('b'+e.type+e.bubbles));
          document.addEventListener(type,e=>log('d'+e.type+e.bubbles));
          window.addEventListener(type,e=>log('w'+e.type+e.bubbles));
        }
    "#;
    let code = format!(
        r#"{listen}
        box.scrollTo(12.5,44.4);box.scrollBy(3,2);window.scroll(0,250.6);
        window.scrollBy({{top:0}});log(coords());requestAnimationFrame(()=>log('frame'));
    "#
    );
    assert_eq!(eval(&code),
        "-|16/46/0/251|bscrollfalse|bscrollendfalse|dscrolltrue|wscrolltrue|dscrollendtrue|wscrollendtrue|frame");
    assert_eq!(
        eval(&format!("{listen}box.scrollTop=0;window.scrollTo(0,0);")),
        "-"
    );
}

#[test]
fn scroll_to_by_and_offsets_apply_the_same_smooth_behavior_and_promise_rules() {
    assert_eq!(
        eval(
            r#"box.addEventListener('scrollend',()=>log('end'));
        box.scrollTo({behavior:'smooth',left:88,top:132})
          .then(s=>log(s.interrupted+';'+coords()));log(coords());"#
        ),
        "-|0/0/0/0|end|false;88/132/0/0"
    );
    assert_eq!(
        eval(
            r#"box.style.scrollBehavior='smooth';box.scrollTop=101;log(coords());
        box.onscrollend=()=>log(coords());"#
        ),
        "-|0/0/0/0|0/101/0/0"
    );
    assert_eq!(
        eval(
            r#"document.documentElement.style.scrollBehavior='smooth';
        document.documentElement.scrollTop=235;document.onscrollend=()=>log(coords());log(coords());"#
        ),
        "-|0/0/0/0|0/0/0/235"
    );
    assert_eq!(
        eval(
            r#"box.scrollBy({get left(){log('l');return 45},get top(){log('t');return 80},
          get behavior(){log('b');return 'instant'}}).then(s=>log(s.interrupted+';'+coords()));
        box.scrollTo(1).catch(e=>log(e.name));scrollBy({behavior:'wrong'}).catch(e=>log(e.name));"#
        ),
        "-|b|l|t|false;45/80/0/0|TypeError|TypeError"
    );
    assert_eq!(
        eval(
            r#"window.scrollBy({top:238,behavior:'smooth'}).then(s=>log(s.interrupted+';'+coords()));
        setTimeout(()=>window.scrollTo(0,15),65);"#
        ),
        "-|true;0/0/0/15"
    );
}

#[test]
fn replacing_a_subtree_destroys_its_scrollport_even_if_a_script_holds_it() {
    for clear in [
        "holder.innerHTML='<div></div>'",
        "holder.textContent='gone'",
    ] {
        let body = format!(
            r#"const holder=document.createElement('article');
          document.body.appendChild(holder);holder.appendChild(box);go();
          setTimeout(()=>{{{clear};holder.appendChild(box)}},31);"#
        );
        assert_eq!(eval(&body), "-|true;0/0/0/0");
    }
}

fn cases() -> Vec<(&'static str, &'static str, Value)> {
    let align = ["start", "center", "end", "nearest"];
    let mut cases = Vec::new();
    for wm in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for dir in ["ltr", "rtl"] {
            for opt in [json!(true), json!(false), json!({})] {
                cases.push((wm, dir, opt));
            }
            for block in align {
                for inline in align {
                    for container in ["all", "nearest"] {
                        cases.push((
                            wm,
                            dir,
                            json!({"block":block,"inline":inline,"container":container}),
                        ));
                    }
                }
            }
        }
    }
    cases
}

#[test]
#[ignore = "需提供 FL_CHROME 和 Node"]
fn compare_chrome_scroll_chain_at_two_pixel_densities() {
    let rows = cases();
    let mut child = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/scroll_into_view.mjs"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&rows).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 2);
    let mut host = Endpoint::interactive(Arc::new(Assets));
    for (dpr, line) in (1u32..=2).zip(text.lines()) {
        let expected: Vec<String> = serde_json::from_str(line).unwrap();
        assert_eq!(expected.len(), rows.len());
        for ((wm, dir, options), target) in rows.iter().zip(expected) {
            assert_eq!(
                coordinates(&mut host, wm, dir, options, dpr),
                target,
                "{wm}, {dir}, {options}, {dpr}"
            );
        }
    }
}

#[test]
fn only_containing_blocks_in_the_scroll_chain_clip_or_move_positioned_descendants() {
    for (body,expected) in [
        ("box.firstElementChild.style.position='static';run(mark,{});","0/0/18/194"),
        ("mark.style.position='fixed';run(mark,{});","0/0/0/0"),
        ("box.firstElementChild.style.position='static';box.style.position='relative';run(mark,{});","208/208/0/308"),
        ("box.style.overflow='visible';document.body.style.overflow='auto';run(mark,{container:'nearest'});","0/0/24/516"),
        ("box.style.overflow='clip';run(mark,{block:'nearest'});","0/0/0/396"),
        ("box.style.position='fixed';box.style.top='30px';run(mark,{});","208/208/0/0"),
        ("box.firstElementChild.style.position='static';box.style.transform='translateX(3px)';run(mark,{});","208/208/0/308"),
        ("mark.style.transform='translateY(45px)';run(mark,{block:'center'});","208/229/0/272"),
        ("mark.style.height='250px';box.scrollTop=300;run(mark,{block:'nearest',container:'nearest'});","208/300/0/0"),
        ("mark.style.visibility='hidden';run(mark,{});","208/208/0/308"),
        ("box.style.overflow='visible';mark.style.height='0';mark.style.width='0';run(mark,{});","0/0/0/516"),
        ("box.style.overflow='hidden';document.body.style.overflow='auto';run(mark,{});","208/208/0/308"),
        ("box.style.overflow='clip';run(mark,{});","0/0/0/516"),
    ] {
        assert_eq!(eval(body),format!("-|false;{expected}"),"{body}");
    }
}

#[test]
fn project_into_each_scrollport_then_forward_the_moved_rectangle() {
    for (transform, expected) in [
        ("translateX(3px)", "208/208/0/308"),
        ("translate(40px,-15px)", "208/208/0/293"),
        ("scale(0.5)", "208/208/0/325"),
        ("scale(2)", "208/208/0/274"),
        ("scale(-1,1)", "208/208/0/308"),
        ("rotate(90deg)", "208/208/0/348"),
        ("rotate(25deg)", "217/191/0/306"),
        ("skewX(15deg)", "214/208/0/308"),
        ("matrix(1,0,0,1,5,4)", "208/208/0/312"),
        ("rotateY(20deg)", "208/208/0/308"),
        ("translateZ(40px)", "208/208/0/308"),
        ("scale(2) rotate(90deg)", "208/208/0/354"),
    ] {
        assert_eq!(
            eval(&format!(
                "box.style.transform='{transform}';run(mark,{{}});"
            )),
            format!("-|false;{expected}"),
            "{transform}"
        );
    }
    for (transform, y) in [
        ("translateX(3px)", 272),
        ("scale(1.5)", 273),
        ("rotate(90deg)", 272),
        ("rotate(25deg)", 273),
        ("scale(-1,1)", 272),
    ] {
        let body = format!(
            "box.style.transform='{transform}';mark.style.transform='translate(21px,6px)';
            run(mark,{{block:'center',inline:'center'}});"
        );
        assert_eq!(eval(&body), format!("-|false;255/190/0/{y}"), "{transform}");
    }
    for (key, value) in [
        ("transform", "translateX(3px)"),
        ("contain", "layout"),
        ("filter", "opacity(.9)"),
        ("contain", "paint"),
        ("perspective", "320px"),
    ] {
        let body = format!("box.style.{key}='{value}';mark.style.position='fixed';run(mark,{{}});");
        assert_eq!(eval(&body), "-|false;208/208/0/308", "{key}={value}");
    }
}
