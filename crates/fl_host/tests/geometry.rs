use fl_host::{Error, Session, View};
use std::path::Path;

#[test]
fn hit_respects_topmost_transform_and_viewport() {
    let mut s = Session::default();
    let version=s.load(r#"<!doctype html><style>body{margin:0}a{position:absolute;left:0;top:0;width:40px;height:40px;background:red}#top{transform:translateX(20px)}</style><a href="back"></a><a id="top" href="front"></a>"#,Path::new("."),View::default()).unwrap();
    assert_eq!(
        s.hit(version, 10., 10.).unwrap().unwrap().href,
        Some("back")
    );
    assert_eq!(
        s.hit(version, 25., 10.).unwrap().unwrap().href,
        Some("front")
    );
    assert_eq!(s.hit(version, 361., 0.), Ok(None));
    assert_eq!(s.hit(version, f64::NAN, 0.), Err(Error::InvalidPoint));
}

#[test]
fn vertical_ruby_and_range_round_trip() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    assert!(
        root.join("files/NotoSansJP.ttf").is_file(),
        "请先运行 node conformance/fonts/fetch_fonts.mjs"
    );
    let mut s = Session::default();
    let version=s.load(r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese);writing-mode:vertical-rl}</style><p>一<a href="entry://word"><ruby>漢<rt>かん</rt></ruby></a><span style="display:none">非</span>二<br>三</p>"#,&root,View::default()).unwrap();
    let model = &s.snapshot(version).unwrap().text;
    assert_eq!(model.body.value, "一漢二\n三");
    assert_eq!(model.ruby.value, "かん");
    for span in &model.body.spans {
        assert_eq!(
            model
                .body
                .offset(model.body.position(span.range.start).unwrap()),
            Some(span.range.start)
        );
    }
    let rects = model.body.rects(1..2).unwrap();
    let r = &rects[0];
    let hit = s
        .hit(version, r.x + r.width / 2., r.y + r.height / 2.)
        .unwrap()
        .unwrap();
    assert_eq!(hit.href, Some("entry://word"));
    assert_eq!(hit.position, model.body.position(1));
    assert!(model.body.rects(0..99).is_none());
}

#[test]
fn sentence_crosses_inline_boundaries_but_not_paragraphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut session = Session::default();
    let v=session.load(r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}</style><p>一<span>二</span>。三</p><p>四<ruby>五<rt>ご</rt></ruby>。</p>"#,&root,View::default()).unwrap();
    let text = &session.snapshot(v).unwrap().text.body;
    assert_eq!(text.value, "一二。三四五。");
    assert_eq!(text.sentence(1), Some(0..3));
    assert_eq!(text.sentence(3), Some(3..4));
    assert_eq!(text.paragraph(3), Some(0..4));
    assert_eq!(text.paragraph(4), Some(4..7));
    assert_eq!(text.sentence(5), Some(4..7));
    assert_eq!(text.sentence(7), None);
}

#[test]
fn visibility_inherits_but_descendants_can_restore_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut s = Session::default();
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}</style><p>一<span style="visibility:hidden">隠<span style="visibility:visible">二</span></span>三</p>"#;
    let v = s.load(html, &root, View::default()).unwrap();
    assert_eq!(s.snapshot(v).unwrap().text.body.value, "一二三");
}

#[test]
fn split_shaping_clusters_keep_their_text_and_hit_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for (family, start, rest) in [
        ("latin", "f", "i"),
        ("myanmar", "စ", "ာ"),
        ("emoji", "👩", "\u{200d}💻"),
    ] {
        let mut session = Session::default();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{margin:0;font:40px var(--fl-font-{family})}}</style><a href="entry://word">{start}<span style="color:red">{rest}</span></a>"#
        );
        let version = session.load(&html, &root, View::default()).unwrap();
        let text = &session.snapshot(version).unwrap().text.body;
        let value = format!("{start}{rest}");
        assert_eq!(text.value, value);
        let end = value.encode_utf16().count();
        assert_eq!(text.find_ranges(&value), vec![0..end]);
        let rects = text.rects(0..end).unwrap();
        let first = &rects[0];
        assert!(first.width > 0. && rects.len() > 1, "{family}");
        assert!(
            rects[1..].iter().all(|r| r.width == 0.),
            "{family}: {rects:?}"
        );
        let hit = session
            .hit(
                version,
                first.x + 0.8 * first.width,
                first.y + 0.5 * first.height,
            )
            .unwrap()
            .unwrap();
        assert_eq!(hit.position, text.position(0), "{family}");
        assert_eq!(hit.href, Some("entry://word"));
    }
}

