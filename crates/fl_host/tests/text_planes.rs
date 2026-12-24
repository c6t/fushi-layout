//! 在没有文字度量歧义的方块字体上，逐点比较光标、图层和白底上的合成像素。
use fl_host::{
    overlay::{Highlight, Track},
    Session, Version, View,
};
use std::path::Path;

fn example(styles: &str, body: &str) -> (Session, Version) {
    let mut s = Session::default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
    let html = format!(
        r#"<!doctype html><html data-fl-flow="neutral"><style>
    @font-face{{font-family:T;src:url(ahem.woff)}}body{{margin:0;font:40px/1 T}}
    div{{position:absolute;left:80px;top:80px;width:40px;height:40px}}
    {styles}</style><body>{body}"#
    );
    let v = s
        .load(
            &html,
            &root,
            View {
                width: 240.,
                height: 220.,
                ..View::default()
            },
        )
        .unwrap();
    (s, v)
}

fn compare(s: &Session, v: Version, points: &[(u32, u32, bool)]) {
    let snap = s.snapshot(v).unwrap();
    let mut frame = snap.frame.clone();
    frame.commands = s
        .overlay_commands(
            v,
            &[Highlight {
                track: Track::Body,
                ranges: vec![0..1, 0..1],
                color: [255, 0, 0, 128],
            }],
        )
        .unwrap();
    let pixels = fl_engine::rasterize(&frame, &snap.fonts).unwrap();
    frame.commands = s
        .overlay_commands(
            v,
            &[Highlight {
                track: Track::Body,
                ranges: std::iter::once(0..1).collect(),
                color: [255, 0, 0, 128],
            }],
        )
        .unwrap();
    let single = fl_engine::rasterize(&frame, &snap.fonts).unwrap();
    for &(x, y, visible) in points {
        let h = s.hit(v, x as f64 + 0.5, y as f64 + 0.5).unwrap();
        assert_eq!(
            h.as_ref().and_then(|h| h.caret.as_ref()).is_some(),
            visible,
            "命中 ({x},{y}) {h:?} {:?}",
            snap.text.body.spans[0].rects
        );
        let pixel = pixels.pixel(x, y).unwrap();
        assert_eq!(pixel, single.pixel(x, y).unwrap(), "同层重叠不得加深");
        let rgb = [pixel.red(), pixel.green(), pixel.blue()];
        assert_eq!(
            rgb,
            if visible { [255, 126, 126] } else { [255; 3] },
            "像素 ({x},{y})"
        );
    }
}

#[test]
fn rotated_highlight_preserves_the_local_quad_and_layer_opacity() {
    let (s, v) = example("div{transform:rotate(45deg)}", "<div>X</div>");
    compare(
        &s,
        v,
        &[
            (100, 100, true),
            (99, 76, true),
            (76, 76, false),
            (123, 123, false),
        ],
    );
}

#[test]
fn curved_even_odd_and_rounded_clips_are_shared_with_hit_testing() {
    for css in [
        "overflow:hidden;border-radius:50%",
        "clip-path:circle(50%)",
        "clip-path:inset(0 round 50%)",
        "clip-path:path('M0 20 C0 -6.67 40 -6.67 40 20 C40 46.67 0 46.67 0 20Z')",
    ] {
        let (s, v) = example(&format!("div{{{css}}}"), "<div><span>X</span></div>");
        compare(
            &s,
            v,
            &[
                (100, 100, true),
                (99, 84, true),
                (82, 82, false),
                (117, 117, false),
            ],
        );
    }
    let (s, v) = example(
        "div{clip-path:path(evenodd,'M0 0H40V40H0Z M10 10H30V30H10Z')}",
        "<div>X</div>",
    );
    compare(
        &s,
        v,
        &[(85, 85, true), (100, 100, false), (114, 100, true)],
    );
}

#[test]
fn nested_plane_clip_and_scroll_share_the_same_coordinate_space() {
    let (mut s,v)=example("body{height:800px}div{transform:rotate(90deg);clip-path:polygon(0 0,50% 0,50% 100%,0 100%)}section{width:40px;overflow:hidden;border-radius:50%}","<div><section>X</section></div>");
    compare(
        &s,
        v,
        &[(100, 86, true), (100, 114, false), (82, 82, false)],
    );
    let next = s.scroll_to(v, [0., 60.]).unwrap();
    assert_ne!(next, v);
    compare(
        &s,
        next,
        &[
            (100, 26, true),
            (100, 54, false),
            (82, 22, false),
            (100, 86, false),
        ],
    );
    let back = s.scroll_to(next, [0., 0.]).unwrap();
    compare(
        &s,
        back,
        &[(100, 86, true), (100, 114, false), (82, 82, false)],
    );
}

#[test]
fn blank_inline_edges_snap_on_the_same_line_without_activating_links() {
    for vertical in [false, true] {
        let style = if vertical {
            "body{writing-mode:vertical-lr}p{margin:0;padding-top:40px;height:180px}"
        } else {
            "p{margin:0;padding-left:40px;width:180px}"
        };
        let (s, v) = example(style, "<p><a href='#a'>XX</a></p><p>X</p>");
        let body = &s.snapshot(v).unwrap().text.body;
        for (i, len) in [(0, 2), (2, 1)] {
            let span = &body.spans[i];
            let r = span.rects[0];
            for (u, offset) in [(10., 0), (190., len)] {
                let (x, y) = if vertical {
                    (r.x + r.width / 2., u)
                } else {
                    (u, r.y + r.height / 2.)
                };
                let hit = s.hit(v, x, y).unwrap();
                assert!(hit.is_none_or(|h| h.caret.is_none() && h.href.is_none()));
                let mut expected = span.source.clone();
                expected.offset = offset;
                assert_eq!(
                    s.caret_at(v, x, y).unwrap(),
                    Some(expected),
                    "{vertical}, line {i}, {u}"
                );
            }
        }
    }
}

