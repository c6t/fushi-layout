use super::{base_options, render_html, BoxNode, Path};

fn paragraph(content: &str, style: &str) -> BoxNode {
    let html = format!(
        r#"<!doctype html><html lang="en"><style>
        @font-face{{font-family:Probe;src:url("tests/corpus/assets/ahem.woff")}}
        body{{margin:0;font:16px/20px Probe}}
        p{{margin:0;inline-size:32px;{style}}}
        </style><body><p>{content}</p>"#
    );
    render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/word-break-opportunity.html"),
    )
    .unwrap()
    .layout_dump
    .root
    .children[1]
        .children
        .remove(0)
}

#[test]
fn wbr_is_an_optional_break_in_all_line_solvers() {
    // CSS Text 3 §5.2 的 keep-all 示例。标记可以提供词界，但不能强制断行。
    for wrap in ["auto", "pretty", "balance", "stable"] {
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            for width in [32, 64] {
                let css=format!("word-break:keep-all;text-wrap-style:{wrap};writing-mode:{mode};inline-size:{width}px");
                let p = paragraph("AA<wbr>BB", &css);
                let vertical = mode != "horizontal-tb";
                let size = if vertical {
                    p.rect.width
                } else {
                    p.rect.height
                };
                assert_eq!(size, if width == 32 { 40. } else { 20. }, "{css}");
                assert_eq!(p.texts.len(), 2, "{css}");
                assert_eq!(p.children.len(), 1);
                assert_eq!(p.children[0].tag, "wbr");
                assert!(p.children[0].texts.is_empty());
                let a = &p.texts[0].clusters[0].rects[0];
                let b = &p.texts[1].clusters[0].rects[0];
                let (advance, block) = if vertical {
                    (b.y - a.y, b.x - a.x)
                } else {
                    (b.x - a.x, b.y - a.y)
                };
                assert_eq!(advance, if width == 32 { 0. } else { 32. }, "{css}");
                assert_eq!(
                    block,
                    if width == 64 {
                        0.
                    } else if mode == "vertical-rl" {
                        -20.
                    } else {
                        20.
                    },
                    "{css}"
                );
            }
        }
    }
}

#[test]
fn wbr_contributes_no_advance_or_intrinsic_width() {
    for (size, width) in [("min-content", 32.), ("max-content", 64.)] {
        let p = paragraph("AA<wbr>BB", &format!("width:{size};word-break:keep-all"));
        assert_eq!(p.rect.width, width, "{size}");
    }
    for declaration in ["", "letter-spacing:3px;word-spacing:5px", "direction:rtl"] {
        let style = format!("inline-size:240px;{declaration}");
        let marked = paragraph("AA<wbr>BB", &style);
        let plain = paragraph("AABB", &style);
        let positions = |p: &BoxNode| {
            p.texts
                .iter()
                .flat_map(|t| &t.clusters)
                .flat_map(|c| &c.rects)
                .map(|r| (r.x, r.y, r.width, r.height))
                .collect::<Vec<_>>()
        };
        assert_eq!(positions(&marked), positions(&plain), "{style}");
    }
}

#[test]
fn wbr_obeys_visibility_and_white_space() {
    for (text, style, lines) in [
        ("AA<wbr>BB", "white-space:nowrap", 1),
        ("AA<wbr>BB", "white-space:pre", 1),
        ("AA<wbr>BB", "white-space:pre-wrap", 2),
        (
            "AA<wbr style='white-space:normal'>BB",
            "white-space:nowrap",
            2,
        ),
        ("AA<wbr style='display:none'>BB", "", 1),
        ("AA<wbr><wbr>BB", "", 2),
        ("AAAA<wbr>BBBB<wbr>CCCC", "", 3),
        ("AA<wbr>BB<br>CC<wbr>DD", "", 4),
        ("AA <wbr> BB", "", 2),
        ("AA<wbr> BB", "", 2),
        ("AA <wbr>BB", "", 2),
        ("<wbr>", "", 1),
        ("<br><wbr>", "", 2),
        ("AA<wbr>", "", 1),
        ("<nobr>AAAA</nobr>", "word-break:break-all", 1),
        ("<nobr>AA<wbr>BB</nobr>", "word-break:break-all", 2),
    ] {
        let p = paragraph(text, style);
        assert_eq!(p.rect.height, 20. * f64::from(lines), "{text} {style}");
    }
}

