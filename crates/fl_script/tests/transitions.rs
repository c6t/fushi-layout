//! CSS Transitions 1 §2、§3 及 Level 2 §2.5。先观察变更前的样式，再切换状态，
//! 避免把首次插入的元素当作已经有起始值的过渡。
use fl_script::ScriptSession;

fn observe(rules: &str, inline: &str) -> String {
    let source = format!(
        r#"<!doctype html><style>
    #root {{ color: black; opacity: 1; transform: scale(1); margin-top: 0px; text-align:left }}
    {rules}
    #root.on {{ color: red; opacity: 0; transform: scale(2); margin-top: 10px; text-align:right }}
    </style>
    <div id="root" style="{inline}"></div>
    <script>
    const box=document.getElementById('root');
    window.addEventListener('load', () => {{
      box.getAnimations();
      box.classList.add('on');
      const values=box.getAnimations().map(a => {{
        const t=a.effect.getTiming();
        return [a.transitionProperty,t.duration,t.delay].join(':');
      }});
      box.title='actual['+values.sort().join('|')+']';
    }});
    </script>"#
    );
    let mut page = ScriptSession::new(&source, Default::default()).unwrap();
    let report = page.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let html = page.serialize_html().unwrap();
    html.split_once("title=\"actual[")
        .unwrap_or_else(|| panic!("{html}"))
        .1
        .split_once("]\"")
        .unwrap()
        .0
        .to_string()
}

#[test]
fn last_match_including_all_zero_duration_and_expired_delay_wins() {
    for (value, expected) in [
        (
            "all 100ms, opacity 500ms linear -40ms",
            "color:100:0|margin-top:100:0|opacity:500:-40|transform:100:0",
        ),
        (
            "opacity .5s, all 100ms",
            "color:100:0|margin-top:100:0|opacity:100:0|transform:100:0",
        ),
        (
            "all 1s, opacity 0s",
            "color:1000:0|margin-top:1000:0|transform:1000:0",
        ),
        ("opacity .2s, opacity .5s -2s", ""),
        ("opacity 0s 1s", "opacity:0:1000"),
        ("margin-top .4s, margin .25s", "margin-top:250:0"),
        ("margin .2s, margin-top 450ms ease-in", "margin-top:450:0"),
    ] {
        assert_eq!(
            observe("", &format!("transition:{value}")),
            expected,
            "{value}"
        );
    }
}

#[test]
fn invalid_new_values_never_erase_a_previous_valid_declaration() {
    for value in [
        "transition-duration:-9s",
        "transition:opacity .5s, none",
        "transition:opacity 2s steps(1,jump-none)",
        "transition:opacity 2s linear(0)",
        "transition:opacity 2s cubic-bezier(2,0,1,1)",
        "transition:opacity 1.s",
        "transition:opacity 2s linear linear",
        "transition-property: opacity,default",
        "transition-timing-function:steps(2.0,end)",
        "transition-property: ,opacity",
        "transition-duration:1s,-1ms !important",
    ] {
        assert_eq!(
            observe("", &format!("transition:opacity 1s;{value}")),
            "opacity:1000:0",
            "{value}"
        );
    }
}

#[test]
fn shorthand_and_longhands_follow_order_across_styles_and_importance() {
    for (rules,inline,expected) in [
        ("", "transition-duration:9s;transition:opacity .35s ease-out","opacity:350:0"),
        ("","transition:opacity .35s;transition-duration:9s;transition:opacity 1s","opacity:1000:0"),
        ("#root{transition-duration:9s}","transition:opacity .5s","opacity:500:0"),
        ("#root{transition:opacity .25s !important}","transition-duration:3s","opacity:250:0"),
        (".on{transition-duration:9s !important}","transition:opacity 1s","opacity:9000:0"),
        ("", "transition:color 3s;-webkit-transition:opacity .1s","opacity:100:0"),
        ("",r"transition:opacity .8s;transition-property:\6f pacity","opacity:800:0"),
        ("","transition-property:opacity,color,transform;transition-duration:2s,.125s;transition-delay:60ms","color:125:60|opacity:2000:60|transform:2000:60"),
        ("","transition:opacity 100ms;transition-duration:calc(1s / 2 - 50ms)","opacity:450:0"),
        ("","transition:opacity 1s;transition-duration:var(--t,3s)","opacity:3000:0"),
    ] {
        assert_eq!(observe(rules,inline),expected,"{rules} {inline}");
    }
}

