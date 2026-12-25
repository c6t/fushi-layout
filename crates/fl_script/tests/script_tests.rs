use std::path::PathBuf;
use std::time::{Duration, Instant};

use fl_script::dom::ScriptDom;
use fl_script::{
    settle_frames, FrameSet, HostAction, OriginPolicy, PendingScript, ScriptConfig, ScriptSession,
    SharedClock,
};

fn session(html: &str) -> ScriptSession {
    ScriptSession::new(html, ScriptConfig::default()).unwrap()
}

fn body_session() -> ScriptSession {
    session("<!DOCTYPE html><html><body><div id=a></div></body></html>")
}

fn display_of(sess: &mut ScriptSession, selector: &str) -> String {
    sess.with_dom(|dom| {
        let id = dom.query_selector(dom.document, selector).unwrap().unwrap();
        dom.computed_style_map(id).get("display").cloned().unwrap()
    })
    .unwrap()
}

#[test]
fn verified_element_checks_the_live_window_without_executing_handlers() {
    let mut js = session(
        r#"<!doctype html><body>前<!--中--><a id="go" role="button" aria-label="" href="entry://星">星</a><a id="next">下一条</a>"#,
    );
    let key = ":root > :nth-child(2) > :nth-child(1)";
    let path = "1/0";
    let expected = [
        ("id", Some("go")),
        ("role", Some("button")),
        ("aria-label", Some("")),
        ("type", None),
        ("href", Some("entry://星")),
    ];
    js.eval_script("document.getElementById('go').onclick = () => document.body.id='clicked'")
        .unwrap();
    let original = js
        .with_dom(|dom| {
            let found = dom.query_selector(dom.document, key).unwrap().unwrap();
            dom.handle_of(found)
        })
        .unwrap();
    let mut check = |selector: &str, path: &str, tag: &str| {
        js.verified_element(selector, path, tag, expected).unwrap()
    };
    assert_eq!(check(key, path, "a"), Some(original));
    assert_eq!(check(key, "1/1", "a"), None);
    assert_eq!(check(key, path, "button"), None);
    assert_eq!(check("#next", path, "a"), None);
    assert_eq!(check("#missing", path, "a"), None);
    assert_eq!(check("[", path, "a"), None);
    for i in 0..expected.len() {
        let mut wrong = expected;
        wrong[i].1 = if expected[i].1.is_some() {
            None
        } else {
            Some("")
        };
        assert_eq!(js.verified_element(key, path, "a", wrong).unwrap(), None);
    }
    assert!(js.host_actions().unwrap().is_empty());
    assert_eq!(js.eval_script("document.body.id").unwrap(), "");
    js.eval_script("document.getElementById('go').setAttribute('href','entry://月')")
        .unwrap();
    assert_eq!(js.verified_element(key, path, "a", expected).unwrap(), None);
    js.eval_script("let link = document.getElementById('go'); link.setAttribute('href','entry://星'); document.body.appendChild(link)").unwrap();
    assert_eq!(js.verified_element(key, path, "a", expected).unwrap(), None);
    assert_eq!(
        js.verified_element("#go", "1/1", "a", expected).unwrap(),
        Some(original)
    );
}

#[test]
fn mdx_styled_entry_script_matches_dom_and_click_toggle() {
    // 复刻词典 MDX 翻译开关与序号标注脚本结构。
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
.tr { display: none; }
.show-tr .tr { display: block; }
</style>
</head>
<body>
<div class="entry" id="e1">
  <span class="toggle" id="t1">CN</span>
  <div class="hw"><h1>lantern</h1><span class="badge">B1</span></div>
  <ol class="senses">
    <li>A portable light. <span class="tr">提灯；灯笼。</span></li>
    <li>The top part of a lighthouse. <span class="tr">灯塔的灯室。</span></li>
    <li>A raised structure on a roof. <span class="tr">屋顶采光亭。</span></li>
  </ol>
  <p>See <a id="ref1" href="entry://lamp">lamp</a> and <a id="aud1" href="sound://lantern_uk.mp3">UK</a>.</p>
</div>
<script>
(function () {
  var entry = document.getElementById('e1');
  entry.classList.add('show-tr');
  document.getElementById('t1').addEventListener('click', function () {
    entry.classList.toggle('show-tr');
  });
  var senses = entry.querySelectorAll('ol.senses > li');
  for (var i = 0; i < senses.length; i++) senses[i].setAttribute('data-n', String(i + 1));
  entry.querySelector('.badge').style.marginLeft = '4px';
})();
</script>
</body>
</html>"#;

    let mut sess = session(html);
    let report = sess.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry show-tr"));

        let trs = dom.query_selector_all(dom.document, ".tr").unwrap();
        assert_eq!(trs.len(), 3);
        assert_eq!(
            dom.computed_style_map(trs[0])
                .get("display")
                .map(String::as_str),
            Some("block")
        );

        let lis = dom
            .query_selector_all(dom.document, "ol.senses > li")
            .unwrap();
        assert_eq!(lis.len(), 3);
        assert_eq!(dom.attr(lis[0], "data-n"), Some("1"));
        assert_eq!(dom.attr(lis[1], "data-n"), Some("2"));
        assert_eq!(dom.attr(lis[2], "data-n"), Some("3"));

        let badge = dom.query_selector(dom.document, ".badge").unwrap().unwrap();
        // CSSOM 写回 style 属性按 Chromium 的序列化：每条声明以分号结尾。
        assert_eq!(dom.attr(badge, "style"), Some("margin-left: 4px;"));
    })
    .unwrap();

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry"));
    })
    .unwrap();
    assert_eq!(display_of(&mut sess, ".tr"), "none");

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry show-tr"));
    })
    .unwrap();

    assert!(sess.click("#ref1").unwrap());
    assert!(sess.click("#aud1").unwrap());
    assert_eq!(
        sess.host_actions().unwrap(),
        vec![
            HostAction::OpenEntry("lamp".to_owned()),
            HostAction::PlaySound("lantern_uk.mp3".to_owned()),
        ]
    );
}

#[test]
fn document_title_reads_child_text_and_collapses_ascii_whitespace() {
    // HTML §3.1.3：取第一个 title 元素的直接子文本，去首尾 ASCII 空白、内部折叠为单个空格；
    // U+00A0 不是 ASCII 空白，原样保留。
    let mut sess = session(
        "<!DOCTYPE html><html><head><title>\n  Moon\t\u{a0}and \r\n tide  </title><title>second</title></head><body></body></html>",
    );
    assert_eq!(
        sess.eval_script("document.title").unwrap(),
        "Moon \u{a0}and tide"
    );
    // 设置：替换子节点；没有 title 元素时在 head 里新建。
    assert_eq!(
        sess.eval_script("document.title = ' Ebb '; document.title + '|' + document.getElementsByTagName('title')[0].childNodes.length")
            .unwrap(),
        "Ebb|1"
    );
    let mut bare = session("<!DOCTYPE html><html><head></head><body></body></html>");
    assert_eq!(bare.eval_script("document.title").unwrap(), "");
    assert_eq!(
        bare.eval_script(
            "document.title = 'Shore'; document.head.lastChild.tagName + ' ' + document.title"
        )
        .unwrap(),
        "TITLE Shore"
    );
}

#[test]
fn dom_mutations_events_bubbling_and_virtual_timers() {
    let html = r#"<!DOCTYPE html>
<html><body>
<div id="outer"><button id="inner">Go</button></div>
<div id="box"></div>
<a id="blocked" href="entry://blocked">Blocked</a>
<script>
var log = [];
document.getElementById('outer').addEventListener('click', function () { log.push('outer'); });
document.getElementById('inner').addEventListener('click', function () {
  log.push('inner');
  var box = document.getElementById('box');
  box.innerHTML = '<ul class="list"><li data-k="a">One</li><li data-k="b">Two</li></ul>';
  var extra = document.createElement('li');
  extra.textContent = 'Three';
  box.querySelector('ul').appendChild(extra);
  setTimeout(function () {
    var second = box.querySelector('li:nth-child(2)');
    second.dataset.done = 'yes';
    second.style.backgroundColor = '#eef';
    log.push('timer');
  }, 120);
});
document.getElementById('blocked').addEventListener('click', function (ev) {
  ev.preventDefault();
  log.push('prevented');
});
</script>
</body></html>"#;

    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#inner").unwrap());
    assert!(sess.click("#blocked").unwrap());

    let log_str = sess.eval_script("log.join(',')").unwrap();
    assert_eq!(log_str, "inner,outer,timer,prevented");
    // preventDefault() 应阻止默认 entry:// 宿主跳转。
    assert!(sess.host_actions().unwrap().is_empty());

    sess.with_dom(|dom| {
        let li2 = dom
            .query_selector(dom.document, "#box li:nth-child(2)")
            .unwrap()
            .unwrap();
        assert_eq!(dom.text_content(li2), "Two");
        // 属性按书写顺序保存：data-k 在前，脚本后加的 data-done、style 依次追加。
        assert_eq!(
            dom.attrs_pairs(li2),
            vec![
                ("data-k".to_owned(), "b".to_owned()),
                ("data-done".to_owned(), "yes".to_owned()),
                // Chrome 158 实测：style 属性写回为 `background-color: rgb(238, 238, 255);`
                // （声明以分号结尾，颜色按 CSSOM 序列化成 rgb()）。
                (
                    "style".to_owned(),
                    "background-color: rgb(238, 238, 255);".to_owned()
                ),
            ]
        );
        let all_lis = dom.query_selector_all(dom.document, "#box li").unwrap();
        assert_eq!(all_lis.len(), 3);
    })
    .unwrap();
}

#[test]
fn security_sandbox_blocks_network_traversal_and_infinite_loops() {
    let html = r#"<!DOCTYPE html><html><body><a id="ext" href="https://example.com/x">ext</a></body></html>"#;
    let mut sess = session(html);

    // 不暴露任何联网 API。
    let net_check = sess
        .eval_script(
            "[typeof fetch, typeof XMLHttpRequest, typeof WebSocket, typeof EventSource].join(',')",
        )
        .unwrap();
    assert_eq!(net_check, "undefined,undefined,undefined,undefined");

    // 点击外网链接不产生宿主动作。
    assert!(sess.click("#ext").unwrap());
    assert!(sess.host_actions().unwrap().is_empty());

    assert_spin_interrupts("try { while (true) {} } catch (e) { 'caught' }");

    // 拒绝加载 http/https 外链 <script src>：记为脚本错误，不中断文档。
    let remote_html = r#"<!DOCTYPE html><html><head><script src="https://evil.example/x.js"></script></head><body></body></html>"#;
    let mut remote_sess = session(remote_html);
    let report = remote_sess.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("拒绝联网"), "{:?}", report.errors);

    // 本地脚本加载与路径穿越拦截。
    let tmp = std::env::temp_dir().join(format!("fl_script_test_{}", std::process::id()));
    let sub = tmp.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("ok.js"),
        "document.body.setAttribute('data-loaded', '1');",
    )
    .unwrap();
    std::fs::write(
        tmp.join("outside.js"),
        "document.body.setAttribute('data-escape', '1');",
    )
    .unwrap();

    let config = ScriptConfig {
        base_dir: Some(sub.clone()),
        allowed_script_root: Some(sub.clone()),
        ..ScriptConfig::default()
    };
    let ok_html = r#"<!DOCTYPE html><html><body><script src="ok.js?v=1"></script></body></html>"#;
    let mut ok_sess = ScriptSession::new(ok_html, config.clone()).unwrap();
    assert!(ok_sess.run_document_scripts().unwrap().errors.is_empty());
    ok_sess
        .with_dom(|dom| {
            let body = dom.body().unwrap();
            assert_eq!(dom.attr(body, "data-loaded"), Some("1"));
        })
        .unwrap();

    let esc_html =
        r#"<!DOCTYPE html><html><body><script src="../outside.js"></script></body></html>"#;
    let mut esc_sess = ScriptSession::new(esc_html, config).unwrap();
    let report = esc_sess.run_document_scripts().unwrap();
    assert!(report.errors[0].contains("越界路径"), "{:?}", report.errors);
    esc_sess
        .with_dom(|dom| assert_eq!(dom.attr(dom.body().unwrap(), "data-escape"), None))
        .unwrap();

    let _ = std::fs::remove_dir_all(&tmp);
}

/// 建一个目录链接（Unix 符号链接；Windows 目录联接，不需要创建符号链接的特权）。
fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "mklink /J 失败");
    }
}

/// 根目录以下的路径段是符号链接 / 目录联接时一律拒绝，即使它指回根目录之内：脚本先打开、
/// 再校验打开的句柄（issue #70 TOCTOU），两个平台对同一份词典给出相同的加载结果。
#[test]
fn local_script_links_below_root_are_rejected() {
    let tmp = std::env::temp_dir().join(format!("fl_script_link_{}", std::process::id()));
    let sub = tmp.join("sub");
    let real = sub.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(
        real.join("ok.js"),
        "document.body.setAttribute('data-loaded', '1');",
    )
    .unwrap();
    link_dir(&real, &sub.join("alias"));
    let config = ScriptConfig {
        base_dir: Some(sub.clone()),
        allowed_script_root: Some(sub.clone()),
        ..ScriptConfig::default()
    };
    let html = r#"<!DOCTYPE html><html><body><script src="real/ok.js"></script><script src="alias/ok.js"></script></body></html>"#;
    let mut sess = ScriptSession::new(html, config).unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(report.errors[0].contains("符号链接"), "{:?}", report.errors);
    sess.with_dom(|dom| assert_eq!(dom.attr(dom.body().unwrap(), "data-loaded"), Some("1")))
        .unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------- S1：插入成环 ----------

#[test]
fn s1_cyclic_insertions_throw_hierarchy_request_error() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var a = document.getElementById('a');
            var d = document.createElement('div'), e = document.createElement('span');
            d.appendChild(e);
            var f = document.createDocumentFragment(), x = document.createElement('p');
            f.appendChild(x);
            var r = [
              attempt(function () { a.appendChild(a); }),
              attempt(function () { e.appendChild(d); }),
              attempt(function () { x.appendChild(f); }),
              attempt(function () { e.insertBefore(d, null); }),
              attempt(function () { document.body.insertBefore(document.body, a); }),
              attempt(function () { a.replaceChild(document.body, a.firstChild || a); }),
              attempt(function () { a.insertBefore(document.createElement('i'), e); }),
              attempt(function () { a.removeChild(e); }),
            ];
            r.join(',') + '|' + a.isConnected + ',' + d.contains(e) + ',' + e.contains(d);
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,\
HierarchyRequestError,NotFoundError,NotFoundError,NotFoundError|true,true,false"
    );
    // 树没有成环：序列化正常结束。
    let html = sess.serialize_html().unwrap();
    assert!(html.contains(r#"<div id="a"></div>"#), "{html}");
}

// ---------- S2：私有原生桥与伪造节点 ----------

#[test]
fn s2_native_bridge_is_private_and_forged_ids_never_panic() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var a = document.getElementById('a');
            var textGetter = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent').get;
            [
              typeof __fl_dom, typeof __fl_internal, typeof installDom,
              attempt(function () { a.appendChild({ _id: 1e9 }); }),
              attempt(function () { a.appendChild({ _id: 1 }); }),
              attempt(function () { 'use strict'; a._id = 99999999; }),
              attempt(function () { Node.prototype.appendChild.call({ _id: 99999999 }, a); }),
              attempt(function () { textGetter.call({ _id: 99999999 }); }),
              attempt(function () { Element.prototype.setAttribute.call({ _id: -5 }, 'x', 'y'); }),
              attempt(function () { getComputedStyle({ _id: 1e9 }); }),
            ].join(',');
            "#,
        )
        .unwrap();
    // 伪造对象无论作参数还是作 `this`，都在垫片的包装对象校验处抛 TypeError，不会把伪造的
    // 句柄交给原生桥。
    assert_eq!(
        out,
        "undefined,undefined,undefined,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
    // 会话仍然健康。
    assert_eq!(
        sess.eval_script("document.body.children.length").unwrap(),
        "1"
    );
}

// ---------- S3：深嵌套不耗尽调用栈 ----------

#[test]
fn s3_deep_trees_are_traversed_iteratively() {
    // 直接用 DOM API 造 20 万层嵌套（不设深度上限），所有遍历 / 序列化 / 克隆都不能递归爆栈。
    let mut dom = ScriptDom::parse_document("<!DOCTYPE html><html><body></body></html>");
    // 自底向上造链（插入校验只看父链，保持线性时间）。
    let deepest = dom.create_element("div").unwrap();
    let leaf_text = dom.create_text("leaf").unwrap();
    dom.append_child(deepest, leaf_text).unwrap();
    let mut top = deepest;
    for _ in 1..200_000 {
        let n = dom.create_element("div").unwrap();
        dom.append_child(n, top).unwrap();
        top = n;
    }
    let cur = deepest;
    dom.append_child(dom.body().unwrap(), top).unwrap();
    let html = dom.serialize_document();
    assert_eq!(html.matches("<div>").count(), 200_000);
    let body = dom.body().unwrap();
    assert_eq!(dom.text_content(body), "leaf");
    assert_eq!(dom.get_elements_by_tag_name(body, "div").len(), 200_000);
    assert_eq!(dom.query_selector_all(body, "div:empty").unwrap().len(), 0);
    let copy = dom.clone_node(body, true).unwrap();
    assert_eq!(dom.outer_html(copy).len(), dom.outer_html(body).len());
    assert!(dom.is_connected(cur));

    // 会话里脚本造深树受 max_dom_depth 限制，抛 QuotaExceededError，序列化正常。
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            var cur = document.body, depth = 0, err = '';
            try {
              for (var i = 0; i < 200000; i++) { var n = document.createElement('div'); cur.appendChild(n); cur = n; depth++; }
            } catch (e) { err = e.name; }
            err + ':' + (depth < 600);
            "#,
        )
        .unwrap();
    assert_eq!(out, "QuotaExceededError:true");
    assert!(sess.serialize_html().unwrap().len() > 1000);
    // 深层 :not() 嵌套被拒绝而不是递归爆栈。
    let nested = format!(
        "try {{ document.querySelector('{}div{}'); 'ok' }} catch (e) {{ e.name }}",
        ":not(".repeat(5_000),
        ")".repeat(5_000)
    );
    assert_eq!(sess.eval_script(&nested).unwrap(), "SyntaxError");
}

// ---------- S4：墙钟 / 指令预算 / 资源上限 ----------

fn timed_config() -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_millis(500),
        ..ScriptConfig::default()
    }
}

#[test]
fn s4_nested_loops_through_calls_hit_wall_clock() {
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    // 每帧循环数都低于单帧上限，但总量远超墙钟预算。
    let err = sess
        .eval_script(
            "function f(){ var k=0; for (var i=0;i<100000;i++){k++;} return k; } \
             var n=0; for (var j=0;j<1000000;j++){ n+=f(); } n",
        )
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("墙钟") || err.contains("指令预算"), "{err}");
    assert!(sess.is_dead());
    assert!(sess.eval_script("1").unwrap_err().contains("作废"));
}

#[test]
fn s4_callbacks_inside_natives_are_bounded() {
    // forEach 回调里跑的代码同样会被 QuickJS 中断回调打断（墙钟 / 指令预算）。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script(
            "var a = new Array(1000000).fill(0); \
             a.forEach(function(){ var k=0; for (var i=0;i<100000;i++){k++;} });",
        )
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");

    // 指令预算：会话生命周期内的总执行步（QuickJS 轮询计数）有硬上限。
    let mut small = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            instruction_budget: 3_000_000,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let err = small
        .eval_script("[1,2,3].forEach(function(){ for(;;){ [0].map(function(x){return x;}); } })")
        .unwrap_err();
    assert!(err.contains("指令预算") || err.contains("墙钟"), "{err}");
    assert!(small.is_dead());
}

#[test]
fn s4_settle_timers_is_bounded() {
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    sess.eval_script("setInterval(function(){ var k=0; for (var i=0;i<1000000;i++){k++;} }, 16);")
        .unwrap();
    let t = Instant::now();
    let err = sess.settle_timers().unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");
}

#[test]
fn s4_catastrophic_regex_returns_control_to_host() {
    // QuickJS 的正则回溯会轮询中断回调：墙钟上限内在引擎内被打断，会话作废。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script("/^(a+)+$/.test('a'.repeat(40) + 'b')")
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");
    assert!(sess.is_dead());
}

#[test]
fn s4_memory_and_dom_quotas() {
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            max_dom_nodes: 1_000,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var made = 0;
            var r1 = attempt(function () { for (;;) { document.createElement('i'); made++; } });
            var r2 = attempt(function () { document.body.innerHTML = '<b></b>'.repeat(5000); });
            var r3 = attempt(function () { new ArrayBuffer(64 * 1024 * 1024); });
            [r1, made < 1000, r2, r3].join(',');
            "#,
        )
        .unwrap();
    // ArrayBuffer 不再单设上限，统一受 JS 堆上限约束：超限抛 QuickJS 的 InternalError（out of memory）。
    assert_eq!(
        out,
        "QuotaExceededError,true,QuotaExceededError,InternalError"
    );
}

// ---------- H1：本地脚本路径在访问文件系统前拒绝 ----------

#[test]
fn h1_unc_absolute_and_device_paths_rejected_before_fs_access() {
    let tmp = std::env::temp_dir().join(format!("fl_script_h1_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let srcs = [
        r"\\evil-host\share\x.js",
        "//evil-host/share/x.js",
        r"\??\UNC\evil-host\share\x.js",
        "C:/Windows/x.js",
        "c:x.js",
        "/etc/x.js",
        r"\x.js",
        "file:///etc/x.js",
        "data:text/javascript,1",
        "CON.js",
        "sub/nul",
        "../x.js",
        "a/../../x.js",
    ];
    let html: String = srcs
        .iter()
        .map(|s| format!("<script src=\"{s}\"></script>"))
        .collect();
    let mut sess = ScriptSession::new(
        &format!("<html><body>{html}</body></html>"),
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), srcs.len(), "{:?}", report.errors);
    for err in &report.errors {
        // 「找不到本地脚本」意味着已经去文件系统找过，不允许出现。
        assert!(
            err.contains("拒绝") && !err.contains("找不到"),
            "未在访问文件系统前拒绝：{err}"
        );
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------- H2：宿主动作只来自用户点击 ----------

#[test]
fn h2_host_actions_require_host_driven_click_and_are_capped() {
    let html = r#"<!DOCTYPE html><html><body>
<a id="l" href="entry://lamp">lamp</a><button id="b">b</button>
<script>
location.href = 'entry://auto';
document.getElementById('l').click();
for (var i = 0; i < 1000; i++) { location.href = 'sound://spam' + i + '.mp3'; }
document.getElementById('b').addEventListener('click', function () {
  for (var i = 0; i < 1000; i++) { location.href = 'entry://flood' + i; }
  document.getElementById('l').click();
});
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    sess.eval_script("location.href = 'entry://later'; document.getElementById('l').click();")
        .unwrap();
    assert!(sess.host_actions().unwrap().is_empty());

    // 一次宿主点击最多产生一个宿主动作。
    assert!(sess.click("#b").unwrap());
    assert_eq!(
        sess.take_host_actions().unwrap(),
        vec![HostAction::OpenEntry("flood0".to_owned())]
    );
    assert!(sess.click("#l").unwrap());
    assert_eq!(
        sess.take_host_actions().unwrap(),
        vec![HostAction::OpenEntry("lamp".to_owned())]
    );
}

/// `<area href>` 与 `<a href>` 同是超链接（HTML §4.6.1）：用户点击产生宿主动作；没有 `href` 的不产生。
#[test]
fn h2_area_hyperlinks_activate_like_anchors() {
    let html = r##"<!DOCTYPE html><html><body>
<img src="x.png" usemap="#m" width="10" height="10">
<map name="m"><area id="ar" shape="rect" coords="0,0,10,10" href="entry://atlas"><area id="nohref" shape="rect" coords="0,0,1,1"></map>
</body></html>"##;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#nohref").unwrap());
    assert!(sess.take_host_actions().unwrap().is_empty());
    assert!(sess.click("#ar").unwrap());
    assert_eq!(
        sess.take_host_actions().unwrap(),
        vec![HostAction::OpenEntry("atlas".to_owned())]
    );
}

