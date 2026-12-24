//! Web Animations、CSS 动画与脚本触发的 CSS 过渡：与参考端 `script_clock.mjs` 同一时间模型——
//! 定时器结算完之后的静止阶段里有限动画一律 finish()，动画事件在此派发；快照带上仍有效果的动画。
use fl_script::{settle_frames, FrameSet, ScriptConfig, ScriptSession, SharedClock};

fn run(html: &str) -> (String, Vec<String>) {
    let mut s = ScriptSession::new(html, Default::default()).unwrap();
    let report = s.run_document_scripts().unwrap();
    (s.serialize_html().unwrap(), report.errors)
}

#[test]
fn element_animate_finishes_and_exports_fill() {
    let (html, errors) = run(
        r#"<!doctype html><html><head></head><body><div id="a"></div><script>
      var a = document.getElementById('a');
      var anim = a.animate([{ opacity: 0 }, { opacity: 0.5 }], { duration: 1000, fill: 'forwards' });
      var log = [anim.playState, document.getAnimations().length];
      anim.finished.then(function (x) { log.push(x === anim ? 'done' : 'bad', anim.playState); a.className = log.join(' '); });
      anim.onfinish = function (e) { log.push('onfinish'); };
    </script></body></html>"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert!(html.contains(r#"class="running 1 done finished"#), "{html}");
    assert!(
        html.contains(&format!(
            r#"<meta name="{}""#,
            fl_script::reserved_name(fl_script::ANIMATION_MARKER_NAME)
        )),
        "{html}"
    );
    assert!(html.contains("&quot;kind&quot;:&quot;web&quot;"), "{html}");
}

#[test]
fn css_animation_events_follow_rest_phase() {
    let (html, errors) = run(r#"<!doctype html><html><head><style>
      @keyframes fade { from { opacity: 0 } to { opacity: 1 } }
      .on { animation: fade 300ms 100ms both }
    </style></head><body><p id="p"></p><script>
      var p = document.getElementById('p');
      var seen = [];
      p.addEventListener('animationstart', function (e) { seen.push('start:' + e.animationName); });
      p.addEventListener('animationend', function (e) { seen.push('end:' + e.elapsedTime); p.title = seen.join(','); });
      window.addEventListener('load', function () {
        p.className = 'on';
        var list = p.getAnimations();
        seen.push(list.length + ':' + list[0].animationName + ':' + list[0].playState);
      });
    </script></body></html>"#);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        html.contains(r#"title="1:fade:running,start:fade,end:0.3""#),
        "{html}"
    );
}

#[test]
fn script_triggered_transition_runs_and_ends() {
    let (html, errors) = run(r#"<!doctype html><html><head><style>
      #b { opacity: 1; transition: opacity 200ms ease-out }
      #b.hide { opacity: 0 }
    </style></head><body><div id="b"></div><script>
      var b = document.getElementById('b');
      var seen = [];
      ['transitionrun', 'transitionstart', 'transitionend'].forEach(function (t) {
        b.addEventListener(t, function (e) { seen.push(t + ':' + e.propertyName); b.title = seen.join(','); });
      });
      window.addEventListener('load', function () {
        setTimeout(function () { b.classList.add('hide'); }, 50);
      });
    </script></body></html>"#);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        html.contains(
            r#"title="transitionrun:opacity,transitionstart:opacity,transitionend:opacity""#
        ),
        "{html}"
    );
}

