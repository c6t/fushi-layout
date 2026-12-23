//! Web API 补全（`web_shim.js`、`layout_bridge.rs`）的回归：几何与同步布局、style / classList /
//! dataset、事件模型（激活行为、on* 处理器、passive / signal）、存储、MutationObserver、
//! DOMParser / template、TextEncoder、Intl 子集。期望值按 Chromium 的行为手写（原创用例）。
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use fl_script::{
    ElementLayout, LayoutProvider, LayoutRect, LayoutSnapshot, ScriptConfig, ScriptSession,
};

fn session(html: &str) -> ScriptSession {
    ScriptSession::new(html, ScriptConfig::default()).unwrap()
}

fn eval(sess: &mut ScriptSession, code: &str) -> String {
    sess.eval_script(code).unwrap()
}

/// 排版快照里滚动偏移保留属性的实际名字（带进程级随机后缀）。
fn scroll_attr() -> &'static str {
    fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR)
}

/// 排版快照里视口滚动保留属性的实际名字。
fn viewport_attr() -> &'static str {
    fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR)
}

/// 固定布局：按元素路径给出盒子，并记录被调用的次数（检验「DOM 没变就不重排」）。
#[derive(Debug)]
struct FakeLayout {
    calls: Arc<AtomicUsize>,
}

impl LayoutProvider for FakeLayout {
    fn layout(&self, html: &str) -> Result<LayoutSnapshot, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut elements = HashMap::new();
        let mut boxed =
            |path: &str, x: f64, y: f64, w: f64, h: f64, border: f64, style: &[(&str, &str)]| {
                let mut m = BTreeMap::new();
                for (k, v) in style {
                    m.insert((*k).to_owned(), (*v).to_owned());
                }
                elements.insert(
                    path.to_owned(),
                    ElementLayout {
                        has_box: true,
                        border_box: LayoutRect {
                            x,
                            y,
                            width: w,
                            height: h,
                        },
                        layout_box: None,
                        fragments: Vec::new(),
                        border: [border; 4],
                        scroll_size: [w - 2.0 * border, h - 2.0 * border + 40.0],
                        style: m,
                        scroll_offset: [0.0, 0.0],
                        // 与 scroll_size 一致：竖向溢出 40，横向不溢出（只有滚动容器才用得上）。
                        scroll_range: [[0.0, 0.0], [0.0, 40.0]],
                        scrollbar: [0.0; 4],
                    },
                );
            };
        // html / body / #bar（body 的第 1 个元素子节点）/ #pos（第 2 个，定位元素）/ #pos > span
        boxed("", 0.0, 0.0, 320.0, 200.0, 0.0, &[("display", "block")]);
        boxed("1", 8.0, 8.0, 304.0, 184.0, 0.0, &[("display", "block")]);
        boxed(
            "1/0",
            8.0,
            8.0,
            120.5,
            20.25,
            2.0,
            &[
                ("display", "block"),
                ("width", "116.5px"),
                ("overflow-y", "auto"),
                ("overflow-x", "hidden"),
            ],
        );
        boxed(
            "1/1",
            18.0,
            40.0,
            100.0,
            50.0,
            1.0,
            &[("display", "block"), ("position", "relative")],
        );
        boxed(
            "1/1/0",
            30.0,
            52.0,
            10.0,
            10.0,
            0.0,
            &[("display", "inline")],
        );
        // 文档里有 data-wide 时把 #bar 变宽（模拟 DOM 变化后的重排）。
        if html.contains("data-wide") {
            boxed("1/0", 8.0, 8.0, 240.0, 20.25, 2.0, &[("display", "block")]);
        }
        // #s 是折成两行的行内盒：两个行盒片段（border box 保持上面的值，旧用例的偏移不变）。
        if let Some(span) = elements.get_mut("1/1/0") {
            span.fragments = vec![
                LayoutRect {
                    x: 60.0,
                    y: 52.0,
                    width: 40.0,
                    height: 16.0,
                },
                LayoutRect {
                    x: 20.0,
                    y: 72.0,
                    width: 30.0,
                    height: 16.0,
                },
            ];
        }
        // 排版快照里的滚动偏移（引擎会再夹取一次；这里原样采用，只给 #bar）。
        if let Some(at) = html.find(&format!("{}=\"", scroll_attr())) {
            let rest = &html[at + scroll_attr().len() + 2..];
            let raw = &rest[..rest.find('"').unwrap()];
            let mut it = raw.split(' ').map(|v| v.parse::<f64>().unwrap());
            let offset = [it.next().unwrap(), it.next().unwrap()];
            if let Some(bar) = elements.get_mut("1/0") {
                bar.scroll_offset = offset;
            }
        }
        // RTL 滚动容器：文档里有 data-rtl 时 #bar 的滚动原点在右侧，scrollLeft 取 [−60, 0]。
        if html.contains("data-rtl") {
            if let Some(bar) = elements.get_mut("1/0") {
                bar.style.insert("overflow-x".to_owned(), "auto".to_owned());
                bar.scroll_range = [[-60.0, 0.0], [0.0, 0.0]];
            }
        }
        // 视口：文档高 780（视口 480），可滚动 [0, 300]。按快照里的滚动位置把所有盒子上移。
        let viewport_scroll_range = [[0.0, 0.0], [0.0, 300.0]];
        let mut viewport_scroll = [0.0, 0.0];
        if let Some(at) = html.find(&format!("{}=\"", viewport_attr())) {
            let rest = &html[at + viewport_attr().len() + 2..];
            let raw = &rest[..rest.find('"').unwrap()];
            let mut it = raw.split(' ').map(|v| v.parse::<f64>().unwrap());
            viewport_scroll = [it.next().unwrap(), it.next().unwrap()];
            for e in elements.values_mut() {
                e.border_box.y -= viewport_scroll[1];
            }
        }
        // 动画快照标记：把第一条动画的当前时间写成根元素的自定义属性 `--anim-time`
        // （检验同步布局与渲染快照带的是同一份动画状态）。
        if let Some(at) = html.find("&quot;time&quot;:") {
            let rest = &html[at + "&quot;time&quot;:".len()..];
            let end = rest.find([',', '}']).unwrap();
            if let Some(root) = elements.get_mut("") {
                root.style
                    .insert("--anim-time".to_owned(), rest[..end].to_owned());
            }
        }
        Ok(LayoutSnapshot {
            viewport: [320.0, 480.0],
            elements,
            viewport_scroll,
            viewport_scroll_range,
        })
    }

    fn match_media(&self, query: &str) -> bool {
        query == "(fake-feature)"
    }
}

