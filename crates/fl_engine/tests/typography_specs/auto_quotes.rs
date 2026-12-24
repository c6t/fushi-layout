//! CSS Content 3 §2.4、CLREQ §5.2 和 KLREQ §6.1.3。自动成对引号与
//! 显式指定的同级引号使用相同的字形、度量和位置。作者的符号串必须原样输出。
use super::{base_options, conformance_fonts_dir, glyphs_with_color, render_html, PositionedGlyph};

const CURVED: &str = "'“' '”' '‘' '’'";
const SINGLE_FIRST: &str = "'「' '」' '『' '』'";
const DOUBLE_FIRST: &str = "'『' '』' '「' '」'";
const NESTED: &str = "<q>一<q>二</q>三</q>";

fn quoted(lang: &str, mode: &str, quotes: &str, css: &str, body: &str) -> Vec<PositionedGlyph> {
    let source = format!(
        r#"<!doctype html><html lang="{lang}"><link rel="stylesheet" href="fonts.css">
        <style>p{{margin:0; color:#395010; width:245px; height:245px; font:20px/30px "FL Noto Sans KR";
            writing-mode:{mode}; quotes:{quotes}}} {css}</style><p>{body}</p>"#
    );
    let result = render_html(
        &source,
        &conformance_fonts_dir().unwrap(),
        &base_options("spec/auto-quotes.html"),
    )
    .unwrap();
    let glyphs = glyphs_with_color(&result.display_list, [57, 80, 16, 255]);
    assert!(
        !glyphs.is_empty() && glyphs.iter().all(|g| g.glyph_id != 0),
        "{lang} {mode} {quotes}"
    );
    glyphs
}

fn compare(lang: &str, mode: &str, expected: &str) {
    let render = |quotes| quoted(lang, mode, quotes, "", NESTED);
    let actual = render("auto");
    assert_eq!(actual.len(), 7);
    assert_eq!(actual, render(expected), "{lang} {mode}");
    let other = if expected == CURVED {
        SINGLE_FIRST
    } else {
        CURVED
    };
    assert_ne!(actual, render(other), "{lang} {mode}");
}

#[test]
fn traditional_chinese_uses_outer_single_corners_even_without_script_subtag() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for lang in [
        "zh-TW",
        "zh-hk",
        "zh-MO",
        "zh-Hant",
        "zh-Hant-HK",
        "ZH_hAnT_TW",
        "zh-TW-u-ca-chinese",
    ] {
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            compare(lang, mode, SINGLE_FIRST);
        }
    }
}

#[test]
fn simplified_chinese_and_korean_follow_the_writing_direction() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for lang in [
        "zh",
        "zh-Hans",
        "zh-SG",
        "zh-CN",
        "zh-Hans-HK",
        "ko",
        "KO-kr",
    ] {
        compare(lang, "horizontal-tb", CURVED);
        for mode in ["vertical-rl", "vertical-lr"] {
            compare(lang, mode, DOUBLE_FIRST);
            let render =
                |quotes| quoted(lang, mode, quotes, "q{text-orientation:sideways}", NESTED);
            assert_eq!(render("auto"), render(CURVED), "{lang} {mode}");
        }
    }
}

#[test]
fn generated_marks_respect_depth_language_switches_and_authored_strings() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    let run = |quotes, css, html| quoted("zh-TW", "horizontal-tb", quotes, css, html);
    let custom = "'«' '»' '‹' '›'";
    assert_eq!(run(custom,"",NESTED),run("none","q::before{content:'«'} q::after{content:'»'} q q::before{content:'‹'} q q::after{content:'›'}", NESTED));
    assert_eq!(
        run("none", "", NESTED),
        run("auto", "q::before,q::after{content:none}", NESTED)
    );
    let mixed = "<q>一<q lang='en'>二</q>三</q>";
    assert_eq!(
        run("auto", "", mixed),
        run(SINGLE_FIRST, "q[lang]{quotes:'“' '”' '‘' '’'}", mixed)
    );
    let hidden = "p::before{content:no-open-quote} p::after{content:no-close-quote}";
    assert_eq!(
        run("auto", hidden, "<q>一</q>"),
        run("'『' '』'", "", "<q>一</q>")
    );
}

#[test]
fn match_parent_carries_the_resolved_language_through_inheritance() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    let markup = "<q lang='en'>一<q lang='fr'>二</q>三</q>";
    let render = |css| quoted("zh-TW", "horizontal-tb", "auto", css, markup);
    let expected = render("q[lang=en]{quotes:'「' '」' '『' '』'}");
    assert_eq!(render("q[lang=en]{quotes:match-parent}"), expected);
    assert_ne!(render("q[lang=en]{quotes:auto}"), expected);
}
