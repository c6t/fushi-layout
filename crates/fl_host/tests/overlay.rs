use fl_engine::fragments::Rect;
use fl_engine::frame::{Command, Frame};
use fl_host::{
    overlay::{Highlight, Track},
    Error, Session, View,
};
use std::path::Path;

fn glyph_ids(frame: &Frame) -> Vec<u16> {
    frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => Some(glyphs.iter().map(|g| g.glyph_id)),
            _ => None,
        })
        .flatten()
        .collect()
}

fn overlay_box_rects(cmds: &[Command]) -> Vec<Rect> {
    cmds.iter()
        .filter_map(|cmd| match cmd {
            Command::Box { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect()
}

#[test]
fn highlight_uses_real_vertical_and_horizontal_ruby_geometry() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{font-family:var(--fl-font-japanese);writing-mode:{mode}}}</style><p>一<ruby>漢<rt>かん</rt></ruby>二</p>"#
        );
        let mut s = Session::default();
        let v = s.load(&html, &root, View::default()).unwrap();
        let snapshot = s.snapshot(v).unwrap();
        let base = snapshot.frame.clone();
        let body = Highlight {
            track: Track::Body,
            ranges: vec![0..2, 1..3],
            color: [255, 170, 0, 80],
        };
        let ruby = Highlight {
            track: Track::Ruby,
            ranges: vec![0..1, 1..2],
            color: [0, 90, 240, 128],
        };
        let layers = [body, ruby];
        let frame = s.highlighted_frame(v, &layers).unwrap();
        assert_eq!(s.snapshot(v).unwrap().frame, base);
        assert_eq!(s.highlighted_frame(v, &[]).unwrap(), base);
        assert_eq!(frame.commands[..base.commands.len()], base.commands);
        let suffix = &frame.commands[base.commands.len()..];
        assert_eq!(suffix, s.overlay_commands(v, &layers).unwrap());
        let mut cmds = suffix.iter();
        for (layer, text) in layers
            .iter()
            .zip([&snapshot.text.body, &snapshot.text.ruby])
        {
            let [r, g, b, a] = layer.color;
            assert!(
                matches!(cmds.next(), Some(Command::Push{opacity,clip:Some(_),..}) if *opacity==f64::from(a)/255.)
            );
            for range in &layer.ranges {
                for expected in text.rects(range.clone()).unwrap() {
                    let Some(Command::Box { rect, color, .. }) = cmds.next() else {
                        panic!("缺少高亮")
                    };
                    assert_eq!(*color, [r, g, b, 255]);
                    assert_eq!(
                        [rect.x, rect.y, rect.width, rect.height],
                        [expected.x, expected.y, expected.width, expected.height]
                    );
                }
            }
            assert!(matches!(cmds.next(), Some(Command::Pop)));
        }
        assert_eq!(cmds.next(), None);
        let invalid = Highlight {
            track: Track::Body,
            ranges: vec![0..1, 2..5],
            color: [0; 4],
        };
        assert_eq!(s.overlay_commands(v, &[invalid]), Err(Error::InvalidRange));
        s.reflow(
            v,
            View {
                width: 240.,
                ..View::default()
            },
        )
        .unwrap();
        assert_eq!(s.overlay_commands(v, &layers), Err(Error::Stale));
    }
}

