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

#[derive(Debug)]
struct Environment {
    wide: bool,
    grid: bool,
    sheet: bool,
}

impl crate::LayoutProvider for Environment {
    fn layout(&self, _: &str) -> Result<crate::LayoutSnapshot, String> {
        panic!("样式同步不应发起布局");
    }

    fn match_media(&self, query: &str) -> bool {
        match query {
            "screen" => self.sheet,
            "(min-width: 400px)" => self.wide,
            _ => panic!("意料外的媒体查询 {query}"),
        }
    }

    fn supports_condition(&self, query: &str) -> bool {
        assert_eq!(query, "(display: grid)");
        self.grid
    }
}

#[test]
fn viewport_and_element_scroll_keep_the_cascade_when_no_rules_change() {
    let html = format!(
        "<style>.word{{opacity:1;transition:opacity .2s}}.active .word{{opacity:.4}}</style><section>{}</section>",
        "<i class='word'>text</i>".repeat(512)
    );
    let mut dom = ScriptDom::parse_document(&html);
    let mut state = AnimState::default();
    let container = one(&dom, "section");
    assert!(!sync(&dom, &mut state, "", None).unchanged);
    STYLE_BUILDS.set(0);
    dom.set_viewport_scroll([0., 17.]);
    dom.set_scroll_offset(container, [12., 0.]);
    state.invalidate_conditions();
    let next = sync(&dom, &mut state, "", None);
    assert_eq!(STYLE_BUILDS.get(), 0);
    assert!(next.unchanged);
    dom.set_attr(container, "class", "active").unwrap();
    assert_eq!(sync(&dom, &mut state, "", None).transitions.len(), 512);
}

#[test]
fn the_active_rule_sequence_is_checked_again_after_changing_the_provider() {
    let html = r#"<style>i{opacity:1}</style>
        <style media="screen">@media (min-width: 400px) {
        i{opacity:.7} @supports (display: grid){ i{opacity:.2} }
        }</style><i>label</i>"#;
    let dom = ScriptDom::parse_document(html);
    let h = dom.handle_of(one(&dom, "i"));
    let mut state = AnimState::default();
    for (wide, grid, sheet, value, kept) in [
        (false, false, true, "1", false),
        (false, true, true, "1", true),
        (true, false, true, ".7", false),
        (true, true, true, ".2", false),
        (true, true, true, ".2", true),
        (true, true, false, "1", false),
        (true, true, true, ".2", false),
    ] {
        state.invalidate_conditions();
        let result = sync(
            &dom,
            &mut state,
            "",
            Some(&Environment { wide, grid, sheet }),
        );
        assert_eq!(result.unchanged, kept, "{wide} {grid} {sheet}");
        assert_eq!(state.before[&h]["opacity"], value);
    }
}

#[test]
fn disabled_rules_and_replaced_handles_cannot_reuse_the_previous_style() {
    let mut dom = ScriptDom::parse_document("<style>i{opacity:.5}</style><i></i>");
    let id = one(&dom, "i");
    let sheet = one(&dom, "style");
    let first = dom.handle_of(id);
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    dom.disabled_styles.insert(sheet);
    assert!(!sync(&dom, &mut state, "", None).unchanged);
    assert_eq!(state.before[&first]["opacity"], "1");
    dom.disabled_styles.remove(&sheet);
    let new = dom.create_element("i").unwrap();
    dom.replace_child(dom.nodes[id].parent.unwrap(), new, id)
        .unwrap();
    let report = sync(&dom, &mut state, "", None);
    assert!(report.hidden.contains(&first));
    assert!(!state.before.contains_key(&first));
    assert_eq!(state.before[&dom.handle_of(new)]["opacity"], ".5");
}

#[test]
fn equal_markup_with_different_inline_groups_must_recheck_the_plan() {
    use crate::transition::inline::Entry;
    let mut dom = ScriptDom::parse_document(
        "<style>i{opacity:1}.on{opacity:0}</style><i style='transition: opacity 1s'></i>",
    );
    let id = one(&dom, "i");
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    let raw = dom.serialize_document();
    let group = |name: &str, value: &str| Entry {
        index: 0,
        name: name.into(),
        value: value.into(),
        important: false,
        pending: false,
    };
    let parts = vec![
        group("transition-property", "opacity"),
        group("transition-duration", ".4s"),
    ];
    dom.set_attribute_data(
        id,
        "style",
        "transition: opacity 1s",
        Some(parts.into_boxed_slice()),
    )
    .unwrap();
    assert_eq!(raw, dom.serialize_document());
    assert!(!sync(&dom, &mut state, "", None).unchanged);
    dom.set_attr(id, "class", "on").unwrap();
    let report = sync(&dom, &mut state, "", None);
    assert_eq!(report.transitions.len(), 1);
    assert_eq!(report.transitions[0].duration, 400.);
}

#[test]
fn oversized_documents_still_resolve_each_transition_after_a_scroll() {
    let html=format!("<style>i{{opacity:1;transition:opacity 1s}}.on i{{opacity:.2}}</style><section><i>{}</i></section>", "x".repeat(280*1024));
    let mut dom = ScriptDom::parse_document(&html);
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    dom.set_viewport_scroll([0., 21.]);
    state.invalidate_conditions();
    let after = sync(&dom, &mut state, "", None);
    assert!(!after.unchanged);
    assert!(after.transitions.is_empty());
    dom.set_attr(one(&dom, "section"), "class", "on").unwrap();
    let result = sync(&dom, &mut state, "", None);
    assert_eq!(result.transitions.len(), 1);
    assert_eq!(result.transitions[0].h, dom.handle_of(one(&dom, "i")));
    assert_eq!(result.transitions[0].from, "1");
    assert_eq!(result.transitions[0].to, ".2");
}

#[test]
fn a_running_transition_keeps_its_progress_across_provider_refresh_and_reversal() {
    let mut dom = ScriptDom::parse_document(
        "<style>i{opacity:1;transition:opacity 1s linear}.on{opacity:0}</style><i></i>",
    );
    let id = one(&dom, "i");
    let mut state = AnimState::default();
    sync(&dom, &mut state, "", None);
    dom.set_attr(id, "class", "on").unwrap();
    assert_eq!(sync(&dom, &mut state, "", None).transitions.len(), 1);
    let samples=serde_json::json!({"0":{"h":dom.handle_of(id),"property":"opacity","before":false,"progress":0.25}}).to_string();
    dom.set_viewport_scroll([0., 24.]);
    state.invalidate_conditions();
    let continued = sync(&dom, &mut state, &samples, None);
    assert!(!continued.unchanged);
    assert!(continued.transitions.is_empty() && continued.stopped.is_empty());
    dom.set_attr(id, "class", "").unwrap();
    let reversed = sync(&dom, &mut state, &samples, None);
    assert_eq!(reversed.transitions.len(), 1);
    let back = &reversed.transitions[0];
    assert_eq!(back.from, "0.75");
    assert_eq!(back.to, "1");
    assert_eq!(back.duration, 250.);
}