#[test]
fn paused_and_cancelled_animations() {
    let (html, errors) = run(
        r#"<!doctype html><html><head></head><body><i id="i"></i><script>
      var i = document.getElementById('i');
      var a = i.animate({ opacity: [0, 1] }, 1000);
      a.pause();
      var b = i.animate({ width: ['0px', '10px'] }, { duration: 500, iterations: Infinity });
      var c = i.animate({ color: ['red', 'blue'] }, 400);
      c.cancel();
      i.title = [a.playState, a.currentTime, b.effect.getComputedTiming().endTime, c.playState].join(',');
    </script></body></html>"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert!(html.contains(r#"title="paused,0,Infinity,idle""#), "{html}");
}

#[test]
fn keyframe_validation_throws_type_error() {
    let (html, _) = run(
        r#"<!doctype html><html><head></head><body><b id="b"></b><script>
      var b = document.getElementById('b');
      var out = [];
      try { b.animate([{ offset: 0.8, opacity: 0 }, { offset: 0.2, opacity: 1 }], 100); } catch (e) { out.push(e.name); }
      try { b.animate({ opacity: [0, 1] }, { duration: -1 }); } catch (e) { out.push(e.name); }
      b.title = out.join(',');
    </script></body></html>"#,
    );
    assert!(html.contains(r#"title="TypeError,TypeError""#), "{html}");
}

/// 共用一个时钟的若干框架（测试用宿主）。
struct Frames(Vec<ScriptSession>);

impl FrameSet for Frames {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn session(&mut self, index: usize) -> &mut ScriptSession {
        &mut self.0[index]
    }
    fn after_task(&mut self, _: usize) -> Result<(), String> {
        Ok(())
    }
}

/// 宿主驱动的多框架结算（快照走的路径）与单会话结算是同一套：每轮定时器之后各框架都做静止阶段，
/// 子框架里 finished 回调改了 DOM、又排了新定时器，就再结算一轮。
#[test]
fn settle_frames_runs_the_rest_phase_in_every_frame() {
    let clock = SharedClock::new(ScriptConfig::default().random_seed);
    let config = || ScriptConfig {
        clock: Some(clock.clone()),
        host_driven: true,
        ..ScriptConfig::default()
    };
    let mut main = ScriptSession::new(
        r#"<!doctype html><html><head></head><body><p id="p"></p><script>
      var p = document.getElementById('p');
      setTimeout(function () {
        p.animate({ opacity: [0, 1] }, 300).finished.then(function () { p.title = 'main@' + performance.now(); });
      }, 10);
    </script></body></html>"#,
        config(),
    )
    .unwrap();
    main.run_document_scripts().unwrap();
    let mut child = ScriptSession::new(
        r#"<!doctype html><html><head></head><body><b id="b"></b><script>
      var b = document.getElementById('b');
      b.animate({ opacity: [0, 1] }, 500).finished.then(function () {
        b.title = 'child@' + performance.now();
        setTimeout(function () { b.className = 'later@' + performance.now(); }, 40);
      });
    </script></body></html>"#,
        config(),
    )
    .unwrap();
    child.run_document_scripts().unwrap();
    main.fire_load().unwrap();
    child.fire_load().unwrap();
    let mut frames = Frames(vec![main, child]);
    // 第 1 轮：10 ms 定时器；静止阶段两边的动画都播完（不推进虚拟时钟），子框架排了 40 ms 定时器。
    // 第 2 轮：50 ms 触发它；静止阶段没有变化，结算结束。
    assert_eq!(
        settle_frames(&mut frames, &clock, &ScriptConfig::default()),
        Ok(2)
    );
    let main_html = frames.0[0].serialize_html().unwrap();
    let child_html = frames.0[1].serialize_html().unwrap();
    assert!(main_html.contains(r#"title="main@10""#), "{main_html}");
    assert!(child_html.contains(r#"title="child@10""#), "{child_html}");
    assert!(child_html.contains(r#"class="later@50""#), "{child_html}");
    for session in &mut frames.0 {
        assert_eq!(session.take_script_errors().unwrap(), Vec::<String>::new());
    }
}

/// 移出文档的元素上的过渡按确定的顺序取消（节点句柄序，与解析顺序一致），不随进程的哈希种子变化。
#[test]
fn removed_elements_cancel_transitions_in_deterministic_order() {
    let mut items = String::new();
    for i in 0..24 {
        items.push_str(&format!("<div class=t data-n={i}></div>"));
    }
    let html = format!(
        r#"<!doctype html><html><head><style>
      .t {{ opacity: 1; transition: opacity 500ms linear }}
      .t.off {{ opacity: 0 }}
    </style></head><body><section id=box>{items}</section><script>
      var log = [];
      window.addEventListener('load', function () {{
        var list = document.querySelectorAll('.t');
        for (var i = 0; i < list.length; i++) list[i].classList.add('off');
        getComputedStyle(list[0]).opacity;
        document.getAnimations().forEach(function (a) {{
          var n = a.effect.target.getAttribute('data-n');
          a.oncancel = function () {{ log.push(n); document.body.title = log.join(','); }};
        }});
        document.getElementById('box').remove();
        getComputedStyle(document.body).opacity;
      }});
    </script></body></html>"#
    );
    let expected: Vec<String> = (0..24).map(|i| i.to_string()).collect();
    let expected = format!(r#"title="{}""#, expected.join(","));
    for _ in 0..4 {
        let (out, errors) = run(&html);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(out.contains(&expected), "{out}");
    }
}

/// 快照标记在序列化遍历到 `<head>` 的结束标签时写入：`<head>` 里内联脚本 / 样式 / 注释的文本含
/// `<body` 或 `</head>` 时，标记既不会跑到 DOCTYPE 前（引擎进怪异模式），也不会插进脚本文本。
/// 页面自写的同名 `<meta>` 照常输出，不是标记（名字没有随机后缀）。
#[test]
fn snapshot_marker_lands_before_the_real_head_end() {
    let (html, errors) = run(r#"<!DOCTYPE html><html><head>
      <!-- </head><body> -->
      <style>/* <body */ p { color: red }</style>
      <meta name="fushi-layout-animations" content='{"now":1,"animations":[]}'>
      <script>var t = "<body></head>";</script>
    </head><body><div id="a"></div><script>
      document.getElementById('a').animate([{ opacity: 0 }, { opacity: 0.5 }], { duration: 1000, fill: 'forwards' });
    </script></body></html>"#);
    assert!(errors.is_empty(), "{errors:?}");
    let name = fl_script::reserved_name(fl_script::ANIMATION_MARKER_NAME);
    assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
    let marker = html
        .find(&format!(r#"<meta name="{name}""#))
        .expect("有标记");
    let script_end = html
        .find("var t = \"<body></head>\";</script>")
        .expect("脚本原样");
    let head_end = html.rfind("</head>").unwrap();
    assert!(script_end < marker && marker < head_end, "{html}");
    assert_eq!(html.matches(name).count(), 1, "{html}");
    assert!(
        html.contains(r#"<meta name="fushi-layout-animations" content="{&quot;now&quot;:1,&quot;animations&quot;:[]}">"#),
        "页面的 meta 原样保留：{html}"
    );
    // 动画目标的元素序号按文档先序，页面自写的 meta 也计入（与引擎一致）：
    // html=0 head=1 style=2 meta=3 script=4 body=5 div=6。
    assert!(html.contains("&quot;el&quot;:6"), "{html}");
}

/// 没有 `<head>`（脚本删掉了）时标记写在根元素开始标签之后，仍在 DOCTYPE 之后。
#[test]
fn snapshot_marker_without_head_follows_the_root_start_tag() {
    let (html, errors) = run(
        r#"<!DOCTYPE html><html><head></head><body><div id="a"></div><script>
      document.head.remove();
      document.getElementById('a').animate([{ opacity: 0 }, { opacity: 0.5 }], { duration: 1000, fill: 'forwards' });
    </script></body></html>"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let name = fl_script::reserved_name(fl_script::ANIMATION_MARKER_NAME);
    assert!(
        html.starts_with(&format!(r#"<!DOCTYPE html><html><meta name="{name}""#)),
        "{html}"
    );
}

#[test]
fn realtime_frames_share_one_budget_and_reject_foreign_clocks() {
    let clock = SharedClock::new(17);
    let config = ScriptConfig {
        clock: Some(clock.clone()),
        host_driven: true,
        realtime: true,
        settle_max_steps: 3,
        ..ScriptConfig::default()
    };
    let mut frames = Frames(vec![]);
    for _ in 0..2 {
        let mut s = ScriptSession::new(
            "<script>let n=0;for(const ms of [5,10,15])setTimeout(()=>n++,ms)</script>",
            config.clone(),
        )
        .unwrap();
        s.run_document_scripts().unwrap();
        s.fire_load().unwrap();
        assert!(s.advance_frame(5).is_err());
        frames.0.push(s);
    }
    assert!(fl_script::advance_frames(&mut frames, &SharedClock::new(17), &config, 6).is_err());
    assert_eq!(
        fl_script::advance_frames(&mut frames, &clock, &config, 6),
        Ok(Some(10))
    );
    for s in &mut frames.0 {
        assert_eq!(s.eval_script("n+':'+performance.now()").unwrap(), "1:6");
    }
    assert!(fl_script::advance_frames(&mut frames, &clock, &config, 5).is_err());
    assert!(fl_script::advance_frames(&mut frames, &clock, &config, 16).is_err());
    let fired: usize = frames
        .0
        .iter_mut()
        .map(|s| s.eval_script("n").unwrap().parse::<usize>().unwrap())
        .sum();
    assert_eq!(fired, 2 + config.settle_max_steps);
}