#[test]
fn default_lang_applies_to_untagged_entries_and_respects_explicit_html_lang() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !root.join("files").exists() {
        return;
    }

    // 未声明 lang 属性的中日混排词典词条：
    // 1. `FL Noto Sans JP` 在 `hani/JAN` 下经 OpenType `locl` 替换弯引号 `“”`，
    //    切换至 `zh-Hans` 时无 `JAN` 语言系统而回退至默认字形；
    // 2. `text-autospace` 对 UTR #59 Conditional 标点 `!` 仅在中文宏语言下视作 Narrow 插入空隙。
    let untagged = concat!(
        r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>"#,
        r#"body{margin:0;font-family:"FL Noto Sans JP";font-size:20px}"#,
        r#"p{margin:0}"#,
        r#"</style><p>“日本語”</p><p>漢字!漢字</p>"#,
    );
    let cond_width = |session: &Session, version| -> f64 {
        let text = &session.snapshot(version).unwrap().text.body;
        let ranges = text.find_ranges("漢字!漢字");
        assert_eq!(ranges.len(), 1);
        let rects = text.rects(ranges[0].clone()).unwrap();
        let first = rects.first().unwrap();
        let last = rects.last().unwrap();
        last.x + last.width - first.x
    };

    let mut session = Session::default();
    let view_ja = View {
        default_lang: Some("ja".into()),
        ..View::default()
    };
    let v_ja = session.load(untagged, &root, view_ja).unwrap();
    let frame_ja = session.snapshot(v_ja).unwrap().frame.clone();
    let glyphs_ja = glyph_ids(&frame_ja);
    let space_width_ja = cond_width(&session, v_ja);
    assert!(!glyphs_ja.is_empty());

    // 宿主切换 default_lang 为 zh-Hans 并重排：版本号递增，OpenType locl 字形 ID 与自动间距均切换。
    let view_zh = View {
        default_lang: Some("zh-Hans".into()),
        ..View::default()
    };
    let v_zh = session.reflow(v_ja, view_zh.clone()).unwrap();
    assert_eq!(v_zh.document, v_ja.document);
    assert_eq!(v_zh.revision, v_ja.revision + 1);
    let frame_zh = session.snapshot(v_zh).unwrap().frame.clone();
    let glyphs_zh = glyph_ids(&frame_zh);
    let space_width_zh = cond_width(&session, v_zh);
    assert_ne!(
        glyphs_ja, glyphs_zh,
        "无 lang 词条切换宿主 default_lang（ja → zh-Hans）时应切换 OpenType locl 字形"
    );
    assert!(
        space_width_zh > space_width_ja + 4.0,
        "zh-Hans 下 Conditional 标点 ! 应触发 text-autospace 增宽（预期 +5px）：ja={space_width_ja}, zh={space_width_zh}"
    );
    // 视图相同时重排不递增修订号。
    assert_eq!(session.reflow(v_zh, view_zh.clone()), Ok(v_zh));

    // 文档显式声明 <html lang="ja"> 时，即使宿主 View.default_lang 设为 zh-Hans，仍严格遵循显式 ja。
    let explicit_ja = concat!(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css"><style>"#,
        r#"body{margin:0;font-family:"FL Noto Sans JP";font-size:20px}"#,
        r#"p{margin:0}"#,
        r#"</style><p>“日本語”</p><p>漢字!漢字</p></html>"#,
    );
    let mut explicit_session = Session::default();
    let v_explicit = explicit_session.load(explicit_ja, &root, view_zh).unwrap();
    let frame_explicit = explicit_session.snapshot(v_explicit).unwrap().frame.clone();
    let space_width_explicit = cond_width(&explicit_session, v_explicit);
    assert_eq!(
        glyph_ids(&frame_explicit),
        glyphs_ja,
        "显式 <html lang=\"ja\"> 必须优先于宿主 View.default_lang=zh-Hans"
    );
    assert!(
        (space_width_explicit - space_width_ja).abs() < 1e-6,
        "显式 <html lang=\"ja\"> 的 text-autospace 行为应与 default_lang=ja 一致：explicit={space_width_explicit}, ja={space_width_ja}"
    );
    assert_eq!(
        frame_explicit.commands, frame_ja.commands,
        "显式 <html lang=\"ja\"> 的整帧排版结果应与无 lang 文档配合 default_lang=ja 完全一致"
    );
}

