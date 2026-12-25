//! CSS Fonts 4 §9.3。测试字体提供真实的 cmap format 14，三种呈现的字形和前进互不相同。
use fl_engine::{
    display_list::DisplayItem, layout::LayoutOutput, paged::PageOptions, render_html,
    render_html_paged, script_layout::EngineLayout, style::MatrixInjection, RenderOptions,
};
use fl_script::{LayoutProvider, ScriptConfig, ScriptSession};
use std::{path::PathBuf, sync::Arc};

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/emoji-presentation.html".into(),
        viewport_width: 320.,
        viewport_height: 200.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
    }
}
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}
fn source(css: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><html><head><style>
    @font-face{{font-family:T;src:url(assets/emoji-variants.woff)}}
    body{{margin:0;font:20px/24px T}}{css}
    </style></head><body>{body}</body></html>"#
    )
}
fn render(css: &str, body: &str) -> LayoutOutput {
    render_html(&source(css, body), &root(), &options()).unwrap()
}
fn glyphs(out: &LayoutOutput) -> Vec<u16> {
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs.iter().map(|g| g.glyph_id)),
            _ => None,
        })
        .flatten()
        .collect()
}
#[test]
fn selector_changes_glyph_only_for_standard_participants() {
    for (value, ids) in [
        ("normal", [1, 1, 4, 4, 1, 1, 1, 1, 1]),
        ("text", [2, 2, 4, 4, 2, 2, 2, 2, 2]),
        ("emoji", [3, 3, 4, 4, 3, 3, 3, 3, 3]),
        ("unicode", [2, 3, 4, 4, 2, 2, 2, 3, 2]),
    ] {
        let out = render(
            &format!("body{{font-variant-emoji:{value}}}"),
            "❤⌚A😀#*3👍🛳",
        );
        assert_eq!(glyphs(&out), ids, "{value}");
    }
}
#[test]
fn authored_selectors_win_per_base_in_all_writing_modes() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-lr"] {
        let css = format!("body{{writing-mode:{mode};font-variant-emoji:emoji}}");
        assert_eq!(
            glyphs(&render(&css, "❤\u{fe0e}❤⌚\u{fe0f}⌚\u{fe0e}")),
            [2, 3, 3, 2],
            "{mode}"
        );
    }
}
#[test]
fn same_face_across_style_boundaries_does_not_merge_different_preferences() {
    let out=render("body{font-variant-emoji:emoji}.t{font-variant:text}.u{font-variant-emoji:unicode}.n{font:20px T}",
       "❤<span class=t>❤⌚</span><span class=u>❤⌚</span><span class=n>❤</span>❤");
    assert_eq!(glyphs(&out), [3, 2, 2, 2, 3, 1, 3]);
}
#[test]
fn dynamic_selection_remeasures_intrinsic_width_and_keeps_source_text() {
    let html = source("span{display:inline-block}", "<span id=s>❤A⌚</span>");
    let mut session = ScriptSession::new(
        &html,
        ScriptConfig {
            layout_provider: Some(
                Arc::new(EngineLayout::new(root(), options())) as Arc<dyn LayoutProvider>
            ),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let result=session.eval_script(r#"
        let s=document.getElementById('s');
        ['normal','emoji','text','unicode','emoji','normal'].map(v=>{
            s.style.fontVariantEmoji=v;
            return [s.textContent,getComputedStyle(s).fontVariantEmoji,s.getBoundingClientRect().width].join('/');
        }).join('|')
    "#).unwrap();
    assert_eq!(
        result,
        "❤A⌚/normal/14|❤A⌚/emoji/38|❤A⌚/text/22|❤A⌚/unicode/30|❤A⌚/emoji/38|❤A⌚/normal/14"
    );
}
#[test]
fn pagination_uses_matching_advances_and_keeps_every_cluster() {
    for (pref, id, n) in [("text", 2, 2), ("emoji", 3, 4)] {
        let css=format!("@page{{size:32px 48px;margin:0}}body{{font-variant-emoji:{pref};word-break:break-all;widows:1;orphans:1}}");
        let out = render_html_paged(
            &source(&css, &"❤".repeat(16)),
            &root(),
            &options(),
            &PageOptions::default(),
        )
        .unwrap();
        assert_eq!(out.pages.len(), n, "{pref}");
        assert_eq!(glyphs(&out.output), [id; 16]);
    }
}
#[test]
fn marker_and_ruby_resolve_their_own_preferences() {
    let html = "<ruby>⌚<rt>❤</rt></ruby>";
    let out = render(
        "ruby{font-variant-emoji:emoji}rt{font-variant-emoji:text}",
        html,
    );
    let mut ids = glyphs(&out);
    ids.sort_unstable();
    assert_eq!(ids, [2, 3]);
    let out = render(
        "li{margin-left:50px;list-style-type:'❤';font-variant-emoji:emoji}",
        "<li>A</li>",
    );
    let mut ids = glyphs(&out);
    ids.sort_unstable();
    assert_eq!(ids, [3, 4]);
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn color_tables_and_real_fallback_order_match_explicit_selectors() {
    for (stack, preference, base, family) in [
        ("mono,color", "normal", "❤", "mono"),
        ("mono,color", "emoji", "❤", "color"),
        ("color,mono", "text", "⌚", "mono"),
        ("color,mono", "unicode", "❤", "mono"),
        ("mono,color", "unicode", "⌚", "color"),
        ("color,mono", "emoji", "❤\u{fe0e}", "mono"),
        ("mono,color", "text", "❤\u{fe0f}", "color"),
        ("mono,color", "emoji", "😀", "mono"),
        ("mono", "emoji", "❤", "mono"),
        ("color", "text", "❤", "color"),
    ] {
        let css=format!("@font-face{{font-family:mono;src:url(../../../../conformance/fonts/files/NotoEmoji.ttf)}}@font-face{{font-family:color;src:url(../../../../conformance/fonts/files/NotoColorEmoji.ttf)}}body{{font-family:{stack};font-variant-emoji:{preference}}}");
        let out = render(&css, base);
        let names: Vec<_> = out
            .display_list
            .items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::GlyphRun {
                    font_family,
                    glyphs,
                    ..
                } => {
                    assert!(glyphs.iter().all(|g| g.glyph_id != 0));
                    Some(font_family.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(names, [family], "{stack} {preference} {base}");
    }
}

#[test]
fn implicit_selectors_neither_add_a_cluster_nor_change_its_source_position() {
    let text = "❤A⌚😀❤\u{fe0e}❤";
    let out = render("body{font-variant-emoji:emoji}", text);
    let clusters = &out.layout_dump.root.children[1].texts[0].clusters;
    assert_eq!(
        clusters.iter().map(|c| c.offset).collect::<Vec<_>>(),
        [0, 1, 2, 3, 5, 7]
    );
    let input: Vec<_> = clusters.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(input, ["❤", "A", "⌚", "😀", "❤\u{fe0e}", "❤"]);
    let edges: Vec<_> = clusters
        .iter()
        .map(|c| [c.rects[0].x, c.rects[0].width])
        .collect();
    assert_eq!(
        edges,
        [
            [0., 16.],
            [16., 6.],
            [22., 16.],
            [38., 6.],
            [44., 8.],
            [52., 16.]
        ]
    );
}
#[test]
fn text_combine_preserves_the_preference_of_its_children() {
    for (css, wanted) in [("emoji", 3), ("text", 2), ("normal", 1)] {
        let rule=format!("body{{writing-mode:vertical-rl}}span{{text-combine-upright:all;font-variant-emoji:{css}}}");
        assert_eq!(glyphs(&render(&rule, "<span>33</span>")), [wanted, wanted]);
    }
}
#[test]
fn hyphenate_character_uses_the_same_glyph_for_breaking_and_paint() {
    let css = "body{width:30px;font-variant-emoji:emoji;hyphenate-character:'❤';hyphens:manual}";
    let out = render(css, "AA&shy;AAAA");
    assert_eq!(glyphs(&out), [4, 4, 3, 4, 4, 4, 4]);
}
#[test]
fn form_content_width_is_computed_with_the_font_variant() {
    let body="<select style='appearance:none;border:0;padding:0;font:inherit'><option>❤❤</option></select>";
    for (mode, width) in [("normal", 8.), ("text", 16.), ("emoji", 32.)] {
        let out = render(&format!("body{{font-variant-emoji:{mode}}}"), body);
        assert_eq!(
            out.layout_dump.root.children[1].children[0].rect.width, width,
            "{mode}"
        );
    }
}
#[test]
fn only_the_eligible_base_in_a_joined_sequence_is_affected() {
    let out = render(
        "body{font-variant-emoji:emoji}",
        "😀\u{200d}❤\u{fe0e}\u{200d}⌚",
    );
    let ids: Vec<_> = glyphs(&out).into_iter().filter(|&v| v != 0).collect();
    assert_eq!(ids, [4, 2, 3]);
}

fn emoji_positions(mode: &str, character: &str, preference: &str, method: &str) -> Vec<f64> {
    let css = format!(
        "p{{margin:0;inline-size:160px;writing-mode:{mode};text-orientation:upright;text-spacing:none;
        font-variant-emoji:{preference};text-align:justify;text-align-last:justify;text-justify:{method}}}"
    );
    let out = render(&css, &format!("<p>A{character}A</p>"));
    let positions: Vec<_> = out
        .display_list
        .items
        .iter()
        .flat_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => glyphs.as_slice(),
            _ => &[],
        })
        .map(|g| if mode == "horizontal-tb" { g.x } else { g.y })
        .collect();
    assert!(
        positions.len() >= 3,
        "{mode} {character} {preference} {method} {positions:?}"
    );
    // 无机会的末行允许整体居中。比较相对笔位，区分行对齐和字素间的扩展。
    positions.iter().map(|x| x - positions[0]).collect()
}

#[test]
fn emoji_justification_uses_the_presented_unit_in_all_writing_modes() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (text, how, expand) in [
            ("❤\u{fe0f}", "normal", true),
            ("❤\u{fe0f}", "text", true),
            ("❤\u{fe0e}", "emoji", false),
            ("❤", "emoji", true),
            ("❤", "unicode", false),
            ("❤", "normal", false),
            ("⌚", "unicode", true),
            ("⌚", "text", false),
            ("⌚\u{fe0e}", "normal", false),
            ("#\u{fe0f}\u{20e3}", "normal", true),
            ("✍🏿", "normal", true),
            ("🏳️‍🌈", "normal", true),
            ("❤️‍🔥", "normal", true),
            ("😀", "text", true),
            ("🇨🇳", "normal", true),
            ("*️⃣", "normal", true),
            ("1️⃣", "normal", true),
            (
                "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
                "normal",
                true,
            ),
            ("A🏿", "emoji", false),
            ("A", "emoji", false),
        ] {
            let natural = emoji_positions(mode, text, how, "none");
            let auto = emoji_positions(mode, text, how, "auto");
            let words = emoji_positions(mode, text, how, "inter-word");
            assert_eq!(natural, words, "{mode} {text} {how}");
            if expand {
                assert_eq!(natural.len(), auto.len());
                let last = auto.len() - 1;
                let gap = (auto[last] - natural[last]) / 2.;
                assert!(gap > 15., "{mode} {text} {how} {natural:?} {auto:?}");
                for i in 1..last {
                    assert!(
                        (auto[i] - natural[i] - gap).abs() <= 1. / 64.,
                        "{mode} {text} {how} {i} {natural:?} {auto:?}"
                    );
                }
            } else {
                assert_eq!(natural, auto, "{mode} {text} {how}");
            }
        }
    }
}

#[test]
fn emoji_justification_does_not_lose_the_edge_after_a_split_sequence() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for (whole, split) in [
            ("❤\u{fe0f}", "❤<span>\u{fe0f}</span>"),
            ("⌚\u{fe0e}", "⌚<span>\u{fe0e}</span>"),
            ("✍🏿", "✍<span>🏿</span>"),
            ("🇨🇳", "🇨<span>🇳</span>"),
            ("#️⃣", "#<span>\u{fe0f}</span>\u{20e3}"),
            ("👩🏽‍🚒", "👩<span>🏽</span>\u{200d}<span>🚒</span>"),
            ("❤️‍🔥", "❤<span>️‍</span>🔥"),
        ] {
            let reference = emoji_positions(mode, whole, "normal", "auto");
            let actual = emoji_positions(mode, split, "normal", "auto");
            assert_eq!(actual, reference, "{mode} {whole} {split}");
        }
    }
}
