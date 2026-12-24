//! CSS Overscroll Behavior 1 §4。按 Chrome 158 对照物理轴、流向、回退及声明。
use super::scripted;

const HTML: &str = r#"<!doctype html><style>
    main{overscroll-behavior:contain none}
    section{width:80px;height:80px;overflow:auto}
    footer{height:400px}
</style><main><section><footer></footer></section></main>"#;

#[test]
fn flow_relative_values_use_the_final_mode_and_parent_physical_axes() {
    let mut page = scripted(HTML);
    let result=page.eval_script(r#"
        const s=document.querySelector('section');
        const read=css=>{
            s.style.cssText=css;
            const o=getComputedStyle(s);
            return [o.overscrollBehavior,o.overscrollBehaviorInline,o.overscrollBehaviorBlock].join('/');
        };
        ['', 'overscroll-behavior-inline:none;writing-mode:vertical-rl',
        'overscroll-behavior-x:contain;overscroll-behavior-block:none;writing-mode:vertical-lr',
        'overscroll-behavior:inherit;writing-mode:vertical-lr',
        'overscroll-behavior-inline:inherit;writing-mode:vertical-lr',
        'overscroll-behavior:var(--ob);--ob:none auto',
        'overscroll-behavior-y:contain;overscroll-behavior:foo bar'].map(read).join('|')
    "#).unwrap();
    assert_eq!(result,"auto/auto/auto|auto none/none/auto|none auto/auto/none|contain none/none/contain|auto none/none/auto|none auto/none/auto|auto contain/auto/contain");
}

#[test]
fn cascade_rolls_each_mapped_axis_back_before_computing_the_winning_pair() {
    let mut page = scripted(
        r#"<!doctype html><style>
        @layer base, extra;
        @layer base { section{overscroll-behavior:contain none} }
        @layer extra {
            section{overscroll-behavior:auto;overscroll-behavior-block:revert-layer;writing-mode:vertical-rl}
            article{overscroll-behavior:contain;overscroll-behavior-y:var(--bad);--bad:nope}
        }
        @supports (overscroll-behavior:contain none) and (overscroll-behavior-inline: none){
            div{overscroll-behavior-y:contain}
        }
        @supports (overscroll-behavior: contain auto none) or (overscroll-behavior-y: auto none){
            div{overscroll-behavior-x:none}
        }
    </style><section></section><article></article><div></div>"#,
    );
    assert_eq!(page.eval_script("['section','article','div'].map(t=>getComputedStyle(document.querySelector(t)).overscrollBehavior).join('|')").unwrap(),"contain auto|contain auto|auto contain");
}

#[test]
fn cssom_expands_atomically_and_preserves_priority_and_pending_values() {
    let mut page = scripted(HTML);
    let value=page.eval_script(r#"
        const s=document.querySelector('section'),o=s.style;
        const read=()=>[o.overscrollBehavior,o.overscrollBehaviorX,o.overscrollBehaviorY,o.getPropertyPriority('overscroll-behavior')].join('/');
        o.cssText='overscroll-behavior: NONE CONTAIN !important; overscroll-behavior-x:auto';
        const start=read();
        o.overscrollBehavior='contain bad';
        const invalid=read();
        o.overscrollBehaviorX='contain';
        const mixed=read();
        o.overscrollBehaviorY='contain';
        const same=read();
        const removed=o.removeProperty('overscroll-behavior');
        const blank=read();
        o.overscrollBehavior='var(--Way)';
        o.setProperty('--Way','contain none');
        [start,invalid,mixed,same,removed,blank,read(),getComputedStyle(s).overscrollBehavior].join('|')
    "#).unwrap();
    assert_eq!(value,"none contain/none/contain/important|none contain/none/contain/important|/contain/contain/|contain/contain/contain/|contain|///|var(--Way)///|contain none");
}

#[test]
fn author_boundary_policy_does_not_change_programmatic_scroll_or_reveal() {
    let mut page = scripted(HTML);
    let value = page
        .eval_script(
            r#"
        const s=document.querySelector('section');
        s.style.overscrollBehavior='none';
        s.scrollTo(0,650);
        const y=s.scrollTop;
        s.scrollTo(0,0);
        s.firstElementChild.scrollIntoView({block:'end',behavior:'instant'});
        [y,s.scrollTop,scrollY,getComputedStyle(s).overscrollBehavior].join('/')
    "#,
        )
        .unwrap();
    assert_eq!(value, "320/320/0/none");
}

#[test]
fn pending_shorthand_keeps_the_other_axis_across_cssom_updates_and_clones() {
    let mut page = scripted(HTML);
    let value=page.eval_script(r#"
        const s=document.querySelector('section'),o=s.style;
        o.cssText='overscroll-behavior:var(--Way);--Way:contain auto;overscroll-behavior-y:none';
        const read=s=>[s.style.overscrollBehavior,s.style.overscrollBehaviorX,s.style.overscrollBehaviorY,getComputedStyle(s).overscrollBehavior].join('/');
        const first=read(s);
        const clone=s.cloneNode(true);s.parentNode.appendChild(clone);
        o.setProperty('--Way','none auto');
        const second=read(s);
        o.removeProperty('overscroll-behavior-x');
        [first,second,read(s),read(clone)].join('|')
    "#).unwrap();
    assert_eq!(
        value,
        "//none/contain none|//none/none|//none/auto none|//none/contain none"
    );
}

#[test]
fn logical_and_physical_declarations_retain_order_across_repeated_writes() {
    let mut page = scripted(HTML);
    let value=page.eval_script(r#"
        const s=document.querySelector('section'),o=s.style;
        o.cssText='overscroll-behavior-x:contain;overscroll-behavior-inline:auto;overscroll-behavior-y:none';
        const first=getComputedStyle(s).overscrollBehavior;
        o.overscrollBehavior='none';
        const second=getComputedStyle(s).overscrollBehavior;
        o.overscrollBehaviorInline='contain';
        const third=getComputedStyle(s).overscrollBehavior;
        o.writingMode='vertical-lr';
        [first,second,third,getComputedStyle(s).overscrollBehavior].join('/')
    "#).unwrap();
    assert_eq!(value, "auto none/none/contain none/none contain");
}

#[test]
fn a_single_pending_axis_can_read_a_stylesheet_variable() {
    let mut page = scripted(&HTML.replace(
        "section{",
        "section{--Way:contain none;overscroll-behavior-y:contain;",
    ));
    let value = page
        .eval_script(
            r#"
        const s=document.querySelector('section'),o=s.style;
        o.cssText='overscroll-behavior:var(--Way)';
        const before=getComputedStyle(s).overscrollBehavior;
        o.removeProperty('overscroll-behavior-y');
        const single=getComputedStyle(s).overscrollBehavior;
        o.cssText='';
        [before,single,getComputedStyle(s).overscrollBehavior].join('/')
    "#,
        )
        .unwrap();
    assert_eq!(value, "contain none/contain/auto contain");
}