#[test]
fn interrupted_link_hits_the_block_slot_without_painting_over_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus");
    let mut session = Session::default();
    let html = r#"<!doctype html><style>@font-face{font-family:Box;src:url(assets/ahem.woff)}body{margin:0;background:white;font:16px/20px Box}section{width:96px;color:blue}a{background:red;color:transparent}div{width:24px;margin:4px 0}</style><section>Z<a href="entry://word">X<div>Y</div>W</a>Q</section>"#;
    let v = session
        .load(
            html,
            &root,
            View {
                dpr: 1.,
                ..View::default()
            },
        )
        .unwrap();
    let page = session.snapshot(v).unwrap();
    let link = &page.layout.layout_dump.root.children[1].children[0].children[0];
    assert_eq!(link.fragments.len(), 3);
    assert_eq!(
        (link.rect.x, link.rect.y, link.rect.width, link.rect.height),
        (0., 2., 96., 64.)
    );
    let block = &link.fragments[1];
    assert_eq!(
        (block.x, block.y, block.width, block.height),
        (0., 24., 96., 20.)
    );
    let image = fl_engine::rasterize(&page.frame, &page.fonts).unwrap();
    for (x, y, inside, painted) in [
        (24, 10, true, true),
        (8, 34, true, false),
        (80, 34, true, false),
        (8, 58, true, true),
        (30, 58, false, false),
    ] {
        let hit = session.hit(v, x as f64, y as f64).unwrap().unwrap();
        assert_eq!(hit.href, inside.then_some("entry://word"), "{x},{y}");
        let start = (y * image.width() as usize + x) * 4;
        assert_eq!(
            &image.data()[start..start + 4],
            if !inside {
                // 末尾的 Q 属于外层 section，使用蓝色 Ahem 方块字形。
                &[0, 0, 255, 255]
            } else if painted {
                &[255, 0, 0, 255]
            } else {
                &[255, 255, 255, 255]
            },
            "{x},{y}"
        );
    }
}

#[test]
fn transformed_multiline_link_uses_projected_fragment_bounds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus");
    let mut session = Session::default();
    for transform in ["rotate(30deg)", "rotate(-20deg) scale(1.2)", "skewX(23deg)"] {
        let html = format!(
            r#"<!doctype html><style>@font-face{{font-family:Box;src:url(assets/ahem.woff)}}body{{margin:0;font:16px/20px Box}}section{{width:96px;margin:60px;transform:{transform};transform-origin:0 0}}a{{background:red}}</style><section>AA <a href="entry://word">BB CCC</a></section>"#
        );
        let v = session.load(&html, &root, View::default()).unwrap();
        let page = session.snapshot(v).unwrap();
        let link = &page.layout.layout_dump.root.children[1].children[0].children[0];
        assert_eq!(link.fragments.len(), 2, "{transform}");
        let a = &link.fragments[0];
        let b = &link.fragments[1];
        let r = &link.rect;
        assert_eq!((r.x, r.y), (a.x.min(b.x), a.y.min(b.y)));
        assert_eq!(r.width, (a.x + a.width).max(b.x + b.width) - r.x);
        assert_eq!(r.height, (a.y + a.height).max(b.y + b.height) - r.y);
        for piece in &link.fragments {
            let hit = session
                .hit(v, piece.x + piece.width / 2., piece.y + piece.height / 2.)
                .unwrap()
                .unwrap();
            assert_eq!(hit.href, Some("entry://word"));
        }
    }
}

#[test]
fn split_akshara_has_no_interior_selection_or_search_endpoint() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut s = Session::default();
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>p{font:32px var(--fl-font-devanagari)}</style><p>क्<span>ष</span>त</p>"#;
    let v = s.load(html, &root, View::default()).unwrap();
    let text = &s.snapshot(v).unwrap().text.body;
    assert_eq!(text.value, "क्षत");
    assert_eq!(text.find_ranges("क्ष"), vec![0..3]);
    assert!(text.find_ranges("ष").is_empty());
    assert!(text.rects(0..2).is_none());
    assert!(text.position(2).is_none());
    assert!(text.position(3).is_some());
    assert!(!text.rects(0..3).unwrap().is_empty());
}

#[test]
fn split_akshara_hit_uses_the_whole_syllable_on_each_track() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for mode in ["horizontal-tb", "vertical-lr"] {
        let mut s = Session::default();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{writing-mode:{mode};font:32px/2 var(--fl-font-devanagari)}}rt{{font-size:20px}}</style><p>क्<span>ष</span>त</p><ruby>ततत<rt>क्<span>ष</span>त</rt></ruby>"#
        );
        let v = s.load(&html, &root, View::default()).unwrap();
        let model = &s.snapshot(v).unwrap().text;
        for text in [&model.body, &model.ruby] {
            assert!(text.value.starts_with("क्षत"), "{mode}: {:?}", text.value);
            let first = &text.spans[0];
            let tail = &text.spans[1];
            assert_eq!(tail.range.end, 3);
            let mut end = tail.source.clone();
            end.offset += tail.range.len() as u32;
            let mut count = 0;
            for span in [first, tail] {
                for r in &span.rects {
                    if r.width <= 0. || r.height <= 0. {
                        continue;
                    }
                    for f in [0.25, 0.75] {
                        let (u, w) = if mode == "horizontal-tb" {
                            (f, 0.5)
                        } else {
                            (0.5, f)
                        };
                        let hit = s
                            .hit(v, r.x + r.width * u, r.y + r.height * w)
                            .unwrap()
                            .unwrap();
                        assert_eq!(
                            hit.position,
                            Some(&first.source),
                            "{mode} {f} {:?}",
                            span.source
                        );
                        assert_eq!(
                            hit.caret.as_ref(),
                            Some(if f < 0.5 { &first.source } else { &end }),
                            "{mode} {f} {:?}",
                            span.source
                        );
                        count += 1;
                    }
                }
            }
            assert!(count >= 2);
        }
    }
}