fn layout_session(html: &str) -> (ScriptSession, Arc<AtomicUsize>) {
    layout_session_with(html, ScriptConfig::default())
}

fn layout_session_with(html: &str, base: ScriptConfig) -> (ScriptSession, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let cfg = ScriptConfig {
        layout_provider: Some(Arc::new(FakeLayout {
            calls: Arc::clone(&calls),
        })),
        ..base
    };
    (ScriptSession::new(html, cfg).unwrap(), calls)
}

const GEOMETRY_DOC: &str = "<!DOCTYPE html><html><head></head><body>\
    <div id=bar></div><div id=pos><span id=s>x</span></div><p id=gone style=\"display:none\"></p>\
    </body></html>";

#[test]
fn geometry_comes_from_layout_provider() {
    let (mut s, calls) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        r#"
        var bar = document.getElementById('bar');
        var span = document.getElementById('s');
        var r = bar.getBoundingClientRect();
        [r.x, r.width, r.right, bar.offsetWidth, bar.offsetHeight, bar.clientWidth, bar.clientTop,
         bar.offsetTop, span.offsetParent.id, span.offsetLeft, span.offsetTop, span.clientWidth,
         innerWidth, document.documentElement.clientWidth, getComputedStyle(bar).width,
         document.getElementById('gone').getClientRects().length,
         document.getElementById('gone').offsetParent].join()
        "#,
    );
    // offsetLeft / offsetTop 相对 offsetParent（#pos）的 padding 边：30 - (18 + 1)、52 - (40 + 1)；
    // 行内元素 clientWidth 为 0；body 未定位时偏移相对文档。
    // clientWidth = SnapSizeToPixel(116.5, 8 + 2) = round(126.5) − 10 = 117（Chrome 158 实测同一盒子为 117）。
    assert_eq!(
        out,
        "8,120.5,128.5,121,20,117,2,8,pos,11,11,0,320,320,116.5px,0,"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "DOM 没变只排一次版");
    // 改树后下一次几何查询同步重排。
    let out = eval(&mut s, "bar.setAttribute('data-wide', ''); bar.offsetWidth");
    assert_eq!(out, "240");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn match_media_is_evaluated_by_layout_provider() {
    let (mut s, _) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        "var q = matchMedia('(fake-feature)'); \
         [q.matches, matchMedia('(min-width: 1px)').matches, q.media].join()",
    );
    assert_eq!(out, "true,false,(fake-feature)");
    // 没有布局提供者（单独使用 fl_script）时没有媒体环境，一律不命中。
    let mut bare = session(GEOMETRY_DOC);
    assert_eq!(eval(&mut bare, "String(matchMedia('').matches)"), "false");
}

