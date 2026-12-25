use super::*;
use crate::{
    display_list::PositionedGlyph, fragments::Rect, frame::FontKey, glyph_metrics::with_backend,
};

fn fixture() -> (Frame, FontRegistry, u16) {
    let mut fonts = FontRegistry::new();
    fonts
        .load_bytes(
            "A",
            include_bytes!("../../tests/corpus/assets/ahem.woff").to_vec(),
        )
        .unwrap();
    text_frame(fonts, 'X')
}

fn text_frame(fonts: FontRegistry, ch: char) -> (Frame, FontRegistry, u16) {
    let a = fonts.get("A").unwrap();
    let gid = a.rustybuzz_face(400).unwrap().glyph_index(ch).unwrap().0;
    let key = FontKey {
        family: "A".into(),
        sha256: a.frame_digest(),
        face_index: a.face_index,
        variations: Vec::new(),
        synthetic_bold: false,
    };
    let background = Command::Box {
        rect: Rect {
            x: 0.,
            y: 0.,
            width: 120.,
            height: 80.,
        },
        radii: [[0.; 2]; 4],
        widths: None,
        color: [244, 236, 190, 255],
        bleed: None,
        transformed: false,
        source: None,
    };
    let frame = Frame {
        schema: SCHEMA.into(),
        viewport: [120., 80.],
        dpr: 2.,
        fonts: vec![key],
        images: vec![],
        commands: vec![background],
    };
    (frame, fonts, gid)
}
fn glyph(glyph_id: u16, x: f64, y: f64, alpha: u8) -> Command {
    Command::GlyphRun {
        font: 0,
        font_size: 16.,
        font_weight: 400,
        color: [66, 12, 10, alpha],
        linear: [1., 0., 0., 1.],
        glyphs: vec![PositionedGlyph {
            glyph_id,
            x,
            y,
            x_advance: 16.,
            y_advance: 0.,
        }],
        source: None,
    }
}
fn check(before: &Frame, after: &Frame, fonts: &FontRegistry) -> bool {
    let mut base = crate::rasterize(before, fonts).unwrap();
    let page = crate::rasterize(after, fonts).unwrap();
    let mut patch = false;
    match TextUpdate::between(before, fonts, after, fonts).expect("合法纯文字帧应可局部重绘")
    {
        TextUpdate::Same => (),
        TextUpdate::Patch(rect, part) => {
            assert_eq!([part.width(), part.height()], [rect.width(), rect.height()]);
            let stride = base.width() as usize;
            for (i, row) in part
                .pixels()
                .chunks_exact(part.width() as usize)
                .enumerate()
            {
                let pos = (i + rect.y() as usize) * stride + rect.x() as usize;
                base.pixels_mut()[pos..pos + row.len()].copy_from_slice(row);
            }
            patch = true;
        }
    }
    assert!(base.data() == page.data(), "补片合成结果与整页不等");
    patch
}
#[test]
fn overlapping_ink_is_replayed_even_in_the_shared_prefix() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let (mut frame, fonts, gid) = fixture();
        for dpr in [1., 1.25, 1.5, 2., 2.5, 3.] {
            frame.dpr = dpr;
            for (x, y) in [(0., 3.), (-3.75, 14.25), (50.375, 49.5), (108.5, 80.)] {
                let mut old = frame.clone();
                old.commands.push(glyph(gid, x, y, 177));
                let mut new = old.clone();
                new.commands.push(glyph(gid, x + 3.125, y - 0.5, 136));
                assert!(check(&old, &new, &fonts));
                assert!(check(&new, &old, &fonts));
                assert!(!check(&new, &new, &fonts));
            }
        }
    });
}
#[test]
fn pagination_wrapper_changes_only_the_visible_masks() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let (mut old, fonts, gid) = fixture();
        let mut page = old.clone();
        let first = glyph(gid, 3.75, 26.5, 255);
        old.commands.push(first.clone());
        old.commands.push(glyph(gid, 8.25, 84., 230));
        page.commands.extend([
            Command::PushTransform {
                matrix: [1., 0., -0., 0., 1., -0., 0., 0., 1.],
                layer: false,
            },
            old.commands[0].clone(),
            first,
            glyph(gid, 128.25, 4., 230),
            Command::Pop,
        ]);
        assert!(check(&old, &page, &fonts));
        let Command::PushTransform { matrix, .. } = &mut page.commands[1] else {
            unreachable!()
        };
        matrix[2] = 0.25;
        assert!(TextUpdate::between(&old, &fonts, &page, &fonts).is_none());
    });
}