#[test]
fn discrete_values_require_an_opt_in_for_the_matching_property() {
    for (css,expected) in [
        ("transition:text-align 1s", ""),
        ("transition:text-align 1s allow-discrete","text-align:1000:0"),
        ("transition:text-align 1s allow-discrete;transition-behavior:normal",""),
        ("transition-property:opacity,text-align;transition-duration:.3s;transition-behavior:normal,allow-discrete","opacity:300:0|text-align:300:0"),
    ] {
        assert_eq!(observe("",css),expected,"{css}");
    }
}

fn live_with_timers(css: &str, js: &str) -> ScriptSession {
    let source = format!(
        r#"<!doctype html><style>
    #box{{opacity:0;color:black;transition:opacity 1s linear, color 2s linear}}
    #box.on{{opacity:1;color:red}} {css}
    </style><div id="box"></div><script>
    const box=document.getElementById('box');
    const log=[];
    box.addEventListener('transitioncancel',e=>log.push(e.propertyName));
    function names(){{return box.getAnimations().map(a=>a.transitionProperty).sort().join(',')}}
    setTimeout(()=>box.className='on',10);
    {js}
    </script>"#
    );
    let mut s = ScriptSession::new(
        &source,
        fl_script::ScriptConfig {
            realtime: true,
            ..Default::default()
        },
    )
    .unwrap();
    let report = s.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    s.advance_frame(0).unwrap();
    s.advance_frame(10).unwrap();
    s
}

#[test]
fn changing_property_list_cancels_only_displaced_transitions() {
    let mut s = live_with_timers(
        "",
        r#"
    setTimeout(()=>box.style.transitionProperty='color',110);
    setTimeout(()=>box.style.transitionProperty='none',210);
    "#,
    );
    assert_eq!(s.eval_script("names()").unwrap(), "color,opacity");
    s.advance_frame(110).unwrap();
    assert_eq!(s.eval_script("names()").unwrap(), "color");
    assert_eq!(s.eval_script("log.join(',')").unwrap(), "opacity");
    s.advance_frame(210).unwrap();
    assert_eq!(s.eval_script("names()").unwrap(), "");
    assert_eq!(s.eval_script("log.join(',')").unwrap(), "opacity,color");
}

#[test]
fn reversing_uses_current_value_and_shortens_only_the_reversed_segment() {
    let mut s = live_with_timers(
        "",
        r#"
    const record=()=>{const a=box.getAnimations().find(a=>a.transitionProperty==='opacity');
        return [a.effect.getTiming().duration,a.effect.getKeyframes()[0].opacity].join(':')};
    setTimeout(()=>box.className='',260);
    setTimeout(()=>box.className='on',385);
    "#,
    );
    s.advance_frame(260).unwrap();
    assert_eq!(s.eval_script("record()").unwrap(), "250:0.25");
    s.advance_frame(385).unwrap();
    assert_eq!(s.eval_script("record()").unwrap(), "875:0.125");
}