#[test]
fn sync_layout_carries_current_animation_state() {
    let (mut s, calls) = layout_session(GEOMETRY_DOC);
    let style = "getComputedStyle(document.documentElement).getPropertyValue('--anim-time')";
    let out = eval(
        &mut s,
        &format!(
            "var a = document.getElementById('bar').animate([{{opacity: 0}}, {{opacity: 1}}], 1000); \
             a.currentTime = 250; {style}"
        ),
    );
    assert_eq!(out, "250");
    let laid = calls.load(Ordering::SeqCst);
    // DOM 没变、动画时间变了：同步布局重新排版，读到新的时刻。
    assert_eq!(
        eval(&mut s, &format!("a.currentTime = 600; {style}")),
        "600"
    );
    assert_eq!(calls.load(Ordering::SeqCst), laid + 1);
    // 时间不变时复用缓存。
    assert_eq!(eval(&mut s, style), "600");
    assert_eq!(calls.load(Ordering::SeqCst), laid + 1);
    // 取消后没有仍有效果的动画，快照不带标记。
    assert_eq!(eval(&mut s, &format!("a.cancel(); {style}")), "");
}

#[test]
fn scroll_offsets_clamp_to_scrollable_range() {
    let (mut s, _) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        r#"
        var bar = document.getElementById('bar');
        bar.scrollTop = 1000;
        bar.scrollLeft = 50;
        var pos = document.getElementById('pos');
        pos.scrollTop = 10;
        [bar.scrollTop, bar.scrollLeft, bar.scrollHeight, pos.scrollTop].join()
        "#,
    );
    // #bar：overflow-y auto，可滚动高度 (20.25 - 4 + 40) - 16.25 = 40；overflow-x hidden 但内容不溢出。
    assert_eq!(out, "40,0,56,0");
}

#[test]
fn approximate_geometry_without_provider_is_unchanged() {
    let mut s = session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        "var b = document.getElementById('bar'); [b.offsetWidth, b.offsetHeight, \
         document.getElementById('gone').offsetWidth, innerWidth].join()",
    );
    assert_eq!(out, "100,20,0,360");
}

#[test]
fn computed_style_survives_multibyte_font_names() {
    let mut s=session("<style>p {font-family:日本語です}</style><p style='font-family:汉字字体'>A</p><script>window.family=getComputedStyle(document.querySelector('p')).fontFamily</script>");
    let report = s.run_document_scripts().unwrap();
    assert!(report.errors.is_empty());
    assert!(eval(&mut s, "window.family").contains("汉字字体"));
    assert_eq!(eval(&mut s, "1+2"), "3");
}

#[test]
fn inline_style_declaration_keeps_priority_and_order() {
    let mut s = session("<div id=d style=\"color: red; margin: 0 !important\"></div>");
    let out = eval(
        &mut s,
        r#"
        var st = document.getElementById('d').style;
        st.setProperty('color', 'blue');
        st.setProperty('--gap', ' 4px ', 'important');
        st.webkitTransform = 'none';
        st.cssFloat = 'left';
        var r = [st.length, st[0], st.getPropertyPriority('margin'), st.getPropertyValue('--gap'),
                 st.color, document.getElementById('d').getAttribute('style')];
        st.removeProperty('color');
        st.cssText = '';
        r.push(document.getElementById('d').getAttribute('style'));
        r.join('|')
        "#,
    );
    assert_eq!(
        out,
        "5|color|important|4px|blue|color: blue; margin: 0 !important; --gap: 4px !important; \
         -webkit-transform: none; float: left;|"
    );
}

