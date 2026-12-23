//! CSS Ruby 1 §3.5 每条轨道独立执行 UAX #9，外侧方向不改变内层数字序列。
use fl_host::{text::Text, Session, View};
use std::path::Path;

fn check_track(
    s: &Session,
    v: fl_host::Version,
    text: &Text,
    vertical: bool,
    start: usize,
    link: bool,
) {
    let spans = &text.spans[start..start + 5];
    let mut visual = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let r = span.rects[0];
        assert!(r.width > 0. && r.height > 0.);
        visual.push((i, if vertical { r.y } else { r.x }));
        for fraction in [0.25, 0.75] {
            let (u, w) = if vertical {
                (0.5, fraction)
            } else {
                (fraction, 0.5)
            };
            let (x, y) = (r.x + r.width * u, r.y + r.height * w);
            let mut expected = span.source.clone();
            let rtl = matches!(i, 0 | 1 | 4);
            expected.offset += u32::from((fraction >= 0.5) != rtl);
            let direct = s.hit(v, x, y).unwrap().unwrap();
            let href = (link && matches!(i, 1 | 2)).then_some("#entry");
            assert_eq!(direct.href, href, "链接只覆盖所属段");
            assert_eq!(
                direct.position,
                Some(&span.source),
                "{i} {vertical} {fraction} {direct:?} {x} {y}"
            );
            assert_eq!(
                direct.caret,
                Some(expected.clone()),
                "{i} {vertical} {fraction} {direct:?} {x} {y}"
            );
            assert_eq!(s.caret_at(v, x, y).unwrap(), Some(expected));
        }
    }
    visual.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert_eq!(
        visual.iter().map(|v| v.0).collect::<Vec<_>>(),
        [4, 2, 3, 1, 0]
    );
}

#[test]
fn base_and_both_readings_keep_isolated_visual_runs_and_logical_offsets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for mode in ["horizontal-tb", "vertical-lr", "vertical-rl"] {
        for dir in ["ltr", "rtl"] {
            for (letters, link) in [
                ("א<span>ב1</span>2ג", false),
                (
                    r##"א<a href="#entry" style="background:red">ב1</a>2ג"##,
                    true,
                ),
            ] {
                let mut s = Session::default();
                let html = format!(
                    r#"<!doctype html><html data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>
            body{{writing-mode:{mode};font:28px/3 var(--fl-font-hebrew);margin:20px;}}rt,rtc{{font-size:18px}}
            </style><p dir="{dir}"><ruby>{letters}<rt>{letters}</rt><rtc>{letters}</rtc></ruby></p>"#
                );
                let v = s.load(&html, &root, View::default()).unwrap();
                let model = &s.snapshot(v).unwrap().text;
                assert_eq!(model.body.value, "אב12ג");
                assert_eq!(model.ruby.value, "אב12גאב12ג");
                assert_eq!(model.ruby.find_ranges("אב12ג").len(), 2);
                assert!(model.ruby.find_ranges("גא").is_empty());
                assert_eq!(
                    model
                        .semantics
                        .iter()
                        .map(|e| e.label.as_str())
                        .collect::<String>(),
                    "אב12ג"
                );
                for (text, start) in [(&model.body, 0), (&model.ruby, 0), (&model.ruby, 5)] {
                    check_track(&s, v, text, mode != "horizontal-tb", start, link);
                }
            }
        }
    }
}
