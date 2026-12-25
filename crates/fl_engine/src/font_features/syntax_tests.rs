//! CSS Fonts 4 §6.8、§6.9、§6.12、§6.13、§8.2。逐项核对解析、级联、整形与 CSSOM。
use super::{
    css, parse_alternates, parse_feature_settings, parse_feature_values_rule,
    parse_language_override, Alternates, FeatureValues, FeatureValuesMap, FontContext,
    FontVariantStyle,
};
use crate::fonts::font_match::parse_variation_settings;
use std::collections::BTreeMap;

fn tags(alt: &Alternates, values: &FeatureValues) -> Vec<([u8; 4], u32)> {
    alt.resolve(Some(values))
        .iter()
        .map(|f| (f.tag.to_bytes(), f.value))
        .collect()
}

#[test]
fn decode_before_checking_feature_tags_and_replacing_duplicates() {
    let raw = r#""\6b ern" off, 'a,bc', "say\"" on, 'kern' \6f n, 'KERN' 3"#;
    let entries = parse_feature_settings(raw).unwrap();
    assert_eq!(entries.len(), 4);
    for item in [(*b"a,bc", 1), (*b"say\"", 1), (*b"kern", 1), (*b"KERN", 3)] {
        assert!(entries.contains(&item));
    }
    assert_eq!(
        parse_feature_settings("\"ke\\\r\nrn\"0"),
        Some(vec![(*b"kern", 0)])
    );
    for invalid in [
        r#""liga", 'abc\0'"#,
        "'kern\n'",
        "'a,bc' 0,",
        "'kern' 2.0",
        "'kern' -1",
        "'kern' 1e1",
    ] {
        assert!(parse_feature_settings(invalid).is_none(), "{invalid:?}");
    }
}

