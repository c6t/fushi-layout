use super::{is_timing_property, sync, AnimState, NodeId, ScriptDom};
use crate::selector::MatchContext;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::dom::STYLE_BUILDS;
#[test]
fn repeated_siblings_share_their_cascade_but_keep_each_transition() {
    let html = format!(
        "<!doctype html><style>.word{{opacity:1;transition:opacity 1s}}.on .word{{opacity:.2}}</style><section>{}</section>",
        "<b class='word'>x</b>".repeat(512)
    );
    let mut dom = ScriptDom::parse_document(&html);
    let section = dom
        .query_selector(dom.document, "section")
        .unwrap()
        .unwrap();
    let mut state = AnimState::default();
    STYLE_BUILDS.set(0);
    sync(&dom, &mut state, "", None);
    let initial = STYLE_BUILDS.get();
    dom.set_attr(section, "class", "on").unwrap();
    STYLE_BUILDS.set(0);
    let updated = sync(&dom, &mut state, "", None);
    let count = STYLE_BUILDS.get();
    let targets: BTreeSet<_> = updated.transitions.iter().map(|v| v.h).collect();
    assert_eq!(updated.transitions.len(), 512);
    assert_eq!(
        targets,
        dom.query_selector_all(dom.document, ".word")
            .unwrap()
            .iter()
            .map(|&id| dom.handle_of(id))
            .collect()
    );
    assert!(
        initial <= 8 && count <= 8,
        "整树级联行数 {initial}, {count}"
    );
}

fn one(dom: &ScriptDom, selector: &str) -> NodeId {
    dom.query_selector(dom.document, selector).unwrap().unwrap()
}

fn compare_each(dom: &ScriptDom, state: &AnimState) {
    let mut cx = MatchContext::new();
    let rules = dom.rules_for(None);
    let mut expected = BTreeMap::new();
    dom.walk_descendant_elements(dom.document, false, &mut |id| {
        if !dom.is_rendered_with(id, &rules, &mut cx) {
            return;
        }
        let mut values = dom.computed_style_with(id, &rules, &mut cx, true);
        values.retain(|k, _| !is_timing_property(k));
        crate::shorthand::resolve_current_color(&mut values);
        expected.insert(dom.handle_of(id), Rc::new(values));
    });
    assert_eq!(state.before, expected);
}

#[test]
fn specificity_structural_selectors_and_inline_values_are_local() {
    let mut dom=ScriptDom::parse_document("<style>
        #first,.word{opacity:.4}.word{opacity:.5}
        section:has(i)>b:nth-child(odd){color:blue;border-color:currentcolor}
        </style><section><b id='first' class='word'></b><b class='word'></b><b class='word' style='opacity:.8'></b><i></i></section>");
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    compare_each(&dom, &state);
    let ids = dom.query_selector_all(dom.document, "b").unwrap();
    dom.remove_attr(ids[0], "id");
    dom.set_attr(ids[1], "id", "first").unwrap();
    dom.remove_attr(ids[2], "style");
    sync(&dom, &mut state, "", None);
    compare_each(&dom, &state);
    let values = |id| &state.before[&dom.handle_of(id)];
    assert!(Rc::ptr_eq(values(ids[0]), values(ids[2])));
    assert_ne!(values(ids[0])["opacity"], values(ids[1])["opacity"]);
}

#[test]
fn transitions_use_each_parents_variables_and_inherited_timing() {
    let mut dom = ScriptDom::parse_document(
        "<style>
        p{--time:1s;transition:opacity 3s} p.other{--time:2s;transition:opacity 4s}
        b{transition:opacity var(--time)} i{transition:inherit}
        .on b,.on i{opacity:.2}
        </style><main><p><b></b><i></i></p><p class='other'><b></b><i></i></p></main>",
    );
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    dom.set_attr(one(&dom, "main"), "class", "on").unwrap();
    let report = sync(&dom, &mut state, "", None);
    assert_eq!(
        report
            .transitions
            .iter()
            .map(|t| t.duration)
            .collect::<Vec<_>>(),
        [1000., 3000., 2000., 4000.]
    );
    compare_each(&dom, &state);
}

#[test]
fn hidden_parents_do_not_hide_other_animations_or_reuse_their_handles() {
    let mut dom=ScriptDom::parse_document("<style>@keyframes pop{to{opacity:.5}} b{animation:pop 1s}.hide{display:none}</style><p><b></b></p><p id='other'><b></b></p>");
    let mut state = AnimState::default();
    let first = sync(&dom, &mut state, "", None);
    assert_eq!(first.elements.len(), 2);
    assert_eq!(first.elements[0].anims, first.elements[1].anims);
    let p = one(&dom, "p");
    dom.set_attr(p, "class", "hide").unwrap();
    let next = sync(&dom, &mut state, "", None);
    assert_eq!(next.hidden, [dom.handle_of(p), first.elements[0].h]);
    assert_eq!(next.elements.len(), 1);
    assert_eq!(next.elements[0].h, first.elements[1].h);
    dom.remove_attr(p, "class");
    assert_eq!(sync(&dom, &mut state, "", None).elements.len(), 2);
    compare_each(&dom, &state);
}

#[test]
fn distinct_styles_beyond_the_table_still_cascade() {
    use std::fmt::Write;
    let mut rules = String::new();
    let mut body = String::new();
    for i in 0..320 {
        write!(&mut rules, ".n{i}{{width:{i}px}}").unwrap();
        write!(&mut body, "<b class='n{i}'></b>").unwrap();
    }
    let dom = ScriptDom::parse_document(&format!("<style>{rules}</style>{body}"));
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    compare_each(&dom, &state);
    assert_eq!(
        state.before[&dom.handle_of(one(&dom, ".n319"))]["width"],
        "319px"
    );
}
