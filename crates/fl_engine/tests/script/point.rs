//! CSSOM View §5。视口坐标与脚本读取几何、宿主绘制共享一次排版。
use super::{options, scripted, Arc, EngineLayout, PathBuf, ScriptConfig, ScriptSession};

#[test]
fn painted_targets_obey_stacking_pointer_events_and_the_rotated_shape() {
    let mut s = scripted(
        "<!doctype html><style>body{margin:0}div{position:absolute;left:0;top:0;width:100px;height:100px}\
        #glass{pointer-events:none;z-index:5}#invisible{visibility:hidden;z-index:6}\
        #diamond{z-index:2;transform:rotate(45deg)}#pad{z-index:1}</style>\
        <div id=diamond></div><div id=pad></div><div id=glass></div><div id=invisible></div>",
    );
    let result = s
        .eval_script(
            r#"
            const hit = (x,y) => document.elementFromPoint(x,y);
            const pile = (x,y) => document.elementsFromPoint(x,y);
            const p = pile(50,50);
            const q = [hit(50,50).id, hit(1,1).id, p.filter(el => el.id).map(el => el.id).join('/'),
                p[p.length-1] === document.documentElement];
            document.getElementById('glass').style.pointerEvents = 'auto';
            q.push(hit(50,50).id, p[0].id);
            document.getElementById('glass').style.transform = 'scale(0)';
            q.push(hit(50,50).id);
            q.join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "diamond,pad,diamond/pad,true,glass,diamond,diamond");
}

#[test]
fn clipping_and_nested_scrolling_follow_the_current_layout() {
    let mut s = scripted(
        "<!doctype html><style>body{margin:0}#clip{width:100px;height:50px;overflow:hidden;\
        transform:translate(25px,10px)}.part{width:150px;height:50px}</style>\
        <div id=clip><div class=part id=top></div><div class=part id=bottom></div></div>",
    );
    let result = s
        .eval_script(
            r#"
            const clip = document.getElementById('clip');
            const hit = (x,y) => document.elementFromPoint(x,y);
            const a = [hit(35,20).id, hit(140,20).id !== 'top', hit(35,80).id !== 'bottom'];
            clip.scrollTop = 50;
            a.push(hit(35,20).id, hit(35,80).id !== 'bottom');
            clip.style.pointerEvents = 'none';
            document.getElementById('bottom').style.pointerEvents = 'auto';
            a.push(hit(35,20).id, document.elementsFromPoint(35,20).includes(clip));
            a.join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "top,true,true,bottom,true,bottom,false");
}

#[test]
fn same_serialization_never_reuses_a_detached_node_handle() {
    let mut s = scripted(
        "<!doctype html><body style='margin:0'><!--注--><main id=r>\
         <div id=t style='height:80px'></div></main></body>",
    );
    let result = s
        .eval_script(
            r#"
            const r = document.getElementById('r');
            const before = document.elementFromPoint(20,20);
            r.innerHTML = r.innerHTML;
            const after = document.elementFromPoint(20,20);
            [before !== after, after === r.firstChild, before.id, after.id,
                document.elementsFromPoint(20,20).includes(before)].join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "true,true,t,t,false");
}

#[test]
fn out_of_viewport_detached_and_non_finite_points_do_not_leak_targets() {
    let mut s = scripted("<!doctype html><style>html{pointer-events:none}</style><body></body>");
    let result = s
        .eval_script(
            r#"
            const other = new DOMParser().parseFromString('<p>x</p>', 'text/html');
            const root = document.documentElement;
            function typeError(fn) { try { fn(); } catch(e) { return e.name === 'TypeError'; } }
            [document.elementFromPoint(0,0) === root, document.elementsFromPoint(20,20).length,
             document.elementFromPoint(400,300) === root, document.elementFromPoint(401,1) === null,
             document.elementsFromPoint(0,301).length, document.elementsFromPoint(-1,1).length,
             other.elementFromPoint(0,0) === null, other.elementsFromPoint(0,0).length,
             typeError(() => document.elementFromPoint(NaN,0)),
             typeError(() => document.elementsFromPoint(0,Infinity)),
             typeError(() => document.elementFromPoint(0)),
             typeError(() => document.elementsFromPoint.call(root,0,0))].join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "true,1,true,true,0,0,true,0,true,true,true,true");
}

#[test]
fn embedded_hits_stop_at_the_frame_and_viewport_scroll_uses_css_pixels() {
    let mut s = scripted(
        "<!doctype html><style>body{margin:0;height:1200px}iframe{display:block;border:0;\
        width:150px;height:60px;margin-top:400px}</style><iframe id=f srcdoc='<p>内</p>'></iframe>",
    );
    let result = s
        .eval_script(
            r#"
            const f = document.getElementById('f');
            const before = document.elementFromPoint(10,10);
            window.scrollTo(0,400);
            const after = document.elementFromPoint(10,10);
            [before !== f, after === f, document.elementsFromPoint(10,10)[0] === f].join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "true,true,true");
}

#[test]
fn synchronous_budget_cannot_distribute_old_paths_to_different_elements() {
    let config = ScriptConfig {
        layout_provider: Some(Arc::new(EngineLayout::new(PathBuf::from("."), options()))),
        max_sync_layouts: 1,
        ..ScriptConfig::default()
    };
    let mut s = ScriptSession::new(
        "<!doctype html><body style='margin:0'><div id=a style='height:40px'></div>",
        config,
    )
    .unwrap();
    let result = s
        .eval_script(
            r#"
            const first = document.elementFromPoint(1,1);
            document.body.innerHTML = '<div id=b style="height:40px"></div>';
            [first.id, document.elementFromPoint(1,1) === null, document.elementsFromPoint(1,1).length].join()
            "#,
        )
        .unwrap();
    assert_eq!(result, "a,true,0");
    assert_eq!(
        s.eval_script("document.elementFromPoint(1,1).id").unwrap(),
        "b"
    );
}

#[test]
fn hit_lists_do_not_pass_through_page_array_setters() {
    let mut s = scripted(
        "<!doctype html><style>body{margin:0}div{height:100px}</style><div id=target></div>",
    );
    let out = s
        .eval_script(
            r#"
        const target = document.getElementById('target');
        document.elementFromPoint(2, 3);
        let calls = 0;
        Object.defineProperty(Array.prototype, '0', {
            configurable:true, set(value) { calls++; }
        });
        let a, b;
        try {
            a = document.elementFromPoint(2, 3);
            b = document.elementsFromPoint(2, 3);
        } finally {
            delete Array.prototype[0];
        }
        [a === target, b[0] === target, calls].join()
        "#,
        )
        .unwrap();
    assert_eq!(out, "true,true,0");
}
