//! 排版规范 §4。短语空格两侧都有东南亚文字时，按合法音节机会分摊余白。
use super::{base_options, conformance_fonts_dir, render_html, BoxNode};
use fl_tree::Rect;

const SCRIPTS: [(&str, char); 4] = [
    ("thai", 'ก'),
    ("lao", 'ກ'),
    ("khmer", 'ក'),
    ("myanmar", 'က'),
];
const MODES: [&str; 3] = ["horizontal-tb", "vertical-rl", "vertical-lr"];

fn rectangles(node: &BoxNode, out: &mut Vec<Rect>) {
    for text in &node.texts {
        for cluster in &text.clusters {
            let [rect] = cluster.rects.as_slice() else {
                panic!("每个测试字素应恰有一个矩形：{cluster:?}");
            };
            out.push(*rect);
        }
    }
    for child in &node.children {
        rectangles(child, out);
    }
}

/// 用同版面起边对齐的字素作差，消掉字体本身的空格宽度和字距。
fn gains(script: &str, mode: &str, method: &str, sample: &str) -> Vec<f64> {
    // 直立字形用字体的竖向前进量，缅甸文字号相同时也远大于横排字宽。
    let horizontal = mode == "horizontal-tb";
    let inline = if horizontal { 180. } else { 420. };
    let dir = conformance_fonts_dir().expect("锁定字体目录");
    let source = format!(
        r#"<!doctype html><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:20px/1.6 var(--fl-font-{script})}}
        p{{margin:0;inline-size:{inline}px;writing-mode:{mode};text-orientation:upright;
        text-spacing:none;text-justify:{method}}}
        p+p{{text-align:justify;text-align-last:justify}}</style>
        <p>{sample}</p><p>{sample}</p>"#
    );
    let out = render_html(&source, &dir, &base_options("spec/sea-phrase.html")).unwrap();
    let body = &out.layout_dump.root.children[1];
    let line = |node: &BoxNode| {
        let mut rects = Vec::new();
        rectangles(node, &mut rects);
        let pos = |r: &Rect| if horizontal { r.x } else { r.y };
        rects.sort_by(|a, b| pos(a).total_cmp(&pos(b)));
        rects
            .into_iter()
            .map(|r| if horizontal { r.width } else { r.height })
            .collect::<Vec<_>>()
    };
    let start = line(&body.children[0]);
    let justified = line(&body.children[1]);
    assert_eq!(start.len(), justified.len());
    assert!(start.iter().sum::<f64>() < inline);
    assert!(
        (justified.iter().sum::<f64>() - inline).abs() < 0.1,
        "{script} {mode} {sample} {justified:?}"
    );
    justified.iter().zip(start).map(|(j, s)| j - s).collect()
}

#[test]
fn phrase_separator_shares_the_same_budget_as_syllable_boundaries() {
    for (script, ch) in SCRIPTS {
        for mode in MODES {
            for text in [
                format!("{ch}{ch} {ch}{ch}"),
                format!(
                    "<i style='font-style:normal'>{ch}{ch}</i><span> </span><span>{ch}{ch}</span>"
                ),
            ] {
                let amounts = gains(script, mode, "auto", &text);
                assert_eq!(amounts.len(), 5);
                let share = amounts.iter().sum::<f64>() / 3.;
                for (i, value) in amounts.iter().enumerate() {
                    let expected = if [0, 2, 3].contains(&i) { share } else { 0. };
                    assert!(
                        (value - expected).abs() < 0.05,
                        "{script} {mode} {text} {amounts:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn explicit_word_justification_keeps_the_separator_as_the_only_opportunity() {
    for (script, ch) in SCRIPTS {
        for mode in MODES {
            let amounts = gains(script, mode, "inter-word", &format!("{ch}{ch} {ch}{ch}"));
            assert_eq!(amounts.len(), 5);
            assert!(amounts[2] > 1.);
            assert!(
                amounts
                    .iter()
                    .enumerate()
                    .all(|(i, x)| i == 2 || x.abs() < 0.05),
                "{script} {mode} {amounts:?}"
            );
        }
    }
}

#[test]
fn a_phrase_separator_does_not_absorb_the_word_space_budget() {
    for (script, ch) in SCRIPTS {
        for mode in MODES {
            let sample = format!("{ch}{ch} {ch}{ch} A");
            let amounts = gains(script, mode, "auto", &sample);
            let [left, _, phrase, right, _, word, _] = amounts.as_slice() else {
                panic!("{script} {sample} {amounts:?}");
            };
            assert!(
                (phrase - left).abs() < 0.05 && (phrase - right).abs() < 0.05,
                "{script} {mode} {amounts:?}"
            );
            assert!(word > phrase, "{script} {mode} {amounts:?}");
        }
    }
}

#[test]
fn a_separator_keeps_the_method_of_its_own_parent() {
    for (script, ch) in SCRIPTS {
        for mode in MODES {
            let measure = |method: &str| {
                let sample =
                    format!("{ch}{ch}<span style='text-justify:{method}'> </span>{ch}{ch}");
                gains(script, mode, "auto", &sample)
            };
            let disabled = measure("none");
            assert_eq!(disabled.len(), 5);
            assert!(
                disabled[2].abs() < 0.05 && disabled[0] > 0. && disabled[3] > 0.,
                "{script} {mode} {disabled:?}"
            );
            let word = measure("inter-word");
            assert_eq!(word.len(), 5);
            assert!(
                word[2] > word[0] && word[2] > word[3],
                "{script} {mode} {word:?}"
            );
        }
    }
}
