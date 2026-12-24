//! CSS Scroll Anchoring 1 §2 与 §3。对照 Chrome 158 的同步抑制窗口，另查脚本快照。
use super::scripted;

const HTML: &str = r#"<!doctype html><style>
*{margin:0}#s{height:100px;width:120px;overflow:auto}#s>*{height:50px}#s>footer{height:500px}
</style><div id=s><div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div><footer></footer></div>"#;

fn probe(setup: &str, change: &str, after: &str) -> String {
    let mut session = scripted(HTML);
    session
        .eval_script(&format!(
            r#"
        const [s,a,b,c,d,e]=['s','a','b','c','d','e'].map(id=>document.getElementById(id));
        {setup}
        const read=()=>[s.scrollTop,c.getBoundingClientRect().top].join('/');
        s.scrollTop=100;
        const begin=read();
        {change};
        const changed=read();
        {after};
        [begin,changed,read()].join(' ')
    "#
        ))
        .unwrap()
}

#[test]
fn stable_identities_move_instead_of_reusing_a_former_child_index() {
    assert_eq!(
        probe("", "a.style.height='80px'", "c.style.height='80px'"),
        "100/0 130/0 130/0"
    );
    assert_eq!(
        probe(
            "",
            "s.insertBefore(document.createElement('div'),a)",
            "s.removeChild(a)"
        ),
        "100/0 150/0 100/0"
    );
    assert_eq!(
        probe("", "c.remove();a.style.height='90px'", ""),
        "100/0 90/0 90/0"
    );
    assert_eq!(
        probe("s.style.overflow='hidden'", "a.style.height='80px'", ""),
        "100/0 130/0 130/0"
    );
}

#[test]
fn inherited_exclusion_and_moving_candidates_use_the_next_viable_box() {
    let grow = "a.style.height='80px'";
    for setup in [
        "s.style.overflowAnchor='none'",
        "s.style.overflowAnchor='none';c.style.overflowAnchor='auto'",
    ] {
        assert_eq!(probe(setup, grow, ""), "100/0 100/30 100/30");
    }
    assert_eq!(
        probe(
            "c.style.overflowAnchor='none'",
            grow,
            "c.style.height='80px'"
        ),
        "100/0 130/0 160/-30"
    );
    assert_eq!(
        probe(
            "",
            grow,
            "c.style.overflowAnchor='none';b.style.height='90px'"
        ),
        "100/0 130/0 170/0"
    );
}

#[test]
fn explicit_position_size_and_margin_changes_suppress_only_the_current_adjustment() {
    for change in [
        "c.style.height='60px'",
        "c.style.width='50px'",
        "e.style.position='absolute'",
        "c.style.transform='scaleX(.8)'",
    ] {
        assert_eq!(
            probe("", &format!("{change};a.style.height='80px'"), ""),
            "100/0 100/30 100/30",
            "{change}"
        );
    }
    assert_eq!(
        probe("", "c.style.marginTop='20px';a.style.height='80px'", ""),
        "100/0 100/50 100/50"
    );
    assert_eq!(
        probe(
            "c.style.position='relative'",
            "c.style.top='8px';a.style.height='80px'",
            ""
        ),
        "100/0 100/38 100/38"
    );
    assert_eq!(
        probe("", "e.style.position='relative';a.style.height='80px'", ""),
        "100/0 130/0 130/0"
    );
    assert_eq!(
        probe("", "s.scrollTop=0;a.style.height='80px'", ""),
        "100/0 0/130 0/130"
    );
    assert_eq!(
        probe("", "s.scrollTop=50;a.style.height='80px'", ""),
        "100/0 80/50 80/50"
    );
}