#[test]
fn optional_break_keeps_search_and_dom_offsets_contiguous() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus");
    let mut s = Session::default();
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let html = format!(
            r#"<!doctype html><style>
        @font-face{{font-family:Probe;src:url(assets/ahem.woff)}}
        body{{margin:0;font:16px/20px Probe}}
        p{{margin:0;inline-size:32px;writing-mode:{mode}}}
        </style><p>AA<wbr>BB</p>"#
        );
        let v = s.load(&html, &root, View::default()).unwrap();
        let text = &s.snapshot(v).unwrap().text.body;
        assert_eq!(text.value, "AABB", "{mode}");
        assert_eq!(text.find_ranges("AB"), vec![1..3]);
        assert_eq!(text.spans.len(), 4);
        for (i, span) in text.spans.iter().enumerate() {
            assert_eq!(span.range, i..i + 1);
            assert_eq!(span.source.node_index, if i < 2 { 0 } else { 2 });
            assert_eq!(span.source.offset, (i % 2) as u32);
            assert_eq!(text.offset(&span.source), Some(i));
            let r = &span.rects[0];
            let hit = s
                .hit(v, r.x + r.width / 2., r.y + r.height / 2.)
                .unwrap()
                .unwrap();
            assert_eq!(hit.position, Some(&span.source), "{mode} {i}");
        }
        let a = &text.spans[1].rects[0];
        let b = &text.spans[2].rects[0];
        assert_eq!(
            if mode == "horizontal-tb" {
                (b.y - a.y).abs()
            } else {
                (b.x - a.x).abs()
            },
            20.
        );
    }
}

#[test]
fn first_letter_maps_a_single_glyph_back_to_all_source_nodes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut session = Session::default();
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for style in [
            "font-size:40px",
            "initial-letter:2",
            "float:left;font-size:40px",
        ] {
            let html = format!(
                r#"<!doctype html><html lang="hi"><link rel="stylesheet" href="fonts.css"><style>body{{writing-mode:{mode};margin:0;font:20px/2 var(--fl-font-devanagari)}}p{{margin:0}}p::first-letter{{{style};color:red}}</style><p>क<span>्</span><span>षत</span></p>"#
            );
            let v = session.load(&html, &root, View::default()).unwrap();
            let text = &session.snapshot(v).unwrap().text.body;
            let case = format!("{mode} {style}");
            assert_eq!(text.value, "क्षत", "{case}");
            assert_eq!(text.find_ranges("क्ष"), vec![0..3], "{case}");
            assert!(text.find_ranges("ष").is_empty());
            assert_eq!(text.spans.len(), 4, "{case}");
            let spans = &text.spans;
            assert_ne!(spans[0].source.path, spans[1].source.path);
            assert_ne!(spans[1].source.path, spans[2].source.path);
            assert_eq!(spans[2].source.path, spans[3].source.path);
            for (i, span) in spans.iter().enumerate() {
                assert_eq!(span.range, i..i + 1);
                assert_eq!(span.source.offset, u32::from(i == 3), "{case}");
                assert!(!span.rects.is_empty(), "{case}");
            }
            for i in 1..3 {
                assert!(text.position(i).is_none());
                assert!(text.rects(0..i).is_none());
            }
            let rects = text.rects(0..3).unwrap();
            let live: Vec<_> = rects
                .iter()
                .filter(|r| r.width > 0. && r.height > 0.)
                .collect();
            assert_eq!(live.len(), 1, "{case} {rects:?}");
            let r = live[0];
            for f in [0.25, 0.75] {
                let (u, w) = if mode == "horizontal-tb" {
                    (f, 0.5)
                } else {
                    (0.5, f)
                };
                let hit = session
                    .hit(v, r.x + r.width * u, r.y + r.height * w)
                    .unwrap()
                    .unwrap();
                assert_eq!(hit.position, Some(&spans[0].source), "{case} {f}");
                let expected = if f < 0.5 {
                    &spans[0].source
                } else {
                    &spans[3].source
                };
                assert_eq!(hit.caret.as_ref(), Some(expected), "{case} {f}");
            }
        }
    }
}