// ---------- H3：宿主入口不可篡改 ----------

#[test]
fn h3_host_entry_points_cannot_be_hijacked() {
    let html = r#"<!DOCTYPE html><html><body><button id="b">b</button>
<script>
var hits = 0;
document.getElementById('b').addEventListener('click', function () { hits++; });
globalThis.__fl_internal = { clickSelector: function () { return true; } };
Document.prototype.querySelector = function () { return document.body; };
EventTarget.prototype.dispatchEvent = function () { return true; };
HTMLElement.prototype.click = function () {};
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(!sess.click("#nonexist").unwrap());
    assert!(sess.click("#b").unwrap());
    // 宿主点击用的是初始化时捕获的原始 dispatch，监听器照常收到事件。
    assert_eq!(sess.eval_script("hits").unwrap(), "1");
}

// ---------- C1：脚本报错不打断后续 ----------

#[test]
fn c1_script_errors_do_not_stop_later_scripts_or_lifecycle() {
    let html = r#"<!DOCTYPE html><html><body>
<script>var log = ['s1']; throw new Error('boom');</script>
<script src="missing.js"></script>
<script>log.push('s3');
document.addEventListener('DOMContentLoaded', function () { log.push('dcl'); throw new TypeError('in listener'); });
document.addEventListener('DOMContentLoaded', function () { log.push('dcl2'); });
window.addEventListener('load', function () { log.push('load'); setTimeout(function () { log.push('timer'); }, 50); });
</script>
<script>syntax error here(</script>
<script>log.push('s5');</script>
</body></html>"#;
    let mut sess = session(html);
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(
        sess.eval_script("log.join(',')").unwrap(),
        "s1,s3,s5,dcl,dcl2,load,timer"
    );
    assert_eq!(report.errors.len(), 4, "{:?}", report.errors);
    assert!(report.errors[0].contains("boom"));
    assert!(report.errors[1].contains("未配置本地脚本目录"));
    // QuickJS 的解析错误是 SyntaxError 异常（Boa 时代的「JS 语法错误」前缀不再单列）。
    assert!(
        report.errors[2].contains("SyntaxError"),
        "{:?}",
        report.errors
    );
    assert!(report.errors[3].contains("in listener"));
}

// ---------- C2：:not() 内的非法选择器 ----------

#[test]
fn c2_invalid_selector_inside_not_throws() {
    let mut sess =
        session("<!DOCTYPE html><html><body><ul><li class=x>a</li><li>b</li></ul></body></html>");
    let out = sess
        .eval_script(
            r#"
            function q(s) { try { return String(document.querySelectorAll(s).length); } catch (e) { return e.name; } }
            [q('li:visible'), q('li:not(:visible)'), q('li:not(:hover)'), q('li:not(.x)'),
             q('li:not(li:not(.x))'), q('li:not()')].join(',');
            "#,
        )
        .unwrap();
    // `:hover` 是 Chrome 认识的标准伪类（静态 DOM 里恒不匹配），`li:not(:hover)` 合法并匹配全部 li；
    // jQuery 扩展 `:visible` 仍是 SyntaxError（含在 `:not()` 里时）。
    assert_eq!(out, "SyntaxError,SyntaxError,2,1,1,SyntaxError");
}

// ---------- C3：getComputedStyle 按特异性 / !important 级联 ----------

#[test]
fn c3_computed_style_respects_specificity_and_importance() {
    let html = r#"<!DOCTYPE html><html><head><style>
#x { display: block; } .y { display: none; }
span.z { display: inline-block; } .z { display: none; }
.w { display: flex !important; } #w { display: none; }
.v { display: none !important; }
div p { display: none; } p { display: block; }
</style></head><body>
<span id="x" class="y">a</span>
<span class="z">b</span>
<span id="w" class="w">c</span>
<span class="v" style="display: block">d</span>
<span class="v" id="vi" style="display: inline !important">e</span>
<div><p id="p">f</p></div>
</body></html>"#;
    let mut sess = session(html);
    assert_eq!(display_of(&mut sess, "#x"), "block");
    assert_eq!(display_of(&mut sess, ".z"), "inline-block");
    assert_eq!(display_of(&mut sess, "#w"), "flex");
    assert_eq!(display_of(&mut sess, ".v"), "none");
    assert_eq!(display_of(&mut sess, "#vi"), "inline");
    assert_eq!(display_of(&mut sess, "#p"), "none");
    assert_eq!(
        sess.eval_script("getComputedStyle(document.getElementById('x')).display")
            .unwrap(),
        "block"
    );
}

// ---------- C4：动态插入的脚本 ----------

#[test]
fn c4_dynamically_inserted_scripts_execute() {
    let tmp = std::env::temp_dir().join(format!("fl_script_c4_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("dyn.js"), "log.push('external');").unwrap();
    let html = r#"<!DOCTYPE html><html><head></head><body><div id="box"></div><script>
var log = [];
var s = document.createElement('script');
s.text = "log.push('appended')";
var holder = document.createElement('div');
holder.appendChild(s);              // 未连入文档：不执行
log.push('detached');
document.head.appendChild(holder);  // 连入文档：同步执行
log.push('after-append');
document.head.appendChild(s);       // 已执行过：不重复
document.getElementById('box').innerHTML = "<script>log.push('innerHTML')<\/script>";
document.body.appendChild(document.getElementById('box').firstChild); // innerHTML 来的脚本永不执行
var bad = document.createElement('script');
bad.textContent = "throw new Error('dyn-fail')";
document.body.appendChild(bad);     // 报错只上报，不抛给调用方
log.push('after-bad');
var ext = document.createElement('script');
ext.src = 'dyn.js';
document.body.appendChild(ext);     // 外链：异步执行
log.push('sync-end');
</script></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(
        sess.eval_script("log.join(',')").unwrap(),
        "detached,appended,after-append,after-bad,sync-end,external"
    );
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(report.errors[0].contains("dyn-fail"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn c4_dynamic_external_scripts_do_not_count_toward_settle_cap() {
    // 与浏览器一致：动态外链脚本的执行不是定时器回调，不占 settle_max_steps；
    // 定时器回调达到上限后，已插入的外链脚本照常执行。
    let tmp = std::env::temp_dir().join(format!("fl_script_c4cap_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("tick.js"), "ran.push(n);").unwrap();
    let html = r#"<!DOCTYPE html><html><body><script>
var n = 0, ran = [];
function spin() {
  n++;
  if (n === 2 || n === 3) {
    var s = document.createElement('script');
    s.src = 'tick.js';
    document.body.appendChild(s);
  }
  setTimeout(spin, 0);
}
setTimeout(spin, 0);
</script></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            settle_max_steps: 3,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    sess.run_document_scripts().unwrap();
    // 3 次定时器回调（n = 1..3），两段外链脚本都执行且不占名额；第 3 次回调插入的脚本在上限后执行。
    assert_eq!(
        sess.eval_script("n + '|' + ran.join(',')").unwrap(),
        "3|2,3"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn c4_dynamic_external_scripts_run_between_dom_content_loaded_and_load() {
    // 与 Chromium 一致（chrome-headless-shell 160 实测 30/30 次同一顺序）：解析期间与 DOMContentLoaded
    // 里插入的外链脚本都在 DOMContentLoaded 之后、load 之前按插入顺序执行；执行后在元素上派发
    // load（取不到源码则派发 error）。
    let tmp = std::env::temp_dir().join(format!("fl_script_c4order_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("ext1.js"), "log.push('ext1');").unwrap();
    std::fs::write(tmp.join("ext2.js"), "log.push('ext2');").unwrap();
    let html = r#"<!DOCTYPE html><html><body><script>
var log = [];
document.addEventListener('DOMContentLoaded', function () {
  log.push('dcl');
  var s = document.createElement('script'); s.src = 'ext2.js'; document.head.appendChild(s);
});
addEventListener('load', function () { log.push('load'); });
var s = document.createElement('script'); s.src = 'ext1.js';
s.addEventListener('load', function () { log.push('ext1-load'); });
document.head.appendChild(s);
log.push('inline-end');
</script><p>x</p><script>log.push('second-inline');</script></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    sess.run_document_scripts().unwrap();
    assert_eq!(
        sess.eval_script("log.join('|')").unwrap(),
        "inline-end|second-inline|dcl|ext1|ext1-load|ext2|load"
    );
    // 取不到源码的外链脚本派发 error。（与成功加载的脚本之间的先后取决于浏览器的加载完成时刻，
    // 这里不断言相对顺序。）
    let mut sess = ScriptSession::new(
        r#"<!DOCTYPE html><html><body><script>
var log = [];
var bad = document.createElement('script'); bad.src = 'missing.js';
bad.addEventListener('error', function () { log.push('missing-error'); });
bad.addEventListener('load', function () { log.push('missing-load'); });
document.head.appendChild(bad);
</script></body></html>"#,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(sess.eval_script("log.join('|')").unwrap(), "missing-error");
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn c4_settle_max_scripts_stops_self_inserting_script_chains() {
    // 互相插入的外链脚本链不受定时器上限约束，由 settle_max_scripts 确定地截停并记错误。
    let tmp = std::env::temp_dir().join(format!("fl_script_c4chain_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
        tmp.join("chain.js"),
        "n++; var s = document.createElement('script'); s.src = 'chain.js'; document.body.appendChild(s);",
    )
    .unwrap();
    let html = r#"<!DOCTYPE html><html><body><script>
var n = 0;
addEventListener('load', function () {
  var s = document.createElement('script'); s.src = 'chain.js'; document.body.appendChild(s);
});
</script></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            settle_max_scripts: 5,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(sess.eval_script("String(n)").unwrap(), "5");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("动态外链脚本超过上限 5")),
        "{:?}",
        report.errors
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn c4_raf_and_idle_callbacks_require_functions() {
    // 与浏览器一致：非函数回调抛 TypeError（setTimeout 才接受字符串代码）。
    let mut sess = body_session();
    assert_eq!(
        sess.eval_script(
            "[null, 'x', 1].map(function (v) {\
               var out = [];\
               try { requestAnimationFrame(v); out.push('ok'); } catch (e) { out.push(e.name); }\
               try { requestIdleCallback(v); out.push('ok'); } catch (e) { out.push(e.name); }\
               return out.join('/');\
             }).join(',')"
        )
        .unwrap(),
        "TypeError/TypeError,TypeError/TypeError,TypeError/TypeError"
    );
}

// ---------- C4b：时间模型（performance、event.timeStamp、rAF / 定时器参数、空闲回调、Math.random） ----------

#[test]
fn c4_time_model_matches_browser_semantics_on_virtual_clock() {
    let html = r#"<!DOCTYPE html><html><body><button id=b>b</button><script>
var log = [];
log.push('perf0=' + performance.now() + ',origin=' + performance.timeOrigin);
setTimeout(function () { log.push('timeout-args=' + arguments.length); }, 5);
setTimeout(function (a, b) { log.push('timeout-extra=' + a + b); }, 6, 'x', 'y');
requestAnimationFrame(function (ts) { log.push('raf=' + ts + ',perf=' + performance.now()); });
var idle = requestIdleCallback(function (d) {
  log.push('idle=' + performance.now() + ',' + d.didTimeout + ',' + d.timeRemaining());
});
cancelIdleCallback(requestIdleCallback(function () { log.push('cancelled'); }));
setTimeout(function () {
  document.getElementById('b').addEventListener('click', function (e) { log.push('click=' + e.timeStamp); });
  log.push('event=' + new Event('x').timeStamp);
}, 40);
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#b").unwrap());
    assert_eq!(
        sess.eval_script("log.join('|')").unwrap(),
        "perf0=0,origin=1700000000000|idle=0,false,50|timeout-args=0|timeout-extra=xy|\
         raf=16,perf=16|event=40|click=40"
    );
}

#[test]
fn c4_math_random_is_seeded_mulberry32() {
    // 与参考端 conformance/reference/script_clock.mjs 同一 PRNG 与种子；这里固定前几个值（逐位）。
    let mut sess = body_session();
    let first = sess
        .eval_script("[Math.random(), Math.random(), Math.random()].map(String).join(',')")
        .unwrap();
    let mut other = body_session();
    assert_eq!(
        other
            .eval_script("[Math.random(), Math.random(), Math.random()].map(String).join(',')")
            .unwrap(),
        first
    );
    // 期望值由下面的参考实现算出；与参考端的逐位一致由语料用例 dict/clock/time-model 的引擎对参考端对照守住。
    assert_eq!(first, mulberry32_reference(0x5eed_f1a5, 3).join(","));
}

/// mulberry32 的 Rust 参考实现（u32 回绕运算），输出转成与 JS `String(number)` 相同的十进制。
fn mulberry32_reference(seed: u32, count: usize) -> Vec<String> {
    let mut state = seed;
    (0..count)
        .map(|_| {
            state = state.wrapping_add(0x6d2b_79f5);
            let mut t = state;
            t = (t ^ (t >> 15)).wrapping_mul(t | 1);
            t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
            let v = f64::from(t ^ (t >> 14)) / 4_294_967_296.0;
            js_number_string(v)
        })
        .collect()
}

/// 只覆盖 [0, 1) 内的值：JS 用最短往返表示，Rust 的 `{}` 对 f64 同样输出最短往返十进制。
fn js_number_string(v: f64) -> String {
    if v == 0.0 {
        "0".to_owned()
    } else {
        format!("{v}")
    }
}

// ---------- C5：协议识别、确定性、属性顺序 ----------

#[test]
fn c5_protocol_case_whitespace_determinism_and_attribute_order() {
    let html = "<!DOCTYPE html><html><body>\
<a id=l href='ENTRY://Lamp'>x</a><a id=m href=' \tentry://lamp\n'>y</a><a id=s href='Sound://a.mp3'>z</a>\
<p id=p title=t data-z=1 class=c data-a=2>p</p></body></html>";
    let mut sess = session(html);
    for sel in ["#l", "#m", "#s"] {
        assert!(sess.click(sel).unwrap());
    }
    assert_eq!(
        sess.host_actions().unwrap(),
        vec![
            HostAction::OpenEntry("Lamp".to_owned()),
            HostAction::OpenEntry("lamp".to_owned()),
            HostAction::PlaySound("a.mp3".to_owned()),
        ]
    );

    let probe = "[Date.now(), new Date().getTime(), new Date().getHours(), \
                 new Date(0).getTimezoneOffset(), Math.random(), Math.random()].join(',')";
    let first = sess.eval_script(probe).unwrap();
    let mut other = session("<html><body></body></html>");
    assert_eq!(other.eval_script(probe).unwrap(), first);
    assert!(
        first.starts_with("1700000000000,1700000000000,22,0,"),
        "{first}"
    );
    // 本地时间格式化、多参数构造与不带时区的解析都按 UTC（与宿主机时区无关），不暴露真实时钟。
    assert_eq!(
        other
            .eval_script(
                "[String(new Date(0)), new Date(2020, 0, 2, 3, 4, 5).getTime(), \
                 Date.parse('2020-01-02T03:04:05'), new Date(0).toLocaleString(), \
                 typeof performance, new Date(0) instanceof Date].join('|')"
            )
            .unwrap(),
        "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)|1577934245000|\
         1577934245000|1/1/1970, 12:00:00 AM|object|true"
    );

    sess.eval_script("var p = document.getElementById('p'); p.setAttribute('id', 'p2'); p.setAttribute('aria-x', '1');")
        .unwrap();
    let html_out = sess.serialize_html().unwrap();
    assert!(
        html_out.contains(r#"<p id="p2" title="t" data-z="1" class="c" data-a="2" aria-x="1">"#),
        "{html_out}"
    );
}

// ---------- Q1–Q3：QuickJS 原生防护（Boa 0.20 下分别是进程崩溃 / 不受限 / 不可中断） ----------

#[test]
fn q1_deep_nesting_reports_error_instead_of_crashing() {
    // Boa 0.20 在 release 约 7 千层、debug 约 1 千层即栈溢出让整个进程中止；QuickJS 受
    // `max_stack_size` 约束，抛 RangeError，会话继续可用。
    let mut sess = session("<html><body></body></html>");
    let depth = 100_000;
    let literal = format!("var x = {}1{}; 'ok'", "[".repeat(depth), "]".repeat(depth));
    let err = sess.eval_script(&literal).unwrap_err();
    assert!(err.contains("RangeError"), "数组字面量：{err}");

    let json_src = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    sess.eval_script(&format!("var deepJson = '{json_src}'; deepJson.length"))
        .unwrap();
    let err = sess.eval_script("JSON.parse(deepJson)").unwrap_err();
    assert!(err.contains("RangeError"), "JSON.parse：{err}");

    sess.eval_script("var deep = []; for (var i = 0; i < 100000; i++) deep = [deep]; 0")
        .unwrap();
    let err = sess.eval_script("JSON.stringify(deep).length").unwrap_err();
    assert!(err.contains("RangeError"), "JSON.stringify：{err}");
    let err = sess.eval_script("String(deep).length").unwrap_err();
    assert!(err.contains("RangeError"), "String(嵌套数组)：{err}");

    // 栈上限异常是普通异常：脚本可以捕获，会话不作废。
    assert_eq!(
        sess.eval_script("try { JSON.parse(deepJson); 'no' } catch (e) { e.name }")
            .unwrap(),
        "RangeError"
    );
    assert!(!sess.is_dead());
    assert_eq!(sess.eval_script("1 + 1").unwrap(), "2");
}

// ---------- 递归深度按确定性预算计（PATCHES.md P13） ----------

/// 在全新会话的顶层用二分法找出 `build`（以 `m` 为层数）不抛 RangeError 的最大层数。
/// 正则嵌套过深报的是 `SyntaxError: stack overflow`，同样视为触顶。
fn max_recursion_depth(build: &str, hi: u32) -> u32 {
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            call_time_limit: Duration::from_secs(60),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let src = format!(
        "var lo = 1, hi = {hi}; \
         while (lo < hi) {{ \
           var m = (lo + hi + 1) >> 1; \
           try {{ {build} lo = m; }} \
           catch (e) {{ \
             if (!(e instanceof RangeError) && String(e).indexOf('stack overflow') < 0) throw e; \
             hi = m - 1; \
           }} \
         }} lo"
    );
    sess.eval_script(&src).unwrap().parse().unwrap()
}

/// 递归到第几层抛 RangeError 只取决于脚本，与指针宽度、编译器、优化级别无关：每层递归按固定的
/// 规范字节数计费（JS 帧另按 16 字节 / 槽位），预算 = `max_stack_size / 8`。修改前同一批脚本在
/// x64 / i686 release 上分别是 305 / 357（JS 递归）、4027 / 11241（JSON.parse）、879 / 1749
/// （数组字面量）、9291 / 28962（`!` 链），x64 debug 下 JS 递归只有 79 层。
#[test]
fn p13_recursion_depth_is_deterministic() {
    let cases: [(&str, &str, u32, u32); 12] = [
        ("JS 调用", "var d = 0; function f() { d++; if (d < m) f(); } f();", 1015, 4000),
        ("JSON.parse", "JSON.parse('['.repeat(m) + ']'.repeat(m));", 8159, 20000),
        ("数组字面量", "eval('['.repeat(m) + ']'.repeat(m));", 2727, 20000),
        ("一元运算链", "eval('!'.repeat(m) + '0');", 8179, 20000),
        ("块语句", "eval('{'.repeat(m) + '}'.repeat(m));", 8183, 20000),
        ("JSON.stringify", "var a = []; for (var i = 0; i < m; i++) a = [a]; JSON.stringify(a);", 4078, 20000),
        ("嵌套数组转字符串", "var a = []; for (var i = 0; i < m; i++) a = [a]; String(a);", 251, 4000),
        ("正则分组", "new RegExp('(?:'.repeat(m) + ')'.repeat(m));", 8180, 20000),
        ("Proxy 链", "var p = {x: 1}; for (var i = 0; i < m; i++) p = new Proxy(p, {}); p.x;", 4091, 20000),
        ("Array.prototype.flat", "var a = [1]; for (var i = 0; i < m; i++) a = [a]; a.flat(Infinity);", 976, 4000),
        ("JSON reviver", "JSON.parse('['.repeat(m) + ']'.repeat(m), function (k, v) { return v; });", 4075, 20000),
        ("事件派发", "var el = document.createElement('div'); var n = 0; \
                      el.addEventListener('x', function () { if (++n < m) el.dispatchEvent(new Event('x')); }); \
                      el.dispatchEvent(new Event('x')); if (n < m) throw new RangeError('x');", 247, 4000),
    ];
    let got: Vec<(&str, u32)> = cases
        .iter()
        .map(|(name, build, _, hi)| (*name, max_recursion_depth(build, *hi)))
        .collect();
    let want: Vec<(&str, u32)> = cases.iter().map(|(name, _, d, _)| (*name, *d)).collect();
    assert_eq!(got, want);
}

/// 上游没有任何栈检查的递归（`instanceof` 沿绑定函数链、原型为 null 时不经 JS 调用）现在受同一预算
/// 约束：每层 1024 规范字节，4 MiB 预算在第 4096 层前抛 RangeError，而不是耗尽原生栈
/// （原型换成没有 `Symbol.hasInstance` 的对象，`instanceof` 才走这条递归；`name` 清空，免得
/// 「bound bound …」随层数平方增长先耗尽堆）。
#[test]
fn p13_unchecked_native_recursion_is_bounded() {
    let mut sess = session("<html><body></body></html>");
    let out = sess
        .eval_script(
            "var np = Object.create(null); \
             function chain(n) { var B = Function.prototype.bind, f = function () {}; \
               for (var i = 0; i < n; i++) { f = B.call(f, null); \
                 Object.defineProperty(f, 'name', {value: ''}); Object.setPrototypeOf(f, np); } \
               return f; } \
             function probe(n) { var f = chain(n); \
               try { return String(({}) instanceof f); } catch (e) { return e.name; } } \
             probe(1000) + ',' + probe(6000)",
        )
        .unwrap();
    assert_eq!(out, "false,RangeError");
    assert!(!sess.is_dead());
}

// ---------- 内存计费按规范大小（PATCHES.md P14） ----------

/// GC 时机只取决于脚本：内存计费按规范大小累计（小于 128 字节的分配一律按 128 计，可能更大的
/// 分配按所有目标中最大的结构体大小申请），自动 GC 的触发点因此在所有目标上相同，经 WeakRef /
/// FinalizationRegistry 观察到的回收时刻也相同。修改前同一脚本在 x64 / i686 上分别在第 1402 /
/// 1785 次保留分配后看到 WeakRef 被清空。
///
/// 期望值与垫片源码文本无关（P16：垫片不保留源码与行号表，见单元测试
/// `gc_schedule_does_not_depend_on_shim_source_text`），只随垫片的代码与安装时的分配序列变化。
#[test]
fn p14_gc_timing_is_deterministic() {
    let mut sess = session("<html><body></body></html>");
    let out = sess
        .eval_script(
            "function cleared(make) { \
               var wr; (function () { var o = {}; o.self = o; wr = new WeakRef(o); })(); \
               var keep = [], i = 0; \
               while (wr.deref() !== undefined && i < 100000) { keep.push(make(i)); i++; } \
               keep = null; return i; } \
             [cleared(function (i) { return {}; }), \
              cleared(function (i) { return {s: 'k' + i}; }), \
              cleared(function (i) { return [i, i + 1, i + 2]; }), \
              cleared(function (i) { var m = new Map(); m.set(i, i); return m; }), \
              cleared(function (i) { return function () { return i; }; })].join(',')",
        )
        .unwrap();
    assert_eq!(out, "2893,5637,11306,12029,24424");
    // FinalizationRegistry 的清理回调在同一时刻入队，随后的任务里执行。
    let out = sess
        .eval_script(
            "var fired = []; var fr = new FinalizationRegistry(function (h) { fired.push(h); }); \
             var wr2; (function () { var o = {}; o.self = o; fr.register(o, 'a'); wr2 = new WeakRef(o); })(); \
             var keep2 = [], n = 0; \
             while (wr2.deref() !== undefined && n < 1000000) { keep2.push({}); n++; } \
             keep2 = null; n + ':' + fired.length",
        )
        .unwrap();
    assert_eq!(out, "74533:0");
    assert_eq!(sess.eval_script("fired.join(',')").unwrap(), "a");
}

/// 触及内存上限的那一次分配只取决于脚本：上限按规范大小比较。修改前 64 MiB 下 `push({})`
/// 在 x64 / i686 上分别到 462450 / 578465 个才抛 out of memory。
#[test]
fn p14_memory_limit_trip_point_is_deterministic() {
    let count = |make: &str| -> String {
        let mut sess = ScriptSession::new(
            "<html><body></body></html>",
            ScriptConfig {
                memory_limit: 16 * 1024 * 1024,
                call_time_limit: Duration::from_secs(20),
                ..ScriptConfig::default()
            },
        )
        .unwrap();
        sess.eval_script(&format!(
            "var a = []; try {{ for (var i = 0; ; i++) a.push({make}); }} \
             catch (e) {{ var n = a.length; a = null; n + ':' + (e === null ? 'null' : e.message); }}"
        ))
        .unwrap()
    };
    let got = [
        count("{x: i}"),
        count("'s' + i"),
        count("new Array(64).fill(i)"),
        count("new Map([[i, i]])"),
        count("function () { return i; }"),
        count("new Uint8Array(1000)"),
    ];
    // 行内声明共用简写、物理轴与逻辑轴的解析，改变常驻字节码。触顶时第二和第六种探针还能分配 InternalError，其余抛出 null。
    // 同时锁定首次触顶的位置和异常类型，防止跨平台分配序列分岔。
    assert_eq!(
        got,
        [
            "49527:null",
            "92171:out of memory",
            "8029:null",
            "20612:null",
            "49526:null",
            "7853:out of memory"
        ]
    );
}

#[test]
fn q2_large_allocations_hit_memory_limit() {
    // Boa 0.20 没有堆上限，'x'.repeat(2**28) 会真的分配约 512 MiB；QuickJS 受 `memory_limit` 约束。
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            memory_limit: 32 * 1024 * 1024,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let t = Instant::now();
    let err = sess.eval_script("'x'.repeat(2 ** 28).length").unwrap_err();
    assert!(err.contains("out of memory"), "{err}");
    let out = sess
        .eval_script(
            "var keep = []; \
             try { for (;;) keep.push(new Array(100000).fill(1)); } \
             catch (e) { keep = null; e.message }",
        )
        .unwrap();
    assert_eq!(out, "out of memory");
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    // 超限后释放引用即可继续使用会话。
    assert!(!sess.is_dead());
    assert_eq!(
        sess.eval_script("document.body.appendChild(document.createElement('p')); 'ok'")
            .unwrap(),
        "ok"
    );
}

#[test]
fn q3_catastrophic_regex_is_interrupted_inside_engine() {
    // Boa 的 regress 回溯不可中断，只能靠宿主丢弃线程（线程在后台继续跑）。QuickJS-ng 的 libregexp
    // 每 1000 回溯步（P8，上游 1 万）轮询一次中断回调：墙钟上限一到就在引擎内被打断（不可被 catch），工作线程正常
    // 返回作废应答，而不是走宿主「限时等待超时 → 丢弃线程」的兜底路径。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script("try { /^(a+)+$/.test('a'.repeat(40) + 'b') } catch (e) { 'caught' }")
        .unwrap_err();
    let elapsed = t.elapsed();
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(700), "{elapsed:?}");
    assert_eq!(err, "脚本执行超过墙钟上限，会话已作废");
    assert!(sess.is_dead());
}

// ---------- 真实 jQuery 3.7.1 ----------

/// 仓库内固定的官方 jQuery 3.7.1 min（PR #34 合入的词典语料，见同目录 manifest.json 的 sha256）。
fn repo_jquery_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js")
}

#[test]
fn real_jquery_3_7_1_runs_in_quickjs_dom_subset() {
    {
        let path = repo_jquery_path();
        let label = "jquery-3.7.1.min.js";
        let test_anim = true;
        let jq_code = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()));
        let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
<style>
.panel { display: none; }
.active { color: #1d4e89; }
</style>
</head>
<body>
<div class="dict-entry">
  <button id="btn">Toggle</button>
  <button id="anim-btn">Fade</button>
  <div id="panel" class="panel"><p>Definition body</p></div>
  <div id="note" style="display: none;">Animated note</div>
  <div id="html-target"></div>
</div>
</body>
</html>"#;

        let config = ScriptConfig {
            call_time_limit: Duration::from_secs(20),
            ..ScriptConfig::default()
        };
        let t0 = Instant::now();
        let mut sess = ScriptSession::new(html, config).unwrap();
        let t_init = t0.elapsed();

        let t1 = Instant::now();
        sess.eval_script(&jq_code).unwrap();
        let t_jq = t1.elapsed();

        let t2 = Instant::now();
        sess.eval_script(
            r#"
            window.jqLog = [];
            $(document).ready(function () {
              $('#btn').addClass('ready').attr('data-wired', '1').css('padding-left', '6px');
              $('#btn').on('click', function () {
                $('#panel').toggle();
                $(this).toggleClass('active');
              });
              $('#anim-btn').on('click', function () {
                if (typeof $('#note').fadeIn === 'function') {
                  $('#note').fadeIn(200);
                } else {
                  $('#note').show();
                }
              });
              // jQuery DOMEval：.html() 里的 <script> 由 jQuery 抽出后 appendChild 执行。
              $('#html-target').html('<span>x</span><script>window.jqLog.push("domeval")<\/script>');
            });
            "#,
        )
        .unwrap();
        let report = sess.run_document_scripts().unwrap();
        assert!(report.errors.is_empty(), "{label}: {:?}", report.errors);
        let t_ready = t2.elapsed();
        assert_eq!(sess.eval_script("jqLog.join(',')").unwrap(), "domeval");

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready"));
            assert_eq!(dom.attr(btn, "data-wired"), Some("1"));
            assert_eq!(dom.attr(btn, "style"), Some("padding-left: 6px;"));
        })
        .unwrap();

        let t3 = Instant::now();
        assert!(sess.click("#btn").unwrap());
        let t_click = t3.elapsed();

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready active"));
        })
        .unwrap();
        assert_eq!(display_of(&mut sess, "#panel"), "block");

        assert!(sess.click("#btn").unwrap());
        assert_eq!(display_of(&mut sess, "#panel"), "none");

        if test_anim {
            assert!(sess.click("#anim-btn").unwrap());
            assert_eq!(display_of(&mut sess, "#note"), "block");
        }

        eprintln!(
            "[fl_script benchmark] {label}: init={:.2}ms, load_jq={:.2}ms, ready={:.2}ms, click={:.2}ms",
            t_init.as_secs_f64() * 1000.0,
            t_jq.as_secs_f64() * 1000.0,
            t_ready.as_secs_f64() * 1000.0,
            t_click.as_secs_f64() * 1000.0,
        );
    }
}

// ---------------------------------------------------------------------------
// 审查回归：Rust 侧配额、不经轮询点的长操作、垫片函数泄漏、Date 与文本节点回收。
// ---------------------------------------------------------------------------

fn quick_config(ms: u64) -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_millis(ms),
        ..ScriptConfig::default()
    }
}

/// 不执行墙钟、只受确定性执行步预算约束的配置（issue #70）。测的是配额、结果或工作量而不是
/// 耗时的用例用它：墙钟是唯一与机器快慢有关的约束，debug 构建、并行负载下它会让这些用例
/// 「超时作废」而误报；关掉墙钟后结果只取决于输入，失控仍由预算（JS 与 Rust 侧长操作共用）截停。
fn untimed_config() -> ScriptConfig {
    ScriptConfig {
        enforce_call_time_limit: false,
        ..ScriptConfig::default()
    }
}

/// 在关闭墙钟的会话里执行 `code`，返回结果与这次调用消耗的执行步（确定性，与机器无关）。
fn eval_counting_steps(sess: &mut ScriptSession, code: &str) -> (String, u64) {
    let before = sess.steps_used().unwrap();
    let r = sess.eval_script(code).unwrap();
    (r, sess.steps_used().unwrap() - before)
}

/// 宿主丢弃 / 作废会话并 drop 之后，工作线程必须在 `within` 内退出（不再空转）。
fn assert_worker_exits(sess: ScriptSession, within: Duration) {
    let monitor = sess.worker_monitor();
    drop(sess);
    let start = Instant::now();
    while !monitor.is_finished() {
        assert!(
            start.elapsed() < within,
            "drop 会话 {within:?} 后工作线程仍在运行"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn quota_set_attribute_bytes_is_catchable() {
    // 原探针：40 × 16 MiB 属性值，修复前 Rust 侧持有 640 MiB。
    // 测配额而不是耗时：不执行墙钟，结果与机器快慢无关。
    let mut sess = ScriptSession::new(
        "<!DOCTYPE html><html><body><div id=a></div></body></html>",
        untimed_config(),
    )
    .unwrap();
    let r = sess
        .eval_script(
            "var e = document.body; var r = 'ok';\
             try { for (var i = 0; i < 40; i++) e.setAttribute('a' + i, 'x'.repeat(16 << 20)); }\
             catch (err) { r = err.name + ':' + (err instanceof DOMException) + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:true:1");
    let max = ScriptConfig::default().max_dom_string_bytes;
    let held = sess.with_dom(|d| d.string_bytes()).unwrap();
    assert!(held <= max, "DOM 字符串 {held} 字节超过配额 {max}");
    // 覆盖同名属性按增量记账，移除属性退还额度。
    let r = sess
        .eval_script(
            "for (var j = 0; j < 100; j++) e.setAttribute('a0', 'y'.repeat(1 << 20));\
             e.removeAttribute('a0');\
             e.setAttribute('z', 'w'.repeat(16 << 20)); e.getAttribute('z').length",
        )
        .unwrap();
    assert_eq!(r, (16 << 20).to_string());
}

#[test]
fn quota_attribute_count_is_catchable() {
    // 20 万次原生调用：测配额而不是耗时，不执行墙钟。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 3000; i++) {\
               var d = document.createElement('div');\
               for (var k = 0; k < 100; k++) d.setAttribute('a' + k, ''); } }\
             catch (err) { r = err.name + ':' + (i * 100 + k); } r",
        )
        .unwrap();
    let max = ScriptConfig::default().max_dom_attributes;
    assert_eq!(r, format!("QuotaExceededError:{max}"));
    assert!(sess.with_dom(|d| d.attribute_count()).unwrap() <= max);
}

#[test]
fn quota_text_content_bytes_is_catchable() {
    // 原探针：40 个 16 MiB 文本节点。
    let mut sess = body_session();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 40; i++) {\
               var d = document.createElement('div'); d.textContent = 'x'.repeat(16 << 20);\
               document.body.appendChild(d); } } catch (err) { r = err.name + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:1");
    let max = ScriptConfig::default().max_dom_string_bytes;
    assert!(sess.with_dom(|d| d.string_bytes()).unwrap() <= max);
    // innerHTML 解析出的文本同样计入同一配额（已有 16 MiB，再解析 17 MiB 文本即超限）。
    let r = sess
        .eval_script(
            "var q = document.createElement('div'); document.body.appendChild(q);\
             try { q.innerHTML = '<p>' + 'x'.repeat(17 << 20) + '</p>'; 'ok' }\
             catch (err) { err.name + ':' + q.childNodes.length }",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:0");
}

#[test]
fn listener_errors_are_bounded_in_rust() {
    // 原探针：64 个监听器各抛 16 MiB 字符串，修复前 errors 达 1024 MiB。
    let html = "<html><body><button id=b></button><script>\
        var b = document.getElementById('b');\
        for (var i = 0; i < 64; i++) b.addEventListener('click', function () { throw 'x'.repeat(16 << 20); });\
        b.addEventListener('click', function () { document.body.setAttribute('data-last', 'ran'); });\
        </script></body></html>";
    let mut sess = ScriptSession::new(html, untimed_config()).unwrap();
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#b").unwrap());
    let errors = sess.take_script_errors().unwrap();
    let total: usize = errors.iter().map(String::len).sum();
    let cfg = ScriptConfig::default();
    assert!(errors.len() <= cfg.max_errors + 1, "{} 条", errors.len());
    assert!(total <= cfg.max_error_bytes + 256, "{total} 字节");
    assert!(
        errors.last().unwrap().contains("丢弃"),
        "{:?}",
        errors.last()
    );
    // 监听器报错不打断后续监听器。
    let last = sess
        .eval_script("document.body.getAttribute('data-last')")
        .unwrap();
    assert_eq!(last, "ran");
    // 取走后额度重置：再次报错仍然能记录。
    sess.eval_script("setTimeout(function () { throw new Error('again'); }, 0); 1")
        .unwrap();
    sess.settle_timers().unwrap();
    let errors = sess.take_script_errors().unwrap();
    assert!(errors.iter().any(|e| e.contains("again")), "{errors:?}");
}

#[test]
fn quota_pending_timers_is_catchable() {
    // 2 万次原生调用：测配额而不是耗时，不执行墙钟。
    let mut sess = ScriptSession::new(
        "<!DOCTYPE html><html><body><div id=a></div></body></html>",
        untimed_config(),
    )
    .unwrap();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 20000; i++) setTimeout(function () {}, 1000); }\
             catch (err) { r = err.name + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(
        r,
        format!("QuotaExceededError:{}", ScriptConfig::default().max_timers)
    );
}

#[test]
fn replaced_text_nodes_are_reclaimed() {
    // 原探针：反复写 textContent，修复前每次新建文本节点不回收，20 万次后撞节点配额。
    let mut sess = ScriptSession::new(
        "<html><body><div id=c></div></body></html>",
        untimed_config(),
    )
    .unwrap();
    let before = sess.with_dom(|d| d.nodes.len()).unwrap();
    let r = sess
        .eval_script(
            "var c = document.getElementById('c');\
             for (var i = 0; i < 300000; i++) c.textContent = String(i); c.textContent",
        )
        .unwrap();
    assert_eq!(r, "299999");
    let after = sess.with_dom(|d| d.nodes.len()).unwrap();
    assert!(after <= before + 2, "节点槽 {before} → {after}");
    // 脚本拿到过包装对象的节点不回收：旧引用仍然可用、不会被复用成别的节点。
    let r = sess
        .eval_script(
            "c.textContent = 'old'; var t = c.firstChild; c.textContent = 'new';\
             c.innerHTML = '<b>x</b>'; c.textContent = 'z';\
             t.data + '|' + (t.parentNode === null) + '|' + c.textContent",
        )
        .unwrap();
    assert_eq!(r, "old|true|z");
}

/// 原探针：这些操作在 QuickJS 的 C 内建 / Rust 原生代码里长时间不经过中断轮询点。
/// 修复后它们按墙钟上限中断，drop 会话后工作线程立即退出。
#[test]
fn uninterruptible_builtins_respect_deadline_and_worker_exits() {
    let cases = [
        "Array.prototype.indexOf.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.lastIndexOf.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.includes.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.join.call({length: 2 ** 53 - 1}, '')",
        "Array.prototype.copyWithin.call({length: 2 ** 53 - 1}, 0, 1)",
        "Array.prototype.fill.call({length: 2 ** 53 - 1}, 0)",
        "Array.prototype.reverse.call({length: 2 ** 53 - 1})",
        "Array.prototype.forEach.call({length: 2 ** 53 - 1}, function () {})",
        "Array.prototype.reduce.call({length: 2 ** 53 - 1}, function (a) { return a; }, 0)",
        "var a = []; a.length = 2 ** 32 - 1; a.indexOf(1)",
        "var a = []; a.length = 2 ** 32 - 1; a.lastIndexOf(1)",
        "var a = []; a.length = 2 ** 32 - 1; a.every(function () { return true; })",
        "var a = []; a.length = 2 ** 32 - 1; a.sort()",
        "var a = []; a.length = 2 ** 32 - 1; [a].flat().length",
        "var a = []; a.length = 2 ** 32 - 1; [].concat(a).length",
        "var a = []; a.length = 2 ** 32 - 1; [1].flatMap(function () { return a; }).length",
        "var h = 'a'.repeat(1 << 24), n = 'a'.repeat(1 << 22) + 'b'; h.indexOf(n)",
        "var h = 'a'.repeat(1 << 24), n = 'b' + 'a'.repeat(1 << 22); h.lastIndexOf(n)",
        "var h = 'a'.repeat(1 << 24), n = 'a'.repeat(1 << 22) + 'b'; for (;;) h.split(n)",
        "var u = new Uint8Array(4e7); for (;;) u.sort()",
    ];
    for code in cases {
        let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(300)).unwrap();
        let start = Instant::now();
        let r = sess.eval_script(code);
        let elapsed = start.elapsed();
        assert!(r.is_err(), "{code} 应当超时：{r:?}");
        assert!(elapsed < Duration::from_secs(2), "{code} 用时 {elapsed:?}");
        assert_worker_exits(sess, Duration::from_secs(2));
    }
}

#[test]
fn backtracking_selector_is_polynomial() {
    // 原探针：200 层 div 链，后代组合子无记忆回溯是指数级。
    let html = format!(
        "<html><body>{}<p></p>{}</body></html>",
        "<div>".repeat(200),
        "</div>".repeat(200)
    );
    // 只测「多项式」：按执行步（选择器匹配每次尝试计 1 步，确定性）而不是墙钟衡量。记忆化后
    // 每个（选择器部分, 节点）状态至多沿 200 层祖先链走一遍，四个查询合计百万步量级；无记忆回溯
    // 要试 C(200, 25) ≈ 10^31 级的组合，会先耗尽 2 亿步的默认预算（调用报错），5000 万步的
    // 上界把两者分得很开。
    let mut sess = ScriptSession::new(&html, untimed_config()).unwrap();
    let (r, steps) = eval_counting_steps(
        &mut sess,
        "[document.querySelectorAll('q ' + 'div '.repeat(25) + 'p').length,\
          document.querySelectorAll('div '.repeat(25) + 'p').length,\
          document.querySelectorAll('div ~ '.repeat(10) + 'p').length,\
          document.querySelector('body > ' + 'div > '.repeat(200) + 'p').tagName].join()",
    );
    assert_eq!(r, "0,1,0,P");
    assert!(steps < 50_000_000, "选择器匹配用了 {steps} 步");
    assert_worker_exits(sess, Duration::from_secs(2));
}

#[test]
fn inner_html_limits_apply_while_parsing() {
    // 原探针：10 万层未闭合标签，修复前 html5ever 先整棵建完才检查深度。
    // 「解析途中截停」按执行步（HTML 解析每字节计 1 步，确定性）衡量而不是墙钟：
    // 50 万字节的输入在第 3 个 1 KiB 块就超过 512 层，整篇解析至少要 50 万步。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let (r, steps) = eval_counting_steps(
        &mut sess,
        "try { document.body.innerHTML = '<div>'.repeat(100000); 'ok' }\
         catch (e) { e.name + ':' + document.body.childNodes.length }",
    );
    assert_eq!(r, "QuotaExceededError:0");
    assert!(steps < 100_000, "深度超限后仍解析了 {steps} 步");
    // 节点数超限同样在解析途中截停，不先建出整棵树：700 万字节的输入在约 20 万个节点（约
    // 140 万字节）处超限，整篇解析至少要 700 万步。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let (r, steps) = eval_counting_steps(
        &mut sess,
        "try { document.body.innerHTML = '<i></i>'.repeat(1000000); 'ok' }\
         catch (e) { e.name + ':' + document.body.childNodes.length }",
    );
    assert_eq!(r, "QuotaExceededError:0");
    assert!(steps < 3_500_000, "节点数超限后仍解析了 {steps} 步");
    // 深度上限按插入点的实际深度计：body 之下可用的层数相应减少。
    let max = ScriptConfig::default().max_dom_depth;
    let r = sess
        .eval_script(&format!(
            "var r = []; try {{ document.body.innerHTML = '<div>'.repeat({}); r.push('ok') }}\
             catch (e) {{ r.push(e.name) }}\
             try {{ document.body.innerHTML = '<div>'.repeat({}); r.push('ok') }}\
             catch (e) {{ r.push(e.name) }} r.join()",
            max - 2,
            max - 1
        ))
        .unwrap();
    assert_eq!(r, "ok,QuotaExceededError");
    assert_worker_exits(sess, Duration::from_secs(2));
}

#[test]
fn guarded_builtins_keep_semantics() {
    // 只比结果，不执行墙钟。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let checks: Vec<(&str, &str)> = vec![
        // 类数组对象走转发 Proxy，结果与原生一致。
        (
            "Array.prototype.indexOf.call({length: 3, 0: 'a', 1: 'b', 2: 'c'}, 'c')",
            "2",
        ),
        ("Array.prototype.includes.call({length: 2, 1: NaN}, NaN)", "true"),
        (
            "var o = {length: 3, 0: 1, 1: 2, 2: 3}; Array.prototype.reverse.call(o) === o && o[0]",
            "3",
        ),
        (
            "Array.prototype.map.call({length: 3, 0: 1, 1: 2, 2: 3}, function (x) { return x * 2; }).join()",
            "2,4,6",
        ),
        ("Array.prototype.join.call({length: 3, 0: 'x', 2: 'z'}, '-')", "x--z"),
        ("[1, [2, [3, [4]]]].flat(Infinity).join()", "1,2,3,4"),
        (
            "[1, 2].flatMap(function (x) { return [x, [x * 10]]; }).length",
            "4",
        ),
        (
            "[1].concat([2], 3, {length: 1, 0: 4, [Symbol.isConcatSpreadable]: true}).join()",
            "1,2,3,4",
        ),
        (
            "var b = [9]; b[Symbol.isConcatSpreadable] = false; [].concat(b).length",
            "1",
        ),
        (
            "class A extends Array {}; new A(1, 2).concat([3]) instanceof A",
            "true",
        ),
        (
            "var s = []; for (var i = 0; i < 40000; i++) s.push(String(40000 - i)); s.sort(); s[0] + ',' + s[39999]",
            "1,9999",
        ),
        (
            "var t = []; for (var i = 0; i < 40000; i++) t.push(i % 7); t.push(undefined); t.toSorted().slice(-2).join('|')",
            "6|",
        ),
        (
            "Array.prototype.indexOf.name + Array.prototype.indexOf.length + Array.prototype.concat.length",
            "indexOf11",
        ),
        // 估算代价超过 C 排序预算的无比较器排序改走 JS 比较器，结果一致。
        (
            "var w = []; for (var i = 0; i < 5000; i++) w.push(String(5000 - i).padStart(4000, '0'));\
             w.sort(); w[0].slice(-4) + ',' + w[4999].slice(-4)",
            "0001,5000",
        ),
        (
            "[{toString: function () { return 'b'; }}, 'a', undefined, , 'c'].sort().map(String).join()",
            "a,b,c,undefined,",
        ),
        ("try { 'abc'.includes(/a/); 'no' } catch (e) { e.name }", "TypeError"),
        ("'a,b,,c'.split(',', 3).join('|')", "a|b|"),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }

    // 长字符串搜索（剩余长度 × 模式长度超过 C 实现的预算）走 KMP：结果与 Rust 标准库算出的一致。
    let h1 = format!("{}abc{}", "ab".repeat(1 << 17), "ab".repeat(1 << 17));
    let n1 = format!("{}c", "ab".repeat(100));
    let at = h1.find(&n1).unwrap();
    let r = sess
        .eval_script(&format!(
            "var h = 'ab'.repeat(1 << 17) + 'abc' + 'ab'.repeat(1 << 17); var n = 'ab'.repeat(100) + 'c';\
             [h.indexOf(n), h.lastIndexOf(n), h.includes(n), h.indexOf(n, {}), h.lastIndexOf(n, {}),\
              h.lastIndexOf(n, {at})].join()",
            at + 1,
            at - 1
        ))
        .unwrap();
    assert_eq!(r, format!("{at},{at},true,-1,-1,{at}"));

    let h2 = "xy".repeat(1 << 17);
    let n2 = format!("y{}", "xy".repeat(128));
    let count = h2.matches(&n2).count();
    let first = h2.find(&n2).unwrap();
    let split3 = h2.split(&n2).take(3).collect::<Vec<_>>().join("|").len();
    let mut by_fn = String::new();
    let mut last = 0;
    for (p, m) in h2.match_indices(&n2) {
        by_fn.push_str(&h2[last..p]);
        by_fn.push_str(&format!("{p};"));
        last = p + m.len();
    }
    by_fn.push_str(&h2[last..]);
    let r = sess
        .eval_script(
            "var h = 'xy'.repeat(1 << 17); var n = 'y' + 'xy'.repeat(128);\
             [h.split(n).length, h.replace(n, '#').indexOf('#'), h.replaceAll(n, '<$&>').length,\
              h.split(n, 3).join('|').length,\
              h.replaceAll(n, function (m, p) { return p + ';'; }).length].join()",
        )
        .unwrap();
    assert_eq!(
        r,
        format!(
            "{},{first},{},{split3},{}",
            count + 1,
            h2.len() + 2 * count,
            by_fn.len()
        )
    );

    let r = sess
        .eval_script(
            "var h = 'q' + 'a'.repeat(1 << 18) + 'q'; var n = 'a'.repeat(256) + 'q';\
             var p = h.length - n.length; var pre = h.slice(0, p);\
             h.replace(n, '[$`|$\\'|$$|$1]') === pre + '[' + pre + '||$|$1]'",
        )
        .unwrap();
    assert_eq!(r, "true");
}

#[test]
fn stack_trace_callsites_never_reach_shim_internals() {
    // 原探针：Error.prepareStackTrace 的 CallSite.getFunction() 能拿到 fireLoad / invokeTimer /
    // invokeTargetListeners / dispatchEvent 并调用它们（重新触发 load、提前执行定时器）。
    let html = "<html><body><button id=b></button><script>\
        window.leaked = [];\
        window.hookCalls = 0;\
        window.stacks = [];\
        Error.prepareStackTrace = function (err, sites) {\
          window.hookCalls++;\
          for (var i = 0; i < sites.length; i++) {\
            var f = sites[i].getFunction && sites[i].getFunction();\
            if (typeof f === 'function') window.leaked.push(f.name || '?');\
          }\
          return 'hooked';\
        };\
        function probe() { var e = new Error('x'); window.stacks.push(typeof e.stack, e.stack === 'hooked'); }\
        window.addEventListener('load', probe);\
        document.getElementById('b').addEventListener('click', probe);\
        setTimeout(probe, 0);\
        </script></body></html>";
    let mut sess = ScriptSession::new(html, ScriptConfig::default()).unwrap();
    sess.run_document_scripts().unwrap();
    sess.click("#b").unwrap();
    sess.settle_timers().unwrap();
    let r = sess
        .eval_script(
            "probe(); [window.hookCalls, window.leaked.length, window.stacks.join()].join('|')",
        )
        .unwrap();
    assert_eq!(r, "0|0|string,false,string,false,string,false,string,false");
}

#[test]
fn date_parsing_is_host_timezone_independent() {
    let mut sess = body_session();
    let checks = [
        ("Date.parse('2020-01-01 00:00 PST') === Date.UTC(2020, 0, 1, 8)", "true"),
        ("Date.parse('2020-07-01 00:00 PDT') === Date.UTC(2020, 6, 1, 7)", "true"),
        ("Date.parse('Jan 1, 2020 10:30 EST') === Date.UTC(2020, 0, 1, 15, 30)", "true"),
        ("Date.parse('Wed, 01 Jan 2020 00:00:00 CEST') === Date.UTC(2019, 11, 31, 22)", "true"),
        ("Date.parse('Wed, 01 Jan 2020 00:00:00 GMT+0530') === Date.UTC(2019, 11, 31, 18, 30)", "true"),
        ("Date.parse('2020-01-01T00:00:00') === Date.UTC(2020, 0, 1)", "true"),
        ("Date.parse('2020-01-01') === Date.UTC(2020, 0, 1)", "true"),
        ("Date.parse('2020-01-01T12:00:00.5-02:00') === Date.UTC(2020, 0, 1, 14, 0, 0, 500)", "true"),
        ("Date.parse('+002020-02-29T00:00Z') === Date.UTC(2020, 1, 29)", "true"),
        ("Date.parse('12/25/1999 11:00 PM') === Date.UTC(1999, 11, 25, 23)", "true"),
        ("Date.parse('0099-01-01T00:00Z')", "-59042995200000"),
        ("[Date.parse('2020-13-01'), Date.parse('nonsense'), Date.parse('2020-01-01T25:00')].join()", "NaN,NaN,NaN"),
        ("new Date('2020-01-01 00:00 PST').toISOString()", "2020-01-01T08:00:00.000Z"),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

#[test]
fn date_set_year_uses_utc() {
    let mut sess = body_session();
    let r = sess
        .eval_script(
            "var d = new Date(Date.UTC(2020, 5, 15, 23, 30));\
             var r = [d.setYear(99) === Date.UTC(1999, 5, 15, 23, 30), d.getUTCFullYear()];\
             d.setYear(2005); r.push(d.getUTCFullYear(), d.getUTCHours());\
             var n = new Date(NaN); n.setYear(2001); r.push(n.toISOString());\
             r.push(isNaN(d.setYear('x')));\
             r.join()",
        )
        .unwrap();
    assert_eq!(r, "true,1999,2005,23,2001-01-01T00:00:00.000Z,true");
}

// ---------- 沙箱突破回归：已回收槽位、内建改写与成环 ----------

/// 按 Arena 内容重新统计存活节点的字符串字节，与 DOM 的增量记账比对。
fn assert_string_bytes_consistent(sess: &mut ScriptSession) {
    let (counted, recorded) = sess
        .with_dom(|dom| {
            let mut bytes = 0usize;
            for node in &dom.nodes {
                if dom.check_id(node.id).is_err() {
                    continue;
                }
                bytes += match &node.kind {
                    fl_script::dom::NodeKind::Element { tag, attrs } => {
                        tag.len() + attrs.byte_len()
                    }
                    fl_script::dom::NodeKind::Text(s) | fl_script::dom::NodeKind::Comment(s) => {
                        s.len()
                    }
                    _ => 0,
                };
            }
            (bytes, dom.string_bytes())
        })
        .unwrap();
    assert_eq!(counted, recorded, "string_bytes 记账与 Arena 内容不一致");
}

/// 审查探针 uaf.js：改写 `JSON.parse` 让 `childNodes` 包装一个已回收的槽位，再借槽位复用
/// 造出「一个槽位两个身份」。修复后垫片只用初始化时捕获的 `JSON.parse`，拿不到这个槽位。
#[test]
fn freed_slot_cannot_be_wrapped_via_json_parse() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { return String(f()); } catch (e) { return e.name; } }
            var host = document.createElement('div');
            host.innerHTML = '<b></b>';            // <b> 从未交给脚本
            var F = host._id + 1;
            host.innerHTML = '';                   // <b> 的槽位被回收
            var realParse = JSON.parse;
            var calls = 0;
            JSON.parse = function (s) { calls++; return s.charAt(0) === '[' ? [F] : realParse(s); };
            var W = host.childNodes[0];
            JSON.parse = realParse;
            var before = document.body.childNodes.length;
            var r = [
              String(W), calls,
              attempt(function () { return document.body.appendChild(W); }),
            ];
            var E = document.createElement('div'); // 复用 F 的槽位
            r.push(E === W, document.body.childNodes.length === before, E.parentNode === null);
            document.body.appendChild(E);
            r.push(attempt(function () { return E.appendChild(document.body); }));
            r.push(document.body.parentNode === document.documentElement);
            r.join();
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "undefined,0,TypeError,false,true,true,HierarchyRequestError,true"
    );
    assert_string_bytes_consistent(&mut sess);
}

/// 审查探针 cycle.js：同一手法拼出 body → F → body 的环，序列化无限增长、宿主丢弃线程后仍吃
/// 内存。修复后环根本拼不出来：脚本在墙钟上限内以错误返回，工作线程正常。
#[test]
fn cycle_via_freed_slot_errors_within_deadline() {
    let mut sess = ScriptSession::new(
        "<html><body><p id=a>x</p></body></html>",
        quick_config(2_000),
    )
    .unwrap();
    let start = Instant::now();
    let r = sess.eval_script(
        r#"
        var host = document.createElement('div');
        host.innerHTML = '<b></b>';
        var F = host._id + 1;
        host.innerHTML = '';
        var realParse = JSON.parse;
        JSON.parse = function (s) { return s.charAt(0) === '[' ? [F] : realParse(s); };
        var W = host.childNodes[0];
        JSON.parse = realParse;
        document.body.appendChild(W);
        var E = document.createElement('div');
        E.appendChild(document.body);
        var g = Object.getOwnPropertyDescriptor(Element.prototype, 'outerHTML').get;
        g.call(E).length;
        "#,
    );
    let elapsed = start.elapsed();
    let err = r.expect_err("拼环脚本必须以错误返回");
    assert!(err.contains("TypeError"), "{err}");
    assert!(elapsed < Duration::from_millis(2_000), "耗时 {elapsed:?}");
    // 会话仍健康，文档结构未被破坏。
    assert_eq!(
        sess.eval_script("document.documentElement.outerHTML")
            .unwrap(),
        "<html><head></head><body><p id=\"a\">x</p></body></html>"
    );
    assert_string_bytes_consistent(&mut sess);
    assert_worker_exits(sess, Duration::from_secs(2));
}

/// 审查探针 forge.js 及同类：脚本改写垫片运行时可能用到的内建（`JSON.parse`、数组方法与
/// 迭代器、`Map` / `WeakMap` 方法、`Function.prototype.call/apply/bind`、`Reflect.apply`、
/// `Object.prototype` 上的访问器），既截获不到垫片内部数据 / 闭包，也造不出伪造或已回收的节点；
/// 原型方法以非包装对象为 `this` 一律抛 TypeError。
#[test]
fn rewritten_builtins_never_reach_shim_internals() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            var host = document.createElement('div');
            host.innerHTML = '<i></i>';
            var F = host._id + 1;
            host.innerHTML = '';
            var fake = { _id: 1 };
            var seen = [];
            var saved = {
              parse: JSON.parse, stringify: JSON.stringify,
              map: Array.prototype.map, forEach: Array.prototype.forEach,
              slice: Array.prototype.slice, some: Array.prototype.some,
              filter: Array.prototype.filter, push: Array.prototype.push,
              join: Array.prototype.join, iter: Array.prototype[Symbol.iterator],
              mget: Map.prototype.get, mset: Map.prototype.set, mentries: Map.prototype.entries,
              wget: WeakMap.prototype.get, wset: WeakMap.prototype.set,
              call: Function.prototype.call, apply: Function.prototype.apply,
              bind: Function.prototype.bind, rapply: Reflect.apply, rget: Reflect.get,
              sslice: String.prototype.slice, sindex: String.prototype.indexOf,
              ssplit: String.prototype.split, sreplace: String.prototype.replace,
              strim: String.prototype.trim, starts: String.prototype.startsWith,
            };
            var callAppend = saved.call.bind(Node.prototype.appendChild);
            function spy(name, impl) { return function () { seen[seen.length] = name; return impl.apply(this, arguments); }; }
            JSON.parse = function (s) { seen[seen.length] = 'parse'; return [F]; };
            JSON.stringify = spy('stringify', saved.stringify);
            Array.prototype.map = function (cb) { seen[seen.length] = 'map'; return [cb(F)]; };
            Array.prototype.forEach = function (cb) { seen[seen.length] = 'forEach'; cb(F); };
            Array.prototype.slice = function () { seen[seen.length] = 'slice:' + typeof this; return [F]; };
            Array.prototype.some = function () { seen[seen.length] = 'some'; return false; };
            Array.prototype.filter = function () { seen[seen.length] = 'filter'; return []; };
            Array.prototype[Symbol.iterator] = function () { seen[seen.length] = 'iter'; return saved.iter.apply(this, arguments); };
            Map.prototype.get = function (k) { seen[seen.length] = 'mget'; return fake; };
            Map.prototype.set = function (k, v) { seen[seen.length] = 'mset'; return this; };
            Map.prototype.entries = function () { seen[seen.length] = 'mentries'; return saved.mentries.apply(this, arguments); };
            WeakMap.prototype.get = function (k) { seen[seen.length] = 'wget'; return 1; };
            WeakMap.prototype.set = function (k, v) { seen[seen.length] = 'wset'; return this; };
            String.prototype.slice = function () { seen[seen.length] = 'sslice'; return 'x'; };
            String.prototype.indexOf = function () { seen[seen.length] = 'sindex'; return 0; };
            String.prototype.split = function () { seen[seen.length] = 'ssplit'; return [F]; };
            String.prototype.replace = function () { seen[seen.length] = 'sreplace'; return 'x'; };
            String.prototype.trim = function () { seen[seen.length] = 'strim'; return 'x'; };
            String.prototype.startsWith = function () { seen[seen.length] = 'starts'; return false; };
            Reflect.apply = function () { seen[seen.length] = 'rapply'; };
            Reflect.get = function () { seen[seen.length] = 'rget'; };
            Function.prototype.call = function () { seen[seen.length] = 'call'; };
            Function.prototype.apply = function () { seen[seen.length] = 'apply'; };
            Function.prototype.bind = function () { seen[seen.length] = 'bind'; };
            Object.defineProperty(Object.prototype, 'has', { value: function () { seen[seen.length] = 'trap.has'; return true; }, configurable: true, writable: true });
            Object.defineProperty(Object.prototype, 'getNodeInfoJson', { get: function () { seen[seen.length] = 'native'; }, configurable: true });
            // 最后装：此后本脚本自己的属性描述符字面量也会继承到它。
            Object.defineProperty(Object.prototype, 'get', { get: function () { seen[seen.length] = 'desc.get'; }, configurable: true });

            var r = [];
            var a = document.getElementById('a');
            var kids = host.childNodes;
            r[r.length] = kids.length;
            var ok;
            try { document.body.appendChild(fake); ok = 'appended'; } catch (e) { ok = e.name; }
            r[r.length] = ok;
            var ok2;
            try { callAppend(fake, host); ok2 = 'appended'; } catch (e) { ok2 = e.name; }
            r[r.length] = ok2;
            var e1 = document.createElement('span');
            e1.className = 'p q';
            e1.classList.add('r');
            e1.style.color = 'red';
            e1.dataset.fooBar = '1';
            a.appendChild(e1);
            var t = document.createTextNode('t');
            e1.appendChild(t);
            r[r.length] = a.innerHTML;
            r[r.length] = e1.classList.contains('q') + '/' + ('color' in e1.style) + '/' + e1.style.color;
            r[r.length] = a.querySelectorAll('span').length + '/' + a.children.length + '/' + e1.attributes.length;
            r[r.length] = Object.keys(e1.dataset).length;
            var clicks = 0;
            e1.addEventListener('click', function () { clicks++; });
            e1.click();
            e1.removeEventListener('click', function () {});
            t.dispatchEvent(new Event('click', { bubbles: true }));
            r[r.length] = clicks;
            setTimeout(function () {}, 5);
            clearTimeout(1);
            var nl = seen.length;

            JSON.parse = saved.parse; JSON.stringify = saved.stringify;
            Array.prototype.map = saved.map; Array.prototype.forEach = saved.forEach;
            Array.prototype.slice = saved.slice; Array.prototype.some = saved.some;
            Array.prototype.filter = saved.filter; Array.prototype[Symbol.iterator] = saved.iter;
            Map.prototype.get = saved.mget; Map.prototype.set = saved.mset; Map.prototype.entries = saved.mentries;
            WeakMap.prototype.get = saved.wget; WeakMap.prototype.set = saved.wset;
            String.prototype.slice = saved.sslice; String.prototype.indexOf = saved.sindex;
            String.prototype.split = saved.ssplit; String.prototype.replace = saved.sreplace;
            String.prototype.trim = saved.strim; String.prototype.startsWith = saved.starts;
            Reflect.apply = saved.rapply; Reflect.get = saved.rget;
            Function.prototype.call = saved.call; Function.prototype.apply = saved.apply;
            Function.prototype.bind = saved.bind;
            delete Object.prototype.get; delete Object.prototype.has; delete Object.prototype.getNodeInfoJson;
            r.push('seen=' + seen.slice(0, nl).join('+'));
            r.join(' | ');
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "0 | TypeError | TypeError | \
         <span class=\"p q r\" style=\"color: red;\" data-foo-bar=\"1\">t</span> | \
         true/true/red | 1/1/3 | 1 | 2 | seen="
    );
    assert_string_bytes_consistent(&mut sess);
}