#[test]
fn reverse_vertical_flow_adjusts_horizontal_offsets_in_the_negative_range() {
    let mut session = scripted(HTML);
    let line=session.eval_script(r#"
       const s=document.getElementById('s'),a=s.firstElementChild,c=s.children[2];
       s.style.writingMode='vertical-rl';
       for(const k of s.children)k.style.cssText='height:100px;width:'+(k.tagName==='FOOTER'?500:50)+'px';
       s.scrollLeft=-100;
       const read=()=>[s.scrollLeft,c.getBoundingClientRect().right].join('/');
       const begin=read();
       a.style.width='80px';
       [begin,read(),s.scrollTop].join(' ')
    "#).unwrap();
    assert_eq!(line, "-100/120 -130/120 0");
}

#[test]
fn root_opt_out_remains_independent_of_nested_scrollers() {
    let mut session = scripted(
        r#"<!doctype html><style>
        html {overflow-anchor:none}body {margin:0;overflow-anchor:inherit}
        @supports (overflow-anchor:auto) {#s{height:100px;overflow:auto}}
        @supports (overflow-anchor:all) {#s{overflow-anchor:none}}
        main{height:200px}section{height:1000px}
        </style><main></main><div id=s><div style='height:100px'></div><section></section></div><section></section>"#,
    );
    let value=session.eval_script(r#"
       const s=document.getElementById('s');
       window.scrollTo(0,200);s.scrollTop=100;
       const read=()=>[scrollY,s.scrollTop].join('/');
       const begin=read();
       document.querySelector('main').style.height='250px';
       s.firstElementChild.style.height='125px';
       [begin,read(),getComputedStyle(document.body).overflowAnchor,getComputedStyle(s).overflowAnchor].join(' ')
    "#).unwrap();
    assert_eq!(value, "200/100 200/125 none auto");
}

fn timed(html: &str, quota: usize) -> fl_script::ScriptSession {
    let config = fl_script::ScriptConfig {
        layout_provider: Some(std::sync::Arc::new(super::EngineLayout::new(
            std::path::PathBuf::from("."),
            super::options(),
        ))),
        realtime: true,
        max_sync_layouts: quota,
        ..Default::default()
    };
    fl_script::ScriptSession::new(html, config).unwrap()
}

#[test]
fn end_of_task_updates_snapshot_and_enqueues_one_pair_before_animation_frame() {
    let mut session = timed(HTML, 64);
    session.eval_script("const s=document.querySelector('#s'),a=s.firstElementChild,events=[];s.scrollTop=100;void s.offsetHeight").unwrap();
    session.advance_frame(17).unwrap();
    session.eval_script(r#"
        for(const name of ['scroll','scrollend'])s.addEventListener(name,e=>events.push(e.type+'/'+s.scrollTop));
        requestAnimationFrame(()=>events.push('raf/'+s.scrollTop));
        a.style.height='80px';
        Promise.resolve().then(()=>{a.style.height='90px'});
        'ok'
    "#).unwrap();
    let snap = super::layout_raw(&session.serialize_html().unwrap());
    assert_eq!(snap.elements["1/0"].scroll_offset, [0., 140.]);
    session.advance_frame(36).unwrap();
    session.advance_frame(56).unwrap();
    assert_eq!(
        session.eval_script("events.join(' ')").unwrap(),
        "scroll/140 scrollend/140 raf/140"
    );
    assert!(session.take_script_errors().unwrap().is_empty());
}

#[test]
fn priority_focus_and_scroll_padding_choose_a_later_visible_candidate() {
    for setup in ["d.tabIndex=0;d.focus()", "s.style.scrollPaddingTop='55px'"] {
        assert_eq!(
            probe(setup, "c.style.height='80px'", ""),
            "100/0 130/-30 130/-30",
            "{setup}"
        );
    }
    assert_eq!(
        probe(
            "d.tabIndex=0;d.focus();d.blur()",
            "c.style.height='80px'",
            ""
        ),
        "100/0 100/0 100/0"
    );
    assert_eq!(
        probe(
            "d.tabIndex=0;d.focus();d.style.overflowAnchor='none'",
            "c.style.height='80px'",
            ""
        ),
        "100/0 100/0 100/0"
    );
}

#[test]
fn viewport_uses_content_coordinates_even_when_an_auto_height_ancestor_grows() {
    let mut session=scripted("<!doctype html><style>*{margin:0}header{height:100px}section{height:100px}footer{height:1600px}</style><header></header><main><section></section><footer></footer></main>");
    let value = session
        .eval_script(
            r#"
        const head=document.querySelector('header'),mark=document.querySelector('section');
        window.scrollTo(0,100);
        const read=()=>[scrollY,mark.getBoundingClientRect().top].join('/');
        const before=read();
        head.style.height='160px';
        const next=read();
        document.documentElement.style.overflowAnchor='none';
        head.style.height='125px';
        [before,next,read()].join(' ')
    "#,
        )
        .unwrap();
    assert_eq!(value, "100/0 160/0 160/-35");
}

#[test]
fn changing_a_nested_anchor_never_compensates_the_same_motion_twice() {
    let mut session = scripted(&format!(
        "{}<section style='height:2000px'></section>",
        HTML.replace("height:100px", "height:420px")
    ));
    let value = session
        .eval_script(
            r#"
        const s=document.querySelector('#s'),a=s.firstElementChild,c=s.children[2];
        s.scrollTop=100;scrollTo(0,20);
        const read=()=>[scrollY,s.scrollTop,c.getBoundingClientRect().top].join('/');
        const before=read();
        a.style.height='80px';
        [before,read()].join(' ')
    "#,
        )
        .unwrap();
    assert_eq!(value, "20/100/-20 20/130/-20");
}

#[test]
fn a_second_layout_counts_against_the_same_task_budget() {
    let mut session = timed(HTML, 1);
    session
        .eval_script("const s=document.querySelector('#s'),a=s.firstElementChild;s.scrollTop=100;")
        .unwrap();
    assert_eq!(session.eval_script("s.scrollTop").unwrap(), "100");
    session.take_script_errors().unwrap();
    let value = session
        .eval_script("a.style.height='85px';[s.scrollTop,s.scrollTop].join('/')")
        .unwrap();
    assert_eq!(value, "100/100");
    let errors = session.take_script_errors().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("同步布局超过 1 次"));
    assert_eq!(session.eval_script("s.scrollTop").unwrap(), "135");
    assert!(session.take_script_errors().unwrap().is_empty());
}

#[test]
fn clamped_offsets_never_resurface_when_content_expands() {
    for value in ["none", "auto"] {
        let mut session = scripted(HTML);
        let actual = session
            .eval_script(&format!(
                r#"
            const s=document.getElementById('s'),footer=s.lastElementChild;
            s.style.overflowAnchor='{value}';s.scrollTop=999;
            const before=s.scrollTop;
            footer.style.height='200px';
            const next=s.scrollTop;
            footer.style.height='500px';
            [before,next,s.scrollTop].join(' ')
        "#
            ))
            .unwrap();
        assert_eq!(actual, "650 350 350", "{value}");
    }
}

#[test]
fn viewport_clamping_survives_resize_of_short_content_even_with_no_scroll_range() {
    let mut session =
        scripted("<!doctype html><style>*{margin:0}main{height:900px}</style><main></main>");
    let actual = session
        .eval_script(
            r#"
        const main=document.querySelector('main');
        scrollTo(0,500);
        const begin=scrollY;
        main.style.height='100px';
        const middle=scrollY;
        main.style.height='900px';
        [begin,middle,scrollY].join(' ')
    "#,
        )
        .unwrap();
    assert_eq!(actual, "500 0 0");
}

#[test]
fn relative_rectangles_account_for_transforms_and_partial_visibility() {
    assert_eq!(
        probe("s.style.transform='scale(2)'", "a.style.height='80px'", ""),
        "100/-50 130/-50 130/-50"
    );
    assert_eq!(
        probe("", "s.scrollTop=120;a.style.height='80px'", ""),
        "100/0 150/-20 150/-20"
    );
    assert_eq!(
        probe(
            "",
            "s.style.overflowAnchor='none';a.style.height='80px'",
            ""
        ),
        "100/0 100/30 100/30"
    );
    assert_eq!(
        probe(
            "",
            "c.style.overflowAnchor='none';c.style.height='80px'",
            ""
        ),
        "100/0 130/-30 130/-30"
    );
}

#[test]
fn deferred_plan_cannot_write_into_a_replaced_element_with_identical_markup() {
    let mut session = timed(HTML, 1);
    session
        .eval_script("const s=document.querySelector('#s'),a=s.firstElementChild;s.scrollTop=100;")
        .unwrap();
    assert_eq!(session.eval_script("s.scrollTop").unwrap(), "100");
    session.take_script_errors().unwrap();
    session
        .eval_script(
            r#"
        a.style.height='80px';
        void s.scrollTop;
        for(const node of Array.from(s.children))s.replaceChild(node.cloneNode(true),node);
    "#,
        )
        .unwrap();
    assert_eq!(session.eval_script("s.scrollTop").unwrap(), "100");
    assert_eq!(session.eval_script("s.scrollTop").unwrap(), "100");
}

#[test]
fn failed_compensation_restores_the_requested_position_and_reports_the_error_once() {
    use fl_script::{LayoutProvider, LayoutSnapshot, ViewLayout};
    #[derive(Debug)]
    struct RejectAdjusted(super::EngineLayout);
    impl LayoutProvider for RejectAdjusted {
        fn layout(&self, html: &str) -> Result<LayoutSnapshot, String> {
            self.0.layout(html)
        }
        fn match_media(&self, q: &str) -> bool {
            self.0.match_media(q)
        }
        fn layout_for_view(
            &self,
            html: &str,
            frames: &mut std::collections::HashMap<String, [f64; 2]>,
        ) -> Result<ViewLayout, String> {
            let result = self.0.layout_for_view(html, frames)?;
            if result.snapshot.elements["1/0"].scroll_offset[1] == 130. {
                return Err("拒绝补偿布局".into());
            }
            Ok(result)
        }
    }
    let config = fl_script::ScriptConfig {
        layout_provider: Some(std::sync::Arc::new(RejectAdjusted(
            super::EngineLayout::new(std::path::PathBuf::from("."), super::options()),
        ))),
        ..Default::default()
    };
    let mut session = fl_script::ScriptSession::new(HTML, config).unwrap();
    session.eval_script("const s=document.querySelector('#s'),a=s.firstElementChild;s.scrollTop=100;void s.offsetHeight;a.style.height='80px';").unwrap();
    let snap = super::layout_raw(&session.serialize_html().unwrap());
    assert_eq!(snap.elements["1/0"].scroll_offset, [0., 100.]);
    let errors = session.take_script_errors().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("拒绝补偿布局"));
    assert_eq!(
        session
            .eval_script("a.style.height='85px';s.scrollTop")
            .unwrap(),
        "100"
    );
}