#[test]
fn arabic_cursive_and_devanagari_akshara_overlays_preserve_shaping_and_slice_ligatures() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !root.join("files").exists() {
        return;
    }

    let html = concat!(
        r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>"#,
        r#"body{margin:0;font-size:24px;line-height:1.6}"#,
        r#"p{margin:0}"#,
        r#".ar{font-family:"FL Noto Naskh Arabic"}"#,
        r#".hi{font-family:"FL Noto Sans Devanagari"}"#,
        r#"</style>"#,
        r#"<p class="ar" dir="rtl">اللغة والإسلام</p>"#,
        r#"<p class="hi">क्षत्रिय</p>"#,
    );
    let mut session = Session::default();
    let version = session.load(html, &root, View::default()).unwrap();
    let snapshot = session.snapshot(version).unwrap();
    let base_frame = snapshot.frame.clone();
    let body = &snapshot.text.body;

    // 定位阿拉伯语词中连写字母 `غ`、合字 `لإ` / `لا` 的前后逻辑子簇，以及天城文首音节 Akshara `क्ष`。
    let ghain = body.find_ranges("غ");
    assert_eq!(ghain.len(), 1);
    let lam_alef_hamza = body.find_ranges("لإ");
    assert_eq!(lam_alef_hamza.len(), 1);
    assert_eq!(lam_alef_hamza[0].len(), 2);
    let la_hamza_first = lam_alef_hamza[0].start..(lam_alef_hamza[0].start + 1);
    let la_hamza_second = (lam_alef_hamza[0].start + 1)..lam_alef_hamza[0].end;
    let ink = session
        .ink_highlighted_frame(
            version,
            &[Highlight {
                track: Track::Body,
                ranges: vec![la_hamza_first.clone()],
                color: [12, 34, 56, 220],
            }],
        )
        .unwrap();
    let extra = &ink.commands[base_frame.commands.len()..];
    assert!(extra.iter().any(|c| matches!(c, Command::PushPath { .. })));
    assert!(!extra.iter().any(|c| matches!(c, Command::Box { .. })));
    assert!(extra.iter().any(|c| matches!(
        c,
        Command::GlyphRun {
            color: [12, 34, 56, _],
            ..
        }
    )));
    let ids = glyph_ids(&base_frame);
    assert_eq!(glyph_ids(&ink), [ids.as_slice(), ids.as_slice()].concat());
    let painted = fl_engine::rasterize(&ink, &snapshot.fonts).unwrap();
    let before = fl_engine::rasterize(&base_frame, &snapshot.fonts).unwrap();
    assert_ne!(painted.data(), before.data());

    let lam_alef = body.find_ranges("لا");
    assert_eq!(lam_alef.len(), 1);
    assert_eq!(lam_alef[0].len(), 2);
    let la_first = lam_alef[0].start..(lam_alef[0].start + 1);
    let la_second = (lam_alef[0].start + 1)..lam_alef[0].end;

    let ksha = body.find_ranges("क्ष");
    assert_eq!(ksha.len(), 1);
    assert_eq!(
        ksha[0].len(),
        3,
        "天城文首音节 क्ष 应作为 3 个 UTF-16 码元的单一 Akshara 簇"
    );

    // 试图从天城文 Akshara `क्ष` 内部拆分选区必须被拒绝（绝不拆裂正字法音节簇）。
    let sub_range = ksha[0].start..(ksha[0].start + 1);
    let split_akshara = Highlight {
        track: Track::Body,
        ranges: std::iter::once(sub_range).collect(),
        color: [220, 40, 40, 120],
    };
    assert_eq!(
        session.overlay_commands(version, &[split_akshara]),
        Err(Error::InvalidRange)
    );

    // 验证 `لإ` 与 `لا` 合字的前后逻辑字符各自拥有独立、正宽度、按 RTL 顺序排列且不重合的选区矩形。
    for (label, first_range, second_range) in [
        ("لإ", la_hamza_first.clone(), la_hamza_second),
        ("لا", la_first, la_second.clone()),
    ] {
        let first_cmds = session
            .overlay_commands(
                version,
                &[Highlight {
                    track: Track::Body,
                    ranges: vec![first_range],
                    color: [255, 190, 0, 96],
                }],
            )
            .unwrap();
        let second_cmds = session
            .overlay_commands(
                version,
                &[Highlight {
                    track: Track::Body,
                    ranges: vec![second_range],
                    color: [0, 140, 255, 96],
                }],
            )
            .unwrap();
        let first_boxes = overlay_box_rects(&first_cmds);
        let second_boxes = overlay_box_rects(&second_cmds);
        assert_eq!(first_boxes.len(), 1, "{label} 前半簇应生成单个高亮矩形");
        assert_eq!(second_boxes.len(), 1, "{label} 后半簇应生成单个高亮矩形");
        let first_rect = first_boxes[0];
        let second_rect = second_boxes[0];
        assert!(
            first_rect.width > 0.0 && first_rect.height > 0.0,
            "{label} 前半簇选区矩形须有正面积：{first_rect:?}"
        );
        assert!(
            second_rect.width > 0.0 && second_rect.height > 0.0,
            "{label} 后半簇选区矩形须有正面积：{second_rect:?}"
        );
        // RTL 行内逻辑首字（ل）位于视觉右侧、次字（إ / ا）位于视觉左侧；
        // 两半矩形在 1/64 CSS px 的 floor/ceil 网格量化边界内紧邻而不重合。
        assert!(
            first_rect.x > second_rect.x,
            "{label} RTL 下前半簇应位于后半簇右侧：first={first_rect:?}, second={second_rect:?}"
        );
        let overlap = (second_rect.x + second_rect.width) - first_rect.x;
        assert!(
            overlap <= 1.0 / 64.0 + 1e-6,
            "{label} 合字两半选区矩形不得重合：overlap={overlap}, first={first_rect:?}, second={second_rect:?}"
        );
    }

    // 同时叠加阿拉伯语词中字母、合字子簇与天城文首音节高亮，构造完整高亮帧。
    let layers = [
        Highlight {
            track: Track::Body,
            ranges: vec![ghain[0].clone(), la_hamza_first, la_second],
            color: [255, 180, 0, 96],
        },
        Highlight {
            track: Track::Body,
            ranges: vec![ksha[0].clone()],
            color: [64, 160, 255, 112],
        },
    ];
    let overlay = session.overlay_commands(version, &layers).unwrap();
    let overlay_boxes = overlay_box_rects(&overlay);
    assert_eq!(overlay_boxes.len(), 4);
    assert!(
        overlay_boxes
            .iter()
            .all(|r| r.width > 0.0 && r.height > 0.0),
        "所有高亮覆盖层矩形须有正面积：{overlay_boxes:?}"
    );

    let highlighted = session.highlighted_frame(version, &layers).unwrap();
    assert_eq!(session.snapshot(version).unwrap().frame, base_frame);
    assert_eq!(
        highlighted.commands[..base_frame.commands.len()],
        base_frame.commands
    );
    assert_eq!(
        &highlighted.commands[base_frame.commands.len()..],
        overlay.as_slice()
    );
    fn glyph_runs(frame: &Frame) -> Vec<&Command> {
        frame
            .commands
            .iter()
            .filter(|cmd| matches!(cmd, Command::GlyphRun { .. }))
            .collect()
    }
    let base_runs = glyph_runs(&base_frame);
    assert!(!base_runs.is_empty());
    assert_eq!(
        glyph_runs(&highlighted),
        base_runs,
        "无损覆盖层高亮绝不得改变或拆散任何正文字形 run"
    );
}