#[test]
fn changing_frames_and_unsupported_paint_keep_full_rasterization() {
    let (mut base, fonts, gid) = fixture();
    base.commands.push(glyph(gid, 3., 22., 255));
    with_backend(GlyphMetricsBackend::FreeType, || {
        assert!(TextUpdate::between(&base, &fonts, &base, &fonts).is_none())
    });
    with_backend(GlyphMetricsBackend::Exact, || {
        let fallback =
            |page: &Frame| assert!(TextUpdate::between(&base, &fonts, page, &fonts).is_none());
        let mut page = base.clone();
        page.viewport[0] += 1.;
        fallback(&page);
        page = base.clone();
        page.dpr = 1.;
        fallback(&page);
        page = base.clone();
        page.fonts[0].sha256.clear();
        fallback(&page);
        page = base.clone();
        page.fonts[0].synthetic_bold = true;
        assert!(TextUpdate::between(&page, &fonts, &page, &fonts).is_none());
        page = base.clone();
        page.commands.push(page.commands[0].clone());
        fallback(&page);
        page = base.clone();
        let Command::Box { radii, .. } = &mut page.commands[0] else {
            unreachable!()
        };
        radii[0] = [10., 10.];
        fallback(&page);
        page = base.clone();
        page.commands[1] = glyph(gid, 108., 77., 255);
        fallback(&page);
        page = base.clone();
        let Command::GlyphRun { font_size, .. } = &mut page.commands[1] else {
            unreachable!()
        };
        *font_size = 300.;
        fallback(&page);
    });
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn clipping_and_subpixel_phases_agree_with_real_multilingual_outlines() {
    let folder =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
    with_backend(GlyphMetricsBackend::Exact, || {
        for (name, ch) in [
            ("NotoSansJP", '語'),
            ("NotoSansSC", '读'),
            ("NotoSansKR", '글'),
            ("NotoSansThai", 'ก'),
            ("NotoSansLao", 'ລ'),
            ("NotoSansKhmer", 'ខ'),
            ("NotoSansMyanmar", 'က'),
            ("NotoSansHebrew", 'ש'),
            ("NotoNaskhArabic", 'م'),
            ("NotoSansBengali", 'ক'),
            ("NotoSansDevanagari", 'अ'),
            ("NotoSansTamil", 'க'),
            ("NotoSerifTibetan", 'ཀ'),
        ] {
            let mut fonts = FontRegistry::new();
            fonts
                .load_file("A", &folder.join(format!("{name}.ttf")))
                .unwrap();
            let (mut base, fonts, gid) = text_frame(fonts, ch);
            for dpr in [1., 1.25, 1.5, 2., 3.] {
                base.dpr = dpr;
                for turn in [false, true] {
                    for (x, y) in [(0.125, 9.875), (38.5, 46.625), (117.875, 75.25)] {
                        let mut old = base.clone();
                        old.commands.push(glyph(gid, x - 4., y, 211));
                        let mut next = old.clone();
                        let mut item = glyph(gid, x, y, 184);
                        if let Command::GlyphRun {
                            linear,
                            glyphs,
                            font_size,
                            ..
                        } = &mut item
                        {
                            *font_size = 19.375;
                            if turn {
                                *linear = [0., 1., -1., 0.];
                                glyphs[0].x_advance = 0.;
                                glyphs[0].y_advance = 19.375;
                            }
                        }
                        next.commands.push(item);
                        let changed = check(&old, &next, &fonts);
                        assert_eq!(check(&next, &old, &fonts), changed);
                        if x == 38.5 {
                            assert!(changed, "{name} {dpr} {turn}");
                        }
                    }
                }
            }
        }
    });
}

#[test]
fn resource_identity_is_checked_even_when_commands_match() {
    with_backend(GlyphMetricsBackend::Exact, || {
        let (mut frame, fonts, gid) = fixture();
        let (_, separate, _) = fixture();
        frame.commands.push(glyph(gid, 3., 22., 255));
        assert!(TextUpdate::between(&frame, &fonts, &frame, &separate).is_none());
        assert!(matches!(
            TextUpdate::between(&frame, &fonts, &frame, &fonts),
            Some(TextUpdate::Same)
        ));
    });
}