#[test]
fn wbr_matches_zero_width_space_for_shaping_and_hit_rectangles() {
    let Some(root) = super::conformance_fonts_dir() else {
        return;
    };
    for (lang, font, before, after) in [
        ("en", "latin", "ab", "cd"),
        ("de", "latin", "a\u{308}b", "cd"),
        ("ko", "hangul", "가나", "다라"),
        ("ja", "japanese", "東京", "物語"),
        ("zh-Hant", "japanese", "漢字", "中文"),
        ("hi", "devanagari", "क्ष", "त्रि"),
        ("th", "thai", "เมื", "อง"),
        ("lo", "lao", "ເມື", "ອງ"),
        ("my", "myanmar", "လိပ်", "ပြာ"),
        ("km", "khmer", "ខ្មែ", "រ"),
        ("ar", "arabic", "بت", "بت"),
        ("ar", "arabic", "ب", "ت"),
        ("ru", "cyrillic", "фе", "де"),
        ("el", "greek", "αβ", "γδ"),
        ("bo", "tibetan", "སྐད་", "བོད་"),
    ] {
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            for width in [1, 14, 500] {
                let render = |sep: &str| {
                    let html = format!(
                        r#"<!doctype html><html lang="{lang}"><link rel="stylesheet" href="fonts.css">
                    <style>body{{margin:0;font:16px/22px var(--fl-font-{font})}}p{{margin:0;color:#111;word-break:keep-all;writing-mode:{mode};inline-size:{width}px}}</style>
                    <body><p>{before}{sep}{after}</p>"#
                    );
                    let out =
                        render_html(&html, &root, &base_options("spec/wbr-script.html")).unwrap();
                    let p = &out.layout_dump.root.children[1].children[0];
                    let glyphs = super::glyphs_with_color(&out.display_list, [17, 17, 17, 255]);
                    let size = if mode == "horizontal-tb" {
                        p.rect.height
                    } else {
                        p.rect.width
                    };
                    let rects = p
                        .texts
                        .iter()
                        .flat_map(|t| &t.clusters)
                        .filter(|c| c.text != "\u{200b}")
                        .flat_map(|c| &c.rects)
                        .map(|r| (r.x, r.y, r.width, r.height))
                        .collect::<Vec<_>>();
                    (size, glyphs, rects)
                };
                let marked = render("<wbr>");
                let case = format!("{lang} {before} {mode} {width}");
                assert!(!marked.1.is_empty() && !marked.2.is_empty(), "{case}");
                assert_eq!(marked, render("\u{200b}"), "{case}");
                if width == 500 {
                    assert_eq!(marked.0, 22., "{case}");
                }
                if width == 14 && before == "ب" {
                    assert_eq!(marked.0, 44., "{case}");
                }
            }
        }
    }
}

#[test]
fn explicit_boundaries_persist_through_a_long_paragraph() {
    let text = std::iter::repeat_n("AA", 80)
        .collect::<Vec<_>>()
        .join("<wbr>");
    for wrap in ["auto", "pretty", "balance"] {
        let p = paragraph(
            &text,
            &format!("text-wrap-style:{wrap};word-break:keep-all"),
        );
        assert_eq!(p.rect.height, 20. * 80.);
        assert_eq!(p.texts.len(), 80);
        assert_eq!(p.children.len(), 79);
        for (i, run) in p.texts.iter().enumerate() {
            assert_eq!(run.clusters[0].rects[0].x, 0.);
            assert_eq!(run.clusters[0].rects[0].y, 2. + 20. * i as f64);
        }
    }
}

#[test]
fn wbr_inside_first_line_and_ruby_does_not_shift_glyphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for markup in [
            "AB@CD EF",
            "<span>A@B</span> CD",
            "<ruby>AA@BB<rt>cc@dd</rt></ruby>EF",
            "<ruby>A@B<rt>X@Y</rt><rtc>V@W</rtc></ruby> CD",
        ] {
            let render = |separator: &str| {
                let source = markup.replace('@', separator);
                let html = format!(
                    r#"<!doctype html><style>
                    @font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}
                    body{{margin:0;font:16px/24px Probe}} p{{margin:0;color:#111;writing-mode:{mode};inline-size:40px}}
                    p::first-line{{color:#e01010}}rt{{font-size:8px}}</style><p>{source}</p>"#
                );
                let out =
                    render_html(&html, root, &base_options("spec/wbr-variants.html")).unwrap();
                let p = &out.layout_dump.root.children[1].children[0];
                let first = super::glyphs_with_color(&out.display_list, [224, 16, 16, 255]);
                let rest = super::glyphs_with_color(&out.display_list, [17, 17, 17, 255]);
                (p.rect.width, p.rect.height, first, rest)
            };
            let marked = render("<wbr>");
            assert!(!marked.2.is_empty() || !marked.3.is_empty());
            assert_eq!(marked, render("\u{200b}"), "{mode} {markup}");
        }
    }
}
