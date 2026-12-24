use fl_host::{Error, Session, View};
use std::path::Path;

#[test]
fn caret_uses_resolved_runs_across_inline_boundaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for mode in ["horizontal-tb", "vertical-lr"] {
        for dir in ["ltr", "rtl"] {
            let mut session = Session::default();
            let html = format!(
                r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{font:24px/2 var(--fl-font-hebrew);writing-mode:{mode}}}</style><p dir="{dir}">Aא<span>ב</span>12גZ</p>"#
            );
            let v = session.load(&html, &root, View::default()).unwrap();
            let body = &session.snapshot(v).unwrap().text.body;
            assert_eq!(body.value, "Aאב12גZ");
            for (span, ch) in body.spans.iter().zip(body.value.chars()) {
                let r = span.rects[0];
                for f in [0.25, 0.75] {
                    let (x, y) = if mode == "horizontal-tb" {
                        (f, 0.5)
                    } else {
                        (0.5, f)
                    };
                    let hit = session
                        .hit(v, r.x + r.width * x, r.y + r.height * y)
                        .unwrap()
                        .unwrap();
                    let mut expected = span.source.clone();
                    if (f > 0.5) != matches!(ch, 'א'..='ת') {
                        expected.offset += 1;
                    }
                    assert_eq!(hit.caret, Some(expected), "{mode} {dir} {ch} {f}");
                }
            }
        }
    }
}

#[test]
fn rotated_caret_uses_glyph_plane_and_rejects_empty_corners() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for angle in [45_f64, 90., 160.] {
        let mut session = Session::default();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>div{{position:absolute;left:80px;top:80px;width:120px;padding:30px;font:32px/2 var(--fl-font-latin);transform:rotate({angle}deg)}}</style><div>MM</div>"#
        );
        let v = session.load(&html, &root, View::default()).unwrap();
        let body = &session.snapshot(v).unwrap().text.body;
        assert_eq!(body.value, "MM");
        // 相邻同宽字素的中心连线给出局部行内轴，沿该轴移动四分之一字宽。
        let a = body.spans[0].rects[0];
        let b = body.spans[1].rects[0];
        let dx = (b.x + b.width / 2.) - (a.x + a.width / 2.);
        let dy = (b.y + b.height / 2.) - (a.y + a.height / 2.);
        assert!(dy > 0.);
        if angle == 90. {
            assert!(dx.abs() < 1e-6);
        }
        if angle > 90. {
            assert!(dx < 0.);
        }
        for span in &body.spans {
            let r = span.rects[0];
            for d in [-0.25, 0.25] {
                let hit = session
                    .hit(v, r.x + r.width / 2. + dx * d, r.y + r.height / 2. + dy * d)
                    .unwrap()
                    .unwrap();
                let mut expected = span.source.clone();
                expected.offset += u32::from(d > 0.);
                assert_eq!(hit.caret, Some(expected), "{angle} {d}");
            }
        }
        if angle == 45. {
            let r = body.spans[0].rects[0];
            let corner = session.hit(v, r.x + 0.1, r.y + 0.1).unwrap().unwrap();
            assert_eq!(corner.position, None);
            assert_eq!(corner.caret, None);
        }
    }
}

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