#[test]
fn class_list_follows_ordered_set_rules() {
    let mut s = session("<div id=a class=\"x  y x\"></div><div id=b></div>");
    let out = eval(
        &mut s,
        r#"
        function name(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
        var a = document.getElementById('a'), b = document.getElementById('b');
        var r = [a.classList.length, a.classList.value];
        a.classList.add('z');
        r.push(a.className);
        r.push(a.classList.toggle('x'), a.classList.toggle('w', false), a.classList.replace('y', 'z'));
        r.push(a.className);
        b.classList.remove('nothing');
        r.push(b.hasAttribute('class'));
        r.push(name(function () { a.classList.add(''); }), name(function () { a.classList.add('a b'); }));
        var seen = []; a.classList.forEach(function (t) { seen.push(t); });
        r.push(seen.join('+'), Array.from(a.classList).length);
        r.join()
        "#,
    );
    assert_eq!(
        out,
        "2,x  y x,x y z,false,false,true,z,false,SyntaxError,InvalidCharacterError,z,1"
    );
}

#[test]
fn dataset_uses_html_name_conversion() {
    let mut s = session("<div id=d data-float=\"1\" data-foo-bar=\"2\" data-x-Y=\"3\"></div>");
    let out = eval(
        &mut s,
        r#"
        var d = document.getElementById('d');
        var r = [d.dataset.float, d.dataset.fooBar, 'fooBar' in d.dataset, d.dataset['foo-bar']];
        d.dataset.newKey = 7;
        delete d.dataset.float;
        var err; try { d.dataset['bad-name'] = 1; } catch (e) { err = e.name; }
        r.push(d.getAttribute('data-new-key'), d.hasAttribute('data-float'), err, Object.keys(d.dataset).join('+'));
        r.join()
        "#,
    );
    assert_eq!(out, "1,2,true,,7,false,SyntaxError,fooBar+xY+newKey");
}

#[test]
fn checkbox_activation_toggles_and_can_be_cancelled() {
    let mut s = session(
        "<label id=l><input id=c type=checkbox> CN</label><input id=c2 type=checkbox>\
         <details id=dt><summary id=sm>more</summary>body</details>",
    );
    let out = eval(
        &mut s,
        r#"
        var log = [];
        var c = document.getElementById('c'), c2 = document.getElementById('c2');
        c.addEventListener('change', function () { log.push('change:' + c.checked); });
        c.addEventListener('input', function () { log.push('input'); });
        document.getElementById('l').click();
        c2.addEventListener('click', function (e) { log.push('during:' + c2.checked); e.preventDefault(); });
        c2.click();
        log.push('after:' + c2.checked);
        document.getElementById('sm').click();
        log.push('open:' + document.getElementById('dt').open);
        log.join()
        "#,
    );
    assert_eq!(out, "input,change:true,during:true,after:false,open:true");
}

#[test]
fn window_listeners_see_bubbling_events_and_handlers_work() {
    let mut s = session(
        "<body onload=\"window.loaded = (window.loaded || 0) + 1\">\
         <a id=a href=\"#\" onclick=\"window.order.push('attr:' + this.id); return false\">x</a></body>",
    );
    let out = eval(
        &mut s,
        r#"
        window.order = [];
        var a = document.getElementById('a');
        a.addEventListener('click', function () { order.push('listener'); });
        window.addEventListener('click', function (e) { order.push('window:' + (e.currentTarget === window) + ':' + e.defaultPrevented); });
        document.addEventListener('click', function (e) { order.push('delegated:' + e.target.id); }, true);
        a.click();
        a.onclick = function () { order.push('idl'); };
        a.click();
        order.push(typeof a.onclick, document.body.onload === null);
        order.join()
        "#,
    );
    assert_eq!(
        out,
        "delegated:a,attr:a,listener,window:true:true,delegated:a,idl,listener,window:true:false,function,false"
    );
    s.run_document_scripts().unwrap();
    assert_eq!(eval(&mut s, "String(window.loaded)"), "1");
}

#[test]
fn passive_signal_and_removed_listeners() {
    let mut s = session("<div id=d></div>");
    let out = eval(
        &mut s,
        r#"
        var d = document.getElementById('d'), log = [];
        var ac = new AbortController();
        d.addEventListener('x', function () { log.push('signal'); }, { signal: ac.signal });
        d.addEventListener('x', function (e) { e.preventDefault(); log.push('passive:' + e.defaultPrevented); }, { passive: true });
        function later() { log.push('removed-ran'); }
        d.addEventListener('x', function () { d.removeEventListener('x', later); });
        d.addEventListener('x', later);
        var ev = new Event('x', { cancelable: true });
        d.dispatchEvent(ev);
        ac.abort();
        d.dispatchEvent(new Event('x'));
        log.push(ac.signal.aborted, ac.signal.reason.name, ev.composedPath().length);
        log.join()
        "#,
    );
    assert_eq!(out, "signal,passive:false,passive:false,true,AbortError,0");
}

#[test]
fn abort_signal_timeout_uses_virtual_clock() {
    let mut s = session("<div></div>");
    eval(
        &mut s,
        "window.t = AbortSignal.timeout(500); t.addEventListener('abort', function () { window.when = performance.now(); });",
    );
    s.settle_timers().unwrap();
    assert_eq!(
        eval(&mut s, "t.reason.name + ':' + when"),
        "TimeoutError:500"
    );
}

#[test]
fn local_storage_is_in_memory_and_named_access_works() {
    let mut s = session("<div></div>");
    let out = eval(
        &mut s,
        r#"
        localStorage.setItem('a', 1);
        localStorage.b = 'two';
        var r = [localStorage.length, localStorage.getItem('a'), localStorage.b, localStorage.key(1),
                 'a' in localStorage, Object.keys(localStorage).join('+'), sessionStorage.length];
        delete localStorage.a;
        localStorage.removeItem('missing');
        r.push(localStorage.length, localStorage.getItem('a'));
        localStorage.clear();
        r.push(localStorage.length);
        r.join()
        "#,
    );
    assert_eq!(out, "2,1,two,b,true,a+b,0,1,,0");
}

#[test]
fn mutation_observer_delivers_records_in_a_microtask() {
    let mut s = session("<div id=root><p id=p class=a>t</p></div>");
    let out = eval(
        &mut s,
        r#"
        var root = document.getElementById('root'), p = document.getElementById('p');
        window.log = [];
        var mo = new MutationObserver(function (records, obs) {
          records.forEach(function (r) {
            log.push(r.type + ':' + (r.attributeName || '') + ':' + (r.oldValue === null ? '-' : r.oldValue) +
                     ':' + r.addedNodes.length + '/' + r.removedNodes.length);
          });
          log.push(obs === mo);
        });
        mo.observe(root, { subtree: true, childList: true, attributeOldValue: true, characterData: true });
        p.className = 'b';
        root.appendChild(document.createElement('i'));
        p.firstChild.data = 'u';
        p.textContent = 'v';
        log.push('sync:' + log.length);
        'ok'
        "#,
    );
    assert_eq!(out, "ok");
    assert_eq!(
        eval(&mut s, "log.join()"),
        "sync:0,attributes:class:a:0/0,childList::-:1/0,characterData::-:0/0,childList::-:1/1,true"
    );
    assert_eq!(
        eval(
            &mut s,
            "mo.disconnect(); p.id = 'q'; mo.takeRecords().length"
        ),
        "0"
    );
}

#[test]
fn dom_parser_template_and_insert_adjacent() {
    let mut s =
        session("<div id=host></div><template id=t><li class=row>a</li><li>b</li></template>");
    let out = eval(
        &mut s,
        r#"
        var doc = new DOMParser().parseFromString('<title>T</title><p id=x>hi<script>window.ran = 1<\/script>', 'text/html');
        var host = document.getElementById('host');
        var tpl = document.getElementById('t');
        var frag = document.importNode(tpl.content, true);
        host.appendChild(frag);
        host.insertAdjacentHTML('afterbegin', '<b>0</b>');
        host.append('!', document.createElement('hr'));
        [doc.title, doc.getElementById('x').textContent, typeof window.ran, doc.body.parentNode.nodeName,
         tpl.content.childNodes.length, host.innerHTML, doc.ownerDocument === null,
         doc.getElementById('x').ownerDocument === doc].join('|')
        "#,
    );
    // textContent 含后代 <script> 的文本（DOMParser 不执行脚本，但脚本元素仍在 p#x 里），Chrome 158 实测为
    // `hiwindow.ran = 1`。
    assert_eq!(
        out,
        "T|hiwindow.ran = 1|undefined|HTML|2|<b>0</b><li class=\"row\">a</li><li>b</li>!<hr>|true|true"
    );
}

#[test]
fn text_encoding_and_base64() {
    let mut s = session("<div></div>");
    let out = eval(
        &mut s,
        r#"
        var bytes = new TextEncoder().encode('aé中😀\ud800');
        var round = new TextDecoder().decode(bytes);
        var bad; try { new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([0xc3])); } catch (e) { bad = e.name; }
        [Array.prototype.join.call(bytes, ' '), round === 'aé中😀�',
         new TextDecoder().decode(new Uint8Array([0xe4, 0xb8])), bad, btoa('hi!'), atob('aGkh')].join('|')
        "#,
    );
    assert_eq!(
        out,
        "97 195 169 228 184 173 240 159 152 128 239 191 189|true|\u{fffd}|TypeError|aGkh|hi!"
    );
}

