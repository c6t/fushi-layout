use fl_host::{semantics::Role, Session, View};
use std::path::Path;

#[test]
fn semantics_respect_dom_order_and_separate_actions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut session = Session::default();
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}img{width:20px;height:20px}</style>
    <h2>第<span>一</span>章</h2><p>朝<ruby>日<rt>ひ</rt></ruby><a href="entry://x">辞<span>書</span></a>夜<span aria-hidden="true">隠</span></p><img alt="山" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw=="><div aria-hidden="true"><p>隠</p></div>"#;
    let v = session.load(html, &root, View::default()).unwrap();
    let entries = &session.snapshot(v).unwrap().text.semantics;
    let actual: Vec<_> = entries.iter().map(|e| (e.role, e.label.trim())).collect();
    assert_eq!(
        actual,
        vec![
            (Role::Heading(2), "第一章"),
            (Role::Text, "朝日"),
            (Role::Link, "辞書"),
            (Role::Text, "夜"),
            (Role::Image, "山")
        ]
    );
    assert!(entries
        .iter()
        .all(|e| e.bounds.width > 0. && e.bounds.height > 0.));
}

#[test]
fn line_wrap_keeps_spoken_word_boundaries_without_extra_targets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    for mode in ["horizontal-tb", "vertical-rl"] {
        let html = format!(
            r#"<!doctype html><style>@font-face{{font-family:A;src:url(ahem.woff)}}body{{font:16px/20px A}}p{{writing-mode:{mode};inline-size:70px;margin:0}}</style><p>word next</p><p><a href="entry://x">word next</a></p>"#
        );
        let mut session = Session::default();
        let version = session.load(&html, &root, View::default()).unwrap();
        let snap = session.snapshot(version).unwrap();
        let entries = &snap.text.semantics;
        assert_eq!(entries.len(), 2);
        for e in entries {
            assert_eq!(e.label, "word next", "{mode}");
            assert!(if mode == "horizontal-tb" {
                e.bounds.height > 20.
            } else {
                e.bounds.width > 20.
            });
        }
        assert_eq!(entries[1].role, Role::Link);
    }
}

#[test]
fn generated_labels_keep_counter_scopes_and_dom_offsets_separate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let html = r##"<!DOCTYPE html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}
        body { counter-reset: n 6 }
        p { counter-increment: n }
        p::before { content: "*" / attr(data-part, "第") counter(n) "章" }
        p::after { content: "!" / "" }
        a::before { content:"[" }
        a::after { content:"]" }
        p::first-letter { color: red }
        </style><p data-part="卷">甲<a href="#b">乙</a>丙</p><p>丁</p>"##;
    let mut session = Session::default();
    let v = session.load(html, &root, View::default()).unwrap();
    let model = &session.snapshot(v).unwrap().text;
    let labels: Vec<_> = model
        .semantics
        .iter()
        .map(|e| (e.role, e.label.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            (Role::Text, "卷7章甲"),
            (Role::Link, "[乙]"),
            (Role::Text, "丙"),
            (Role::Text, "第8章丁")
        ]
    );
    assert_eq!(model.body.value.replace('\n', ""), "甲乙丙丁");
    assert!(model
        .body
        .spans
        .iter()
        .all(|s| !s.source.path.contains("::")));
}

#[test]
fn generated_speech_obeys_hidden_and_explicit_names_and_empty_alternatives() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let html = r##"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}
        h2::before, p::before, a::before, span::before { content: "前" }
        h2::after, p::after, a::after, span::after { content: "後" }
        .mute::before { visibility: hidden }
        .mute::after { display: none }
        span::before { content: "!" / "" }
        span::after { content: attr(data-note) }
        </style><h2 aria-label="章題">題</h2><p aria-hidden="true">隠</p><p class="mute">読<span data-note="注">文</span><a href="#x" aria-label="遷移">先</a></p>"##;
    let mut session = Session::default();
    let v = session.load(html, &root, View::default()).unwrap();
    let model = &session.snapshot(v).unwrap().text;
    let labels: Vec<_> = model
        .semantics
        .iter()
        .map(|e| (e.role, e.label.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            (Role::Heading(2), "章題"),
            (Role::Text, "読文注"),
            (Role::Link, "遷移")
        ]
    );
}

#[test]
fn marker_and_generated_image_speak_alternatives_in_source_order() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for mode in ["horizontal-tb", "vertical-rl"] {
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{font-family:var(--fl-font-japanese)}}
        ol {{ writing-mode:{mode};list-style-position:inside }}
        li::marker {{ content: "※" / "項" counter(list-item) }}
        li::before {{content:url("data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==") / "図" }}
        li::after {{content:"末"}}
        li:last-child::marker {{content:"※" / ""}}
        </style><ol start="3"><li>一</li><li>二</li></ol>"#
        );
        let mut session = Session::default();
        let v = session.load(&html, &root, View::default()).unwrap();
        let model = &session.snapshot(v).unwrap().text;
        let actual: Vec<_> = model.semantics.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(actual, ["項3図一末", "図二末"], "{mode}");
        assert_eq!(model.body.value.replace('\n', ""), "一二");
    }
}

#[test]
fn generated_first_letter_and_link_only_content_have_real_geometry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    let html = r##"<!doctype html><style>
    body{margin:0;font:16px/20px A}@font-face{font-family:A;src:url(ahem.woff)}
    p{margin:0}p::first-letter{font-size:32px}p::before{content:"AB"}
    a::before{display:inline-block;content:"CD" / "開";transform:translateX(20px)}
    </style><p>E</p><a href="#x"></a>"##;
    let mut session = Session::default();
    let version = session.load(html, &root, View::default()).unwrap();
    let model = &session.snapshot(version).unwrap().text;
    let entries = &model.semantics;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].label, "ABE");
    assert!(entries[0].bounds.width >= 64.);
    assert_eq!(entries[1].label, "開");
    assert_eq!(entries[1].role, Role::Link);
    assert_eq!(entries[1].bounds.x, 20.);
    assert_eq!(entries[1].bounds.width, 32.);
}

#[test]
fn marker_only_speech_keeps_its_transform_when_the_list_item_ignores_pointers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    let bounds = |offset: i32, pointer: &str| {
        let html = format!(
            r#"<!doctype html><style>
          body{{margin:0;font:16px/20px A}}@font-face{{font-family:A;src:url(ahem.woff)}}
          ol{{margin:0;padding-left:40px}}li{{pointer-events:{pointer};transform:translate({offset}px,10px)}}
          li::marker{{content:"A" / "序号"}}
          </style><ol><li></li></ol>"#
        );
        let mut session = Session::default();
        let v = session.load(&html, &root, View::default()).unwrap();
        let entries = &session.snapshot(v).unwrap().text.semantics;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "序号");
        entries[0].bounds
    };
    let original = bounds(0, "auto");
    let moved = bounds(23, "none");
    assert!(original.width > 0. && original.height > 0.);
    assert_eq!(
        (moved.x, moved.y, moved.width, moved.height),
        (
            original.x + 23.,
            original.y,
            original.width,
            original.height
        )
    );
    assert_eq!(moved, bounds(23, "auto"));
}
