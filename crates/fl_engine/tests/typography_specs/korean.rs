//! KLREQ §6.1.2–6.1.3。逐字对照相应方向的标点字形、推进量、断点与原文。
use super::{
    base_options, conformance_fonts_dir, glyphs_with_color, render_html, BoxNode, PositionedGlyph,
};

fn render(mode: &str, lang: &str, css: &str, text: &str) -> (Vec<PositionedGlyph>, BoxNode) {
    render_with_sheet(mode, lang, css, "", text)
}

fn render_with_sheet(
    mode: &str,
    lang: &str,
    css: &str,
    sheet: &str,
    text: &str,
) -> (Vec<PositionedGlyph>, BoxNode) {
    let fonts = conformance_fonts_dir().unwrap();
    let s = format!(
        r#"<!doctype html><html lang="{lang}"><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0}} p{{margin:0;color:#654321;font:20px/30px "FL Noto Sans KR";
            writing-mode:{mode};width:360px;height:460px;{css}}}{sheet}</style><body><p>{text}</p>"#
    );
    let output = render_html(&s, &fonts, &base_options("spec/ko-punctuation.html")).unwrap();
    let glyphs = glyphs_with_color(&output.display_list, [101, 67, 33, 255]);
    assert!(
        !glyphs.is_empty() && glyphs.iter().all(|g| g.glyph_id != 0),
        "{mode}: {text}"
    );
    (
        glyphs,
        output.layout_dump.root.children[1].children[0].clone(),
    )
}

fn original(p: &BoxNode, text: &str) {
    let clusters = &p.texts[0].clusters;
    assert_eq!(clusters.len(), text.chars().count());
    let mut offset = 0;
    for (c, ch) in clusters.iter().zip(text.chars()) {
        assert_eq!(c.text, ch.to_string());
        assert_eq!(c.offset, offset);
        offset += ch.len_utf16() as u32;
    }
}

#[test]
fn periods_and_commas_follow_the_line_direction_without_rewriting_the_dom() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    let modern = "한글, 𠃗漢字. 다음.";
    let traditional = "한글、 𠃗漢字。 다음。";
    for mode in ["vertical-rl", "vertical-lr", "horizontal-tb"] {
        let vertical = mode != "horizontal-tb";
        let (input, reference) = if vertical {
            (modern, traditional)
        } else {
            (traditional, modern)
        };
        let css = if vertical {
            "height:105px"
        } else {
            "width:105px"
        };
        let (got, p) = render(mode, "ko-KR", css, input);
        let (expect, q) = render(mode, "ko-KR", css, reference);
        original(&p, input);
        assert_eq!(got, expect, "{mode}");
        for (a, b) in p.texts[0].clusters.iter().zip(&q.texts[0].clusters) {
            assert_eq!(a.rects, b.rects);
        }
    }
}

#[test]
fn paired_korean_quotation_marks_cross_inline_boundaries() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for mode in ["vertical-rl", "vertical-lr", "horizontal-tb"] {
        let a = "“한<span>‘말’</span>글”";
        let b = "『한<span>「말」</span>글』";
        let (x, _) = render(mode, "KO", "", a);
        let (y, _) = render(mode, "KO", "", b);
        assert_eq!(x, y, "{mode}");
    }
}