#[test]
fn intl_subset_formats_deterministically() {
    let mut s = session("<div></div>");
    let out = eval(
        &mut s,
        r#"
        var d = new Date(Date.UTC(2026, 11, 14, 15, 4, 5));
        [new Intl.NumberFormat('en-US').format(1234567.891),
         (1234.5).toLocaleString('de-DE'),
         new Intl.NumberFormat('en', { style: 'percent' }).format(0.256),
         new Intl.NumberFormat('en', { minimumFractionDigits: 2 }).format(-0.005),
         new Intl.NumberFormat('en', { style: 'currency', currency: 'USD' }).format(1234.5),
         new Intl.NumberFormat('ja', { style: 'currency', currency: 'JPY' }).format(1234.5),
         new Intl.NumberFormat('en', { notation: 'compact' }).format(12345),
         new Intl.NumberFormat('en', { maximumSignificantDigits: 3 }).format(0.0012345),
         new Intl.DateTimeFormat('en-US').format(d),
         new Intl.DateTimeFormat('en-US', { dateStyle: 'medium', timeStyle: 'short' }).format(d),
         new Intl.DateTimeFormat('ja-JP', { dateStyle: 'full' }).format(d),
         new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: 'long', day: 'numeric' }).format(d),
         d.toLocaleDateString('en-US', { weekday: 'long', month: 'long', day: 'numeric' }),
         new Intl.PluralRules('en', { type: 'ordinal' }).select(22),
         new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day'),
         new Intl.RelativeTimeFormat('en').format(3, 'hours'),
         new Intl.ListFormat('en').format(['a', 'b', 'c']),
         ['b', 'a', 'B', 'á'].sort(new Intl.Collator('en').compare).join(''),
         ['x10', 'x9'].sort(new Intl.Collator('en', { numeric: true }).compare).join(''),
         new Intl.DateTimeFormat('fr-FR').resolvedOptions().locale].join('|')
        "#,
    );
    // Chrome 158 实测：minimumFractionDigits 2 时 maximumFractionDigits 默认取 max(2, 3) = 3，-0.005 不舍入；
    // 英语序数 22 → "two"（22nd）；Collator('en') 一级比较 a = á < b，二级重音、三级大小写 → a á b B。
    assert_eq!(
        out,
        "1,234,567.891|1.234,5|26%|-0.005|$1,234.50|￥1,235|12K|0.00123|12/14/2026|Dec 14, 2026, 3:04 PM|\
         2026年12月14日月曜日|2026年12月14日|Monday, December 14|two|yesterday|in 3 hours|a, b, and c|\
         aábB|x9x10|en-US"
    );
}

