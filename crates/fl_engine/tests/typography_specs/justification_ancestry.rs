//! CSS Text 3 §6.4.1。字符间的机会取最近共同祖先的样式，分隔符的机会取其父元素的样式。
use super::{base_options, conformance_fonts_dir, render_html, DisplayItem, Path};

fn positions(mode: &str, root: &str, style: &str, html: &str) -> Vec<f64> {
    let source = format!(
        r#"<!doctype html><style>
        @font-face{{font-family:T;src:url(tests/corpus/assets/emoji-variants.woff)}}
        body{{margin:0;font:20px/24px T}}
        p{{margin:0;inline-size:160px;writing-mode:{mode};text-orientation:upright;
        text-spacing:none;text-align:justify;text-align-last:justify;text-justify:{root}}}
        {style}</style><p>{html}</p>"#
    );
    let out = render_html(
        &source,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/justification-ancestry.html"),
    )
    .unwrap();
    let glyphs: Vec<_> = out
        .display_list
        .items
        .iter()
        .flat_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => glyphs.as_slice(),
            _ => &[],
        })
        .map(|g| if mode == "horizontal-tb" { g.x } else { g.y })
        .collect();
    assert!(glyphs.len() >= 2, "{html}");
    glyphs.iter().map(|x| x - glyphs[0]).collect()
}
#[test]
fn adjacent_units_obey_their_nearest_common_ancestor() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (root, child, sample) in [
            ("inter-character", "none", "A"),
            ("none", "inter-character", "A"),
            ("auto", "none", "中"),
            ("inter-word", "auto", "中"),
            ("auto", "none", "❤️"),
            ("none", "auto", "❤️"),
        ] {
            let control = positions(mode, root, "", &format!("A{sample}A"));
            let css = format!("span{{text-justify:{child}}}");
            for html in [
                format!("A<span>{sample}</span>A"),
                format!("<span>A</span><span>{sample}</span><span>A</span>"),
            ] {
                let result = positions(mode, root, &css, &html);
                assert_eq!(result, control, "{mode} {root} {child} {html}");
            }
        }
    }
}

#[test]
fn nested_inline_and_contents_ancestors_change_only_their_own_boundaries() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let html = "A<span><i>A</i><i>A</i></span>A";
        let plain = positions(mode, "none", "", "AAAA");
        let advance = plain[1];
        for display in ["inline", "contents"] {
            let css=format!("span{{display:{display};text-justify:inter-character}}i{{font-style:normal;text-justify:none}}");
            let inner = positions(mode, "none", &css, html);
            assert_eq!(inner[1], advance);
            assert!(inner[2] - inner[1] > advance + 20.);
            assert_eq!(inner[3] - inner[2], advance);
            let css=format!("span{{display:{display};text-justify:none}}i{{font-style:normal;text-justify:inter-character}}");
            let outer = positions(mode, "inter-character", &css, html);
            assert!(outer[1] > advance + 10.);
            assert_eq!(outer[2] - outer[1], advance);
            assert!(outer[3] - outer[2] > advance + 10.);
        }
    }
}

#[test]
fn a_word_separator_uses_its_own_parent() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (parent, child) in [
            ("none", "inter-word"),
            ("inter-word", "none"),
            ("none", "auto"),
        ] {
            let expected = positions(mode, child, "", "A A");
            let result = positions(
                mode,
                parent,
                &format!("span{{text-justify:{child}}}"),
                "A<span> </span>A",
            );
            assert_eq!(result, expected, "{mode} {parent} {child}");
        }
    }
}

#[test]
fn the_owner_of_the_whole_unit_controls_adjacent_split_clusters() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (flat, split) in [
            ("❤️❤️", "<span>❤</span>\u{fe0f}<span>❤</span>\u{fe0f}"),
            ("किकि", "<span>क</span>ि<span>क</span>ि"),
            (
                "A\u{301}A\u{301}",
                "<span>A</span>\u{301}<span>A</span>\u{301}",
            ),
        ] {
            for (common, child) in [
                ("none", "inter-character"),
                ("inter-character", "none"),
                ("auto", "none"),
                ("none", "auto"),
            ] {
                let expected = positions(mode, common, "", flat);
                let result = positions(
                    mode,
                    common,
                    &format!("span{{text-justify:{child}}}"),
                    split,
                );
                assert_eq!(result, expected, "{mode} {flat} {common} {child}");
            }
        }
    }
}

#[test]
fn script_protection_and_syllable_opportunities_share_the_same_owner() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for flat in ["กก", "ກກ", "កក", "ကက", "二二", "A……A", "אבג", "A👩🏽‍🚒A"]
        {
            let split = flat
                .chars()
                .map(|c| format!("<span>{c}</span>"))
                .collect::<String>();
            for (common, child) in [
                ("none", "auto"),
                ("auto", "none"),
                ("none", "inter-character"),
                ("inter-character", "none"),
            ] {
                let expected = positions(mode, common, "", flat);
                let result = positions(
                    mode,
                    common,
                    &format!("span{{text-justify:{child}}}"),
                    &split,
                );
                assert_eq!(result, expected, "{mode} {flat} {common} {child}");
            }
        }
    }
}

fn scripted_positions(mode: &str, script: &str, sample: &str, css: &str) -> Vec<f64> {
    let fonts = conformance_fonts_dir().expect("需要锁定的排版规范测试字体");
    let source = format!(
        r#"<!doctype html><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:20px/1.6 var(--fl-font-{script})}}
        p{{margin:0;inline-size:240px;writing-mode:{mode};text-orientation:upright;
        text-spacing:none;text-align:justify;text-align-last:justify}}{css}</style><p>{sample}</p>"#
    );
    let out = render_html(
        &source,
        &fonts,
        &base_options("spec/script-justification-ancestry.html"),
    )
    .unwrap();
    let mut positions = Vec::new();
    for item in &out.display_list.items {
        if let DisplayItem::GlyphRun { glyphs, .. } = item {
            for glyph in glyphs {
                assert_ne!(glyph.glyph_id, 0, "{script} {sample}");
                positions.push(if mode == "horizontal-tb" {
                    glyph.x
                } else {
                    glyph.y
                });
            }
        }
    }
    assert!(positions.len() >= 2, "{script} {sample}");
    positions.iter().map(|p| p - positions[0]).collect()
}

#[test]
fn locked_script_fonts_respect_inner_and_outer_justification() {
    for (lang, text) in [
        ("japanese", "東東"),
        ("thai", "กก"),
        ("lao", "ກກ"),
        ("khmer", "កក"),
        ("myanmar", "ကက"),
        ("hebrew", "אבג"),
        ("devanagari", "किकि"),
    ] {
        let split = text
            .chars()
            .map(|c| format!("<span>{c}</span>"))
            .collect::<String>();
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            let enable = if matches!(lang, "hebrew" | "devanagari") {
                "inter-character"
            } else {
                "auto"
            };
            for (common, child) in [(enable, "none"), ("none", enable)] {
                let css = format!("p{{text-justify:{common}}}span{{text-justify:{child}}}");
                let normal = scripted_positions(mode, lang, text, &css);
                let segmented = scripted_positions(mode, lang, &split, &css);
                assert_eq!(
                    normal.len(),
                    segmented.len(),
                    "{mode} {lang} {common} {normal:?} {segmented:?}"
                );
                for (a, b) in normal.iter().zip(&segmented) {
                    assert!(
                        (a - b).abs() <= 2. / 64.,
                        "{mode} {lang} {common} {normal:?} {segmented:?}"
                    );
                }
            }
        }
    }
}