#[test]
fn retargeting_and_disabling_during_delay_use_the_visible_value() {
    let mut s = live_with_timers(
        "#box.half {opacity:.5} #box.cancel {opacity:1; transition-duration:0s}",
        r#"setTimeout(()=>box.className='half',110);setTimeout(()=>box.className='cancel',150);"#,
    );
    s.advance_frame(110).unwrap();
    assert_eq!(s.eval_script("box.getAnimations().find(a=>a.transitionProperty==='opacity').effect.getKeyframes()[0].opacity").unwrap(),"0.1");
    s.advance_frame(150).unwrap();
    assert_eq!(
        s.eval_script("names().includes('opacity')").unwrap(),
        "false"
    );
    let mut delayed = live_with_timers(
        "#box {transition:opacity 1s 500ms linear}",
        "setTimeout(()=>box.className='',110)",
    );
    delayed.advance_frame(110).unwrap();
    assert_eq!(delayed.eval_script("names()").unwrap(), "");
}

#[test]
fn inline_updates_aliases_priorities_and_invalid_values_preserve_the_cascade() {
    let source = r#"<!doctype html><div id="box" style="transition:opacity 1s ease-out"></div><script>
    const box=document.getElementById("box");
    const s=box.style;
    const state=()=>[s.transition,s.transitionProperty,s.transitionDuration,s.length,getComputedStyle(box).transition].join('|');
    </script>"#;
    let mut page = ScriptSession::new(source, Default::default()).unwrap();
    assert!(page.run_document_scripts().unwrap().errors.is_empty());
    for (expr, expected) in [
        (
            "state()",
            "opacity 1s ease-out|opacity|1s|5|opacity 1s ease-out",
        ),
        (
            "s.transitionDuration='-1s';state()",
            "opacity 1s ease-out|opacity|1s|5|opacity 1s ease-out",
        ),
        (
            "s.transitionDuration='250ms';state()",
            "opacity 250ms ease-out|opacity|250ms|5|opacity 0.25s ease-out",
        ),
        ("s.transition='none';state()", "none|none|0s|5|none"),
        (
            "s.webkitTransition='transform .45s ease-in';state()",
            "transform 0.45s ease-in|transform|0.45s|5|transform 0.45s ease-in",
        ),
        (
            "s.cssText='transition:opacity .3s linear!important;transition-duration:1s';s.cssText",
            "transition: opacity 0.3s linear !important;",
        ),
        ("s.getPropertyPriority('transition-duration')", "important"),
        ("s.removeProperty('transition')", "opacity 0.3s linear"),
        ("s.length", "0"),
        (
            "s.transition='var(--effect)';s.setProperty('--effect','opacity 250ms linear');state()",
            "var(--effect)|||6|opacity 0.25s linear",
        ),
    ] {
        assert_eq!(page.eval_script(expr).unwrap(), expected, "{expr}");
    }
}

#[test]
fn variables_resolve_at_the_declaring_element_and_use_cycle_fallbacks() {
    for (declarations, overrides, expected) in [
        (
            "--T:.1s;--t:.5s;--duration:var(--T)",
            "--T:3s;transition:opacity var(--duration)",
            "opacity:100:0",
        ),
        (
            "--duration:.1s",
            "--t:var(--t,9s);transition:opacity var(--t,.45s)",
            "opacity:450:0",
        ),
        (
            "",
            "--a:var(--b);--b:var(--a);transition:opacity var(--b, .25s)",
            "opacity:250:0",
        ),
        (
            "",
            "--duration:125;transition:opacity var(--duration)ms",
            "",
        ),
        (
            "",
            "--t:1s;--a:var(--t,var(--a));transition:opacity var(--a,.35s)",
            "opacity:350:0",
        ),
        ("transition:opacity 700ms ease-in", "", ""),
        (
            "transition:opacity 700ms ease-in",
            "transition:inherit",
            "opacity:700:0",
        ),
    ] {
        assert_eq!(
            observe(&format!("body{{{declarations}}}"), overrides),
            expected,
            "{declarations} {overrides}"
        );
    }
}