#[test]
fn outside_selection_respects_clips_visibility_and_versions() {
    use fl_host::Error;
    let (mut s, v) = example(
        "div{height:100px;width:140px;clip-path:inset(0 30px 0 0)}",
        "<div>X</div>",
    );
    assert_eq!(s.caret_at(v, 166., 100.).unwrap().unwrap().offset, 1);
    assert_eq!(s.caret_at(v, 205., 100.).unwrap(), None);
    assert_eq!(s.caret_at(v, -1., 10.).unwrap(), None);
    assert_eq!(s.caret_at(v, 240., 20.).unwrap(), None);
    assert_eq!(s.caret_at(v, f64::NAN, 10.), Err(Error::InvalidPoint));
    let _ = s.reflow(v, View::default()).unwrap();
    assert_eq!(s.caret_at(v, 100., 100.), Err(Error::Stale));
    let (s, v) = example("div{user-select:none}", "<div>X</div>");
    assert_eq!(s.caret_at(v, 100., 100.).unwrap(), None);
}

#[test]
fn visual_ends_use_bidi_direction_even_beyond_a_rotated_line() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for angle in [0, 90, 180] {
        let mut s = Session::default();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>
        p{{position:absolute;margin:0;top:150px;left:40px;width:240px;transform:rotate({angle}deg);
        font:28px/2 var(--fl-font-hebrew);text-align:center}}</style><p dir="rtl">אב</p>"#
        );
        let v = s.load(&html, &root, View::default()).unwrap();
        let text = &s.snapshot(v).unwrap().text.body;
        let [a, b] = [0, 1].map(|i| {
            let r = text.spans[i].rects[0];
            (r.x + r.width / 2., r.y + r.height / 2.)
        });
        for (origin, other, offset) in [(a, b, 0), (b, a, 2)] {
            let (x, y) = (
                origin.0 + 2. * (origin.0 - other.0),
                origin.1 + 2. * (origin.1 - other.1),
            );
            assert_eq!(
                s.caret_at(v, x, y).unwrap().unwrap().offset,
                offset,
                "{angle} {x} {y}"
            );
        }
    }
}

#[test]
fn mirrored_axes_reverse_only_the_matching_caret_direction() {
    for (mode, transform, vertical, reversed) in [
        ("horizontal-tb", "scaleX(-1)", false, true),
        ("horizontal-tb", "scaleY(-1)", false, false),
        ("vertical-lr", "scaleY(-1)", true, true),
        ("vertical-lr", "scaleX(-1)", true, false),
        ("sideways-lr", "none", true, true),
        ("sideways-lr", "scaleY(-1)", true, false),
        ("sideways-rl", "none", true, false),
    ] {
        let (s, v) = example(
            &format!("div{{writing-mode:{mode};transform:{transform}}}"),
            "<div>X</div>",
        );
        let r = s.snapshot(v).unwrap().text.body.spans[0].rects[0];
        for f in [0.25, 0.75] {
            let (x, y) = if vertical {
                (r.x + r.width / 2., r.y + r.height * f)
            } else {
                (r.x + r.width * f, r.y + r.height / 2.)
            };
            let expected = u32::from((f > 0.5) != reversed);
            let direct = s.hit(v, x, y).unwrap().unwrap().caret.unwrap();
            assert_eq!(direct.offset, expected, "{mode} {transform} {f}");
            assert_eq!(s.caret_at(v, x, y).unwrap(), Some(direct));
        }
    }
}

#[test]
fn shared_edge_uses_the_same_dom_node_as_a_direct_hit() {
    for mode in ["horizontal-tb", "vertical-lr"] {
        let style = format!("body{{writing-mode:{mode}}}p{{margin:0}}");
        let (s, v) = example(&style, "<p>X<!--分隔文本节点-->X</p>");
        let text = &s.snapshot(v).unwrap().text.body;
        let second = &text.spans[1];
        assert_ne!(text.spans[0].source.node_index, second.source.node_index);
        let r = second.rects[0];
        let (x, y) = if mode == "vertical-lr" {
            (r.x + r.width / 2., r.y)
        } else {
            (r.x, r.y + r.height / 2.)
        };
        let direct = s.hit(v, x, y).unwrap().unwrap().caret.unwrap();
        assert_eq!(direct, second.source);
        assert_eq!(s.caret_at(v, x, y).unwrap(), Some(direct), "{mode}");
    }
}

#[test]
fn nearest_caret_honors_atomic_selection_and_does_not_cross_covering_elements() {
    let (s, v) = example(
        "div{width:160px;user-select:all}aside{position:absolute;left:200px;top:80px;width:40px;height:40px;background:white}",
        "<div>XX<span>X</span>X</div><aside></aside>",
    );
    let body = &s.snapshot(v).unwrap().text.body;
    let mut end = body.spans.last().unwrap().source.clone();
    end.offset += 1;
    assert_eq!(
        s.caret_at(v, 125., 100.).unwrap(),
        Some(body.spans[0].source.clone())
    );
    assert_eq!(s.caret_at(v, 155., 100.).unwrap(), Some(end));
    assert_eq!(s.caret_at(v, 205., 100.).unwrap(), None);
}
