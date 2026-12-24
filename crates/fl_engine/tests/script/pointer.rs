//! 对照 CSS UI 4 §5.1、Pointer Events §8.3 和 Chromium 158 的计算样式。
use super::scripted;

#[test]
fn interaction_inheritance_and_invalid_axis_lists_use_computed_values() {
    let mut session = scripted(
        r#"<!doctype html><style>
      div { cursor:pointer; touch-action:pan-down pinch-zoom pan-x;
        -webkit-user-drag:element; -webkit-touch-callout:none;
        -webkit-tap-highlight-color:currentcolor; color:red }
      p {color:blue}
      b {cursor:initial;touch-action:inherit;user-drag:inherit;
         -webkit-tap-highlight-color:transparent;-webkit-touch-callout:initial}
      div { cursor:unknown;touch-action:pan-left pan-x;-webkit-user-drag:x }
      @supports (touch-action: pan-y pan-x pinch-zoom) and (cursor: zoom-in) {
        i {touch-action:pan-y pan-x pinch-zoom;cursor:zoom-in}
      }
      @supports (touch-action: pan-y pan-up) or (cursor: jump) {
        i {cursor:wait}
      }
      </style><div><p></p><b></b><i></i></div>"#,
    );
    let result = session
        .eval_script(
            r#"
      ['div','p','b','i'].map(tag=>{
        const s=getComputedStyle(document.querySelector(tag));
        return ['cursor','touch-action','-webkit-user-drag','-webkit-tap-highlight-color',
        '-webkit-touch-callout'].map(k=>s.getPropertyValue(k)).join('|')
      }).join(';')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "pointer|pan-x pan-down pinch-zoom|element|rgb(255, 0, 0)|none;",
            "pointer|auto|auto|rgb(0, 0, 255)|none;",
            "auto|pan-x pan-down pinch-zoom|element|rgba(0, 0, 0, 0)|default;",
            "zoom-in|manipulation|auto|rgb(255, 0, 0)|none"
        )
    );
}

#[test]
fn interaction_inline_updates_are_live_and_unset_is_property_specific() {
    let mut session = scripted("<!doctype html><body style='cursor:pointer;touch-action:none;-webkit-user-drag:none'><div></div></body>");
    let result = session
        .eval_script(
            r#"
      let target=document.querySelector('div');
      const fields = [];
      for (let value of ['inherit','unset','initial']) {
        for (let key of ['cursor','touch-action','-webkit-user-drag']) {
          target.style.setProperty(key,value);
          fields.push(getComputedStyle(target).getPropertyValue(key));
        }
      }
      fields.join()
    "#,
        )
        .unwrap();
    assert_eq!(result, "pointer,none,none,pointer,auto,auto,auto,auto,auto");
}