// ---------- 第二轮：简写、逐行片段、模板内容、滚动进快照、布局代 + 脏标记 ----------

#[test]
fn computed_style_serializes_shorthands_from_longhands() {
    let mut s = session(
        "<style>#d { margin: 0 4px; border: 2px solid #123; border-radius: 6px / 3px; \
         font: italic bold 14px/20px Georgia, serif; flex: 1; overflow: hidden auto }\
         #e { border: 1px solid red; border-top-style: none }</style>\
         <div id=d style=\"margin-left: 2px\"></div><div id=e></div>",
    );
    let out = eval(
        &mut s,
        r#"
        var cs = getComputedStyle(document.getElementById('d'));
        var e = getComputedStyle(document.getElementById('e'));
        var listed = [];
        for (var i = 0; i < cs.length; i++) listed.push(cs[i]);
        [cs.margin, cs.marginTop, cs.border, cs.borderTop, cs.borderRadius, cs.font, cs.flex,
         cs.overflow, cs.getPropertyValue('padding'), e.border, e.borderStyle, e.borderWidth,
         listed.indexOf('margin'), listed.indexOf('margin-top') >= 0].join('|')
        "#,
    );
    assert_eq!(
        out,
        "0px 4px 0px 2px|0px|2px solid rgb(17, 34, 51)|2px solid rgb(17, 34, 51)|6px / 3px|\
         italic 700 14px / 20px Georgia, serif|1 1 0%|hidden auto|0px||none solid solid|0px 1px 1px|\
         -1|true"
    );
}

#[test]
fn client_rects_follow_line_box_fragments() {
    let (mut s, _) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        r#"
        var span = document.getElementById('s');
        var rects = span.getClientRects();
        var b = span.getBoundingClientRect();
        [rects.length, rects[0].left, rects[0].top, rects[1].left, rects[1].bottom, rects.item(2),
         b.width, b.height, document.getElementById('bar').getClientRects().length].join()
        "#,
    );
    assert_eq!(out, "2,60,52,20,88,,10,10,1");
}

#[test]
fn template_content_is_a_separate_fragment() {
    let mut s = session(
        "<ul id=list></ul><template id=t><li class=row>a</li><li>b<script>window.ran = 1</script></li></template>",
    );
    let out = eval(
        &mut s,
        r#"
        var t = document.getElementById('t');
        var r = [document.querySelectorAll('li').length, document.getElementsByClassName('row').length,
                 t.childNodes.length, t.content.childNodes.length, t.content.querySelectorAll('li').length,
                 t.content === t.content, t.content.nodeType, t.content.firstChild.isConnected,
                 document.body.textContent.indexOf('a') < 0, typeof window.ran];
        document.getElementById('list').appendChild(t.content.cloneNode(true));
        r.push(document.querySelectorAll('#list li').length, t.content.childNodes.length);
        t.innerHTML = '<tr><td>x</td></tr>';
        r.push(t.content.firstChild.nodeName, t.childNodes.length, t.innerHTML);
        var copy = t.cloneNode(true);
        r.push(copy.content.firstChild.nodeName, copy.content !== t.content, t.cloneNode(false).content.childNodes.length);
        r.push(t.outerHTML);
        r.join('|')
        "#,
    );
    assert_eq!(
        out,
        "0|0|0|2|2|true|11|false|true|undefined|2|2|TR|0|<tr><td>x</td></tr>|TR|true|0|\
         <template id=\"t\"><tr><td>x</td></tr></template>"
    );
    let html = s.serialize_html().unwrap();
    assert!(
        html.contains("<template id=\"t\"><tr><td>x</td></tr></template>"),
        "{html}"
    );
}

#[test]
fn scroll_offsets_enter_the_layout_snapshot() {
    let (mut s, calls) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        r#"
        var bar = document.getElementById('bar');
        bar.scrollTop = 25;
        [bar.scrollTop, document.body.innerHTML.indexOf('data-fl-scroll-offset')].join()
        "#,
    );
    assert_eq!(out, "25,-1", "脚本可见的序列化不带保留属性");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "写入后读取按新快照重排一次"
    );
    let html = s.serialize_html().unwrap();
    assert!(
        html.contains(&format!("<div id=\"bar\" {}=\"0 25\">", scroll_attr())),
        "{html}"
    );
    // 移走再放回：布局盒重建，偏移归零（同 Blink）。
    let out = eval(
        &mut s,
        "var bar = document.getElementById('bar'); document.body.appendChild(bar); \
         document.body.insertBefore(bar, document.body.firstChild); bar.scrollTop",
    );
    assert_eq!(out, "0");
    assert!(!s
        .serialize_html()
        .unwrap()
        .contains("data-fl-scroll-offset"));
}