/// 原型方法 / 访问器只接受垫片创建的包装对象作 `this`；`classList` 指向的元素存在垫片私有表里，
/// 改不了。
#[test]
fn prototype_methods_validate_receiver() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var a = document.getElementById('a');
            var fake = { _id: 1 };
            var proxy = new Proxy(a, {});
            var desc = function (C, k) { return Object.getOwnPropertyDescriptor(C.prototype, k); };
            var tl = a.classList;
            var r = [
              attempt(function () { desc(Node, 'parentNode').get.call(fake); }),
              attempt(function () { desc(Node, 'childNodes').get.call(fake); }),
              attempt(function () { desc(Element, 'innerHTML').set.call(fake, '<b>'); }),
              attempt(function () { desc(Element, 'outerHTML').get.call(proxy); }),
              attempt(function () { Element.prototype.setAttribute.call(fake, 'x', 'y'); }),
              attempt(function () { Node.prototype.removeChild.call(proxy, a); }),
              attempt(function () { Document.prototype.createElement.call(fake, 'p'); }),
              attempt(function () { a.appendChild(proxy); }),
              attempt(function () { DOMTokenList.prototype.add.call({ _id: 1 }, 'x'); }),
            ];
            tl._id = 1;
            tl.add('mine');
            r.push(a.className, document.documentElement.className === '');
            r.join();
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,mine,true"
    );
}

