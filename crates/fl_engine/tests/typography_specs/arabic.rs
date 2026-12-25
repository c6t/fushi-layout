//! ALREQ §7.2.5。由同一段的自然宽和对齐后字素矩形之差定位实际延展点。
use super::{
    base_options, conformance_fonts_dir, render_parsed_dom, Axes, BoxNode, Cluster, DomTree,
};

// 这里的段落只包含纯文字或一串无嵌套的 span，逐个文本节点核对原文和矩形。
fn clusters(p: &BoxNode) -> Vec<&Cluster> {
    std::iter::once(p)
        .chain(&p.children)
        .flat_map(|node| &node.texts)
        .flat_map(|text| &text.clusters)
        .collect()
}

fn stretched(text: &str, method: &str) -> Vec<usize> {
    stretched_in("ar", text, method)
}

fn stretched_in(lang: &str, text: &str, method: &str) -> Vec<usize> {
    growth_in(lang, text, method)
        .0
        .into_iter()
        .enumerate()
        .filter_map(|(i, gain)| (gain > 1. / 64.).then_some(i))
        .collect()
}

fn growth_in(lang: &str, text: &str, method: &str) -> (Vec<f64>, f64) {
    let fonts = conformance_fonts_dir().expect("需要锁定的 Noto Naskh Arabic");
    let html = format!(
        r#"<!doctype html><html lang="{lang}" dir="rtl"><link rel="stylesheet" href="fonts.css">
        <style>body {{ margin:0; font:20px/1.6 var(--fl-font-arabic) }}
        p {{margin:0;width:180px}}
        .j {{text-align:justify;text-align-last:justify;text-justify:{method}}}</style>
        <body><p>{text}</p><p class="j">{text}</p></body></html>"#
    );
    let (output, _) = render_parsed_dom(
        DomTree::parse_document(&html),
        &fonts,
        &base_options("spec/arabic-word-boundary.html"),
        &Axes::default(),
    )
    .unwrap();
    let paragraphs = &output.layout_dump.root.children[1].children;
    let original = clusters(&paragraphs[0]);
    let justified = clusters(&paragraphs[1]);
    assert_eq!(original.len(), justified.len());
    let mut changes = Vec::new();
    let mut width = 0.;
    for (i, (before, after)) in original.iter().zip(justified).enumerate() {
        assert_eq!((before.offset, &before.text), (after.offset, &after.text));
        assert_eq!(before.rects.len(), after.rects.len());
        if before.rects.is_empty() {
            changes.push(0.);
            continue;
        }
        let diff = after.rects[0].width - before.rects[0].width;
        assert!(diff >= -1. / 64., "{text} {i} {diff}");
        changes.push(diff);
        width += after.rects[0].width;
    }
    (changes, width)
}

#[test]
fn element_boundaries_do_not_split_a_word() {
    for method in ["auto", "kashida"] {
        for word in [
            "نسخكتب",
            "<span>نسخ</span><span>كتب</span>",
            "<span>نسخ</span><span style='color:red'>كتب</span>",
            "<span style='display:contents'>نسخ</span><span>كتب</span>",
        ] {
            assert_eq!(stretched(word, method), [1], "{method} {word}");
        }
    }
}

#[test]
fn punctuation_separates_opportunities_without_a_space() {
    for method in ["auto", "kashida"] {
        for pair in [
            "نسخ،كتب",
            "نسخ/كتب",
            "نسخ،كَتَبَ",
            "<span>نسخ،</span><span>كتب</span>",
        ] {
            assert_eq!(stretched(pair, method), [1, 5], "{method} {pair}");
        }
        assert_eq!(stretched("عربي؟كتب!", method), [2, 6]);
    }
}

