//! CSS UI 4 §7 与 CSS Mobile Text Size Adjustment §3。
//! 对照 Chrome for Testing 158 的样式和几何，另验宿主设备配置隔离。
use super::scripted;
use fl_engine::style::{Pointer, Pointers};

#[test]
fn checkbox_theme_and_aliases_obey_the_winning_declaration() {
    let mut s = scripted(
        r#"<!doctype html><style>
    @layer weak,strong;
    @layer weak { #g{appearance:none} }
    @layer strong { #g{-webkit-appearance:auto;appearance:revert-layer} }
    #a{appearance:none;appearance:invalid}
    #b{-webkit-appearance:initial} #c{appearance:inherit}
    #d{appearance:none; -webkit-appearance:var(--absent)}
    #e{appearance:none; -webkit-appearance:revert}
    #f{appearance:none; -webkit-appearance:var(--bad)}
    body{--bad:wrong;appearance:meter}
    #h{-webkit-appearance:none!important;appearance:auto}
    @supports(appearance:checkbox){#i{appearance:checkbox}}
    @supports(-webkit-appearance:bogus){#i{appearance:none}}
    </style><body>
    <input id=a type=checkbox><input id=b type=checkbox><input id=c type=checkbox>
    <input id=d type=checkbox><input id=e type=checkbox><input id=f type=checkbox>
    <input id=g type=checkbox><input id=h type=checkbox><input id=i type=checkbox></body>"#,
    );
    let actual=s.eval_script(r#"
      Array.from('abcdefghi').map(id=>{
        const el=document.getElementById(id),cs=getComputedStyle(el);
        return [cs.getPropertyValue('appearance'),cs.getPropertyValue('-webkit-appearance'),el.offsetWidth].join('/')
      }).join(' ')
    "#).unwrap();
    assert_eq!(actual,"none/none/0 none/none/0 meter/meter/13 none/none/0 auto/auto/13 none/none/0 none/none/0 none/none/0 checkbox/checkbox/13");
}

#[test]
fn default_control_appearance_and_script_updates_do_not_leak_to_normal_boxes() {
    let mut s = scripted(
        r#"<!doctype html><div></div><button></button><input type=file><input type=hidden><textarea></textarea><meter></meter><input id=box type=radio>"#,
    );
    let actual=s.eval_script(r#"
      Array.from(document.body.children,e=>getComputedStyle(e).getPropertyValue('appearance')).join(' ')
    "#).unwrap();
    assert_eq!(actual, "none auto none none auto auto auto");
    let updated=s.eval_script(r#"
      const box=document.getElementById('box'), read=()=>getComputedStyle(box).getPropertyValue('appearance')+'/'+box.offsetWidth;
      const before=read();
      box.style.setProperty('-webkit-appearance','none');
      const hidden=read();
      box.style.removeProperty('-webkit-appearance');
      [before,hidden,read()].join(' ')
    "#).unwrap();
    assert_eq!(updated, "auto/13 none/0 auto/13");
}

const ADJUST: &str = r#"<!doctype html><style>
 html{font:20px/1.5 sans-serif;text-size-adjust:150%}
 body{margin:0}div{width:5em;text-size-adjust:200%;padding-left:3em;margin-left:1rem}
 p{font-size:50%;width:1em;margin:0}
 #b{-webkit-text-size-adjust:none}#c{text-size-adjust:0%}
 #d{text-size-adjust:calc(125% - 25%);text-size-adjust:-1%}
 #e{text-size-adjust:calc(-10%)}#f{text-size-adjust:initial}
 #g{text-size-adjust:80%;-webkit-text-size-adjust:var(--unknown)}
 #h{line-height:18px}#h p{text-size-adjust:100%}
 </style><body><div><p id=a></p><p id=b></p><p id=c></p><p id=d></p><p id=e></p><p id=f></p><p id=g></p></div><div id=h><p id=i></p></div></body>"#;

fn sizes(devices: &[Pointer]) -> String {
    let mut s = Pointers::new(devices).with_file_input(|| scripted(ADJUST));
    s.eval_script(r#"
        ['div','#a','#b','#c','#d','#e','#f','#g','#h','#i'].map(q=>{
           const e=document.querySelector(q),c=getComputedStyle(e);
           return [c.getPropertyValue('text-size-adjust'),c.getPropertyValue('-webkit-text-size-adjust'),
           c.fontSize,c.lineHeight,c.width].join('/')
        }).join(' ')
    "#).unwrap()
}

#[test]
fn direct_touch_scales_used_text_once_and_preserves_length_bases() {
    assert_eq!(
        sizes(&[Pointer::Coarse]),
        concat!(
            "200%/200%/40px/60px/100px 200%/200%/20px/30px/10px ",
            "100%/100%/10px/15px/10px 0%/0%/0px/0px/10px ",
            "100%/100%/10px/15px/10px 0%/0%/0px/0px/10px ",
            "auto/auto/10px/15px/10px 200%/200%/20px/30px/10px ",
            "200%/200%/40px/36px/100px 100%/100%/10px/36px/10px"
        )
    );
}

#[test]
fn desktop_keeps_device_independent_sizes_and_exposes_the_adjustment() {
    for devices in [
        &[][..],
        &[Pointer::FineHover][..],
        &[Pointer::Coarse, Pointer::FineHover][..],
    ] {
        assert_eq!(
            sizes(devices),
            concat!(
                "200%/200%/20px/30px/100px 200%/200%/10px/15px/10px ",
                "100%/100%/10px/15px/10px 0%/0%/10px/15px/10px ",
                "100%/100%/10px/15px/10px 0%/0%/10px/15px/10px ",
                "auto/auto/10px/15px/10px 200%/200%/10px/15px/10px ",
                "200%/200%/20px/18px/100px 100%/100%/10px/18px/10px"
            )
        );
    }
}

#[test]
fn inline_declarations_share_one_alias_slot_and_reject_invalid_updates() {
    let mut session = scripted("<!doctype html><input type=checkbox>");
    let values = session.eval_script(r#"
        const e = document.querySelector('input'), a = e.style, c = getComputedStyle(e);
        const read = () => [a.length, a.appearance, a.webkitAppearance, a.textSizeAdjust,
             a.webkitTextSizeAdjust, c.appearance, c.webkitTextSizeAdjust].join('/');
        a.cssText = '-webkit-appearance:NONE;appearance:bogus;-webkit-text-size-adjust:128%;text-size-adjust:-1%';
        const result = [a.cssText, read()];
        a.webkitAppearance = 'unknown'; a.textSizeAdjust = '-10%';
        result.push(read());
        a.appearance = 'AUTO'; a.webkitTextSizeAdjust = 'NONE';
        result.push(read());
        a.setProperty('-webkit-text-size-adjust','100.0%','important');
        result.push(read(), a.getPropertyPriority('text-size-adjust'),
                    a.removeProperty('appearance'), a.removeProperty('-webkit-text-size-adjust'), read());
        a.cssText = 'appearance:none!important;-webkit-appearance:auto;text-size-adjust:calc(25% * 2)';
        result.push(read(), Array.from(c).filter(k=>k.includes('appearance') || k.includes('text-size-adjust')).join('/'));
        a.textSizeAdjust = 'calc(-10%)'; result.push(read());
        result.join('|')
    "#).unwrap();
    assert_eq!(
        values,
        concat!(
            "appearance: none; text-size-adjust: 128%;|",
            "2/none/none/128%/128%/none/128%|2/none/none/128%/128%/none/128%|",
            "2/auto/auto/none/none/auto/100%|2/auto/auto/100%/100%/auto/100%|",
            "important|auto|100%|0/////auto/auto|",
            "2/none/none/calc(50%)/calc(50%)/none/50%|appearance/text-size-adjust|",
            "2/none/none/calc(-10%)/calc(-10%)/none/0%"
        )
    );
}

#[test]
fn support_queries_validate_dimensions_before_applying_rules() {
    let mut session = scripted(
        r#"<!doctype html><style>
      @supports (-webkit-text-size-adjust: max(20%, 40%)) and (appearance: menulist-button) {
        button {appearance:none;text-size-adjust:clamp(25%, 30% * 3, 100%)}
      }
      @supports (text-size-adjust: 0) or (text-size-adjust: -1%) or
                (-webkit-text-size-adjust: calc(0px + 20%)) or (appearance: wrong) {
        button {appearance:auto;text-size-adjust:initial}
      }
      </style><button></button>"#,
    );
    assert_eq!(
        session.eval_script("const s = getComputedStyle(document.querySelector('button')); [s.webkitAppearance,s.textSizeAdjust].join()").unwrap(),
        "none,90%"
    );
}

#[test]
fn changing_the_control_theme_preserves_individual_transition_fields() {
    let mut session = scripted("<!doctype html><button></button>");
    let result = session.eval_script(r#"
        const b = document.querySelector('button'), a = b.style;
        a.cssText = '-webkit-appearance:none;transition:opacity .4s linear!important;text-size-adjust:var(--Ratio);--Ratio:120%';
        const state = () => [a.transitionProperty, a.getPropertyPriority('transition-duration'),
            a.transitionDuration, a.appearance, getComputedStyle(b).textSizeAdjust].join('/');
        const first = state();
        a.webkitTransitionDuration = '800ms';
        a.appearance = 'auto';
        a.textSizeAdjust = '0px';
        const next = state();
        a.webkitTextSizeAdjust = '200%';
        a.removeProperty('-webkit-appearance');
        [first,next,state(),getComputedStyle(b).transitionDuration].join('|')
    "#).unwrap();
    assert_eq!(
        result,
        concat!(
            "opacity/important/0.4s/none/120%|",
            "opacity//800ms/auto/120%|opacity//800ms//200%|0.8s"
        )
    );
}