/// 节点句柄带代际：槽位回收后代际加一，旧句柄（即使槽位被新节点复用）一律被拒绝。
#[test]
fn stale_handles_are_rejected_after_slot_reuse() {
    let mut dom = ScriptDom::parse_document("<html><body><div id=h></div></body></html>");
    let host = dom.get_element_by_id(dom.document, "h").unwrap();
    let parsed = dom.set_inner_html(host, "<b>x</b>").unwrap();
    let b = parsed[0];
    let old = dom.handle_of(b);
    assert_eq!(dom.resolve(old), Ok(b));
    let bytes_before = dom.string_bytes();
    // <b> 与其文本从未暴露，被整体回收。
    dom.set_inner_html(host, "").unwrap();
    assert!(dom.check_id(b).is_err());
    assert!(dom.resolve(old).is_err());
    assert_eq!(dom.string_bytes(), bytes_before - "b".len() - "x".len());
    // 新节点复用回收的槽位，但句柄不同；旧句柄仍被拒绝。
    let mut reused = None;
    for _ in 0..2 {
        let n = dom.create_element("p").unwrap();
        if n == b {
            reused = Some(n);
        }
    }
    let n = reused.expect("回收的槽位应被复用");
    let new_handle = dom.handle_of(n);
    assert_ne!(new_handle, old);
    assert!(dom.resolve(old).is_err());
    assert_eq!(dom.resolve(new_handle), Ok(n));
    // 未回收的旧槽位、越界句柄、伪造代际都被拒绝。
    assert!(dom.resolve(u64::MAX >> 11).is_err());
    assert!(dom.resolve(dom.handle_of(host) + (1 << 32)).is_err());
    assert_eq!(dom.resolve(dom.handle_of(host)), Ok(host));
    // 句柄可无损表示为 JS 数值。
    assert!(new_handle < (1u64 << 53));
}

// ---------- BigInt：按代价扣中断计数、64K 位上限（third_party/rquickjs-sys/PATCHES.md） ----------

/// 每轮只做一次昂贵 BigInt 运算的循环：修复前 QuickJS 每 1 万轮才询问一次中断（单次 0.1～0.6 s，
/// 宿主丢弃后线程仍空转数十分钟）。现在每类运算都按代价扣中断计数，墙钟一到就在引擎内中断
/// （应答来自工作线程本身而不是宿主丢弃兜底），drop 会话后线程 1 s 内退出。
#[test]
fn bigint_heavy_loops_are_interrupted_in_engine_and_worker_exits() {
    let cases = [
        // 乘法（逐行计量；积不超过 64K 位）
        "var x = 2n ** 32000n - 1n; var y; for (;;) y = x * x;",
        // 不可捕获：try 包住也照样中断
        "var x = 2n ** 32000n - 1n; for (;;) { try { x * x; } catch (e) {} }",
        // 除法 / 取模（逐商位计量）
        "var x = 2n ** 65000n - 1n, d = 2n ** 32000n + 7n; for (;;) x % d;",
        // 幂（反复平方）
        "for (;;) 3n ** 40000n;",
        // 十进制与非 2 的幂进制 toString（逐次 div1 计量）
        "var x = 2n ** 65000n - 1n; var s; for (;;) s = x.toString();",
        "var x = 2n ** 65000n - 1n; for (;;) x.toString(7);",
        // 字符串转 BigInt（逐 limb 计量）
        "var s = '9'.repeat(19000); for (;;) BigInt(s);",
        // 比较里的字符串转 BigInt：中断异常不再被当作「非法字符串」吞掉
        "var s = '9'.repeat(19000); for (;;) s < 1n;",
        "var s = '9'.repeat(19000); for (;;) s == 1n;",
        // 解析期的 BigInt 字面量
        "var src = '1' + '0'.repeat(19000) + 'n'; for (;;) eval(src);",
        // 线性运算（结果分配按长度计量）
        "var x = 2n ** 65000n - 1n; for (;;) { x + x; x << 500n; x ^ 12345n; }",
    ];
    let limit = Duration::from_millis(500);
    for code in cases {
        let mut sess = ScriptSession::new(
            "<html><body></body></html>",
            ScriptConfig {
                call_time_limit: limit,
                ..ScriptConfig::default()
            },
        )
        .unwrap();
        // 引擎内中断的应答文本与宿主丢弃兜底（「脚本调用超过墙钟上限 N ms」，在墙钟 + 200 ms
        // 宽限后才出现）不同：文本相等即说明工作线程在宽限期内自己报告了超时。
        let err = sess.eval_script(code).unwrap_err();
        assert_eq!(err, "脚本执行超过墙钟上限，会话已作废", "{code}");
        assert_worker_exits(sess, Duration::from_secs(1));
    }
}

/// 超过 64K 位的 BigInt 按 QuickJS 现有方式抛可捕获的 `RangeError`，会话可继续。
#[test]
fn bigint_over_64k_bits_throws_range_error() {
    let mut sess = body_session();
    let cases = [
        "2n ** 520000n",
        "2n ** 65535n",
        "3n ** 50000n",
        "1n << 70000n",
        "(2n ** 65000n) * (2n ** 1000n)",
        "BigInt('9'.repeat(20000))",
        "eval('1' + '0'.repeat(20000) + 'n')",
        // 比较里的超长数字串：以前返回 false 并留下悬空异常，现在抛出
        "'9'.repeat(20000) < 1n",
    ];
    for code in cases {
        let r = sess
            .eval_script(&format!(
                "try {{ String({code}); 'no error' }} catch (e) {{ e instanceof RangeError ? 'RangeError' : String(e) }}"
            ))
            .unwrap();
        assert_eq!(r, "RangeError", "{code}");
    }
    let r = sess
        .eval_script(
            "var x = 2n ** 65000n - 1n; var s = x.toString();\
             [s.length, s.slice(0, 12), s.slice(-6), (2n ** 65534n).toString(16).length,\
              x % 1000003n, ((2n ** 32000n - 1n) * (2n ** 32500n + 12345n)) % 1000000007n,\
              BigInt('9'.repeat(19000)) % 97n].join()",
        )
        .unwrap();
    assert_eq!(r, "19567,890672736533,509375,16384,320011,750728070,5");
}