#[test]
fn upright_punctuation_respects_numeric_runs_non_korean_spans_and_author_orientation() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for mode in ["vertical-rl", "vertical-lr"] {
        // Noto Sans KR 的 KOR locl 本身就有专属半角字形，英文不能作对照。
        for text in ["1<span>,</span>000.25", "example.org", "abc..."] {
            let (x, _) = render(mode, "ko", "", text);
            let (y, _) = render(mode, "ko", "text-orientation:sideways", text);
            assert_eq!(x, y, "{mode} {text}");
        }
        // 独立字号使两边都在撇号处切换整形片段，避免仅在对照侧引入量化边界。
        let word = "don<span style='font-size:22px'>’</span>t";
        let upright = "don<span style='font-size:22px;text-orientation:upright'>’</span>t";
        assert_eq!(
            render(mode, "ko", "", word).0,
            render(mode, "ko", "", upright).0
        );
        let ids = |css: &str| {
            render(mode, "ko", css, "don’t")
                .0
                .into_iter()
                .map(|g| g.glyph_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(""), ids("text-orientation:sideways"));
        let foreign = "<span lang='ja'>日本,語.</span>";
        assert_eq!(
            render(mode, "ko", "", foreign).0,
            render(mode, "ja", "", foreign).0
        );
        for text in [
            "<span style='text-orientation:sideways'>한국, 서울.</span>",
            "<span style='text-combine-upright:all'>2.5</span>",
        ] {
            let ids = |flow: &str| {
                render(flow, "ko", "", text)
                    .0
                    .into_iter()
                    .map(|g| g.glyph_id)
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(mode), ids("horizontal-tb"), "{mode} {text}");
        }
        let (x, _) = render(mode, "ko", "", "한<span>,</span>글<span>.</span>");
        let (y, _) = render(mode, "ko", "", "한<span>、</span>글<span>。</span>");
        assert_eq!(x, y, "{mode}");
    }
}

#[test]
fn ruby_tracks_and_combined_dates_follow_the_same_klreq_convention() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    let input = "<ruby><rb>말.</rb><rt>한,글</rt><rtc>조.</rtc></ruby> 결과<span style='text-combine-upright:all'>26</span>.";
    let reference = "<ruby><rb>말。</rb><rt>한、글</rt><rtc>조。</rtc></ruby> 결과<span style='text-combine-upright:all'>26</span>。";
    for mode in ["vertical-rl", "vertical-lr"] {
        let (x, _) = render(mode, "ko-KR", "", input);
        let (y, _) = render(mode, "ko-KR", "", reference);
        assert_eq!(x, y, "{mode}");
    }
}

#[test]
fn full_width_source_and_explicit_width_transform_are_distinct() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for mode in ["vertical-rl", "vertical-lr"] {
        let (vertical, _) = render(mode, "ko", "", "한、글。");
        let (wide, p) = render(mode, "ko", "", "한，글．");
        original(&p, "한，글．");
        assert_eq!(wide, vertical);
        let css = "text-transform:full-width";
        let (explicit, p) = render(mode, "ko", css, "한,글.");
        original(&p, "한,글.");
        assert_eq!(explicit, render(mode, "ko", css, "한，글．").0);
        assert_ne!(explicit, vertical);
    }
}

#[test]
fn shifted_break_offsets_preserve_soft_hyphens_and_combined_digit_boundaries() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for mode in ["vertical-lr", "vertical-rl", "horizontal-tb"] {
        let css = "text-combine-upright:digits 2; height:99px; width:99px; hyphens:manual";
        let input = "말, 26. prin\u{ad}ting. 한  글.";
        let reference = "말、 26。 prin\u{ad}ting. 한  글。";
        let (x, p) = render(mode, "ko", css, input);
        let (y, q) = render(mode, "ko", css, reference);
        assert_eq!(x, y, "{mode}");
        for (a, b) in p.texts[0].clusters.iter().zip(&q.texts[0].clusters) {
            assert_eq!(a.rects, b.rects);
            assert_eq!(a.offset, b.offset);
        }
    }
}

#[test]
fn generated_strings_and_authored_quote_pairs_survive_paragraph_substitution() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for mode in ["vertical-rl", "vertical-lr", "horizontal-tb"] {
        let act = |quotes: &str| {
            let body = format!(r#"앞<q style="quotes:{quotes}">말</q>끝."#);
            render(mode, "ko", "", &body).0
        };
        let curved = act("'“' '”'");
        let corner = act("'『' '』'");
        assert_ne!(curved, corner, "{mode}");
        let explicit = |open: char, close: char| {
            let extra = format!("q::before{{content:'{open}'}}q::after{{content:'{close}'}}");
            render_with_sheet(mode, "ko", "", &extra, "앞<q>말</q>끝.").0
        };
        assert_eq!(curved, explicit('“', '”'));
        assert_eq!(corner, explicit('『', '』'));
        assert_eq!(act("none").len() + 2, curved.len());
    }
}