fn style_session() -> ScriptSession {
    let mut page = ScriptSession::new(r#"<!doctype html><div id="box"></div><script>
    const box = document.getElementById("box"), s = box.style;
    const state = (node) => {
      const a=node.style,c=getComputedStyle(node);
      return [a.transition,a.transitionProperty,a.transitionDuration,a.transitionDelay,c.transition].join('|');
    };
    </script>"#, Default::default()).unwrap();
    assert!(page.run_document_scripts().unwrap().errors.is_empty());
    page
}

#[test]
fn cssom_serialization_preserves_live_lists_and_pending_longhands() {
    let mut page = style_session();
    for (expr,expected) in [
        ("s.cssText='transition:opacity .5s, color 1s; transition-duration:3s';state(box)","opacity 3s, color|opacity, color|3s|0s, 0s|opacity 3s, color 3s"),
        ("s.transitionDuration='2s,3s,4s';s.width='12px';state(box)","opacity 2s, color 3s, 4s|opacity, color|2s, 3s, 4s|0s, 0s|opacity 2s, color 3s"),
        ("s.transition='var(--x)';s.setProperty('--x','opacity 1s linear -2s');s.transitionDuration='5s';state(box)","||5s||opacity 5s linear -2s"),
        ("s.transitionProperty='color';state(box)","|color|5s||color 5s linear -2s"),
        ("s.removeProperty('transition-delay');state(box)","|color|5s||color 5s linear"),
        ("s.setProperty('--x','width 1s ease-in -3s');state(box)","|color|5s||color 5s ease-in"),
        ("let clone=box.cloneNode();document.body.appendChild(clone);state(clone)","|color|5s||color 5s ease-in"),
        ("box.setAttribute('style','transition:opacity .1s ! important;transition-duration:2s');state(box)","opacity 0.1s|opacity|0.1s|0s|opacity 0.1s"),
        ("box.removeAttribute('style');state(box)","||||all"),
    ] {
        assert_eq!(page.eval_script(expr).unwrap(),expected,"{expr}");
    }
}

#[test]
fn cycles_through_an_already_visited_sibling_invalidate_the_entire_group() {
    // a → b → a，a 的备用值引用 c，c → b。首先结束 b 不能让 c 在同一环里幸存。
    let css="--a:var(--b,var(--c));--b:var(--a);--c:var(--b,9s);transition:opacity var(--a,var(--c,.2s))";
    assert_eq!(observe("", css), "opacity:200:0");
}

#[test]
fn all_does_not_animate_unknown_names_writing_modes_or_unregistered_variables() {
    let mut page = style_session();
    let script = r#"((css)=>{
       s.cssText='transition:'+css+';--x:1;--unk:a;direction:ltr;writing-mode:horizontal-tb;text-orientation:mixed;text-align:left;bogus:1;position:relative;';
       box.getAnimations();
       s.cssText='transition:'+css+';--x:2;--unk:b;direction:rtl;writing-mode:vertical-rl;text-orientation:upright;text-align:center;bogus:2;position:absolute;';
       return box.getAnimations().map(a=>a.transitionProperty).sort().join(',');
    })"#;
    for (css, expected) in [
        ("all .8s", ""),
        ("all .8s allow-discrete", "position,text-align"),
        ("--x .8s", ""),
        ("--x .8s allow-discrete", "--x"),
        ("writing-mode .2s allow-discrete", ""),
        ("direction 1s allow-discrete", ""),
        ("text-orientation .2s allow-discrete", ""),
        ("--unk .5s allow-discrete", "--unk"),
    ] {
        page.eval_script("s.cssText='';box.getAnimations().forEach(a=>a.cancel());''")
            .unwrap();
        assert_eq!(
            page.eval_script(&format!("{script}('{css}')")).unwrap(),
            expected,
            "{css}"
        );
    }
}

