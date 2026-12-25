use super::{base_options, glyphs_with_color, render_html, Path, PositionedGlyph};

fn layout(content: &str, style: &str, mode: &str, dir: &str) -> Vec<PositionedGlyph> {
    let html = format!(
        r#"<!doctype html><html lang="en"><style>
        @font-face{{font-family:Probe;src:url("tests/corpus/assets/ahem.woff")}}
        body{{margin:0;font:16px/24px Probe;color:#c02010}}
        p{{margin:0;inline-size:64px;writing-mode:{mode};direction:{dir};{style}}}
        </style><body><p>{content}</p>"#
    );
    let out = render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/unexpandable.html"),
    )
    .unwrap();
    let glyphs = glyphs_with_color(&out.display_list, [192, 32, 16, 255]);
    assert!(!glyphs.is_empty(), "{content} {style} {mode} {dir}");
    glyphs
}

fn check(content: &str, justify: &str, reference: &str) {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for dir in ["ltr", "rtl"] {
            let expected = layout(content, reference, mode, dir);
            let actual = layout(content, justify, mode, dir);
            assert_eq!(actual, expected, "{content} {justify} {mode} {dir}");
        }
    }
}

#[test]
fn unexpandable_final_and_forced_lines_use_center_for_justify_last() {
    for text in ["AB", "AB<br>CD", "A<span>B</span>", "A<wbr>B"] {
        check(text, "text-align-last:justify", "text-align:center");
    }
}

#[test]
fn unexpandable_wrapped_lines_use_last_line_alignment() {
    for align in ["end", "center", "right", "left", "start"] {
        check(
            "AA BB",
            &format!("text-align:justify;text-align-last:{align}"),
            &format!("text-align:{align}"),
        );
    }
    check(
        "AA BB",
        "text-align:justify;text-align-last:justify",
        "text-align:center",
    );
}

#[test]
fn unexpandable_ruby_uses_the_same_fallback_as_plain_text() {
    check(
        "<ruby>AB<rt>C</rt></ruby>",
        "text-align-last:justify",
        "text-align:center",
    );
}

#[test]
fn unexpandable_disabled_justification_does_not_add_spacing() {
    check(
        "A B",
        "text-align-last:justify;text-justify:none",
        "text-align:center",
    );
}

#[test]
fn unexpandable_fallback_does_not_move_expandable_or_default_lines() {
    check("AB", "text-align:justify", "text-align:start");
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let expanded = layout("A B", "text-align-last:justify", mode, "ltr");
        let centered = layout("A B", "text-align:center", mode, "ltr");
        assert_ne!(expanded, centered, "{mode}");
    }
}

#[test]
fn forced_breaks_respect_explicit_alignment_and_last_line_auto() {
    for text in ["AB<br>CD", "<ruby>AB<rt>C</rt></ruby><br>CD"] {
        check(text, "text-align-last:end", "text-align:end");
        check(text, "text-align-last:center", "text-align:center");
    }
    for text in ["A B<br>C D", "A B\nC D"] {
        check(
            text,
            "white-space:pre-line;text-align:justify",
            "white-space:pre-line;text-align:start",
        );
        check(
            text,
            "white-space:pre-line;text-align-last:justify",
            "white-space:pre-line;text-align:justify;text-align-last:justify",
        );
    }
}

#[test]
fn partial_cursive_expansion_centers_the_ink_without_breaking_connections() {
    let Some(fonts) = super::conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ar" dir="rtl"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font:20px/1.6 var(--fl-font-arabic)}
        p{margin:0;width:220px}
        .last{text-align:justify;text-align-last:justify;text-justify:auto}
        </style><body><p>نسخ</p><p class="last">نسخ</p>"#;
    let out = render_html(
        html,
        &fonts,
        &base_options("spec/limited-cursive-expansion.html"),
    )
    .unwrap();
    let paragraphs = &out.layout_dump.root.children[1].children;
    let span = |p: &super::BoxNode| {
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        for cluster in &p.texts[0].clusters {
            for rect in &cluster.rects {
                start = start.min(rect.x);
                end = end.max(rect.x + rect.width);
            }
        }
        (start - p.rect.x, end - p.rect.x)
    };
    let before = span(&paragraphs[0]);
    let (left, right) = span(&paragraphs[1]);
    assert!(right - left > before.1 - before.0);
    assert!(left > 0. && right < 220.);
    assert!((left + right - 220.).abs() <= 1. / 32., "{left} {right}");
}