/// 普通大小的 BigInt 运算结果不变。
#[test]
fn small_bigint_arithmetic_unchanged() {
    let mut sess = body_session();
    let checks = [
        ("123456789012345678901234567890n * 987654321n", "121932631124828532112482853211126352690"),
        ("123456789012345678901234567890n / 987654321n", "124999998873437499901"),
        ("123456789012345678901234567890n % 987654321n", "574845669"),
        ("-123456789012345678901234567890n / 987654321n", "-124999998873437499901"),
        ("-123456789012345678901234567890n % 987654321n", "-574845669"),
        ("3n ** 200n", "265613988875874769338781322035779626829233452653394495974574961739092490901302182994384699044001"),
        ("(2n ** 100n - 1n).toString(16)", "fffffffffffffffffffffffff"),
        ("(1n << 200n) >> 190n", "1024"),
        ("-123456789012345678901234567890n >> 7n", "-964506164158950616415895062"),
        ("BigInt.asIntN(8, 255n)", "-1"),
        ("BigInt.asUintN(8, 257n)", "1"),
        ("BigInt('0x' + 'f'.repeat(40)) === 2n ** 160n - 1n", "true"),
        ("'123456789012345678901234567890' == 123456789012345678901234567890n", "true"),
        ("'12345678901234567890' < 12345678901234567891n", "true"),
        ("'abc' < 1n", "false"),
        ("typeof (2n ** 64n)", "bigint"),
    ];
    for (code, want) in checks {
        assert_eq!(
            sess.eval_script(&format!("String({code})")).unwrap(),
            want,
            "{code}"
        );
    }
}

// ---------- Promise 任务出错时的上下文引用（third_party/rquickjs-sys/PATCHES.md P4） ----------

/// Promise 任务被中断（死循环 / 大 BigInt）后 drop 会话：修复前 rquickjs-core 0.11 把
/// `JS_ExecutePendingJob` 出错时借出的上下文当作自有引用释放，多一次 `JS_FreeContext`，
/// 进程以 `Assertion failed: p->ref_count > 0` 中止。现在进程不崩、工作线程退出。
#[test]
fn interrupted_promise_job_does_not_corrupt_context() {
    assert_spin_interrupts("Promise.resolve().then(function () { for (;;); }); 1");
    let code =
        "Promise.resolve().then(function () { var x = 2n ** 32000n - 1n; for (;;) x * x; }); 1";
    let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(300)).unwrap();
    let err = sess.eval_script(code).unwrap_err();
    assert_eq!(err, "脚本执行超过墙钟上限，会话已作废", "{code}");
    assert_worker_exits(sess, Duration::from_secs(1));
}

/// 同步和 Promise 空循环都可能在 300 ms 内先耗尽默认执行步。提前墙钟截止点，
/// 再用独立会话单测执行步。两次都必须由引擎中断，并且工作线程能正常退出。
fn assert_spin_interrupts(code: &str) {
    for (config, expected) in [
        (quick_config(100), "脚本执行超过墙钟上限，会话已作废"),
        (
            ScriptConfig {
                instruction_budget: 3_000_000,
                ..untimed_config()
            },
            "脚本耗尽会话指令预算，会话已作废",
        ),
    ] {
        let mut session = ScriptSession::new("<html><body></body></html>", config).unwrap();
        let t = Instant::now();
        let err = session.eval_script(code).unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        assert_eq!(err, expected, "{code}");
        assert!(session.is_dead());
        assert_worker_exits(session, Duration::from_secs(1));
    }
}

/// 任务里普通 `throw`（`queueMicrotask` 回调抛错；`then` 回调抛错只会让派生 Promise 被拒绝，
/// 不走任务出错路径）：每个失败任务都走同一条出错路径，修复前每次都多释放一次上下文引用，
/// 几次之后上下文被提前释放。现在错误照常上报，会话继续可用，drop 正常。
#[test]
fn throwing_promise_jobs_are_reported_and_session_survives() {
    let mut sess = body_session();
    for round in 0..3 {
        let r = sess
            .eval_script(
                "for (let i = 0; i < 40; i++) {\
                   queueMicrotask(function () { throw new Error('boom' + i); });\
                 }\
                 Promise.resolve().then(function () { globalThis.after = (globalThis.after || 0) + 1; });\
                 'queued'",
            )
            .unwrap();
        assert_eq!(r, "queued");
        let errors = sess.take_script_errors().unwrap();
        assert_eq!(errors.len(), 40, "第 {round} 轮：{errors:?}");
        assert!(errors[0].contains("boom0"), "{}", errors[0]);
        assert_eq!(
            sess.eval_script("String(after)").unwrap(),
            (round + 1).to_string()
        );
    }
    assert_worker_exits(sess, Duration::from_secs(1));
}

// ---------- 线性于长度的原生操作按代价计费（PATCHES.md P5） ----------

/// 每轮只做一次与输入长度成正比的原生操作（数字解析、字符串拼接 / 比较 / 转换、属性键哈希、
/// 正则编译、类型化数组复制、源码编译、取属性名）：修复前它们各只算一个轮询点，超时后要再做
/// 1 万次才询问中断（实测宿主丢弃后线程仍跑数分钟）。现在墙钟到期后由引擎内中断，线程随即退出。
#[test]
fn linear_native_operations_are_interrupted_in_engine() {
    let cases = [
        ("var s = '1'.repeat(4e6);", "+s"),
        ("var s = '1'.repeat(4e6);", "parseFloat(s)"),
        ("var s = '9'.repeat(4e6);", "s < 1n"),
        ("var s = '9'.repeat(4e6);", "BigInt(s)"),
        ("var s = '9'.repeat(30000);", "s < 1n"),
        ("var src = 'a'.repeat(2e5);", "new RegExp(src)"),
        ("var a = 'x'.repeat(4e6);", "a + 'x'"),
        ("var s = 'k'.repeat(4e6), o = {};", "o[s + 'z']"),
        (
            "var a = 'x'.repeat(4e6), b = 'x'.repeat(4e6 - 1) + 'x';",
            "a === b",
        ),
        (
            "var a = 'x'.repeat(4e6), b = 'x'.repeat(4e6 - 1) + 'y';",
            "a < b",
        ),
        ("var t = new Uint8Array(1 << 23);", "new Uint8Array(t)"),
        ("var t = new Float64Array(1 << 18);", "new Uint8Array(t)"),
        ("var t = {length: 1 << 18};", "new Uint8Array(t)"),
        ("var big = 2n ** 65000n - 1n;", "big.toString(2)"),
        ("var src = '1;'.repeat(2e5);", "eval(src)"),
        // 词法单元轮询点被中断时，前一个已释放的字符串 / 正则 / 模板 / 标识符词法单元不得被二次释放。
        ("var src = \"'x';\".repeat(2e5);", "eval(src)"),
        ("var src = '/ab+c/g;'.repeat(1e5);", "eval(src)"),
        ("var src = '`abc`;'.repeat(1e5);", "eval(src)"),
        ("var src = 'var abcdef;'.repeat(1e5);", "eval(src)"),
        ("var x;", "Function(\"return 'x' + 'y'\")"),
        ("var x;", "eval(\"'x'\")"),
        (
            "var o = {}; for (var i = 0; i < 1e5; i++) o['k' + i] = i;",
            "Reflect.ownKeys(o)",
        ),
    ];
    for (setup, op) in cases {
        let mut sess =
            ScriptSession::new("<html><body></body></html>", quick_config(1000)).unwrap();
        sess.eval_script(setup)
            .unwrap_or_else(|e| panic!("{setup}：{e}"));
        // 引擎内中断与宿主丢弃兜底的应答文本不同（见 bigint_heavy_loops_…）。计费同样消耗执行步
        // 预算，快的机器上可能预算先于墙钟耗尽，两者都是引擎内中断。
        let err = sess
            .eval_script(&format!("for (;;) {{ try {{ {op}; }} catch (e) {{}} }}"))
            .unwrap_err();
        assert!(
            err == "脚本执行超过墙钟上限，会话已作废" || err == "脚本耗尽会话指令预算，会话已作废",
            "{op}：{err}"
        );
        assert_worker_exits(sess, Duration::from_secs(1));
    }
}

// ---------- 没有轮询点的原生循环按块计费（PATCHES.md P6） ----------

/// `String.raw` 拼接失败（堆耗尽）时上游忽略返回值继续循环：`raw.length` 为 2^40 时永不返回。
/// 现在按现有失败出口抛 `out of memory`，可被捕获。
#[test]
fn string_raw_out_of_memory_throws() {
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            memory_limit: 16 << 20,
            ..untimed_config()
        },
    )
    .unwrap();
    let out = sess
        .eval_script(
            "var r; try { String.raw({raw: {length: 2 ** 40}}); r = 'returned'; } \
             catch (e) { r = String(e); } r",
        )
        .unwrap();
    assert!(out.contains("out of memory"), "{out}");
    assert_eq!(
        sess.eval_script("String.raw({raw: ['a', 'b']}, 1)")
            .unwrap(),
        "a1b"
    );
}

/// 对每个 `(setup, op)` 跑 `for (;;) { try { op } catch {} }`：墙钟（1 s）到期后必须由引擎内中断
/// 返回（不是宿主丢弃的应答），且 drop 会话后工作线程 1 s 内退出。计费同样消耗执行步预算，
/// 快的机器上可能预算先于墙钟耗尽，两者都是引擎内中断。
fn assert_loops_interrupted_in_engine(cases: &[(&str, &str)]) {
    for &(setup, op) in cases {
        let mut sess =
            ScriptSession::new("<html><body></body></html>", quick_config(1000)).unwrap();
        sess.eval_script(setup)
            .unwrap_or_else(|e| panic!("{setup}：{e}"));
        let err = sess
            .eval_script(&format!("for (;;) {{ try {{ {op}; }} catch (e) {{}} }}"))
            .unwrap_err();
        assert!(
            err == "脚本执行超过墙钟上限，会话已作废" || err == "脚本耗尽会话指令预算，会话已作废",
            "{op}：{err}"
        );
        assert_worker_exits(sess, Duration::from_secs(1));
    }
}

/// 同 [`assert_loops_interrupted_in_engine`]，但只接受墙钟超时：计费按工作量折算执行步，
/// 若折算偏重，默认 2 亿步的预算会先于 1 s 墙钟耗尽，这里把这种过量计费当作失败。
fn assert_loops_hit_wall_clock(cases: &[(&str, &str)]) {
    for &(setup, op) in cases {
        let mut sess =
            ScriptSession::new("<html><body></body></html>", quick_config(1000)).unwrap();
        sess.eval_script(setup)
            .unwrap_or_else(|e| panic!("{setup}：{e}"));
        let err = sess
            .eval_script(&format!("for (;;) {{ try {{ {op}; }} catch (e) {{}} }}"))
            .unwrap_err();
        assert_eq!(err, "脚本执行超过墙钟上限，会话已作废", "{op}");
        assert_worker_exits(sess, Duration::from_secs(1));
    }
}

/// 逐字符转写（URI 编解码、`escape` / `unescape`、`RegExp.escape`、`re.source` 的转义）在 C 循环里
/// 没有轮询点，修复前每次调用只算一个轮询点（复审实测 `escape(1e7)` 循环要 88 分钟才询问一次）。
#[test]
fn string_transcoding_loops_are_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[
        ("var s = 'a'.repeat(1e6);", "encodeURIComponent(s)"),
        ("var s = 'a'.repeat(1e6);", "encodeURI(s)"),
        ("var s = 'a'.repeat(1e6);", "decodeURIComponent(s)"),
        ("var s = 'a'.repeat(1e6);", "decodeURI(s)"),
        ("var s = 'a'.repeat(1e6);", "escape(s)"),
        ("var s = 'a'.repeat(1e6);", "unescape(s)"),
        ("var s = 'a'.repeat(1e6);", "RegExp.escape(s)"),
        ("var re = new RegExp('/'.repeat(4e5));", "re.source"),
    ]);
}

/// `replace` / `replaceAll` 用空串替换全局正则时走 `JS_RegExpDelete` 快路径：每个匹配调一次
/// `lre_exec`，而 `lre_exec` 每次调用都把自己的中断计数复位，循环里也没有轮询点。
/// （`replaceAll` 另有垫片在调用前检查，修复前超时量约为一次调用的耗时。）
#[test]
fn regexp_global_delete_is_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[
        ("var s = 'x'.repeat(1e6);", "s.replace(/x/g, '')"),
        ("var s = 'x'.repeat(1e6);", "s.replaceAll(/x/g, '')"),
    ]);
}

/// 逐元素的原生循环：展开快数组、`String.raw`、`TypedArray#set(类数组)`、`apply` 的参数表
/// （被调用的 `Math.max` 还要再遍历一遍参数）。
#[test]
fn element_loops_are_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[
        ("var a = new Array(1 << 18).fill(1);", "[...a]"),
        ("var r = {raw: {length: 1e6}};", "String.raw(r)"),
        ("var r = {raw: {length: 2 ** 40}};", "String.raw(r)"),
        // 垫片在每次调用前检查，但单次 3000 万元素的 `set` 本身就超过 1 s（release 实测 1.3 s）。
        (
            "var t = new Uint8Array(3e7), o = {length: 3e7};",
            "t.set(o)",
        ),
        (
            "var a = new Array(65535).fill(1);",
            "Math.max.apply(null, a)",
        ),
    ]);
}

/// 绕过 P5 计费点的整串复制：`Symbol(描述)`（描述已是原子时 `__JS_NewAtom` 会复制一份）、
/// `Function#toString`（`JS_NewStringLen` 扫描并复制源码）。
#[test]
fn string_copies_are_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[
        ("var s = 'x'.repeat(4e6);", "Symbol(s)"),
        (
            "var f = eval('(function () {\"' + 'a'.repeat(4e6) + '\"})');",
            "f.toString()",
        ),
    ]);
}