#[test]
fn layout_epoch_coalesces_reads_and_skips_detached_mutations() {
    let (mut s, calls) = layout_session(GEOMETRY_DOC);
    eval(&mut s, "document.getElementById('bar').offsetWidth");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // 游离子树与模板内容上的改动不置脏。
    eval(
        &mut s,
        "var d = document.createElement('div'); d.className = 'x'; d.appendChild(document.createElement('i')); \
         d.firstChild.textContent = 'y'; document.getElementById('bar').offsetWidth",
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "游离节点的改动不重排");
    // 同值写入不置脏；改多处后多次读取只排一次。
    eval(
        &mut s,
        "var bar = document.getElementById('bar'); bar.id = 'bar'; bar.offsetHeight; \
         bar.title = 'a'; bar.className = 'b'; bar.offsetWidth; bar.clientWidth; getComputedStyle(bar).width",
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // 加了又删：代变了但排版快照不变，复用上次布局。
    eval(&mut s, "var bar = document.getElementById('bar'); bar.classList.add('c'); bar.classList.remove('c'); bar.offsetWidth");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn sync_layouts_per_task_are_capped_deterministically() {
    let base = ScriptConfig {
        max_sync_layouts: 3,
        ..ScriptConfig::default()
    };
    let (mut s, calls) = layout_session_with(GEOMETRY_DOC, base);
    let out = eval(
        &mut s,
        "var bar = document.getElementById('bar'); var w = []; \
         for (var i = 0; i < 6; i++) { bar.setAttribute('data-i', i); w.push(bar.offsetWidth); } w.join()",
    );
    assert_eq!(out, "121,121,121,121,121,121");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let errors = s.take_script_errors().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("同步布局超过 3 次"), "{errors:?}");
    // 下一个任务重新计数，读到最新文档。
    eval(&mut s, "document.getElementById('bar').offsetWidth");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

/// 墙钟关闭（对照快照路径）时同步布局上限仍按宿主任务计数，而不是变成整个会话的上限。
#[test]
fn sync_layout_cap_resets_per_task_without_wall_clock() {
    let base = ScriptConfig {
        max_sync_layouts: 2,
        enforce_call_time_limit: false,
        ..ScriptConfig::default()
    };
    let (mut s, calls) = layout_session_with(GEOMETRY_DOC, base);
    let burst = "var bar = document.getElementById('bar'); \
                 for (var i = 0; i < 4; i++) { bar.setAttribute('data-i', i); bar.offsetWidth; } 'ok'";
    for task in 1..=3 {
        eval(&mut s, burst);
        assert_eq!(calls.load(Ordering::SeqCst), task * 2, "第 {task} 个任务");
    }
    eval(&mut s, "document.getElementById('bar').setAttribute('data-j', '1'); document.getElementById('bar').offsetWidth");
    assert_eq!(calls.load(Ordering::SeqCst), 7, "新任务读到最新文档");
}

#[test]
fn rtl_scroll_containers_use_negative_scroll_left() {
    let (mut s, _) = layout_session(
        "<!DOCTYPE html><html><head></head><body data-rtl>\
         <div id=bar></div><div id=pos><span id=s>x</span></div></body></html>",
    );
    let out = eval(
        &mut s,
        r#"
        var bar = document.getElementById('bar');
        var r = [];
        bar.scrollLeft = 20; r.push(bar.scrollLeft);
        bar.scrollLeft = -25; r.push(bar.scrollLeft);
        bar.scrollLeft = -1000; r.push(bar.scrollLeft);
        bar.scrollBy(10, 0); r.push(bar.scrollLeft);
        r.join()
        "#,
    );
    // Blink 的 scroll origin：原点在右侧，滚动位置只能取 [−溢出, 0]。
    assert_eq!(out, "0,-25,-60,-50");
    let html = s.serialize_html().unwrap();
    assert!(
        html.contains(&format!("{}=\"-50 0\"", scroll_attr())),
        "{html}"
    );
}

#[test]
fn viewport_scroll_and_scroll_events_run_before_animation_frames() {
    let (mut s, _) = layout_session(GEOMETRY_DOC);
    let out = eval(
        &mut s,
        r#"
        window.log = [];
        var bar = document.getElementById('bar');
        window.addEventListener('scroll', function (e) {
          log.push('win:' + (e.target === document) + ':' + e.bubbles + ':' + scrollY);
        });
        document.addEventListener('scroll', function () { log.push('doc'); });
        bar.addEventListener('scroll', function (e) { log.push('bar:' + e.bubbles + ':' + e.target.scrollTop); });
        requestAnimationFrame(function () { log.push('raf'); });
        window.scrollTo(0, 120);
        bar.scrollTop = 30;
        log.push('sync:' + scrollY + ':' + pageYOffset + ':' + document.documentElement.scrollTop + ':' +
                 (document.scrollingElement === document.documentElement) + ':' + bar.getBoundingClientRect().y +
                 ':' + bar.offsetTop);
        window.scrollBy({ top: 1000 });
        log.push('clamped:' + scrollY + ':' + document.documentElement.scrollHeight);
        window.scrollTo({ left: 5 });
        log.push('x:' + scrollX);
        'ok'
        "#,
    );
    assert_eq!(out, "ok");
    assert_eq!(
        eval(&mut s, "log.join('|')"),
        "sync:120:120:120:true:-112:8|clamped:300:780|x:0",
        "事件不同步派发"
    );
    let html = s.serialize_html().unwrap();
    assert!(
        html.contains(&format!("<html {}=\"0 300\">", viewport_attr())),
        "{html}"
    );
    s.settle_timers().unwrap();
    // 同一目标一帧只派发一次；元素上的 scroll 不冒泡，Document 上的冒泡到 window；都在 rAF 回调之前。
    assert_eq!(
        eval(&mut s, "log.slice(3).join('|')"),
        "doc|win:true:true:300|bar:false:30|raf"
    );
    // 监听器之外再次滚动：下一帧（16 ms 后的帧任务）派发。
    eval(
        &mut s,
        "log = []; window.scrollTo(0, 0); log.push('now:' + scrollY)",
    );
    s.settle_timers().unwrap();
    assert_eq!(eval(&mut s, "log.join('|')"), "now:0|doc|win:true:true:0");
}

#[test]
fn template_inner_html_records_target_the_content_fragment() {
    let mut s = session("<template id=t><b>old</b></template>");
    eval(
        &mut s,
        r#"
        window.log = [];
        var t = document.getElementById('t');
        var cb = function (name) {
          return function (records) {
            records.forEach(function (r) {
              log.push(name + ':' + r.type + ':' + (r.target === t.content) + ':' + (r.target === t) + ':' +
                       r.addedNodes.length + '/' + r.removedNodes.length);
            });
          };
        };
        new MutationObserver(cb('content')).observe(t.content, { childList: true });
        new MutationObserver(cb('tpl')).observe(t, { childList: true, subtree: true });
        t.innerHTML = '<i>a</i><i>b</i>';
        "#,
    );
    // 记录的 target 是模板内容；观察模板本身（含 subtree）收不到：模板内容不是模板的后代。
    assert_eq!(
        eval(&mut s, "log.join('|')"),
        "content:childList:true:false:2/1"
    );
}

#[test]
fn device_pixel_ratio_comes_from_the_host() {
    // 参考端用 `Emulation.setDeviceMetricsOverride { deviceScaleFactor: dpr }` 模拟矩阵的设备像素比，
    // 提取前还守卫 `devicePixelRatio === dpr`（conformance/reference/extract.mjs 的 waitEmulatedMetrics），
    // 所以 Chromium 里脚本读到的就是矩阵的 dpr（1 / 1.5 / 2 / 3）。
    let read = |dpr: f64| {
        let mut sess = ScriptSession::new(
            "<html><body></body></html>",
            ScriptConfig {
                device_pixel_ratio: dpr,
                ..ScriptConfig::default()
            },
        )
        .unwrap();
        eval(
            &mut sess,
            "String(window.devicePixelRatio) + ',' + typeof devicePixelRatio",
        )
    };
    assert_eq!(
        eval(&mut session("<html></html>"), "String(devicePixelRatio)"),
        "1"
    );
    for (dpr, text) in [(1.0, "1"), (1.5, "1.5"), (2.0, "2"), (3.0, "3")] {
        assert_eq!(read(dpr), format!("{text},number"));
    }
    // 宿主给出非法值时按 1。
    for bad in [0.0, -2.0, f64::NAN, f64::INFINITY] {
        assert_eq!(read(bad), "1,number");
    }
}

#[test]
fn scroll_writes_cannot_reuse_a_previous_layout_after_the_sync_limit() {
    let config = ScriptConfig {
        max_sync_layouts: 1,
        ..Default::default()
    };
    let (mut s, calls) = layout_session_with(GEOMETRY_DOC, config);
    eval(
        &mut s,
        r#"
        var box=document.getElementById('bar'), item=document.getElementById('s');
        box.getBoundingClientRect();
        box.setAttribute('data-wide','1');
        item.scrollIntoView();
        window.scrollTo(0,75);
        box.scrollTop=20;
        'finished'
    "#,
    );
    let html = s.serialize_html().unwrap();
    assert!(!html.contains(viewport_attr()), "{html}");
    assert!(!html.contains(scroll_attr()), "{html}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // 下一次宿主调用重新获得布局预算，外部几何提供者仍可按旧接口实现。
    eval(&mut s, "item.scrollIntoView();'ok'");
    assert!(s
        .serialize_html()
        .unwrap()
        .contains(&format!("{}=\"0 52\"", viewport_attr())));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
