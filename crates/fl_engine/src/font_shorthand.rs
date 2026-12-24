//! CSS Fonts 4 §2.7。简写和全局关键字在解析期展开，含变量的声明在计算期
//! 代入后展开。两条路径都要在逐属性回滚前保留原声明的位置和优先级。
pub(crate) use fl_script::shorthand::font_declarations as expand;

pub(super) fn is_shorthand(name: &str) -> bool {
    matches!(name, "font" | "font-variant")
}

pub(super) fn declarations(name: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    match name {
        "font" => expand(value),
        "font-variant" => crate::font_features::css::expand(value),
        _ => None,
    }
}

use super::{custom_props, pseudo_style, DeclKey, Pseudo};

/// CSS Variables 1 §3.2。先展开待代入的字体简写，再逐长属性回滚。
/// 代入后才发现语法错误时，各项取 unset，不能让低优先级声明重新胜出。
pub(super) fn substitute<'a>(
    stream: &mut Vec<(DeclKey, &'a str, &'a str)>,
    props: &std::collections::BTreeMap<String, String>,
    registry: &custom_props::PropertyRegistry,
    pseudo: Option<Pseudo>,
    values: &'a mut Vec<(DeclKey, &'static str, String)>,
) {
    if !stream.iter().any(|&(_, k, _)| is_shorthand(k)) {
        return;
    }
    for &(key, name, raw) in stream.iter() {
        if !is_shorthand(name) || super::first_var(raw).is_none() {
            continue;
        }
        let longhands = custom_props::substitute_property(raw, props, registry)
            .and_then(|value| declarations(name, &value))
            .unwrap_or_else(|| declarations(name, "unset").expect("全局关键字可展开"));
        values.extend(
            longhands
                .into_iter()
                .filter(|(k, _)| pseudo.is_none_or(|kind| pseudo_style::allows(kind, k)))
                .map(|(k, v)| (key, k, v)),
        );
    }
    stream.retain(|&(_, k, _)| !is_shorthand(k));
    stream.extend(values.iter().map(|(key, k, v)| (*key, *k, v.as_str())));
    stream.sort_by_key(|&(key, _, _)| key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(v: &[(&'static str, String)], k: &str) -> String {
        v.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.clone())
            .unwrap()
    }

    #[test]
    fn expands_all_parts() {
        let v = expand("italic bold 14px/20px Georgia, serif").unwrap();
        assert_eq!(get(&v, "font-style"), "italic");
        assert_eq!(get(&v, "font-weight"), "bold");
        assert_eq!(get(&v, "font-size"), "14px");
        assert_eq!(get(&v, "line-height"), "20px");
        assert_eq!(get(&v, "font-family"), "Georgia, serif");
        let v = expand("oblique 10deg 600 condensed 1.5em / 1.2 \"A B\"").unwrap();
        assert_eq!(get(&v, "font-style"), "oblique 10deg");
        assert_eq!(get(&v, "font-weight"), "600");
        assert_eq!(get(&v, "line-height"), "1.2");
        assert_eq!(get(&v, "font-family"), "\"A B\"");
    }

    #[test]
    fn omitted_parts_reset_to_initial() {
        let v = expand("12px serif").unwrap();
        assert_eq!(get(&v, "font-style"), "normal");
        assert_eq!(get(&v, "font-weight"), "normal");
        assert_eq!(get(&v, "line-height"), "normal");
        assert_eq!(get(&v, "font-variant-caps"), "normal");
        assert_eq!(get(&v, "font-stretch"), "normal");
    }

    #[test]
    fn invalid_or_pending_values_do_not_expand() {
        assert!(expand("bold serif").is_none());
        assert!(expand("14px").is_none());
        assert!(expand("var(--f)").is_none());
        assert!(expand("caption").is_none());
        assert!(expand("normal normal normal normal normal 12px serif").is_none());
    }

    fn styles(css: &str) -> std::collections::BTreeMap<String, super::super::ComputedStyle> {
        use crate::{dom::DomTree, fonts::FontRegistry, style::load_document_styles};
        let tree=DomTree::parse(&format!("<!doctype html><style>{css}</style><section id=base><h2 id=tag>Abcd</h2><div id=control>Abcd</div></section>"));
        let mut fonts = FontRegistry::new();
        let engine =
            load_document_styles(&tree, std::path::Path::new("."), None, &mut fonts).unwrap();
        engine
            .compute_tree_with_viewport(&tree, 480., 320.)
            .into_iter()
            .filter_map(|(id, s)| Some((tree.attr(id, "id")?.to_owned(), s)))
            .collect()
    }

    fn equivalent(a: &super::super::ComputedStyle, b: &super::super::ComputedStyle) {
        assert_eq!(a.font_size, b.font_size);
        assert_eq!(a.font_size_origin, b.font_size_origin);
        assert_eq!(a.font_weight, b.font_weight);
        assert_eq!(a.weight_axis, b.weight_axis);
        assert_eq!(a.font_skew, b.font_skew);
        assert_eq!(a.font_match, b.font_match);
        assert_eq!(a.font_variant, b.font_variant);
        assert_eq!(a.font_emoji, b.font_emoji);
        assert_eq!(a.line_height, b.line_height);
        assert_eq!(a.font_family, b.font_family);
        assert_eq!(a.font_monospace, b.font_monospace);
        assert_eq!(a.font_size_adjust, b.font_size_adjust);
    }

    const PARENT: &str = r#"section{font: italic 550 10px/20px serif; font-kerning:none; font-feature-settings:"kern" 0; font-variant-numeric: tabular-nums; font-variation-settings:"wght" 570; font-optical-sizing:none}"#;
    const LOW:&str="h2{font:700 30px/1.8 monospace;font-variant-east-asian:traditional;font-variant-caps:small-caps}";

    #[test]
    fn css_wide_keywords_expand_to_every_subproperty() {
        let keys = expand("italic 12px serif").unwrap();
        for kw in ["inherit", "InItIaL", "unset", "REVERT", "revert-layer"] {
            let wide = expand(kw).unwrap();
            assert_eq!(wide.len(), keys.len());
            for (name, _) in &keys {
                assert_eq!(get(&wide, name), kw.to_ascii_lowercase());
            }
            for bad in [
                format!("{kw} 12px serif"),
                format!("italic {kw}"),
                format!("12px {kw}"),
            ] {
                assert!(expand(&bad).is_none(), "{bad}");
            }
        }
    }
    #[test]
    fn heading_shorthand_inherits_from_parent_including_reset_only_properties() {
        for value in [
            "inherit",
            "unset",
            "var(--missing,inherit)",
            "var(--missing, unset)",
            "var(--missing)",
            "var(--bad)",
        ] {
            let css = format!("{PARENT}{LOW}h2{{--bad:20px;font:{value}}}");
            let map = styles(&css);
            equivalent(&map["tag"], &map["base"]);
        }
    }
    #[test]
    fn initial_restores_the_initial_face_metrics_and_all_feature_defaults() {
        for value in ["initial", "var(--missing, INITIAL)"] {
            let map = styles(&format!("{PARENT}{LOW}h2{{font:{value}}}"));
            let init = styles("");
            equivalent(&map["tag"], &init["control"]);
        }
    }
    #[test]
    fn revert_and_revert_layer_apply_each_longhands_own_cascade() {
        for value in ["revert", "var(--missing, revert)"] {
            let map = styles(&format!("{PARENT}{LOW}h2{{font:{value}}}"));
            let expected = styles(PARENT);
            equivalent(&map["tag"], &expected["tag"]);
        }
        for value in ["revert-layer", "var(--missing, revert-layer)"] {
            let expected = styles(&format!("{PARENT}{LOW}"));
            let map=styles(&format!("{PARENT}@layer lower{{{LOW}}}@layer upper{{h2{{line-height:60px;font-family:Foo;font-size:60px;font:{value}}}}}"));
            equivalent(&map["tag"], &expected["tag"]);
        }
    }
    #[test]
    fn later_longhands_win_by_order_and_priority_without_touching_synthesis() {
        let css=format!("{PARENT}{LOW}h2{{font-size:19px!important;--text:italic 18px/22px serif;font:var(--text);line-height:1.3;font-weight:normal}}div{{font:italic 19px/1.3 serif}}");
        let map = styles(&css);
        equivalent(&map["tag"], &map["control"]);
        for wide in ["initial", "unset", "inherit", "revert", "var(--missing)"] {
            let m = styles(&format!("h2{{font-synthesis:none;font:{wide}}}"));
            let t = &m["tag"];
            assert!(
                !t.synthesize_style
                    && !t.font_match.synthesize_weight
                    && !t.font_variant.synthesis_small_caps,
                "{wide}"
            );
        }
    }
    #[test]
    fn invalid_literal_does_not_cancel_earlier_longhands() {
        let a = styles(LOW);
        for raw in ["bold serif", "italic inherit", "700 initial", "12px unset"] {
            let b = styles(&format!("{LOW}h2{{font:{raw}}}"));
            equivalent(&a["tag"], &b["tag"]);
        }
    }
    #[test]
    fn rollback_removes_prior_variant_shorthands_but_keeps_size_adjust_independent() {
        let a = styles(PARENT);
        for keyword in ["revert", "var(--missing,revert)"] {
            let b = styles(&format!(
                "{PARENT}h2{{font-variant:small-caps ruby;font:{keyword}}}"
            ));
            equivalent(&a["tag"], &b["tag"]);
        }
        for size in ["revert", "revert-layer", "var(--missing)"] {
            let b = styles(&format!("h2{{font-size-adjust:0.51;font-size:{size}}}"));
            assert_eq!(
                b["tag"].font_size_adjust,
                Some(super::super::FontSizeAdjust::ExHeight(0.51))
            );
        }
    }
    #[test]
    fn rejects_invalid_components_without_mistaking_quoted_family_names_for_keywords() {
        for good in [
            r#"12px "inherit""#,
            r#"12px "a,b", serif"#,
            r#"12px "var(--face)""#,
            r#"12px 'a\'b, c', Sans"#,
            "12px 字体",
            "12px/1.2 Aa Bb, sans-serif",
            "12cqi/1rlh T",
            "1e1px T",
            "0/0 serif",
            "0.5rem/calc(1em + 2px) serif",
        ] {
            assert!(expand(good).is_some(), "{good}");
        }
        for bad in [
            "12px A, initial",
            "12px ,-",
            "12px A,,B",
            "12px A,",
            "12px / -1 T",
            "12px/initial T",
            "12px / 1 / 2 T",
            "12garbage serif",
            "12px 200px serif",
            "12px 'A' B",
            "12px-2 T",
            "12px / 2abc T",
            "12px serif !",
            "oblique 100deg 12px T",
        ] {
            assert!(expand(bad).is_none(), "{bad}");
        }
    }
}