#[test]
fn language_override_uses_the_decoded_string_and_keeps_unknown_tags_distinct() {
    assert_eq!(
        parse_language_override(r#""\54 RK""#),
        Some(Some("TRK".into()))
    );
    assert_eq!(
        parse_language_override("'T\\\nRK'"),
        Some(Some("TRK".into()))
    );
    assert!(parse_language_override("'T\nRK'").is_none());
    assert!(parse_language_override("'TRK' trailing").is_none());
    let style = FontVariantStyle {
        language_override: Some("TRK extra".into()),
        ..FontVariantStyle::NORMAL
    };
    assert!(style.override_language().is_none());
}

#[test]
fn variation_axes_use_the_same_token_rules_and_last_occurrence() {
    use crate::fonts::font_match::{apply_declaration, FontMatchStyle};
    let raw = r#"'w\67 ht' 200, 'a,bc' -.5, 'wght' 6.25e2, 'a\'bc' +2"#;
    assert_eq!(
        parse_variation_settings(raw).unwrap(),
        [
            (*b"wght", 200.),
            (*b"a,bc", -0.5),
            (*b"wght", 625.),
            (*b"a'bc", 2.)
        ]
    );
    let mut style = FontMatchStyle::default();
    apply_declaration(
        &mut style,
        &FontMatchStyle::default(),
        "font-variation-settings",
        raw,
    );
    let axes = style.variations;
    assert_eq!(axes.len(), 3);
    for item in [(*b"wght", 625.), (*b"a,bc", -0.5), (*b"a'bc", 2.)] {
        assert!(axes.contains(&item));
    }
    for invalid in [
        "'wght' 4.",
        "'wght' 1e",
        "'wght' 600, '' 1",
        "'wght' NaN",
        "'wght' 1e999",
    ] {
        assert!(parse_variation_settings(invalid).is_none(), "{invalid:?}");
    }
}

#[test]
fn absent_numbered_tags_override_previous_definitions_without_enabling_zero() {
    let mut map = FeatureValuesMap::new();
    parse_feature_values_rule(
        "Test",
        "@character-variant {keep: 4; replace: 5;}",
        &mut map,
    );
    parse_feature_values_rule(
        "Test",
        "@styleset {Mix: 0 1 99 100;} @character-variant {replace:100; first:0 2; keep: 1 2 3; other:99 0;}",
        &mut map,
    );
    let values = &map["test"];
    assert_eq!(values.character_variant["replace"], [100]);
    let alt =
        parse_alternates("styleset(Mix) character-variant(first,replace,keep,other)").unwrap();
    assert_eq!(
        tags(&alt, values),
        [(*b"ss01", 1), (*b"ss99", 1), (*b"cv04", 1), (*b"cv99", 0)]
    );
}

#[test]
fn alias_names_are_case_sensitive_css_identifiers_across_blocks_and_shorthands() {
    let mut map = FeatureValuesMap::new();
    parse_feature_values_rule(
        r#"T\65 st, "Comma, \22 Bold\22 ""#,
        r#"@sty\6c eset { \31 old: 2; Pi\,a: 3; Pi\)b: 4; a\:b: 5; left\;right: 6; Ab:7; ab:8; }"#,
        &mut map,
    );
    // 没有分隔空格时 e 也是十六进制数字，不能把 U+06CE 误当作 l。
    parse_feature_values_rule("Test", r"@sty\6ceset { Ab: 93; }", &mut map);
    let v = &map["test"];
    assert_eq!(v.styleset["Ab"], [7]);
    assert_eq!(map["comma, \"bold\""], *v);
    let raw = r#"styleset(\31 old,Pi\,a,Pi\)b,a\:b,left\;right,Ab,ab)"#;
    let alt = parse_alternates(raw).unwrap();
    assert_eq!(
        alt.styleset,
        ["1old", "Pi,a", "Pi)b", "a:b", "left;right", "Ab", "ab"]
    );
    assert_eq!(tags(&alt, v).len(), 7);
    let expanded = css::expand(&format!("small-caps {raw}")).unwrap();
    let (_, serialized) = expanded
        .iter()
        .find(|(name, _)| *name == "font-variant-alternates")
        .unwrap();
    assert_eq!(parse_alternates(serialized).unwrap(), alt);
    let hyphen = parse_alternates(r"styleset(\-,\-1,-\31 )").unwrap();
    assert_eq!(hyphen.styleset, ["-", "-1", "-1"]);
}

#[test]
fn feature_value_blocks_ignore_unknown_subtrees_and_reject_invalid_families() {
    let mut map = FeatureValuesMap::new();
    for family in [
        "Test, serif",
        "Test,",
        "T, 10pt",
        "T, system-ui",
        "T, inherit",
        "T, menu",
    ] {
        parse_feature_values_rule(family, "@stylistic {test: 3;}", &mut map);
        assert!(map.is_empty(), "{family}");
    }
    parse_feature_values_rule(
        r#""serif", Other Name"#,
        "@unknown { @styleset { fake: 3; } @stylistic { leak: 6; } } @stylistic { valid: 2; valid: -1; bad: 4 5; }",
        &mut map,
    );
    assert_eq!(map["other name"], map["serif"]);
    assert_eq!(
        map["serif"].stylistic,
        BTreeMap::from([("valid".into(), vec![2])])
    );
    for invalid in [
        "stylistic(-)",
        "styleset(-1)",
        "styleset(2bad)",
        "styleset(a,)",
        "swash(a,b)",
    ] {
        assert!(parse_alternates(invalid).is_none(), "{invalid}");
    }
}

#[test]
#[ignore = "需要本地锁定字体 conformance/fonts/files/NotoSerif.ttf"]
fn language_overrides_must_exist_for_the_shaped_script() {
    use crate::fonts::FontRegistry;
    use crate::text::{shape_run, ShapeOptions};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/fonts/files/NotoSerif.ttf");
    let mut fonts = FontRegistry::new();
    fonts.load_file("serif", &path).unwrap();
    let font = fonts.get("serif").unwrap();
    let glyph = |lang: &str, tag: Option<&str>| {
        let style = FontVariantStyle {
            language_override: tag.map(str::to_owned),
            ..FontVariantStyle::NORMAL
        };
        let run = shape_run(
            "б",
            font,
            ShapeOptions {
                font_size: 32.,
                font_weight: 400,
                rtl: false,
                vertical: false,
                lang: Some(lang),
                letter_spacing: 0.,
                word_spacing: 0.,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: FontContext {
                    variant: &style,
                    ..FontContext::normal()
                },
            },
        );
        assert_eq!(run.glyphs.len(), 1);
        run.glyphs[0].glyph_id
    };
    let ru = glyph("ru", None);
    let sr = glyph("sr", None);
    assert_ne!(ru, sr);
    for tag in ["SRB", "SRB ", "MKD"] {
        assert_eq!(glyph("ru", Some(tag)), sr, "{tag:?}");
    }
    // 大小写和标点均参与匹配。拉丁文的特性和字体未知的标签不能抹掉内容语言。
    for tag in ["srb", "SRB!", "SR B", "ROM", "ZZZ", "dflt", ""] {
        assert_eq!(glyph("ru", Some(tag)), ru, "{tag:?}");
        assert_eq!(glyph("sr", Some(tag)), sr, "{tag:?}");
    }
}