#[test]
fn persian_and_urdu_words_use_the_same_joining_rules() {
    for method in ["auto", "kashida"] {
        assert_eq!(stretched_in("fa", "گفتگو،کتاب", method), [1, 7]);
        assert_eq!(stretched_in("ur", "پہلی،کتب", method), [2, 6]);
        assert_eq!(stretched_in("fa", "می‌نویسم", method), [5]);
        assert_eq!(stretched_in("ur", "کشیدہ", method), [1]);
        assert_eq!(stretched("تَتُـِتْ", method), [1]);
        assert_eq!(stretched("نسخ،کتاب،کتب", method), [1, 5, 10]);
    }
}

#[test]
fn safe_join_is_selected_before_ranking() {
    for method in ["auto", "kashida"] {
        // 最优位置在不同绘制段之间，次优位置仍能安全连接。
        assert_eq!(
            stretched("<span>س</span><span style='color:red'>كتب</span>", method),
            [2]
        );
        assert_eq!(stretched("ݐݑݒ", method), [1]);
        assert_eq!(stretched("سَلَام", method), [0]);
        assert_eq!(stretched("كـتب", method), [0]);
        assert_eq!(stretched("نسخ\u{200C}كتب", method), [1]);
        for blocked in ["لا", "ك\u{200C}ت", "ك\u{200D}ت", "ت", "ـ"] {
            assert!(stretched(blocked, method).is_empty(), "{method} {blocked}");
        }
    }
    for disabled in ["inter-word", "none"] {
        assert!(stretched("نسخكتب", disabled).is_empty(), "{disabled}");
    }
}

#[test]
fn an_inline_can_disable_elongation_without_disabling_the_next_word() {
    for root in ["auto", "kashida"] {
        for method in ["none", "inter-word", "inter-character"] {
            let disabled = format!("<span style='text-justify:{method}'>نسخ</span>");
            assert!(stretched(&disabled, root).is_empty(), "{root} {method}");
            let text = format!("{disabled}<span>،كتب</span>");
            assert_eq!(stretched(&text, root), [5], "{root} {method}");
        }
    }
}

#[test]
fn a_local_request_can_enable_elongation_without_enabling_other_words() {
    for outer in ["none", "inter-word"] {
        for method in ["kashida", "auto"] {
            let text = format!("<span style='text-justify:{method}'>نسخ</span><span>،كتب</span>");
            assert_eq!(stretched(&text, outer), [1], "{outer} {method}");
        }
    }
}

#[test]
fn style_filters_precede_the_one_join_per_word_choice() {
    for root in ["kashida", "auto"] {
        let text = "<span style='text-justify:none'>نسخ</span><span>كتب</span>";
        assert_eq!(stretched(text, root), [4], "{root}");
        let text = "<span>نسخ</span><span style='text-justify:none'>كتب</span>";
        assert_eq!(stretched(text, root), [1], "{root}");
    }
}

#[test]
fn explicit_and_automatic_extensions_follow_their_own_limits() {
    let text =
        "<span style='text-justify:auto'>نسخ</span><span style='text-justify:kashida'>،كتب</span>";
    let (gains, width) = growth_in("ar", text, "none");
    assert_eq!(gains.len(), 7);
    assert!(gains[1] > 1. && gains[1] <= 15. + 1. / 64., "{gains:?}");
    assert!(gains[5] > 15. + 1. / 64., "{gains:?}");
    assert!((width - 180.).abs() < 0.15, "{width} {gains:?}");
}

#[test]
fn mixed_elongation_leaves_the_word_separator_its_share() {
    let text="<span style='text-justify:auto'>نسخ</span><span> </span><span style='text-justify:kashida'>كتب</span>";
    let (gains, width) = growth_in("ar", text, "inter-word");
    assert_eq!(gains.len(), 7);
    let total: f64 = gains.iter().sum();
    assert!(gains[1] > 1. && gains[1] <= 15. + 1. / 64., "{gains:?}");
    assert!((gains[3] - total * 0.15).abs() < 0.1, "{gains:?}");
    assert!(gains[5] > 15. + 1. / 64., "{gains:?}");
    assert!((width - 180.).abs() < 0.15, "{width} {gains:?}");
}