#[test]
fn host_typography_controls_apply_kihon_hanmen_kaiming_and_yield_to_author_css() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !root.join("files").exists() {
        return;
    }

    // 1. `kihon_hanmen: true`：210px 视口 + 20px 全角字宽下，`body` 内段落行长精确收敛至
    //    `10 * 20 = 200px`，左右对称留出 `5px` 基本版面余白；
    // 2. `punctuation_style: Some("kaiming")`：开明制下句末「。」收窄为半宽，逗号「，」保持全宽；
    // 3. `hanging_punctuation: Some(true)`：普通段落启用段首/行末悬挂，作者显式 `style="hanging-punctuation: none"`
    //    优先按标准 CSS 层叠退回不悬挂。
    let html = concat!(
        r#"<!doctype html><html lang="zh-Hans"><link rel="stylesheet" href="fonts.css"><style>"#,
        r#"body{margin:0;font-family:var(--fl-font-han-simplified);line-height:36px}"#,
        r#"p{margin:0}"#,
        r#"</style><body>"#,
        r#"<p id="grid">一二三四五六七八九十一</p>"#,
        r#"<p id="kaiming">甲，乙。</p>"#,
        r#"<p id="hang-first-host">「一二三</p>"#,
        r#"<p id="hang-first-author" style="hanging-punctuation:none">「一二三</p>"#,
        r#"<p id="hang-end-host">一二三四五六七八九十。</p>"#,
        r#"<p id="hang-end-author" style="hanging-punctuation:none">一二三四五六七八九十。</p>"#,
        r#"</body></html>"#,
    );

    let base_view = View {
        width: 210.0,
        height: 640.0,
        font_size: 20.0,
        ..View::default()
    };
    let mut session = Session::default();
    let v_base = session.load(html, &root, base_view).unwrap();
    let base_body = &session
        .snapshot(v_base)
        .unwrap()
        .layout
        .layout_dump
        .root
        .children[1];
    let base_grid_x = base_body.children[0].texts[0].clusters[0].rects[0].x;
    assert!(
        base_grid_x.abs() < 1e-3,
        "默认视图未开启基本版面网格时首字应从 0px 起排，实得 {base_grid_x}"
    );
    let base_stop_w = base_body.children[1].texts[0].clusters[3].rects[0].width;

    // 经 reflow 一次性启用四项宿主多语种排版增强开关，修订号应递增且文档代号不变。
    let enhanced_view = View {
        width: 210.0,
        height: 640.0,
        font_size: 20.0,
        kihon_hanmen: true,
        hanging_punctuation: Some(true),
        harmonize_fonts: true,
        punctuation_style: Some("kaiming".into()),
        ..View::default()
    };
    let v_enhanced = session.reflow(v_base, enhanced_view.clone()).unwrap();
    assert_eq!(v_enhanced.document, v_base.document);
    assert_eq!(v_enhanced.revision, v_base.revision + 1);
    assert_eq!(
        session.reflow(v_enhanced, enhanced_view),
        Ok(v_enhanced),
        "视图未变化时 reflow 不应重复递增修订号"
    );

    let body = &session
        .snapshot(v_enhanced)
        .unwrap()
        .layout
        .layout_dump
        .root
        .children[1];

    // 1. 基本版面网格：10 字 × 20px = 200px 行长，左右对称留白各 5px。
    let grid_clusters = &body.children[0].texts[0].clusters;
    let first_char = grid_clusters[0].rects[0];
    let tenth_char = grid_clusters[9].rects[0];
    let eleventh_char = grid_clusters[10].rects[0];
    let line_length = (tenth_char.x + tenth_char.width) - first_char.x;
    let right_margin = 210.0 - (tenth_char.x + tenth_char.width);
    assert!(
        (first_char.x - 5.0).abs() < 1e-3,
        "kihon-hanmen 左侧余白应精确为 5px，实得 {}",
        first_char.x
    );
    assert!(
        (line_length - 200.0).abs() < 1e-3,
        "kihon-hanmen 行长应收敛为 10 * 20 = 200px，实得 {line_length}"
    );
    assert!(
        (right_margin - 5.0).abs() < 1e-3,
        "kihon-hanmen 右侧余白应精确对称留出 5px，实得 {right_margin}"
    );
    assert!(
        eleventh_char.y > first_char.y + 1.0 && (eleventh_char.x - 5.0).abs() < 1e-3,
        "第 11 字应折至第二行并左对齐 5px 基本版面左缘：{eleventh_char:?}"
    );

    // 2. 开明制标点制度：句末「。」收窄为半宽（~10px），逗号「，」保持全宽（~20px）。
    let kaiming_clusters = &body.children[1].texts[0].clusters;
    let comma_w = kaiming_clusters[1].rects[0].width;
    let stop_w = kaiming_clusters[3].rects[0].width;
    assert!(
        (comma_w - 20.0).abs() < 1.0,
        "开明制下逗号「，」应保持全宽 20px，实得 {comma_w}"
    );
    assert!(
        (stop_w - 10.0).abs() < 1.0,
        "开明制下句末「。」应收窄为半宽 10px，实得 {stop_w}"
    );
    assert!(
        stop_w < base_stop_w - 5.0,
        "开明制下句末「。」应显著窄于默认视图：base={base_stop_w}, kaiming={stop_w}"
    );

    // 3. 句读悬挂与作者显式 CSS 退回：
    // 3a) 段首开括弧 `first`：默认段落悬挂探入左侧 5px 余白，作者显式 `hanging-punctuation: none` 不悬挂。
    let first_host_clusters = &body.children[2].texts[0].clusters;
    let first_author_clusters = &body.children[3].texts[0].clusters;
    assert!(
        first_host_clusters[0].rects[0].x < 5.0 - 1e-3
            && (first_host_clusters[1].rects[0].x - 5.0).abs() < 1e-3,
        "宿主矩阵层开启悬挂时，段首「应探入左侧余白且正文首字对齐 5px：{:?}",
        &first_host_clusters[..2]
    );
    assert!(
        (first_author_clusters[0].rects[0].x - 5.0).abs() < 1e-3
            && first_author_clusters[1].rects[0].x > 5.0 + 1.0,
        "作者显式 style=\"hanging-punctuation:none\" 应覆盖宿主矩阵层退回不悬挂：{:?}",
        &first_author_clusters[..2]
    );

    // 3b) 行末句点 `allow-end`：200px 行长下「一二三四五六七八九十。」默认单行悬挂，
    //     作者显式 `hanging-punctuation: none` 退回不悬挂而折为 2 行。
    let end_host = &body.children[4];
    let end_author = &body.children[5];
    let end_host_clusters = &end_host.texts[0].clusters;
    let end_author_clusters = &end_author.texts[0].clusters;
    assert!(
        (end_host.rect.height - 36.0).abs() < 1e-3,
        "开启 allow-end 时 10 字 + 句点应在 200px 行长下单行放下（36px），实得 {}",
        end_host.rect.height
    );
    assert!(
        (end_host_clusters[10].rects[0].y - end_host_clusters[0].rects[0].y).abs() < 1e-3
            && end_host_clusters[10].rects[0].x >= 205.0 - 1e-3,
        "悬挂句点应留在首行并位于 205px 版心右缘之外：{:?}",
        end_host_clusters[10].rects[0]
    );
    assert!(
        (end_author.rect.height - 72.0).abs() < 1e-3
            && end_author_clusters[10].rects[0].y > end_author_clusters[0].rects[0].y + 1.0,
        "作者显式 style=\"hanging-punctuation:none\" 应禁止行末悬挂并折为 2 行（72px），实得 height={}, stop={:?}",
        end_author.rect.height,
        end_author_clusters[10].rects[0]
    );
}