#[test]
fn transition_start_tracks_computed_longhands_missing_endpoints_and_equivalent_values() {
    for (from,to,css,after,expected) in [
        ("margin:0px","margin:10px","margin-top .1s","margin-top .1s","margin-top:100"),
        ("margin-left:1px","margin:5px","margin 1s","margin 1s","margin-bottom:1000,margin-left:1000,margin-right:1000,margin-top:1000"),
        ("","margin:5px","margin .1s","margin .1s","margin-bottom:100,margin-left:100,margin-right:100,margin-top:100"),
        ("transform:scale(.5)","","transform 1s","transform 1s","transform:1000"),
        ("","transform:translate(10px)","all .1s","all .1s","transform:100"),
        ("visibility:hidden","","visibility .3s","visibility .3s","visibility:300"),
        ("","background: red","background-color 1s","background-color 1s","background-color:1000"),
        ("","color:white","color 1s","color 1s","color:1000"),
        ("","outline: 2px solid red","outline-color 1s","outline-color 1s","outline-color:1000"),
        ("","border-color: red","border-color 1s","border-color 1s","border-bottom-color:1000,border-left-color:1000,border-right-color:1000,border-top-color:1000"),
        ("--p:10","--p:30","--p 1s allow-discrete","--p 1s allow-discrete","--p:1000"),
        ("--p:10","--p:30","--p 1s allow-discrete,all 2s allow-discrete","--p 1s allow-discrete,all 2s allow-discrete","--p:1000"),
        ("opacity:0","opacity:1","","opacity 1s","opacity:1000"),
        ("width:100px","width:30%","width 1s","width 1s","width:1000"),
        ("width:100px","width:auto","width 1s","width 1s",""),
        ("position:static","position:fixed","position 1s allow-discrete","position 1s allow-discrete","position:1000"),
        ("line-height:1","line-height:2","all .1s","all .1s","line-height:100"),
        ("opacity:1","opacity:1.0","all .1s","all .1s",""),
        ("color:#f00","color:red","all .1s","all .1s",""),
        ("margin-left:0","margin-left:0px","all .1s","all .1s",""),
    ] {
        let mut page=style_session();
        // 先在新插入的元素上建立起始样式。已显示元素刚设起点就回到原值属零进度反转。
        let expr=format!(r#"const node=document.body.appendChild(document.createElement('div'));
            node.style.cssText='{from};transition:{css}';node.getAnimations();
            node.style.cssText='{to};transition:{after}';
            node.getAnimations().map(a=>a.transitionProperty+":"+a.effect.getTiming().duration).sort().join(',')"#);
        assert_eq!(page.eval_script(&expr).unwrap(),expected,"{from} → {to} ({css})");
    }
}

#[test]
fn reversal_at_zero_progress_returns_immediately_to_the_displayed_value() {
    let mut page = style_session();
    assert_eq!(page.eval_script("box.getAnimations();s.cssText='transform:scale(.5);transition:transform 1s';box.getAnimations().length").unwrap(),"1");
    assert_eq!(
        page.eval_script("s.removeProperty('transform');box.getAnimations().length")
            .unwrap(),
        "0"
    );
}

#[test]
fn page_array_hooks_cannot_intercept_internal_transition_fields_or_cancellations() {
    let mut s = live_with_timers(
        "",
        r#"
    let exposed = 0;
    const trap = () => { exposed++; throw Error('页面钩子不应拿到内部数据'); };
    function replace(key) {
      Object.defineProperty(Array.prototype,key,{configurable:true,get:trap});
    }
    setTimeout(()=>{
      replace(Symbol.iterator);replace('every');replace('includes');replace('forEach');
      const d=box.style;
      d.cssText='transition: opacity 1s linear, color 2s linear; --sample:"a;b"';
      if (d.getPropertyValue('transition') === '') throw Error('读取简写失败');
      d.removeProperty('transition');
      d.transitionProperty='color';
    },110);
    "#,
    );
    s.advance_frame(110).unwrap();
    assert_eq!(
        s.eval_script("exposed + ':' + names() + ':' + log.join(',')")
            .unwrap(),
        "0:color:opacity"
    );
}