/// 分块计费不改变结果：输入跨过 4096 的块边界（含块边界处的代理对、`%XX` 序列与转义）。
#[test]
fn chunked_native_loops_results_unchanged() {
    let mut sess = body_session();
    let checks = [
        // 第 4095 / 4096 个码元是一对代理对，横跨块边界。
        (
            "var s = 'a'.repeat(4095) + '\\u{1F600}' + 'é/ ?'.repeat(3000); \
             var e = encodeURIComponent(s); \
             [e.length, decodeURIComponent(e) === s, e.slice(4095, 4107)].join()",
            "49107,true,%F0%9F%98%80",
        ),
        (
            "var s = 'a'.repeat(4094) + '/ ?#'.repeat(3000); \
             var e = encodeURI(s); [e.length, decodeURI(e) === s, e.slice(4094, 4102)].join()",
            "22094,true,/%20?#/%",
        ),
        (
            "var s = 'x'.repeat(4095) + '\\u4e00 +'.repeat(3000); \
             var e = escape(s); [e.length, unescape(e) === s, e.slice(4095, 4107)].join()",
            "34095,true,%u4E00%20+%u",
        ),
        (
            "var s = '1' + 'a.'.repeat(5000); var e = RegExp.escape(s); \
             [e.length, new RegExp('^' + e + '$').test(s)].join()",
            "15004,true",
        ),
        (
            "var re = new RegExp('/'.repeat(5000) + '[/]' + '\\n'); \
             [re.source.length, re.source.slice(9998)].join()",
            "10005,\\/[/]\\n",
        ),
        (
            "var s = ('xay').repeat(5000); s.replace(/x/g, '').length + ',' + \
             s.replaceAll(/y/g, '').slice(0, 4)",
            "10000,xaxa",
        ),
        (
            "var a = []; for (var i = 0; i < 10000; i++) a.push(i); var b = [...a]; \
             [b.length, b[4095], b[4096], b[9999], Math.max.apply(null, a)].join()",
            "10000,4095,4096,9999,9999",
        ),
        (
            "var raw = []; for (var i = 0; i < 10000; i++) raw.push(i % 10); \
             var r = String.raw({raw: raw}, '-', '-'); [r.length, r.slice(0, 6)].join()",
            "10002,0-1-23",
        ),
        (
            "var t = new Uint8Array(10000); var o = {length: 9000}; \
             for (var i = 0; i < 9000; i++) o[i] = i; t.set(o, 1000); \
             [t[999], t[1000], t[5095], t[9999]].join()",
            "0,0,255,39",
        ),
        (
            "var d = 'k'.repeat(10000); var y = Symbol(d); \
             [y.description === d, Symbol(d).description.length].join()",
            "true,10000",
        ),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

// ---------- 正则回溯、数组复制、直线代码、类型化数组排序（PATCHES.md P7） ----------

/// `lre_exec` 每次调用都把自己的中断计数复位为 1 万：每个匹配回溯不到 1 万步时永不询问，
/// 全局替换 / `match` 一次调用里的上万次匹配合起来就是秒级（复审实测单次 1.5 s）。
#[test]
fn regexp_steps_are_charged_across_matches() {
    let setup = "var re = /(?:(a|a)+c)?a*b/g; var t = ('a'.repeat(10) + 'b').repeat(20000);";
    assert_loops_interrupted_in_engine(&[
        (setup, "t.replace(re, '')"),
        (setup, "t.replace(re, 'x')"),
        (setup, "t.match(re)"),
    ]);
}

/// 不改原数组的复制方法与 `Object.getOwnPropertyDescriptors` 在 C 里按长度循环，没有轮询点。
#[test]
fn array_copy_methods_are_interrupted_in_engine() {
    let setup = "var a = new Array(1 << 18).fill(1);";
    assert_loops_interrupted_in_engine(&[
        (setup, "a.toReversed()"),
        (setup, "a.with(0, 2)"),
        (setup, "a.toSpliced(0, 1)"),
        (
            "var a = new Array(3e4).fill(1);",
            "Object.getOwnPropertyDescriptors(a)",
        ),
    ]);
}

/// 直线代码没有回跳：巨大的函数体、对象字面量、字面量多参数调用每次调用只算一个轮询点。
#[test]
fn straight_line_code_is_interrupted_in_engine() {
    assert_loops_hit_wall_clock(&[
        (
            "var f = eval('(function () { var x = 0;' + 'x = x + 1;'.repeat(3e4) + 'return x; })');",
            "f()",
        ),
        (
            "var f = eval('(function () { return {' + \
             Array.from({length: 30000}, (_, i) => 'p' + i + ': 1').join(',') + '}; })');",
            "f()",
        ),
        (
            "var f = eval('(function () { return Math.max(' + '1,'.repeat(60000) + '1); })');",
            "f()",
        ),
    ]);
}

const LARGE_SORT_SETUP: &str = "var t = new Uint8Array(4e7), b = new Uint8Array(65536); \
             for (var i = 0; i < 65536; i++) b[i] = (i * 2654435761) >>> 24; \
             for (var o = 0; o + 65536 <= t.length; o += 65536) t.set(b, o);";

/// 固定输入下独立检验 P8 工作量，另保留下方原有的 1 s 墙钟守卫。
/// 计数每 4096 个元素折算 256 步，每满四块触发一次千步轮询；
/// 写回的 256 个桶各超过一次轮询量。原生计费块越界不跨块结转。
#[test]
fn counting_sort_cost_tracks_elements_independent_of_cpu_speed() {
    let config = untimed_config();
    assert_eq!(config.instruction_budget, 200_000_000);
    let mut sess = ScriptSession::new("<html><body></body></html>", config).unwrap();
    sess.eval_script(LARGE_SORT_SETUP).unwrap();
    let charge = (40_000_000 / (4 * 4096) + 256) * 1000;
    let available = 200_000_000 - sess.steps_used().unwrap();
    assert_eq!(available / charge, 74);
    for n in 1..=74 {
        let (result, steps) = eval_counting_steps(&mut sess, "t.sort(); t[0]+','+t[t.length-1]");
        assert_eq!(result, "0,255");
        assert_eq!(steps, charge, "第 {n} 次排序");
    }
    let err = sess.eval_script("t.sort()").unwrap_err();
    assert_eq!(err, "脚本耗尽会话指令预算，会话已作废");
    assert!(sess.is_dead());
    assert_worker_exits(sess, Duration::from_secs(1));
}

/// 类型化数组无比较器排序（`rqsort` 没有轮询点，单次 4000 万元素约 1 s）与 `JSON.stringify`。
/// 只接受墙钟超时：P7 的计数排序计费偏重，4000 万元素的循环 0.7 s 就耗尽了预算（P8 修正）。
#[test]
fn typed_array_sort_and_json_are_interrupted_in_engine() {
    assert_loops_hit_wall_clock(&[
        (LARGE_SORT_SETUP, "t.sort()"),
        ("var a = new Array(1e6).fill(1.5);", "JSON.stringify(a)"),
    ]);
}

/// 计费不改变结果：正则全局替换 / 匹配、复制方法、长函数与多参数调用、类型化数组排序、JSON。
#[test]
fn p7_charged_paths_results_unchanged() {
    let mut sess = body_session();
    let checks = [
        (
            "var re = /(?:(a|a)+c)?a*b/g; var t = ('aab').repeat(5000); \
             [t.replace(re, '').length, t.replace(re, 'x').length, t.match(re).length, \
              t.split(/b/).length].join()",
            "0,5000,5000,5001",
        ),
        (
            "var a = []; for (var i = 0; i < 10000; i++) a.push(i); \
             var r = a.toReversed(), w = a.with(5000, -1), s = a.toSpliced(1, 9998); \
             [r[0], r[9999], w[5000], w[5001], s.join()].join()",
            "9999,0,-1,5001,0,9999",
        ),
        (
            "var d = Object.getOwnPropertyDescriptors(new Array(5000).fill(7)); \
             [Object.keys(d).length, d[4999].value, d.length.value].join()",
            "5001,7,5000",
        ),
        (
            "var f = eval('(function () { var x = 0;' + 'x = x + 1;'.repeat(3000) + 'return x; })'); \
             var g = eval('(function () { return Math.max(' + '1,'.repeat(5000) + '2); })'); \
             [f(), g(), Math.min.apply(null, new Array(5000).fill(3))].join()",
            "3000,2,3",
        ),
        (
            "var t = new Int16Array(20000); for (var i = 0; i < t.length; i++) t[i] = (i * 7919) % 20011 - 10000; \
             t.sort(); var ok = true; for (var i = 1; i < t.length; i++) if (t[i - 1] > t[i]) ok = false; \
             var u = new Float64Array([3, NaN, -0, 0, -1]).sort(); [ok, t[0], t[19999], Array.from(u).join(' ')].join()",
            "true,-10000,10010,-1 0 0 3 NaN",
        ),
        (
            "var a = new Int8Array(10000), b = new Uint16Array(10000), c = new Uint8ClampedArray(10000), \
             d = new Int16Array(9000); \
             for (var i = 0; i < 10000; i++) { a[i] = i * 37; b[i] = i * 7919; c[i] = i * 13; } \
             for (var i = 0; i < 9000; i++) d[i] = i * 7919; \
             a.sort(); b.sort(); c.sort(); d.sort(); \
             function ok(t) { for (var i = 1; i < t.length; i++) if (t[i - 1] > t[i]) return false; return true; } \
             [ok(a), ok(b), ok(c), ok(d), a[0], a[9999], b[0], b[9999], c[5000], d[0], d[8999], \
              a.reduce((x, y) => x + y, 0), d.reduce((x, y) => x + y, 0)].join()",
            "true,true,true,true,-128,127,0,65530,255,-32766,32765,-4904,-36428",
        ),
        (
            "var o = {a: [1, 2, {b: 'x'}], c: new Array(5000).fill(null)}; \
             var s = JSON.stringify(o); [s.length, JSON.stringify(JSON.parse(s)) === s].join()",
            "25027,true",
        ),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

// ---- PATCHES.md P8 ----

/// 大量小数组排序：计数排序只用于足够长的 8 / 16 位数组，写回阶段按写出的元素数计费；
/// 小数组走快排，按实际比较次数计费，不会把预算耗在空桶上。
#[test]
fn many_small_typed_array_sorts_do_not_exhaust_budget() {
    // 只测预算是否被误耗尽，不执行墙钟（预算是确定性的，墙钟不是）。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let checks = [
        (
            "var n = 0; for (var k = 0; k < 4000; k++) { var s = new Int16Array(64); \
             for (var i = 0; i < 64; i++) s[i] = 64 - i; s.sort(); n += s[0]; } n",
            "4000",
        ),
        (
            "var n = 0; for (var k = 0; k < 2e4; k++) { var s = new Uint8Array(16); \
             for (var i = 0; i < 16; i++) s[i] = 16 - i; s.sort(); n += s[0]; } n",
            "20000",
        ),
        (
            "var t = new Uint16Array(65536); for (var i = 0; i < 65536; i++) t[i] = 65535 - i; \
             for (var k = 0; k < 3; k++) { t.reverse(); t.sort(); } t[0] + ',' + t[65535]",
            "0,65535",
        ),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

/// 原生构造器（`Reflect.construct`、`new X(...a)`）不经过 `JS_CallInternal` 入口，参数个数在
/// 构造入口计费。
#[test]
fn native_constructor_arguments_are_interrupted_in_engine() {
    let arr = "var a = new Array(65535).fill(1);";
    assert_loops_hit_wall_clock(&[
        ("var o = {length: 65535};", "Reflect.construct(Array, o)"),
        ("var o = {length: 65535};", "Reflect.construct(Boolean, o)"),
        (arr, "new Boolean(...a)"),
    ]);
}

/// 长循环体、async 函数体与生成器：入口计费只在调用时一次，循环回跳与生成器恢复也要按长度计费。
#[test]
fn long_loop_bodies_and_generators_are_interrupted_in_engine() {
    let body = "'x = x + 1;'.repeat(3e4)";
    let fn_loop =
        format!("var f = eval('(function () {{ var x = 0; for (;;) {{' + {body} + '}} }})');");
    let do_loop = format!(
        "var f = eval('(function () {{ var x = 0; do {{' + {body} + '}} while (x > 0); }})');"
    );
    let async_fn = format!("var f = eval('(async function () {{ var x = 0;' + {body} + '}})');");
    let gen = format!(
        "var g = eval('(function* () {{ var x = 0; for (;;) {{ yield;' + {body} + '}} }})'); var it = g();"
    );
    let gen_once = format!("var g = eval('(function* () {{ var x = 0;' + {body} + 'yield; }})');");
    assert_loops_hit_wall_clock(&[
        (&fn_loop, "f()"),
        (&do_loop, "f()"),
        (&async_fn, "f()"),
        (&gen, "it.next()"),
        (&gen_once, "g().next()"),
    ]);
}

/// 深原型链：每次取不存在的属性、`in`、`instanceof` 都走完整条链，链上没有轮询点。
#[test]
fn deep_prototype_chains_are_interrupted_in_engine() {
    let setup = "var o = {}; for (var i = 0; i < 3e4; i++) o = Object.create(o);";
    assert_loops_hit_wall_clock(&[
        (setup, "o.zz"),
        (setup, "'zz' in o"),
        (setup, "o instanceof Date"),
    ]);
}

/// 正则编译：字符类逐个并入区间是平方级，`\p{…}` 加 `i` 的大小写折叠单个字符类就很贵；编译期
/// 按处理的区间端点计费、可被中断。
#[test]
fn regexp_compilation_is_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[
        (
            "var pat = '[' + Array.from({length: 2e4}, (_, i) => String.fromCharCode(0x1000 + 2 * i)).join('') + ']';",
            "new RegExp(pat)",
        ),
        ("var pat = '[\\\\p{L}]'.repeat(2e4);", "new RegExp(pat, 'iu')"),
    ]);
}

/// 错误栈：每个栈帧都线性扫一遍所在函数的行号表，大函数里深调用栈上的每次抛错都很贵（最内层
/// 的抛错循环只有回跳，没有调用入口的计费）。
#[test]
fn error_stack_construction_is_interrupted_in_engine() {
    assert_loops_interrupted_in_engine(&[(
        "Error.stackTraceLimit = 64; var f = eval('(function f(d) { var x = 0; if (d < -1) {' + \
         'x = x + 1;\\n'.repeat(3e4) + '} if (d > 0) return f(d - 1); \
         for (;;) { try { null.x } catch (e) {} } })');",
        "f(63)",
    )]);
}

/// 计费不改变结果：长计数排序、原生构造器、长循环 / 生成器、原型链、正则编译、错误栈。
#[test]
fn p8_charged_paths_results_unchanged() {
    // 只比结果，不执行墙钟（debug 构建下这些循环较慢）。
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let checks = [
        (
            "var t = new Int16Array(40000); for (var i = 0; i < t.length; i++) t[i] = Math.imul(i, 2654435761) >> 16; \
             var u = new Uint16Array(70000); for (var i = 0; i < u.length; i++) u[i] = Math.imul(i, 40503) >>> 16; \
             var v = new Uint8Array(300); for (var i = 0; i < 300; i++) v[i] = (i * 97) & 255; \
             t.sort(); u.sort(); v.sort(); \
             function ok(a) { for (var i = 1; i < a.length; i++) if (a[i - 1] > a[i]) return false; return true; } \
             function h(a) { var x = 0; for (var i = 0; i < a.length; i++) x = (Math.imul(x, 31) + a[i]) | 0; return x; } \
             [ok(t), ok(u), ok(v), t[0], t[39999], u[0], u[69999], v[0], v[299], h(t), h(u), h(v)].join()",
            "true,true,true,-32768,32765,0,43261,0,255,667097743,-1769511361,-979185666",
        ),
        (
            "var a = new Array(70).fill(2); \
             [Reflect.construct(Array, a).length, new Boolean(...a).valueOf(), Reflect.construct(Array, [3]).length].join()",
            "70,true,3",
        ),
        (
            "var f = eval('(function () { var x = 0, n = 0; for (;;) {' + 'x = x + 1;'.repeat(1000) + \
             'if (++n == 3) return x; } })'); \
             var g = eval('(function* () { var x = 0; for (;;) { yield x;' + 'x = x + 1;'.repeat(1000) + '} })'); \
             var it = g(); it.next(); it.next(); [f(), it.next().value].join()",
            "3000,2000",
        ),
        (
            "var o = {}, b = o; b.q = 5; for (var i = 0; i < 100; i++) o = Object.create(o); \
             o.w = 1; [o.q, 'q' in o, o.zz, o instanceof Object, Object.getPrototypeOf(o).w].join()",
            "5,true,,true,",
        ),
        (
            "var re = new RegExp('[' + Array.from({length: 200}, (_, i) => String.fromCharCode(0x1000 + 2 * i)).join('') + ']'); \
             var ri = new RegExp('[\\\\p{Lu}]', 'iu'); \
             [re.test('\\u1002'), re.test('\\u1003'), ri.test('a'), ri.test('1')].join()",
            "true,false,true,false",
        ),
        (
            "function d(n) { if (n) return d(n - 1); try { null.x } catch (e) { return e.stack.split('\\n').length > 5; } } \
             d(10)",
            "true",
        ),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

/// QuickJS 的超越函数与 `**` 不走平台 C 库，与参考端 Chrome 的 V8 按位相同（PATCHES.md P10），
/// 词典脚本算出的数值因此在各平台上逐字节一致，也与参考答案一致。
#[test]
fn math_functions_use_deterministic_libm() {
    let mut sess = body_session();
    sess.eval_script(
        "var fl_dv = new DataView(new ArrayBuffer(8)); \
         function fl_bits(v) { if (v !== v) return 'nan'; fl_dv.setFloat64(0, v); \
           return fl_dv.getUint32(0).toString(16) + ':' + fl_dv.getUint32(4).toString(16); } ''",
    )
    .unwrap();
    // 期望位模式由高精度计算离线得出，不取自任何 C 库：
    // - V8 走 LLVM libc 的函数（acos … cbrt、pow、atan2）：mpmath 400 位精度求值后
    //   按最近偶数舍入到 binary64，即正确舍入结果；
    // - tanh：CI 锁定的 Chrome 158 在参考机器（Ubuntu 26.04，glibc 2.43）上实测输出的位模式
    //   （PATCHES.md P10；其中 0.7、1.29、-0.51、2.23 与正确舍入结果不同）；
    // - V8 自带 fdlibm 移植的 acosh / asinh / atanh / cosh / sinh：按 V8 的算法逐步用 binary64
    //   计算，其中的 log / log1p / exp / expm1 取正确舍入结果；
    // - hypot：V8 MathHypot 的算法（除以最大值后平方求和，三个以上参数用 Kahan 补偿）。
    // NaN 的载荷不可观察（JS 会规范化），只比「是 NaN」。
    for (code, want) in [
        ("Math.acos(0.3)", "3ff441f5:ecbeef59"),
        ("Math.acos(0.7)", "3fe973e8:3f5d5c9b"),
        ("Math.acos(1.7)", "nan"),
        ("Math.acos(-2.3)", "nan"),
        ("Math.acos(10.25)", "nan"),
        ("Math.acos(123.456)", "nan"),
        ("Math.acos(1e-7)", "3ff921fb:396c3a7e"),
        ("Math.asin(0.3)", "3fd38015:9e14f6ff"),
        ("Math.asin(0.7)", "3fe8d00e:692afd95"),
        ("Math.asin(1.7)", "nan"),
        ("Math.asin(-2.3)", "nan"),
        ("Math.asin(10.25)", "nan"),
        ("Math.asin(123.456)", "nan"),
        ("Math.asin(1e-7)", "3e7ad7f2:9abcaf55"),
        ("Math.atan(0.3)", "3fd2a73a:661eaf06"),
        ("Math.atan(0.7)", "3fe38b11:2d7bd4ad"),
        ("Math.atan(1.7)", "3ff0a00a:3bce369f"),
        ("Math.atan(-2.3)", "bff29219:a49709a1"),
        ("Math.atan(10.25)", "3ff793a1:f5a56d14"),
        ("Math.atan(123.456)", "3ff900cd:feb560b4"),
        ("Math.atan(1e-7)", "3e7ad7f2:9abcaf2f"),
        ("Math.cos(0.3)", "3fee921d:d42f09ba"),
        ("Math.cos(0.7)", "3fe87996:529f9d93"),
        ("Math.cos(1.7)", "bfc07df9:f4a26c86"),
        ("Math.cos(-2.3)", "bfe55222:17302fe1"),
        ("Math.cos(10.25)", "bfe5b567:532f73b"),
        ("Math.cos(123.456)", "bfe307e5:980a1558"),
        ("Math.cos(1e-7)", "3fefffff:ffffffd3"),
        ("Math.exp(0.3)", "3ff59905:8c8c1a96"),
        ("Math.exp(0.7)", "40001c2a:61268987"),
        ("Math.exp(1.7)", "4015e552:770df8a7"),
        ("Math.exp(-2.3)", "3fb9aa90:46ec997c"),
        ("Math.exp(10.25)", "40db9ea2:aed2a0f1"),
        ("Math.exp(123.456)", "4b11428e:1cbc0143"),
        ("Math.exp(1e-7)", "3ff00000:1ad7f2b1"),
        ("Math.log(0.3)", "bff34378:fcbda721"),
        ("Math.log(0.7)", "bfd6d3c3:24e13f50"),
        ("Math.log(1.7)", "3fe0fae8:1914a991"),
        ("Math.log(-2.3)", "nan"),
        ("Math.log(10.25)", "40029e43:c6118f56"),
        ("Math.log(123.456)", "40134377:4f3e2362"),
        ("Math.log(1e-7)", "c0301e3b:843eaa73"),
        ("Math.sin(0.3)", "3fd2e9cd:95baba33"),
        ("Math.sin(0.7)", "3fe49d6e:694619b8"),
        ("Math.sin(1.7)", "3fefbbb7:d72f98b6"),
        ("Math.sin(-2.3)", "bfe7dcd1:2d582f24"),
        ("Math.sin(10.25)", "bfe782a6:48605b2a"),
        ("Math.sin(123.456)", "bfe9b9da:dc41aeb6"),
        ("Math.sin(1e-7)", "3e7ad7f2:9abcaf3b"),
        ("Math.tan(0.3)", "3fd3cc2a:44e29998"),
        ("Math.tan(0.7)", "3feaf406:c2fc78ae"),
        ("Math.tan(1.7)", "c01ec952:123d33f2"),
        ("Math.tan(-2.3)", "3ff1e84c:9047c337"),
        ("Math.tan(10.25)", "3ff153f4:8c125ae1"),
        ("Math.tan(123.456)", "3ff5a0fe:5da94891"),
        ("Math.tan(1e-7)", "3e7ad7f2:9abcaf61"),
        ("Math.tanh(0.3)", "3fd2a4dd:a7d914fa"),
        ("Math.tanh(0.7)", "3fe356fb:17af2e92"),
        ("Math.tanh(1.7)", "3fedeedf:d3e7f5"),
        ("Math.tanh(-2.3)", "bfef5cf3:1e1c8103"),
        ("Math.tanh(10.25)", "3fefffff:fea85c50"),
        ("Math.tanh(123.456)", "3ff00000:0"),
        ("Math.tanh(1e-7)", "3e7ad7f2:9abcaf2e"),
        ("Math.tanh(2.23)", "3fef44ba:40d8a6a6"),
        ("Math.tanh(-0.51)", "bfde1395:7151856"),
        ("Math.tanh(1.29)", "3feb7df6:f0183464"),
        ("Math.expm1(0.3)", "3fd66416:32306a56"),
        ("Math.expm1(0.7)", "3ff03854:c24d130d"),
        ("Math.expm1(1.7)", "4011e552:770df8a7"),
        ("Math.expm1(-2.3)", "bfeccaad:f7226cd0"),
        ("Math.expm1(10.25)", "40db9e62:aed2a0f1"),
        ("Math.expm1(123.456)", "4b11428e:1cbc0143"),
        ("Math.expm1(1e-7)", "3e7ad7f2:b1414adb"),
        ("Math.log1p(0.3)", "3fd0ca93:7be1b9dc"),
        ("Math.log1p(0.7)", "3fe0fae8:1914a991"),
        ("Math.log1p(1.7)", "3fefc8b7:f138bde9"),
        ("Math.log1p(-2.3)", "nan"),
        ("Math.log1p(10.25)", "40035ce9:f726acad"),
        ("Math.log1p(123.456)", "40134bba:22cd5df5"),
        ("Math.log1p(1e-7)", "3e7ad7f2:843813db"),
        ("Math.log2(0.3)", "bffbca9c:6f53897b"),
        ("Math.log2(0.7)", "bfe07762:28967d13"),
        ("Math.log2(1.7)", "3fe87f42:b972949d"),
        ("Math.log2(-2.3)", "nan"),
        ("Math.log2(10.25)", "400adc44:39b3a19c"),
        ("Math.log2(123.456)", "401bca9a:3b1083a"),
        ("Math.log2(1e-7)", "c03740e5:284a6f03"),
        ("Math.log10(0.3)", "bfe0bb6c:34d81502"),
        ("Math.log10(0.7)", "bfc3d3d3:d21ccf04"),
        ("Math.log10(1.7)", "3fcd7f59:aa5becb9"),
        ("Math.log10(-2.3)", "nan"),
        ("Math.log10(10.25)", "3ff02bec:c9b24f59"),
        ("Math.log10(123.456)", "4000bb6a:bfc968ef"),
        ("Math.log10(1e-7)", "c01c0000:0"),
        ("Math.cbrt(0.3)", "3fe56bfe:a66ef78d"),
        ("Math.cbrt(0.7)", "3fec69b5:a72f1a99"),
        ("Math.cbrt(1.7)", "3ff31881:d4da7529"),
        ("Math.cbrt(-2.3)", "bff51ebe:bd3a21bc"),
        ("Math.cbrt(10.25)", "400160bf:c12dd091"),
        ("Math.cbrt(123.456)", "4013ead4:f488ee35"),
        ("Math.cbrt(1e-7)", "3f73030f:3de9991"),
        ("Math.acosh(0.3)", "nan"),
        ("Math.acosh(0.7)", "nan"),
        ("Math.acosh(1.7)", "3ff1f8c1:d010fe6"),
        ("Math.acosh(-2.3)", "nan"),
        ("Math.acosh(10.25)", "400824f0:7be21238"),
        ("Math.acosh(123.456)", "4016093b:62521257"),
        ("Math.acosh(1e-7)", "nan"),
        ("Math.asinh(0.3)", "3fd2ec4e:a565fcc1"),
        ("Math.asinh(0.7)", "3fe4e2a4:fe9085dd"),
        ("Math.asinh(1.7)", "3ff4d029:1473fd4a"),
        ("Math.asinh(-2.3)", "bff91fdc:64de0e50"),
        ("Math.asinh(10.25)", "40082eaf:a7c49fd7"),
        ("Math.asinh(123.456)", "40160943:fbdae50b"),
        ("Math.asinh(1e-7)", "3e7ad7f2:9abcaf3c"),
        ("Math.atanh(0.3)", "3fd3cf2b:50617c96"),
        ("Math.atanh(0.7)", "3febc0ed:947fbe9"),
        ("Math.atanh(1.7)", "nan"),
        ("Math.atanh(-2.3)", "nan"),
        ("Math.atanh(10.25)", "nan"),
        ("Math.atanh(123.456)", "nan"),
        ("Math.atanh(1e-7)", "3e7ad7f2:9abcaf61"),
        ("Math.cosh(0.3)", "3ff0b9b4:e0b6ec4c"),
        ("Math.cosh(0.7)", "3ff4152c:1862342f"),
        ("Math.cosh(1.7)", "4006a063:dad344f7"),
        ("Math.cosh(-2.3)", "4014261d:2b7d6180"),
        ("Math.cosh(10.25)", "40cb9ea2:af66edc5"),
        ("Math.cosh(123.456)", "4b01428e:1cbc0143"),
        ("Math.cosh(1e-7)", "3ff00000:17"),
        ("Math.sinh(0.3)", "3fd37d42:af54b926"),
        ("Math.sinh(0.7)", "3fe84651:53d5bdbc"),
        ("Math.sinh(1.7)", "40052a41:1348ac57"),
        ("Math.sinh(-2.3)", "c013bf72:ea61af1a"),
        ("Math.sinh(10.25)", "40cb9ea2:ae3e541d"),
        ("Math.sinh(123.456)", "4b01428e:1cbc0143"),
        ("Math.sinh(1e-7)", "3e7ad7f2:9abcaf54"),
        ("Math.atan2(1.7, 2.3)", "3fe45e46:7a4e39d8"),
        ("Math.hypot(1.7, 2.3)", "4006e16c:57d20326"),
        ("Math.pow(1.7, 2.3)", "400b1c0c:46dcb4ea"),
        ("(1.7) ** (2.3)", "400b1c0c:46dcb4ea"),
        ("Math.atan2(-2.3, 0.7)", "bff467db:286d36c3"),
        ("Math.hypot(-2.3, 0.7)", "40033bb9:d71f593a"),
        ("Math.pow(-2.3, 0.7)", "nan"),
        ("(-2.3) ** (0.7)", "nan"),
        ("Math.atan2(10.25, -3)", "3ffdb03c:d55e44cd"),
        ("Math.hypot(10.25, -3)", "40255c29:92d999cc"),
        ("Math.pow(10.25, -3)", "3f4e6da8:ced1523"),
        ("(10.25) ** (-3)", "3f4e6da8:ced1523"),
        ("Math.atan2(0.3, 123.456)", "3f63e81a:19065298"),
        ("Math.hypot(0.3, 123.456)", "405edd35:137490df"),
        ("Math.pow(0.3, 123.456)", "32879b87:860e52ad"),
        ("(0.3) ** (123.456)", "32879b87:860e52ad"),
        ("Math.hypot(0.3, 1.7, -2.3)", "4007018e:dcacb1f5"),
        (
            "Math.hypot(0.3, 1.7, -2.3, 10.25, 1e-7)",
            "40254aa2:dd5f9b54",
        ),
    ] {
        assert_eq!(
            sess.eval_script(&format!("fl_bits({code})")).unwrap(),
            want,
            "{code}"
        );
    }
    // `Math.pow(±1, ±Infinity)` 仍按 ECMAScript 返回 NaN，不是 C 的 1。
    assert_eq!(
        sess.eval_script("String(Math.pow(1, Infinity)) + (1 ** -Infinity)")
            .unwrap(),
        "NaNNaN"
    );

    // ECMAScript 与 C99 语义不同（或容易被实现搞错）的边界：期望值按 ECMAScript
    // Number::exponentiate / Math.* 的规范条款写，不取自任何 C 库。
    for (code, want) in [
        // C 的 pow(1, NaN) 为 1，pow(-1, ±Inf) 为 1；ECMAScript 都是 NaN。
        ("Math.pow(1, NaN)", "nan"),
        ("1 ** NaN", "nan"),
        ("Math.pow(-1, Infinity)", "nan"),
        ("(-1) ** Infinity", "nan"),
        ("(-1) ** -Infinity", "nan"),
        ("Math.pow(-1, NaN)", "nan"),
        // 指数为 ±0 时底数是 NaN 也得 1。
        ("Math.pow(NaN, 0)", "3ff00000:0"),
        ("NaN ** -0", "3ff00000:0"),
        ("Math.pow(NaN, 1)", "nan"),
        // 负零底数与奇数负指数保留符号。
        ("Math.pow(-0, -3)", "fff00000:0"),
        ("Math.pow(-0, -2)", "7ff00000:0"),
        ("Math.pow(-0, 3)", "80000000:0"),
        ("Math.pow(-Infinity, 3)", "fff00000:0"),
        ("Math.pow(-Infinity, -3)", "80000000:0"),
        ("Math.pow(-8, 1 / 3)", "nan"),
        ("Math.pow(0.5, -Infinity)", "7ff00000:0"),
        ("Math.pow(2, Infinity)", "7ff00000:0"),
        // hypot：任一参数为 ±Infinity 时结果为 Infinity，即使另有 NaN。
        ("Math.hypot(NaN, Infinity)", "7ff00000:0"),
        ("Math.hypot(Infinity, NaN)", "7ff00000:0"),
        ("Math.hypot(NaN, 1, -Infinity)", "7ff00000:0"),
        ("Math.hypot(NaN, 1)", "nan"),
        ("Math.hypot(-0, -0)", "0:0"),
        ("Math.hypot()", "0:0"),
        // atan2 的符号零象限。
        ("Math.atan2(-0, -0)", "c00921fb:54442d18"),
        ("Math.atan2(0, -0)", "400921fb:54442d18"),
        ("Math.atan2(-0, 0)", "80000000:0"),
        // 奇函数保留负零，定义域外为 NaN。
        ("Math.expm1(-0)", "80000000:0"),
        ("Math.sin(-0)", "80000000:0"),
        ("Math.cbrt(-0)", "80000000:0"),
        ("Math.log(-0)", "fff00000:0"),
        ("Math.log(-1)", "nan"),
        ("Math.atanh(1)", "7ff00000:0"),
        ("Math.acosh(0.5)", "nan"),
    ] {
        assert_eq!(
            sess.eval_script(&format!("fl_bits({code})")).unwrap(),
            want,
            "{code}"
        );
    }

    // 词典语料 script-math-sizes.html 用到的输入：Rust `libm` crate（musl / fdlibm 系）、
    // Windows UCRT 与正确舍入结果彼此可能差一个 ulp。补丁前 QuickJS 走平台 C 库，曾按平台得到
    // 不同的位模式；`libm` crate 给出 0xbff467db286d36c4 / 0x3f4e6da80ced1524，与 Chrome 不同。
    for (code, want) in [
        ("Math.expm1(0.7)", "3ff03854:c24d130d"),
        ("Math.atan2(-2.3, 0.7)", "bff467db:286d36c3"),
        ("Math.pow(10.25, -3)", "3f4e6da8:ced1523"),
        ("10.25 ** -3", "3f4e6da8:ced1523"),
        // V8 的 JS 层捷径：`x ** 2` 即 `x * x`，`x ** 0.5` 即 `sqrt(x + 0)`（-0 得 +0、-Infinity 得 Infinity）。
        ("Math.pow(-0, 0.5)", "0:0"),
        ("Math.pow(-Infinity, 0.5)", "7ff00000:0"),
        ("1.1 ** 2", "3ff35c28:f5c28f5d"),
    ] {
        assert_eq!(
            sess.eval_script(&format!("fl_bits({code})")).unwrap(),
            want,
            "{code}"
        );
    }
}

/// `JSON.parse` 的数字走 QuickJS 自带的 `js_atod`，不走 C 库 `strtod`
/// （third_party/rquickjs-sys/PATCHES.md P11）：结果与区域设置、平台 libc 无关，
/// 与同一串字符作为 JS 数字字面量 / `Number()` 的结果逐位相同。
#[test]
fn json_parse_numbers_are_platform_independent() {
    let mut sess = body_session();
    sess.eval_script(
        "var fl_dv = new DataView(new ArrayBuffer(8)); \
         function fl_bits(v) { if (v !== v) return 'nan'; fl_dv.setFloat64(0, v); \
           return fl_dv.getUint32(0).toString(16) + ':' + fl_dv.getUint32(4).toString(16); } ''",
    )
    .unwrap();
    // 9007199254740993 = 2^53 + 1，恰在 2^53 与 2^53 + 2 正中间。
    let tie_then_tail = format!("9007199254740993.{}1", "0".repeat(45));
    let long_zero_tail = format!("1.{}1", "0".repeat(800));
    let huge_digits = format!("1{}", "0".repeat(400));
    let tiny_digits = format!("0.{}1", "0".repeat(400));
    let cases: Vec<(String, &str)> = vec![
        // 0.1 + 0.2 式的舍入边界：两者是相邻的两个 double。
        ("0.3".into(), "3fd33333:33333333"),
        ("0.30000000000000004".into(), "3fd33333:33333334"),
        ("0.1".into(), "3fb99999:9999999a"),
        // 0.1 的 double 的精确十进制展开（55 位有效数字）。
        (
            "0.1000000000000000055511151231257827021181583404541015625".into(),
            "3fb99999:9999999a",
        ),
        // 舍入到偶数：2^53 + 1 → 2^53，2^53 + 3 → 2^53 + 4。
        ("9007199254740993".into(), "43400000:0"),
        ("9007199254740995".into(), "43400000:2"),
        // 超过 38 位有效数字的尾数：js_atod 只取前 38 位有效数字、其余截断，
        // 即 ECMAScript RoundMVResult 允许的「第 20 位之后补零」一侧（option1），
        // 于是仍是正中间、舍入到偶数得 2^53。正确舍入的 strtod（glibc / UCRT）
        // 会得 2^53 + 2（43400000:1）——这一条也确认了 JSON.parse 不再走 strtod。
        (tie_then_tail.clone(), "43400000:0"),
        (long_zero_tail.clone(), "3ff00000:0"),
        // 溢出与下溢。
        ("1e400".into(), "7ff00000:0"),
        ("-1e400".into(), "fff00000:0"),
        (huge_digits.clone(), "7ff00000:0"),
        ("1e-400".into(), "0:0"),
        ("-1e-400".into(), "80000000:0"),
        (tiny_digits.clone(), "0:0"),
        ("1.7976931348623157e308".into(), "7fefffff:ffffffff"),
        ("1.7976931348623158e308".into(), "7fefffff:ffffffff"),
        ("1.7976931348623159e308".into(), "7ff00000:0"),
        // 负零。
        ("-0".into(), "80000000:0"),
        ("-0.0e5".into(), "80000000:0"),
        ("0".into(), "0:0"),
        // 次正规数与正规数边界。
        ("5e-324".into(), "0:1"),
        ("4.9406564584124654e-324".into(), "0:1"),
        // 最小次正规数的一半是 2.4703282292062327208...e-324：略大于它进位，略小于它归零。
        ("2.4703282292062328e-324".into(), "0:1"),
        ("2.4703282292062327e-324".into(), "0:0"),
        ("2.2250738585072011e-308".into(), "fffff:ffffffff"),
        ("2.2250738585072012e-308".into(), "100000:0"),
        ("2.2250738585072014e-308".into(), "100000:0"),
        ("4.4501477170144023e-308".into(), "1fffff:ffffffff"),
        ("1E2".into(), "40590000:0"),
        ("1e+2".into(), "40590000:0"),
        ("-12.5e-1".into(), "bff40000:0"),
    ];
    for (num, want) in &cases {
        let got = sess
            .eval_script(&format!("fl_bits(JSON.parse('{num}'))"))
            .unwrap();
        assert_eq!(&got, want, "JSON.parse({num})");
        // 嵌在数组 / 对象里（数字后紧跟 `,` / `]` / `}`）结果相同。
        let got = sess
            .eval_script(&format!(
                "var fl_j = JSON.parse('[{num},{{\"k\":{num}}}]'); \
                 fl_bits(fl_j[0]) + '|' + fl_bits(fl_j[1].k)"
            ))
            .unwrap();
        assert_eq!(got, format!("{want}|{want}"), "JSON.parse([{num}])");
        // 与 Number() / 数字字面量一致（三者都走 js_atod）。
        let got = sess
            .eval_script(&format!("fl_bits(Number('{num}')) + '|' + fl_bits({num})"))
            .unwrap();
        assert_eq!(got, format!("{want}|{want}"), "Number / literal {num}");
    }
    // Object.is 区分 ±0；字符串化（Number#toString 走 js_dtoa）也与平台无关。
    assert_eq!(
        sess.eval_script(
            "[Object.is(JSON.parse('-0'), -0), Object.is(JSON.parse('0'), 0), \
              JSON.parse('0.30000000000000004'), JSON.parse('5e-324'), \
              JSON.parse('1e400'), JSON.stringify(JSON.parse('[-0, 1e21, 1e-7]'))].join()"
        )
        .unwrap(),
        "true,true,0.30000000000000004,5e-324,Infinity,[0,1e+21,1e-7]"
    );
    // JSON 语法仍然严格：js_atod 能接受、JSON 不能接受的写法照旧报错。
    for bad in [
        "0x10", "1_000", "+1", ".5", "1.", "01", "Infinity", "1e", "-",
    ] {
        let got = sess
            .eval_script(&format!(
                "try {{ JSON.parse('{bad}'); 'ok' }} catch (e) {{ e.name }}"
            ))
            .unwrap();
        assert_eq!(got, "SyntaxError", "JSON.parse({bad})");
    }
}

/// Math.tanh 持续比对（PATCHES.md P10）：`FL_TANH_PAIRS` 指向 `tests/tanh_glibc/tanh_ref.c` 在参考机器上
/// 输出的「输入 glibc 结果」位模式对，逐个与 QuickJS 的 Math.tanh 比较。CI 的 reference job 运行；
/// 没设环境变量或文件为空时判红，不会以「比较了 0 个」通过。
#[test]
#[ignore = "需要参考机器上 glibc 的输出（FL_TANH_PAIRS），由 CI reference job 运行"]
fn tanh_matches_reference_glibc() {
    let path = std::env::var("FL_TANH_PAIRS").expect("FL_TANH_PAIRS 未设置");
    let text = std::fs::read_to_string(&path).expect("读不到 FL_TANH_PAIRS");
    let pairs: Vec<(&str, &str)> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut it = l.split_whitespace();
            (it.next().unwrap(), it.next().expect("缺结果列"))
        })
        .collect();
    assert!(pairs.len() >= 10_000, "输入太少：{}", pairs.len());
    let mut sess = body_session();
    sess.eval_script(
        "var fl_dv = new DataView(new ArrayBuffer(8)); \
         function fl_tanh_hex(h) { fl_dv.setUint32(0, parseInt(h.slice(0, 8), 16)); \
           fl_dv.setUint32(4, parseInt(h.slice(8), 16)); var y = Math.tanh(fl_dv.getFloat64(0)); \
           if (y !== y) return 'nan'; fl_dv.setFloat64(0, y); \
           return ('0000000' + fl_dv.getUint32(0).toString(16)).slice(-8) + \
             ('0000000' + fl_dv.getUint32(4).toString(16)).slice(-8); } ''",
    )
    .unwrap();
    let mut mismatches = Vec::new();
    for chunk in pairs.chunks(2000) {
        let list = chunk
            .iter()
            .map(|(x, _)| format!("'{x}'"))
            .collect::<Vec<_>>()
            .join(",");
        let got = sess
            .eval_script(&format!("[{list}].map(fl_tanh_hex).join(' ')"))
            .unwrap();
        let got: Vec<&str> = got.split(' ').collect();
        assert_eq!(got.len(), chunk.len(), "QuickJS 返回的结果条数与输入不符");
        for ((x, want), got) in chunk.iter().zip(got) {
            let want_nan = u64::from_str_radix(want, 16).is_ok_and(|b| f64::from_bits(b).is_nan());
            let ok = if want_nan { got == "nan" } else { got == *want };
            if !ok {
                mismatches.push(format!("x={x} glibc={want} quickjs={got}"));
            }
        }
    }
    eprintln!(
        "tanh：比较了 {} 个输入，{} 个不一致",
        pairs.len(),
        mismatches.len()
    );
    assert!(
        mismatches.is_empty(),
        "{} 个不一致，前 20 个：\n{}",
        mismatches.len(),
        mismatches[..mismatches.len().min(20)].join("\n")
    );
}

/// rquickjs-sys P12：JSValue 在所有指针宽度上都不做 NaN-boxing，NaN 的载荷经 JS 值传递后保持不变
/// （上游 32 位构建会把它规范化成同一个位模式，i686 / armv7 与 64 位的输出字节因此不同）。
#[test]
fn nan_payload_survives_float64array_roundtrip() {
    let mut sess = body_session();
    let got = sess
        .eval_script(
            "var src = new Uint8Array([1, 0, 0, 0, 0, 0, 0xf8, 0x7f]); \
             var x = new Float64Array(src.buffer)[0]; \
             var out = new Float64Array(1); out[0] = x; \
             Array.from(new Uint8Array(out.buffer)).join(',')",
        )
        .unwrap();
    assert_eq!(got, "1,0,0,0,0,0,248,127");
}

// ---- PATCHES.md P15 ----

/// `JSON.parse` 整次解析原先只在调用入口算一个轮询点，单次调用内部不询问中断。P15 让每个 JSON
/// 词法单元成为轮询点、长字符串字面量与空白按块即时计费：一次调用内部就会耗尽预算。
/// 用确定性的执行步预算（不执行墙钟）检验，结果与机器快慢无关；补丁前这三种输入都在一次
/// 调用内解析完（预算只在调用入口扣一次），不会报预算耗尽。
#[test]
fn json_parse_is_interrupted_in_engine() {
    let cases = [
        // 60 万个词法单元，每个 1 步。
        (
            "var s = '[' + '0,'.repeat(3e5) + '0]';",
            "JSON.parse(s).length",
        ),
        // 800 万字符的字符串字面量，每字符 1/4 步，约 200 万步。
        (
            "var s = '\"' + 'a'.repeat(8e6) + '\"';",
            "JSON.parse(s).length",
        ),
        // 3200 万字节空白，每 64 字节 1 步，约 50 万步。
        ("var s = ' '.repeat(3.2e7) + '0';", "JSON.parse(s)"),
    ];
    for (setup, op) in cases {
        let mut sess = ScriptSession::new(
            "<html><body></body></html>",
            ScriptConfig {
                instruction_budget: 200_000,
                memory_limit: 256 << 20,
                ..untimed_config()
            },
        )
        .unwrap();
        sess.eval_script(setup)
            .unwrap_or_else(|e| panic!("{setup}：{e}"));
        let err = sess.eval_script(op).unwrap_err();
        assert_eq!(err, "脚本耗尽会话指令预算，会话已作废", "{setup} {op}");
        assert_worker_exits(sess, Duration::from_secs(1));
    }
}

/// P15 只改变计费：跨越计费块（4096 字节）的字符串、转义、空白、数字与语法错误的解析结果不变。
#[test]
fn p15_json_parse_results_unchanged() {
    let mut sess = ScriptSession::new("<html><body></body></html>", untimed_config()).unwrap();
    let checks = [
        (
            "var t = 'ab\\u00e9\\u4e2d'.repeat(3000); JSON.parse(JSON.stringify(t)) === t",
            "true",
        ),
        (
            "JSON.parse('\"' + '\\\\n\\\\t\\\\u0041\\\\\"'.repeat(2000) + '\"') === '\\n\\tA\"'.repeat(2000)",
            "true",
        ),
        (
            "JSON.parse(' '.repeat(10000) + '[1,' + '\\r\\n\\t '.repeat(5000) + '2]').join()",
            "1,2",
        ),
        (
            "JSON.parse('[' + '1.5e3,'.repeat(3000) + '-0.25]').reduce(function (a, b) { return a + b; })",
            "4499999.75",
        ),
        (
            "JSON.stringify(JSON.parse(' {\"k\" : [true, false, null, {\"x\": \"' + 'y'.repeat(9000) + '\"}]} ')).length",
            "9032",
        ),
        (
            "try { JSON.parse(' '.repeat(5000) + '{'); 'ok' } catch (e) { e.name }",
            "SyntaxError",
        ),
        (
            "try { JSON.parse('\"' + 'a'.repeat(9000)); 'ok' } catch (e) { e.name }",
            "SyntaxError",
        ),
        (
            "try { JSON.parse('\"' + 'a'.repeat(9000) + '\\u0001\"'); 'ok' } catch (e) { e.name }",
            "SyntaxError",
        ),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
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

#[test]
fn frames_sharing_a_clock_interleave_timers_and_random_numbers() {
    let clock = SharedClock::new(ScriptConfig::default().random_seed);
    let config = || ScriptConfig {
        clock: Some(clock.clone()),
        host_driven: true,
        ..ScriptConfig::default()
    };
    let page = |label: &str, delays: &str| {
        format!(
            "<!DOCTYPE html><body><p id=log></p><script>\
             var log = document.getElementById('log');\
             log.textContent = '{label}' + Math.floor(Math.random() * 1000) + '@' + performance.now();\
             [{delays}].forEach(function (d) {{ setTimeout(function () {{\
               log.textContent += ' {label}' + d + '=' + (Date.now() - 1700000000000) + '/' + Math.floor(Math.random() * 10);\
             }}, d); }});\
             </script></body>"
        )
    };
    let reference = || {
        let mut single = session(
            "<!DOCTYPE html><body><script>var r = [];for (var i = 0; i < 5; i++) r.push(Math.random());\
             document.body.textContent = r.map(function (x) { return Math.floor(x * 1000) + ':' + Math.floor(x * 10); }).join(' ');</script></body>"
        );
        single.run_document_scripts().unwrap();
        single.serialize_html().unwrap()
    };
    let mut main = ScriptSession::new(&page("m", "10, 30"), config()).unwrap();
    main.run_document_scripts().unwrap();
    let mut child = ScriptSession::new(&page("c", "20"), config()).unwrap();
    child.run_document_scripts().unwrap();
    // 宿主驱动：load 与定时器都不自行触发。
    assert_eq!(clock.now_ms(), 1_700_000_000_000);
    child.fire_load().unwrap();
    main.fire_load().unwrap();
    let mut frames = Frames(vec![main, child]);
    assert_eq!(
        settle_frames(&mut frames, &clock, &ScriptConfig::default()),
        Ok(3)
    );
    assert_eq!(clock.now_ms(), 1_700_000_000_030);
    let [main, child] = &mut frames.0[..] else {
        unreachable!()
    };
    let main_html = main.serialize_html().unwrap();
    let child_html = child.serialize_html().unwrap();
    // 同一个 mulberry32 序列按调用先后分给两个框架：m、c 的脚本取第 1、2 个，
    // 10 / 20 / 30 ms 的定时器跨框架按到期先后取第 3、4、5 个。
    let seq = reference();
    let seq: Vec<&str> = seq
        .split("<body>")
        .nth(1)
        .and_then(|s| s.split("</body>").next())
        .unwrap()
        .split(' ')
        .collect();
    let part = |i: usize, k: usize| seq[i].split(':').nth(k).unwrap();
    assert!(
        main_html.contains(&format!(
            "m{}@0 m10=10/{} m30=30/{}",
            part(0, 0),
            part(2, 1),
            part(4, 1)
        )),
        "{main_html}"
    );
    assert!(
        child_html.contains(&format!("c{}@0 c20=20/{}", part(1, 0), part(3, 1))),
        "{child_html}"
    );
    assert_eq!(
        frames.0[0].run_pending_external(false).unwrap(),
        PendingScript::None
    );
}

/// 文档模式贯穿快照：DOCTYPE 按原样写回（没有就不写），`document.compatMode` 反映真实模式。
/// 排版端重新解析快照必须得到与 Chrome 加载原始页面相同的模式。
#[test]
fn doctype_and_compat_mode_survive_snapshot() {
    let mut quirks = session("<p>無</p>");
    assert_eq!(
        quirks.eval_script("document.compatMode").unwrap(),
        "BackCompat"
    );
    let html = quirks.serialize_html().unwrap();
    assert!(!html.to_ascii_lowercase().contains("<!doctype"), "{html}");

    let mut standards = session("<!DOCTYPE html><p>有</p>");
    assert_eq!(
        standards.eval_script("document.compatMode").unwrap(),
        "CSS1Compat"
    );
    assert!(standards
        .serialize_html()
        .unwrap()
        .starts_with("<!DOCTYPE html>"));

    // HTML 4.01 Transitional 没有系统标识符：quirks；序列化后仍是同一 DOCTYPE。
    let legacy = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><p>旧</p>"#;
    let mut old = session(legacy);
    assert_eq!(
        old.eval_script("document.compatMode").unwrap(),
        "BackCompat"
    );
    assert!(old
        .serialize_html()
        .unwrap()
        .starts_with(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">"#));

    // 有系统标识符：limited-quirks，compatMode 仍为 CSS1Compat，两个标识符都写回。
    let limited = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><p>限</p>"#;
    let mut lim = session(limited);
    assert_eq!(
        lim.eval_script("document.compatMode").unwrap(),
        "CSS1Compat"
    );
    assert!(lim
        .serialize_html()
        .unwrap()
        .starts_with(limited.split("<p>").next().unwrap()));

    // createHTMLDocument 建的子文档总是标准模式。
    assert_eq!(
        quirks
            .eval_script("document.implementation.createHTMLDocument().compatMode")
            .unwrap(),
        "CSS1Compat"
    );
}

/// HTMLFormElement 的命名属性（HTML §4.10.3）与事件处理器内容属性的作用域链（§8.1.8.1：
/// document → 表单所有者 → 元素）。期望值为 Chrome（CfT 158）实测：同一段脚本输出
/// `object,ember,q,ext,IMG,undefined,2,true,-1,shadow,true` 与 `ember|ext|FORM|b`。
#[test]
fn form_named_properties_and_handler_scope_chain() {
    let mut sess = session(
        "<html><body><form id=\"f\"><input name=\"word\" value=\"ember\"><input id=\"q\">\
         <img name=\"pic\"><input type=\"image\" name=\"imgbtn\"><input type=\"radio\" name=\"r\">\
         <input type=\"radio\" name=\"r\"><input name=\"id\" value=\"shadow\">\
         <button id=\"b\" type=\"button\" onclick=\"window.scoped = [word.value, ext.name, \
         getElementById('f').tagName, this.id].join('|')\"></button></form>\
         <input form=\"f\" name=\"ext\"></body></html>",
    );
    let got = sess
        .eval_script(
            "var f = document.getElementById('f');\
             [typeof f.word, f.word.value, f.q.id, f.ext.name, f.pic.tagName, String(f.imgbtn), \
              f.r.length, 'word' in f, Object.keys(f).indexOf('word'), f.id.value, f.nope === undefined].join(',')",
        )
        .unwrap();
    assert_eq!(
        got,
        "object,ember,q,ext,IMG,undefined,2,true,-1,shadow,true"
    );
    let scoped = sess
        .eval_script("document.getElementById('b').click(); window.scoped")
        .unwrap();
    assert_eq!(scoped, "ember|ext|FORM|b");
}

/// 表单命名属性有多个候选时返回活的 RadioNodeList（HTML §4.10.3 named getter、§2.7.4
/// RadioNodeList：继承 NodeList，`value` 读首个选中的单选按钮的值、写入选中值匹配的第一个单选按钮）。
/// 期望值全部取自 CfT 158（Linux，headless）对同一段脚本的实测输出。
#[test]
fn form_named_properties_return_a_live_radio_node_list() {
    let mut sess = session(
        "<html><body><form id=\"f\">\
         <input type=\"radio\" name=\"r\" value=\"a\"><input type=\"radio\" name=\"r\" value=\"b\">\
         <input type=\"radio\" id=\"r\">\
         <input type=\"text\" name=\"t\" value=\"t1\"><input type=\"text\" name=\"t\" value=\"t2\">\
         <img name=\"p\"><img name=\"p\">\
         <input type=\"checkbox\" name=\"c\" value=\"x\"><input type=\"radio\" name=\"c\" value=\"y\">\
         </form><input type=\"radio\" name=\"r\" value=\"z\" form=\"f\"></body></html>",
    );
    let got = sess
        .eval_script(
            r#"const L = [];
            const log = (k, v) => L.push(k + '=' + (typeof v === 'string' ? JSON.stringify(v) : String(v)));
            const f = document.getElementById('f');
            const r = f.r;
            log('ctor', r.constructor.name); log('tag', Object.prototype.toString.call(r));
            log('isRNL', r instanceof RadioNodeList); log('isNL', r instanceof NodeList);
            log('protoChain', Object.getPrototypeOf(RadioNodeList.prototype) === NodeList.prototype);
            log('same', f.r === f.r);
            log('len', r.length); log('val0', r.value);
            log('items', Array.from(r, e => e.value || e.id).join());
            log('idx0', r[0] === r.item(0)); log('item9', r.item(9)); log('idx9', r[9]);
            log('keys', Object.keys(r).join()); log('ownNames', Object.getOwnPropertyNames(r).join());
            log('has1', '1' in r); log('has9', '9' in r);
            r[1].checked = true; log('val1', r.value);
            f.querySelector('#r').checked = true; log('valOn', r.value);
            r.value = 'a'; log('afterSetA', [...r].map(e => e.checked).join());
            r.value = 'nomatch'; log('afterSetNo', [...r].map(e => e.checked).join());
            r.value = 'on'; log('afterSetOn', [...r].map(e => e.checked).join());
            r.value = 'z'; log('afterSetZ', [...r].map(e => e.checked).join());
            const n = document.createElement('input'); n.type = 'radio'; n.name = 'r'; n.value = 'new'; f.appendChild(n);
            log('liveAdd', r.length);
            f.querySelectorAll('[name=r]').forEach((e, i) => { if (i < 3) e.remove(); });
            document.querySelector('input[value=z]').remove();
            log('liveRemove', r.length); log('nowGetter', (f.r instanceof RadioNodeList) + '/' + f.r.tagName); log('nowId', f.r && f.r.id);
            f.querySelector('#r').remove(); log('afterAll', r.length + '/' + Object.prototype.toString.call(f.r));
            const t = f.t; log('tval', t.value); t.value = 't1'; log('tchk', t[0].value);
            log('pImg', Object.prototype.toString.call(f.p) + '/' + (f.p && f.p.length));
            const c = f.c; log('cval', c.value); c.value = 'x'; log('cx', c[0].checked); c[1].checked = true; log('cy', c.value);
            log('forEach', typeof r.forEach); log('entries', typeof r.entries); log('iter', typeof r[Symbol.iterator]);
            log('valDesc', Object.getOwnPropertyDescriptor(RadioNodeList.prototype, 'value') ? 'proto' : 'none');
            try { new RadioNodeList(); log('ctorCall', 'ok'); } catch (e) { log('ctorCall', e.constructor.name); }
            L.join('\n')"#,
        )
        .unwrap();
    let want = [
        r#"ctor="RadioNodeList""#,
        r#"tag="[object RadioNodeList]""#,
        "isRNL=true",
        "isNL=true",
        "protoChain=true",
        "same=true",
        "len=4",
        r#"val0="""#,
        r#"items="a,b,on,z""#,
        "idx0=true",
        "item9=null",
        "idx9=undefined",
        r#"keys="0,1,2,3""#,
        r#"ownNames="0,1,2,3""#,
        "has1=true",
        "has9=false",
        r#"val1="b""#,
        r#"valOn="b""#,
        r#"afterSetA="true,false,true,false""#,
        r#"afterSetNo="true,false,true,false""#,
        r#"afterSetOn="true,false,true,false""#,
        r#"afterSetZ="false,false,true,true""#,
        "liveAdd=5",
        "liveRemove=1",
        r#"nowGetter="false/INPUT""#,
        r#"nowId="r""#,
        r#"afterAll="0/[object Undefined]""#,
        r#"tval="""#,
        r#"tchk="t1""#,
        r#"pImg="[object RadioNodeList]/2""#,
        r#"cval="""#,
        "cx=false",
        r#"cy="y""#,
        r#"forEach="function""#,
        r#"entries="function""#,
        r#"iter="function""#,
        r#"valDesc="proto""#,
        r#"ctorCall="TypeError""#,
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// HTMLFormElement 的「过去名称映射」（HTML §4.10.3 named getter 第 4 步与「改变表单所有者」）：
/// 只有一个候选时记下 名字 → 元素，之后找不到候选时返回它；元素的表单所有者一旦改变（含移出再插回
/// 原表单）就删项。期望值全部取自 CfT 158 实测。
#[test]
fn form_past_names_map_follows_form_owner_changes() {
    let mut sess = session(
        "<html><body><form id=\"f\"><div id=\"d\"></div><input name=\"single\" value=\"s\">\
         <input name=\"a\"><input name=\"b\"><input name=\"c\"><input name=\"e\" form=\"f\">\
         <input name=\"g\"><input name=\"h\"><input name=\"k\" id=\"kk\"></form>\
         <form id=\"f2\"></form></body></html>",
    );
    let got = sess
        .eval_script(
            r#"const L = [];
            const log = (k, v) => L.push(k + '=' + String(v));
            const f = document.getElementById('f');
            const s = f.single; s.name = 'renamed';
            log('pastOld', f.single === s); log('pastIn', 'single' in f); log('renamed', f.renamed === s);
            s.name = 'again'; log('pastOld2', f.single === s);
            document.body.appendChild(s); log('afterMove', f.single); log('afterMoveIn', 'single' in f);
            f.appendChild(s); log('afterBack', f.single);
            const u = document.createElement('input'); u.name = 'uu'; f.appendChild(u); u.name = 'vv'; log('neverAccessed', f.uu);
            const a = f.a; a.name = 'a2'; f.appendChild(a); log('moveWithin', f.a === a);
            const b = f.b; b.name = 'b2'; document.getElementById('d').appendChild(b); log('moveIntoDiv', f.b === b);
            const c = f.c; c.name = 'c2'; c.setAttribute('form', 'f'); log('formAttrSame', f.c === c);
            const e = f.e; e.name = 'e2'; e.removeAttribute('form'); log('formAttrRemovedStillInside', f.e === e);
            const g = f.g; g.name = 'g2'; f.remove(); log('formDetached', f.g === g); document.body.prepend(f); log('formBack', f.g === g);
            const h = f.h; h.name = 'h2'; h.setAttribute('form', 'f2'); log('toF2', f.h); h.removeAttribute('form'); log('backFromF2', f.h);
            const k = f.k; k.name = 'k2'; log('byId', f.kk === k); log('pastK', f.k === k);
            const n = document.createElement('input'); n.name = 'k'; f.appendChild(n); log('newCandidateWins', f.k === n);
            n.remove(); log('pastAfterCandidateGone', f.k === k);
            const x1 = document.createElement('input'); x1.name = 'x'; const x2 = document.createElement('input'); x2.name = 'x';
            f.append(x1, x2);
            const lst = f.x; x2.remove(); log('singleAfterList', f.x === x1); x1.name = 'y'; log('pastX', f.x === x1);
            const w = document.createElement('input'); w.name = 'w'; f.appendChild(w); f.w; w.name = 'w2';
            document.getElementById('d').innerHTML = '<i></i>'; log('innerHTMLElsewhere', f.w === w);
            const im = document.createElement('input'); im.name = 'im'; f.appendChild(im); f.im; im.type = 'image'; log('typeImage', f.im === im);
            log('ownNamesHasK', Object.getOwnPropertyNames(f).includes('k'));
            L.join('\n')"#,
        )
        .unwrap();
    let want = [
        "pastOld=true",
        "pastIn=true",
        "renamed=true",
        "pastOld2=true",
        "afterMove=undefined",
        "afterMoveIn=false",
        "afterBack=undefined",
        "neverAccessed=undefined",
        "moveWithin=false",
        "moveIntoDiv=false",
        "formAttrSame=true",
        "formAttrRemovedStillInside=true",
        "formDetached=true",
        "formBack=true",
        "toF2=undefined",
        "backFromF2=undefined",
        "byId=true",
        "pastK=true",
        "newCandidateWins=true",
        "pastAfterCandidateGone=false",
        "singleAfterList=true",
        "pastX=true",
        "innerHTMLElsewhere=true",
        "typeImage=true",
        "ownNamesHasK=false",
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// form.elements 是活的 HTMLFormControlsCollection（HTML §4.10.3、§2.7.3）：列出元素（不含 type=image
/// 的 input，含 form 属性关联的外部控件）按树序，同一个对象；namedItem 多个候选时返回表单的
/// RadioNodeList（与 f.r 同一个对象），没有候选时为 null（不查过去名称映射，不含 img）；命名属性
/// 按先 id 后 name 列出。fieldset.elements 是 HTMLCollection。期望值全部取自 CfT 158 实测。
#[test]
fn form_elements_is_a_live_html_form_controls_collection() {
    let mut sess = session(
        r#"<html><body><form id="f"><input type="radio" name="r" value="a"><input type="radio" name="r" value="b"><input type="radio" id="r"><fieldset name="fs"><input type="text" name="t" id="t1" value="t1"><output name="o"></output></fieldset><input type="text" name="t" value="t2"><input type="image" name="im"><img name="p"><object name="ob"></object><select name="s"><option>x</option></select><textarea name="ta"></textarea><button name="bt">b</button><input type="text" id="dual" name="dn"><label name="lab">l</label></form><input type="radio" name="r" value="z" form="f"><form id="g"><input type="radio" name="r" value="g1" checked></form><input type="radio" name="r" value="nf1"><input type="radio" name="r" value="nf2" checked><input type="radio" name="R" value="nf3" checked></body></html>"#,
    );
    let got = sess
        .eval_script(
            r#"(() => { const L = [];
const log = (k, v) => L.push(k + '=' + (typeof v === 'string' ? JSON.stringify(v) : String(v)));
const f = document.getElementById('f'); const e = f.elements;
log('tag', Object.prototype.toString.call(e)); log('ctor', e.constructor.name);
log('isHC', e instanceof HTMLCollection); log('proto', Object.getPrototypeOf(HTMLFormControlsCollection.prototype) === HTMLCollection.prototype);
log('same', f.elements === f.elements); log('len', e.length);
log('list', Array.from(e, x => x.tagName.toLowerCase() + ':' + (x.name || x.id)).join());
log('item0', e.item(0) === e[0]); log('item99', e.item(99)); log('idx99', e[99]); log('itemNeg', e.item(-1)); log('itemStr', e.item('1') === e[1]);
log('nR', Object.prototype.toString.call(e.namedItem('r'))); log('nRsame', e.namedItem('r') === f.r); log('nRlen', e.namedItem('r').length);
log('nRprop', e.r === f.r); log('nT', Object.prototype.toString.call(e.t)); log('nT1', e.namedItem('t1') === document.getElementById('t1'));
log('nNone', e.namedItem('zz')); log('nNoneProp', e.zz); log('nEmpty', e.namedItem('')); log('nIm', e.namedItem('im')); log('nP', e.namedItem('p')); log('nLab', e.namedItem('lab'));
log('nDual', e.namedItem('dual') === e.namedItem('dn')); log('nFs', e.fs && e.fs.tagName);
log('keys', Object.keys(e).join()); log('own', Object.getOwnPropertyNames(e).join());
log('inR', 'r' in e); log('in0', '0' in e); log('inZZ', 'zz' in e);
log('desc0', JSON.stringify(Object.getOwnPropertyDescriptor(e, '0') && Object.getOwnPropertyDescriptor(e, '0').writable));
log('descR', JSON.stringify(Object.getOwnPropertyDescriptor(e, 'dn') && [Object.getOwnPropertyDescriptor(e, 'dn').enumerable, Object.getOwnPropertyDescriptor(e, 'dn').writable]));
try { e[0] = 1; log('set0', e[0].tagName); } catch (x) { log('set0', x.constructor.name); }
e.foo = 1; log('expando', e.foo);
e.item = 5; log('shadowItem', typeof e.item);
const n = document.createElement('input'); n.name = 'nn'; f.appendChild(n); log('liveLen', e.length); log('liveNamed', e.nn === n);
n.remove(); log('liveRm', e.length);
log('fsEl', Object.prototype.toString.call(f.querySelector('fieldset').elements)); log('fsLen', f.querySelector('fieldset').elements.length);
log('fsNamed', f.querySelector('fieldset').elements.namedItem('t').tagName);
try { new HTMLFormControlsCollection(); } catch (x) { log('ctorCall', x.constructor.name); }
log('iter', typeof e[Symbol.iterator]); log('forEach', typeof e.forEach);
log('nItemNamed', e.namedItem.length + '/' + e.item.length);
log('hcGlobal', typeof HTMLCollection);
return L.join('\n'); })()"#,
        )
        .unwrap();
    let want = [
        r#"tag="[object HTMLFormControlsCollection]""#,
        r#"ctor="HTMLFormControlsCollection""#,
        r#"isHC=true"#,
        r#"proto=true"#,
        r#"same=true"#,
        r#"len=13"#,
        r#"list="input:r,input:r,input:r,fieldset:fs,input:t,output:o,input:t,object:ob,select:s,textarea:ta,button:bt,input:dn,input:r""#,
        r#"item0=true"#,
        r#"item99=null"#,
        r#"idx99=undefined"#,
        r#"itemNeg=null"#,
        r#"itemStr=true"#,
        r#"nR="[object RadioNodeList]""#,
        r#"nRsame=true"#,
        r#"nRlen=4"#,
        r#"nRprop=true"#,
        r#"nT="[object RadioNodeList]""#,
        r#"nT1=true"#,
        r#"nNone=null"#,
        r#"nNoneProp=undefined"#,
        r#"nEmpty=null"#,
        r#"nIm=null"#,
        r#"nP=null"#,
        r#"nLab=null"#,
        r#"nDual=true"#,
        r#"nFs="FIELDSET""#,
        r#"keys="0,1,2,3,4,5,6,7,8,9,10,11,12,r,fs,t1,t,o,ob,s,ta,bt,dual,dn""#,
        r#"own="0,1,2,3,4,5,6,7,8,9,10,11,12,r,fs,t1,t,o,ob,s,ta,bt,dual,dn""#,
        r#"inR=true"#,
        r#"in0=true"#,
        r#"inZZ=false"#,
        r#"desc0="false""#,
        r#"descR="[true,false]""#,
        r#"set0="INPUT""#,
        r#"expando=1"#,
        r#"shadowItem="number""#,
        r#"liveLen=14"#,
        r#"liveNamed=true"#,
        r#"liveRm=13"#,
        r#"fsEl="[object HTMLCollection]""#,
        r#"fsLen=2"#,
        r#"fsNamed="INPUT""#,
        r#"ctorCall="TypeError""#,
        r#"iter="function""#,
        r#"forEach="undefined""#,
        r#"nItemNamed="1/undefined""#,
        r#"hcGlobal="function""#,
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// IDL `checked = true` 按单选按钮组规则（HTML §4.10.5.1.15 / §4.10.5.1.18）取消同组其它单选按钮：
/// 同一棵树、type=radio、name 非空且相同（区分大小写）、表单所有者相同（form 属性关联的外部控件与
/// 表单内的同组，没有表单所有者的另成一组）。click() 激活、取消后的恢复与 RadioNodeList.value 写入
/// 走同一个入口。期望值全部取自 CfT 158 实测。
#[test]
fn setting_checked_unchecks_the_rest_of_the_radio_group() {
    let mut sess = session(
        r#"<html><body><form id="f"><input type="radio" name="r" value="a"><input type="radio" name="r" value="b"><input type="radio" id="r"><fieldset name="fs"><input type="text" name="t" id="t1" value="t1"><output name="o"></output></fieldset><input type="text" name="t" value="t2"><input type="image" name="im"><img name="p"><object name="ob"></object><select name="s"><option>x</option></select><textarea name="ta"></textarea><button name="bt">b</button><input type="text" id="dual" name="dn"><label name="lab">l</label></form><input type="radio" name="r" value="z" form="f"><form id="g"><input type="radio" name="r" value="g1" checked></form><input type="radio" name="r" value="nf1"><input type="radio" name="r" value="nf2" checked><input type="radio" name="R" value="nf3" checked></body></html>"#,
    );
    let got = sess
        .eval_script(
            r#"(() => { const L = [];
const log = (k, v) => L.push(k + '=' + (typeof v === 'string' ? JSON.stringify(v) : String(v)));
const q = s => document.querySelector(s); const st = () => Array.from(document.querySelectorAll('input[type=radio]'), x => (x.value) + ':' + (x.checked ? 1 : 0)).join();
log('init', st());
q('[value=a]').checked = true; log('setA', st());
q('[value=z]').checked = true; log('setZ', st());
q('[value=nf1]').checked = true; log('setNf1', st());
q('[value=g1]').checked = false; log('unsetG1', st());
q('[value=b]').checked = true; q('[value=b]').checked = true; log('setBtwice', st());
q('#r').checked = true; log('noName', st());
q('[value=nf3]').checked = true; q('[value=nf1]').checked = true; log('caseSensitive', st());
const d = document.createElement('div'); d.innerHTML = '<input type=radio name=r value=d1 checked><input type=radio name=r value=d2>';
d.lastChild.checked = true; log('detached', Array.from(d.children, x => x.checked ? 1 : 0).join() + '/' + st());
q('[value=a]').click(); log('clickA', st());
q('[value=z]').addEventListener('click', e => e.preventDefault(), { once: true });
q('[value=z]').click(); log('clickZcanceled', st());
q('[value=z]').click(); log('clickZ', st());
const cb = document.createElement('input'); cb.type = 'checkbox'; cb.name = 'r'; document.body.appendChild(cb); cb.checked = true; log('checkbox', cb.checked + '/' + st());
const f = document.getElementById('f'); f.elements.namedItem('r').value = 'b'; log('rnlValue', st());
return L.join('\n'); })()"#,
        )
        .unwrap();
    let want = [
        r#"init="a:0,b:0,on:0,z:0,g1:1,nf1:0,nf2:1,nf3:1""#,
        r#"setA="a:1,b:0,on:0,z:0,g1:1,nf1:0,nf2:1,nf3:1""#,
        r#"setZ="a:0,b:0,on:0,z:1,g1:1,nf1:0,nf2:1,nf3:1""#,
        r#"setNf1="a:0,b:0,on:0,z:1,g1:1,nf1:1,nf2:0,nf3:1""#,
        r#"unsetG1="a:0,b:0,on:0,z:1,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"setBtwice="a:0,b:1,on:0,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"noName="a:0,b:1,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"caseSensitive="a:0,b:1,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"detached="0,1/a:0,b:1,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"clickA="a:1,b:0,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"clickZcanceled="a:1,b:0,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"clickZ="a:0,b:0,on:1,z:1,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"checkbox="true/a:0,b:0,on:1,z:1,g1:0,nf1:1,nf2:0,nf3:1""#,
        r#"rnlValue="a:0,b:1,on:1,z:0,g1:0,nf1:1,nf2:0,nf3:1""#,
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

// ---------- 表单控件：激活行为把状态写回属性，供排版引擎绘制 ----------

#[test]
fn form_activation_writes_checked_selected_and_value_state() {
    let html = r#"<!DOCTYPE html><html><body>
<label id="l1"><input type="checkbox" id="c"> dark</label>
<input type="radio" name="g" id="r1" checked><input type="radio" name="g" id="r2">
<input type="checkbox" id="d" disabled>
<input type="checkbox" id="p">
<select id="s"><option value="a">A</option><option value="b">B</option></select>
<textarea id="t">old</textarea>
<script>
var log = [];
document.getElementById('c').addEventListener('input', function () { log.push('input'); });
document.getElementById('c').addEventListener('change', function () { log.push('change'); });
document.getElementById('d').addEventListener('click', function () { log.push('disabled-click'); });
document.getElementById('p').addEventListener('click', function (e) { e.preventDefault(); });
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    // 点击 label 转交给其中的复选框。
    assert!(sess.click("#l1").unwrap());
    assert!(sess.click("#r2").unwrap());
    assert!(sess.click("#d").unwrap());
    assert!(sess.click("#p").unwrap());
    sess.eval_script(
        "document.getElementById('s').value = 'b'; document.getElementById('t').value = 'new';",
    )
    .unwrap();
    assert_eq!(sess.eval_script("log.join(',')").unwrap(), "input,change");
    assert_eq!(
        sess.eval_script(
            "document.getElementById('s').selectedIndex + ':' + document.getElementById('t').value"
        )
        .unwrap(),
        "1:new"
    );
    sess.with_dom(|dom| {
        let has = |sel: &str, attr: &str| {
            let id = dom.query_selector(dom.document, sel).unwrap().unwrap();
            dom.has_attr(id, attr)
        };
        assert!(has("#c", "checked"));
        assert!(!has("#r1", "checked"));
        assert!(has("#r2", "checked"));
        assert!(!has("#d", "checked"));
        assert!(!has("#p", "checked"));
        assert!(has("option[value=b]", "selected"));
        assert!(!has("option[value=a]", "selected"));
        let t = dom.query_selector(dom.document, "#t").unwrap().unwrap();
        assert_eq!(dom.text_content(t), "new");
    })
    .unwrap();
}

/// 排队待投递的 `postMessage` 消息受页面级字节配额约束：超限抛 `DataCloneError`（Chrome 序列化器
/// 分配失败时的同一异常），投递后额度归还，可以再发。
#[test]
fn pending_post_messages_are_byte_capped_and_released_on_delivery() {
    let config = ScriptConfig {
        max_message_bytes: 4096,
        ..ScriptConfig::default()
    };
    let mut s = ScriptSession::new("<!DOCTYPE html><html><body></body></html>", config).unwrap();
    let first = s
        .eval_script(
            "window.got = 0; window.addEventListener('message', function (e) { got += e.data.length; });\
             var big = 'x'.repeat(1500); var r = [];\
             for (var i = 0; i < 4; i++) {\
               try { postMessage(big, '*'); r.push('ok'); } catch (e) { r.push(e.name + ':' + (e instanceof DOMException)); }\
             }\
             r.join()",
        )
        .unwrap();
    assert_eq!(first, "ok,ok,DataCloneError:true,DataCloneError:true");
    s.settle_timers().unwrap();
    assert_eq!(s.eval_script("String(got)").unwrap(), "3000");
    // 投递后额度归还。
    let again = s
        .eval_script(
            "try { postMessage(big, '*'); postMessage(big, '*'); 'ok' } catch (e) { e.name }",
        )
        .unwrap();
    assert_eq!(again, "ok");
}

/// 子框架不各拿一整份 DOM 配额：节点 / 字节 / 属性上限按整个页面（全部框架的文档合计）计；
/// 子框架的垫片安装消耗从页面执行步预算扣除。
#[test]
fn subframes_share_the_page_dom_quota_and_step_budget() {
    let config = ScriptConfig {
        max_dom_nodes: 60,
        ..ScriptConfig::default()
    };
    let mut page = ScriptSession::new(
        "<!DOCTYPE html><html><body><iframe></iframe><iframe></iframe></body></html>",
        config.clone(),
    )
    .unwrap();
    page.run_document_scripts().unwrap();
    let owner = page.frame_elements().unwrap()[0].handle;
    let before = page.steps_used().unwrap();
    // 子框架文档 40 个节点：单独看放得下，加上主文档也放得下。
    let small: String = (0..36).map(|_| "<i></i>").collect();
    let mut child = page
        .open_frame(
            owner,
            &format!("<html><body>{small}</body></html>"),
            config.clone(),
            OriginPolicy::Inherit,
        )
        .unwrap();
    assert!(
        page.steps_used().unwrap() - before > 10_000,
        "子框架垫片的安装消耗计入页面预算"
    );
    // 页面合计已近上限：任一框架再建节点都超限。
    let err = child
        .eval_script("try { for (var i = 0; i < 30; i++) document.body.appendChild(document.createElement('b')); 'ok' } catch (e) { e.name }")
        .unwrap();
    assert_eq!(err, "QuotaExceededError");
    let err = page
        .eval_script("try { for (var i = 0; i < 30; i++) document.body.appendChild(document.createElement('b')); 'ok' } catch (e) { e.name }")
        .unwrap();
    assert_eq!(err, "QuotaExceededError");
    // 第二个子框架的文档放不进剩余额度。
    let owner2 = page.frame_elements().unwrap()[1].handle;
    let r = page.open_frame(
        owner2,
        &format!("<html><body>{small}</body></html>"),
        config,
        OriginPolicy::Inherit,
    );
    assert!(r.is_err(), "超出页面配额的子框架文档应被拒绝");
}

/// 不能把页面发出的自动播放、定时器或其它协议转成宿主操作。
#[test]
fn media_play_requires_host_activation_and_a_sound_source() {
    let mut s = ScriptSession::new(
        r#"<audio id="a"><source src="sound://allowed.ogg"></audio>
    <video id="v" src="sound://movie"></video><button id="b">play</button>
    <script>
    const a = document.querySelector('audio');
    const v = document.querySelector('video');
    let state = '';
    a.play().catch(e=>state=e.name);
    document.getElementById('b').onclick = () => {
      v.play().catch(()=>{});
      new Audio('entry://forbidden').play().catch(()=>{});
      new Audio('file:///bad').play().catch(()=>{});
      new Audio('https://example.org/test.mp3').play().catch(()=>{});
      a.play().then(()=>state='queued');
      new Audio('sound://duplicate').play().catch(()=>{});
      setTimeout(()=>a.play().catch(()=>{}),0);
    };
    </script>"#,
        ScriptConfig {
            media_requests: true,
            ..Default::default()
        },
    )
    .unwrap();
    let report = s.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.media_denied, 1);
    assert_eq!(s.eval_script("state").unwrap(), "NotAllowedError");
    assert_eq!(
        s.eval_script(concat!(
            "a instanceof HTMLMediaElement && a instanceof HTMLAudioElement",
            " && v instanceof HTMLVideoElement && !(v instanceof HTMLAudioElement)",
            " && !('play' in document.body)"
        ))
        .unwrap(),
        "true"
    );
    s.eval_script("document.getElementById('b').click()")
        .unwrap();
    s.settle_timers().unwrap();
    assert!(s.take_host_actions().unwrap().is_empty());
    assert_eq!(s.eval_script("state").unwrap(), "NotAllowedError");
    assert_eq!(
        s.eval_script("new Audio('sound://ok').src").unwrap(),
        "sound://ok"
    );
    assert!(s.host_actions().unwrap().is_empty());
    assert!(s.click("#b").unwrap());
    assert_eq!(s.eval_script("state").unwrap(), "queued");
    assert_eq!(
        s.take_host_actions().unwrap(),
        vec![HostAction::PlaySound("allowed.ogg".into())]
    );
}

#[test]
fn media_requests_share_limits_with_links() {
    let mut s = ScriptSession::new(
        r#"<button id="b">play</button>
      <script>document.getElementById('b').onclick = () => {
        new Audio('sound://way-too-long').play().catch(()=>{});
        new Audio('sound://ok').play().catch(()=>{});
        location.href='entry://x';
      };</script>"#,
        ScriptConfig {
            media_requests: true,
            max_host_action_bytes: 12,
            max_host_actions: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(s.run_document_scripts().unwrap().errors.is_empty());
    assert!(s.click("#b").unwrap());
    assert!(s.click("#b").unwrap());
    assert_eq!(
        s.take_host_actions().unwrap(),
        vec![HostAction::PlaySound("ok".into())]
    );
}
