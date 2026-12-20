//! 文字显示不全全链路根因回归测试（覆盖分页/滚动裁剪、行布局/Ruby/竖排、字体回退/BOM/CDATA、
//! 光栅化/超长画布/位图字体四大根因集群）。
use std::path::{Path, PathBuf};

use fl_engine::{
    dom::DomTree,
    fonts::FontRegistry,
    frame::Command,
    local_resource::ResourceRoot,
    paged::PageOptions,
    pipeline::{render_frame, render_host_frame, render_host_pages, render_paged, Axes},
    style::{load_document_styles, MatrixInjection, Pointers},
    text::pick_font_for_cluster,
    RenderOptions,
};

fn base_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn opts(w: f64, h: f64, dpr: f64) -> RenderOptions {
    RenderOptions {
        case_id: "text-clipping-fixes".into(),
        viewport_width: w,
        viewport_height: h,
        device_pixel_ratio: dpr,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(base_dir().to_path_buf()),
    }
}

fn ahem_css() -> &'static str {
    "@font-face{font-family:Square;src:url(tests/corpus/assets/ahem.woff)}"
}

fn count_glyphs_in_frame(frame: &fl_engine::frame::Frame) -> usize {
    frame
        .commands
        .iter()
        .map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => glyphs.len(),
            _ => 0,
        })
        .sum()
}

fn has_ink_in_rect(
    pm: &tiny_skia::Pixmap,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    predicate: impl Fn([u8; 4]) -> bool,
) -> bool {
    let w = pm.width();
    let h = pm.height();
    for y in y0.min(h)..y1.min(h) {
        for x in x0.min(w)..x1.min(w) {
            let idx = ((y * w + x) * 4) as usize;
            let px = [
                pm.data()[idx],
                pm.data()[idx + 1],
                pm.data()[idx + 2],
                pm.data()[idx + 3],
            ];
            if predicate(px) {
                return true;
            }
        }
    }
    false
}

// =========================================================================
// Cluster A：分页、分栏、滚动与单轴溢出裁剪
// =========================================================================

#[test]
fn percentage_padding_pagination_drops_zero_lines() {
    let lines: String = (0..30).map(|_| "<p>AAAA</p>").collect();
    let html = format!(
        "<!doctype html><style>{} @page{{size:200px 200px;margin:0}} \
         body{{margin:0;font-family:Square;font-size:16px;line-height:1}} \
         .wrap{{padding-top:15%;padding-bottom:15%}} p{{margin:0}}</style>\
         <body><div class='wrap'>{lines}</div></body>",
        ahem_css()
    );
    let mut pages = render_host_pages(
        DomTree::parse_document(&html),
        base_dir(),
        &opts(200., 200., 1.),
        &Axes::default(),
        ResourceRoot::new(base_dir()),
        Pointers::NONE,
        &PageOptions::default(),
    )
    .unwrap();
    let page_boxes: Vec<fl_engine::fragments::Rect> =
        pages.paint.pages().iter().map(|p| p.page_box).collect();
    assert!(page_boxes.len() >= 2, "百分比内边距长文应正常分页");
    let (frame, _) = pages.paint.page_frame(0).unwrap();
    let mut total_glyphs = 0usize;
    for cmd in &frame.commands {
        if let Command::GlyphRun { glyphs, .. } = cmd {
            for g in glyphs {
                assert!(
                    page_boxes.iter().any(|b| {
                        g.x >= b.x - 1.
                            && g.x <= b.x + b.width + 1.
                            && g.y >= b.y
                            && g.y <= b.y + b.height + 1.
                    }),
                    "字形 ({}, {}) 落在所有页盒之外：{page_boxes:?}",
                    g.x,
                    g.y
                );
                total_glyphs += 1;
            }
        }
    }
    assert_eq!(
        total_glyphs,
        30 * 4,
        "分页不应因百分比 padding 丢失任何字形"
    );
}

#[test]
fn fixed_height_overflowing_container_splits_across_pages() {
    let lines: String = (0..25).map(|_| "<p>BBBB</p>").collect();
    let html = format!(
        "<!doctype html><style>{} @page{{size:200px 160px;margin:0}} \
         html,body{{margin:0;height:100%;font-family:Square;font-size:16px;line-height:1}} \
         p{{margin:0}}</style><body>{lines}</body>",
        ahem_css()
    );
    let paged = render_paged(
        &html,
        base_dir(),
        &opts(200., 160., 1.),
        &Axes::default(),
        &PageOptions::default(),
    )
    .unwrap();
    assert!(
        paged.pages.len() >= 2,
        "height:100% 且未裁剪溢出的容器应正常切分出多页，实得 {} 页",
        paged.pages.len()
    );
}

#[test]
fn page_anon_with_float_and_absolute_preserves_inline_pagination() {
    let text = "XXXX ".repeat(60);
    let html = format!(
        "<!doctype html><style>{} @page{{size:200px 160px;margin:0}} \
         body{{margin:0;font-family:Square;font-size:16px;line-height:1}}</style>\
         <body><div><span style='float:left;width:20px;height:20px'>F</span>\
         <span style='position:absolute;top:0;right:0'>A</span>{text}</div></body>",
        ahem_css()
    );
    let mut pages = render_host_pages(
        DomTree::parse_document(&html),
        base_dir(),
        &opts(200., 160., 1.),
        &Axes::default(),
        ResourceRoot::new(base_dir()),
        Pointers::NONE,
        &PageOptions::default(),
    )
    .unwrap();
    assert!(
        pages.paint.pages().len() >= 2,
        "含 float/absolute 兄弟的行内文本应正常分页"
    );
    let mut glyphs = 0usize;
    for i in 0..pages.paint.pages().len() {
        let (frame, _) = pages.paint.page_frame(i).unwrap();
        glyphs += count_glyphs_in_frame(frame);
    }
    assert!(glyphs >= 60 * 4, "所有正文字符应完整出现，实得 {glyphs}");
}

#[test]
fn single_axis_overflow_x_hidden_preserves_vertical_scroll_and_transformed_text() {
    let items: String = (0..40)
        .map(|_| "<p style='margin:0;height:30px;color:#c00'>AAAA</p>")
        .collect();
    let html = format!(
        "<!doctype html><style>{} html,body{{margin:0;overflow-x:hidden;font-family:Square;font-size:16px;line-height:1}} \
         .wrap{{overflow-x:hidden;overflow-y:visible}}</style>\
         <body><div class='wrap'>{items}</div></body>",
        ahem_css()
    );
    let host = render_host_frame(
        DomTree::parse_document(&html),
        base_dir(),
        &opts(240., 200., 1.),
        &Axes::default(),
    )
    .unwrap();
    let max_scroll_y = host.layout.script_geometry.viewport_scroll_range[1][1];
    assert!(
        max_scroll_y >= 1000.,
        "html/body overflow-x:hidden 不应截断纵向可滚范围：{max_scroll_y}"
    );
    // 验证单轴 overflow-x:hidden 的 Push 裁剪未把未裁剪的 Y 轴限制在首屏高度（200px）内。
    for cmd in &host.frame.commands {
        if let Command::Push {
            clip: Some(clip), ..
        } = cmd
        {
            assert!(
                clip.rect.y + clip.rect.height >= 1200.,
                "单轴 overflow-x:hidden 的裁剪框不应截断首屏以下正文：{:?}",
                clip.rect
            );
        }
    }

    // 经 CSS transform 上移进入视口的单轴裁剪容器内容同样不能被首屏视口截断。
    let transformed_html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:16px;line-height:1}}</style>\
         <body><div style='overflow-x:hidden;transform:translateY(-260px)'>\
         <div style='height:300px'></div><p style='margin:0;color:#080'>BBBB</p></div></body>",
        ahem_css()
    );
    let (_, fonts2, frame2) = render_frame(
        DomTree::parse(&transformed_html),
        base_dir(),
        &opts(200., 200., 1.),
        &Axes::default(),
    )
    .unwrap();
    let pm2 = fl_engine::rasterize(&frame2, &fonts2).unwrap();
    assert!(
        has_ink_in_rect(&pm2, 0, 20, 200, 120, |p| p[1] > 100 && p[0] < 50),
        "translateY 移入视口的单轴 overflow-x:hidden 容器正文必须可见"
    );
}

// =========================================================================
// Cluster B：行布局、断行、hanging-punctuation、kihon-hanmen、竖排与 Ruby
// =========================================================================

#[test]
fn nowrap_parent_allows_wrappable_inline_descendant() {
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:20px;line-height:1}}</style>\
         <body><div style='width:100px;white-space:nowrap'>\
         <span style='white-space:normal'>AAA BBB CCC DDD</span></div></body>",
        ahem_css()
    );
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(200., 200., 1.),
        &Axes::default(),
    )
    .unwrap();
    let mut ys: Vec<i32> = frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::GlyphRun { glyphs, .. } => glyphs.first().map(|g| g.y.round() as i32),
            _ => None,
        })
        .collect();
    ys.sort();
    ys.dedup();
    assert!(
        ys.len() >= 2,
        "white-space:nowrap 父块中的 white-space:normal 行内子元素必须正常折行：{ys:?}"
    );
}

#[test]
fn vertical_mixed_block_preserves_direct_text_nodes() {
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:16px;line-height:1}}</style>\
         <body><div style='writing-mode:vertical-rl;height:200px'>AAA<div>BBB</div>CCC</div></body>",
        ahem_css()
    );
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(240., 240., 1.),
        &Axes::default(),
    )
    .unwrap();
    let total = count_glyphs_in_frame(&frame);
    assert_eq!(
        total, 9,
        "竖排混排块中前后直接文本节点 AAA/CCC 不得被静默丢弃"
    );
}

#[test]
fn ruby_line_with_atomic_inline_paints_both_ruby_and_inline_block() {
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:20px;line-height:1.2}}</style>\
         <body><p style='margin:0'><ruby>AA<rt>bb</rt></ruby>\
         <span style='display:inline-block;width:24px;height:24px;background:#00f'></span>CC</p></body>",
        ahem_css()
    );
    let (_, fonts, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(240., 120., 1.),
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(
        count_glyphs_in_frame(&frame),
        6,
        "Ruby 基文、注音与后续文字都应绘制"
    );
    let pm = fl_engine::rasterize(&frame, &fonts).unwrap();
    assert!(
        has_ink_in_rect(&pm, 0, 0, 240, 120, |p| p[2] > 200 && p[0] < 50),
        "含 Ruby 的行内原子盒（inline-block）必须正常绘制"
    );
}

#[test]
fn kihon_hanmen_ruby_has_zero_top_or_bottom_clipping() {
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:20px;line-height:1.5;\
         line-grid:create kihon-hanmen;line-snap:baseline}} p{{margin:0}}</style>\
         <body><p><ruby>AA<rt>bb</rt></ruby></p><p><ruby>CC<rt>dd</rt></ruby></p></body>",
        ahem_css()
    );
    let (out, _, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(240., 200., 1.),
        &Axes::default(),
    )
    .unwrap();
    let mut min_y = f64::INFINITY;
    for cmd in &frame.commands {
        if let Command::GlyphRun {
            font_size, glyphs, ..
        } = cmd
        {
            for g in glyphs {
                // Ahem ascent 约 0.8em，顶边不得落到负坐标被裁掉。
                min_y = min_y.min(g.y - font_size * 0.8);
            }
        }
    }
    assert!(
        min_y >= -0.5,
        "首行基本版面 Ruby 顶边不得裁到容器外：min_y = {min_y}"
    );
    assert!(count_glyphs_in_frame(&frame) == 8);
    let _ = out;
}

#[test]
fn hanging_punctuation_does_not_overflow_viewport_or_trigger_spurious_ellipsis() {
    // 宽度恰容 4 个 20px 字（80px）+ 行末可悬挂标点，在 overflow:hidden + text-overflow:ellipsis 下
    // 既不应把标点挂出容器外被裁掉，也不应误触发省略号截断。
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:20px;line-height:1}}</style>\
         <body><div style='width:80px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;\
         hanging-punctuation:allow-end'>AAAA。</div></body>",
        ahem_css()
    );
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(80., 100., 1.),
        &Axes::default(),
    )
    .unwrap();
    // 紧贴裁剪边时（clearance = 0），不得把标点挂出 80px 右边界。
    for cmd in &frame.commands {
        if let Command::GlyphRun { glyphs, .. } = cmd {
            for g in glyphs {
                assert!(
                    g.x + g.x_advance <= 80.5,
                    "无可见余量时不得悬挂超出裁剪边缘：x={} adv={}",
                    g.x,
                    g.x_advance
                );
            }
        }
    }

    // 有左右内边距与外边距余量（未靠裁剪边）时，allow-end 悬挂标点不应在单行省略号模式下被误判溢出。
    let padded_html = format!(
        "<!doctype html><style>{} body{{margin:0;padding:0 30px;font-family:Square;font-size:20px;line-height:1}}</style>\
         <body><div style='width:80px;text-overflow:ellipsis;hanging-punctuation:allow-end'>AAAA。</div></body>",
        ahem_css()
    );
    let (_, _, padded_frame) = render_frame(
        DomTree::parse(&padded_html),
        base_dir(),
        &opts(200., 100., 1.),
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(
        count_glyphs_in_frame(&padded_frame),
        5,
        "悬挂标点有安全余量时应完整保留全部 5 个字形"
    );
}

// =========================================================================
// Cluster C：字体回退、脚本隔离、CSS BOM 与 XHTML CDATA
// =========================================================================

/// 构造最小合法 TrueType SFNT：glyph 0 为 .notdef，并按 `mappings` 写入 cmap format 4。
fn build_minimal_ttf(mappings: &[(u16, u16)], num_glyphs: u16) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm
    head[40..42].copy_from_slice(&800i16.to_be_bytes()); // xMax
    head[42..44].copy_from_slice(&800i16.to_be_bytes()); // yMax
    head[50..52].copy_from_slice(&1i16.to_be_bytes()); // indexToLocFormat = long

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes()); // ascender
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes()); // descender
    hhea[34..36].copy_from_slice(&num_glyphs.to_be_bytes());

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes()); // version 0.5 or 1.0
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp.resize(32, 0);
    maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());

    let mut hmtx = Vec::with_capacity(usize::from(num_glyphs) * 4);
    for _ in 0..num_glyphs {
        hmtx.extend_from_slice(&500u16.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
    }

    // cmap format 4：每个映射单独一段 + 结束段 0xFFFF。
    let mut sorted = mappings.to_vec();
    sorted.sort_by_key(|&(cp, _)| cp);
    let seg_count = (sorted.len() + 1) as u16;
    let seg_count_x2 = seg_count * 2;
    let mut sub = Vec::new();
    sub.extend_from_slice(&4u16.to_be_bytes());
    let len_pos = sub.len();
    sub.extend_from_slice(&0u16.to_be_bytes()); // length placeholder
    sub.extend_from_slice(&0u16.to_be_bytes()); // language
    sub.extend_from_slice(&seg_count_x2.to_be_bytes());
    sub.extend_from_slice(&2u16.to_be_bytes()); // searchRange
    sub.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
    sub.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
    for &(cp, _) in &sorted {
        sub.extend_from_slice(&cp.to_be_bytes());
    }
    sub.extend_from_slice(&0xFFFFu16.to_be_bytes());
    sub.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
    for &(cp, _) in &sorted {
        sub.extend_from_slice(&cp.to_be_bytes());
    }
    sub.extend_from_slice(&0xFFFFu16.to_be_bytes());
    for &(cp, gid) in &sorted {
        let delta = gid.wrapping_sub(cp) as i16;
        sub.extend_from_slice(&delta.to_be_bytes());
    }
    sub.extend_from_slice(&1i16.to_be_bytes());
    for _ in 0..seg_count {
        sub.extend_from_slice(&0u16.to_be_bytes());
    }
    let sub_len = sub.len() as u16;
    sub[len_pos..len_pos + 2].copy_from_slice(&sub_len.to_be_bytes());

    let mut cmap = Vec::new();
    cmap.extend_from_slice(&0u16.to_be_bytes());
    cmap.extend_from_slice(&1u16.to_be_bytes()); // 1 encoding record
    cmap.extend_from_slice(&3u16.to_be_bytes()); // Windows
    cmap.extend_from_slice(&1u16.to_be_bytes()); // Unicode BMP
    cmap.extend_from_slice(&12u32.to_be_bytes()); // offset
    cmap.extend_from_slice(&sub);

    let loca = vec![0u8; (usize::from(num_glyphs) + 1) * 4];
    let glyf = vec![0u8; 4];

    build_sfnt(vec![
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
    ])
}

fn build_sfnt(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = tables.len() as u16;
    let entry_selector = if n == 0 {
        0
    } else {
        15 - n.leading_zeros() as u16
    };
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = n * 16 - search_range;
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    for v in [n, search_range, entry_selector, range_shift] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        let sum = data.chunks(4).fold(0u32, |acc, c| {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            acc.wrapping_add(u32::from_be_bytes(w))
        });
        out.extend_from_slice(tag);
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}

#[test]
fn has_glyph_rejects_notdef_zero_and_multi_scalar_keeps_base_font() {
    // FontNotdef 在 cmap 中把 'A' 显式映射到 glyph 0（.notdef）；FontGood 把 'A' 和 'B' 映射到有效字形 1/2。
    let notdef_ttf = build_minimal_ttf(&[(b'A' as u16, 0)], 2);
    let good_ttf = build_minimal_ttf(&[(b'A' as u16, 1), (b'B' as u16, 2)], 3);
    let only_a_ttf = build_minimal_ttf(&[(b'A' as u16, 1)], 2);

    let mut fonts = FontRegistry::new();
    fonts.load_bytes("FontNotdef", notdef_ttf).unwrap();
    fonts.load_bytes("FontGood", good_ttf).unwrap();
    fonts.load_bytes("FontOnlyA", only_a_ttf).unwrap();

    assert!(
        !fonts.get("FontNotdef").unwrap().has_glyph('A'),
        "cmap 映射到 GlyphId(0) 不能视为有字形"
    );
    let stack = ["FontNotdef".to_owned(), "FontGood".to_owned()];
    assert_eq!(
        pick_font_for_cluster(&fonts, &stack, "A").unwrap().family,
        "FontGood",
        "GlyphId(0) 必须触发回退到下一个字体"
    );

    // 多标量簇 "B\u{20DD}"：FontOnlyA 不含 'B' 也不含 U+20DD；FontGood 含 'B' 但不含 U+20DD。
    // 必须选中包含基字 'B' 的 FontGood，而不是退回首字体 FontOnlyA 导致 'B' 变豆腐块。
    let stack2 = ["FontOnlyA".to_owned(), "FontGood".to_owned()];
    assert_eq!(
        pick_font_for_cluster(&fonts, &stack2, "B\u{20DD}")
            .unwrap()
            .family,
        "FontGood"
    );
}

#[test]
fn external_stylesheets_with_utf8_and_utf16_bom_load_first_font_face() {
    let dir: PathBuf = std::env::temp_dir().join(format!("fl_bom_css_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("ahem.woff"),
        include_bytes!("corpus/assets/ahem.woff"),
    )
    .unwrap();

    let rule = r#"@font-face{font-family:BomFont;src:url("ahem.woff")} p{color:#123456}"#;
    // UTF-8 BOM
    let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
    utf8_bom.extend_from_slice(rule.as_bytes());
    std::fs::write(dir.join("utf8.css"), utf8_bom).unwrap();
    // UTF-16 LE BOM
    let mut utf16_le = vec![0xFF, 0xFE];
    for u in rule.encode_utf16() {
        utf16_le.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(dir.join("utf16le.css"), utf16_le).unwrap();
    // UTF-16 BE BOM
    let mut utf16_be = vec![0xFE, 0xFF];
    for u in rule.encode_utf16() {
        utf16_be.extend_from_slice(&u.to_be_bytes());
    }
    std::fs::write(dir.join("utf16be.css"), utf16_be).unwrap();

    for file in ["utf8.css", "utf16le.css", "utf16be.css"] {
        let dom = DomTree::parse(&format!(r#"<link rel="stylesheet" href="{file}"><p>A</p>"#));
        let mut fonts = FontRegistry::new();
        load_document_styles(&dom, &dir, None, &mut fonts).unwrap();
        assert!(
            fonts.get("BomFont").is_some(),
            "{file} 带 BOM 时首条 @font-face 不得被丢弃"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn xhtml_long_header_comment_and_cdata_preserve_body_text_and_style() {
    let long_comment = format!("<!-- {} -->", "x".repeat(5000));
    let xhtml = format!(
        "{long_comment}<html xmlns=\"http://www.w3.org/1999/xhtml\">\
         <head><style>{} <![CDATA[ body {{ margin:0; font-family:Square; font-size:20px; }} p > span {{ color: rgb(255, 0, 0); }} ]]></style></head>\
         <body><div class=\"pb\"/><p><span><![CDATA[A<B&C]]></span></p></body></html>",
        ahem_css()
    );
    let dom = DomTree::parse(&xhtml);
    let all_text: String = dom
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            fl_engine::dom::NodeKind::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        all_text.contains("A<B&C"),
        "超 4KB 注释后的 XHTML CDATA 正文不得丢失，实得：{all_text:?}"
    );
    let (_, fonts, frame) =
        render_frame(dom, base_dir(), &opts(240., 100., 1.), &Axes::default()).unwrap();
    let pm = fl_engine::rasterize(&frame, &fonts).unwrap();
    assert!(
        has_ink_in_rect(&pm, 0, 0, 240, 100, |p| p[0] > 200
            && p[1] < 40
            && p[2] < 40),
        "XHTML <style> 中 CDATA 包裹的 CSS 规则必须生效"
    );
}

// =========================================================================
// Cluster D：纯位图字体空字形/粗斜/侧转/旋转与超 16383 px 画布
// =========================================================================

/// 构造最小纯 CBDT/CBLC 位图字体（无 glyf/CFF）：
/// - glyph 0: .notdef（无位图）
/// - glyph 1: ' '（空白字形，无位图）
/// - glyph 2: 'A'（16×16 纯红 PNG 位图，format 17）
fn build_pure_cbdt_png_font() -> Vec<u8> {
    let mut pm = tiny_skia::Pixmap::new(16, 16).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(220, 20, 20, 255));
    let png = pm.encode_png().unwrap();

    // head (无 glyf/loca，仅含 CBDT/CBLC)
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[40..42].copy_from_slice(&1000i16.to_be_bytes());
    head[42..44].copy_from_slice(&1000i16.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&3u16.to_be_bytes());

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&3u16.to_be_bytes());

    let mut hmtx = Vec::new();
    for adv in [500u16, 500, 1000] {
        hmtx.extend_from_slice(&adv.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
    }

    // cmap: ' ' (0x20) -> 1, 'A' (0x41) -> 2
    let mut cmap = Vec::new();
    cmap.extend_from_slice(&0u16.to_be_bytes());
    cmap.extend_from_slice(&1u16.to_be_bytes());
    cmap.extend_from_slice(&3u16.to_be_bytes());
    cmap.extend_from_slice(&1u16.to_be_bytes());
    cmap.extend_from_slice(&12u32.to_be_bytes());
    let mut sub = Vec::new();
    sub.extend_from_slice(&4u16.to_be_bytes());
    let lp = sub.len();
    sub.extend_from_slice(&0u16.to_be_bytes());
    sub.extend_from_slice(&0u16.to_be_bytes());
    sub.extend_from_slice(&6u16.to_be_bytes()); // segCountX2 = 3 * 2
    sub.extend_from_slice(&4u16.to_be_bytes());
    sub.extend_from_slice(&1u16.to_be_bytes());
    sub.extend_from_slice(&2u16.to_be_bytes());
    for end_cp in [0x0020u16, 0x0041, 0xFFFF] {
        sub.extend_from_slice(&end_cp.to_be_bytes());
    }
    sub.extend_from_slice(&0u16.to_be_bytes());
    for start_cp in [0x0020u16, 0x0041, 0xFFFF] {
        sub.extend_from_slice(&start_cp.to_be_bytes());
    }
    for delta in [
        1u16.wrapping_sub(0x0020) as i16,
        2u16.wrapping_sub(0x0041) as i16,
        1,
    ] {
        sub.extend_from_slice(&delta.to_be_bytes());
    }
    for _ in 0..3 {
        sub.extend_from_slice(&0u16.to_be_bytes());
    }
    let sl = sub.len() as u16;
    sub[lp..lp + 2].copy_from_slice(&sl.to_be_bytes());
    cmap.extend_from_slice(&sub);

    // CBDT v3.0: 4-byte header + glyph 2 (format 17: SmallGlyphMetrics 5 bytes + dataLen 4 bytes + PNG)
    let mut cbdt = Vec::new();
    cbdt.extend_from_slice(&0x0003_0000u32.to_be_bytes());
    let glyph_off = cbdt.len() as u32;
    cbdt.push(16); // height
    cbdt.push(16); // width
    cbdt.push(0); // bearingX
    cbdt.push(14); // bearingY
    cbdt.push(16); // advance
    cbdt.extend_from_slice(&(png.len() as u32).to_be_bytes());
    cbdt.extend_from_slice(&png);
    let glyph_end = cbdt.len() as u32;

    // CBLC v3.0: header(8) + 1 BitmapSize(48) + 1 IndexSubTableArray(8) + IndexSubTableFormat1(8 + 2*4 = 16)
    let mut cblc = Vec::new();
    cblc.extend_from_slice(&0x0003_0000u32.to_be_bytes()); // major 3, minor 0
    cblc.extend_from_slice(&1u32.to_be_bytes()); // numSizes = 1
    let idx_array_offset: u32 = 8 + 48;
    let idx_tables_size: u32 = 8 + 16;
    cblc.extend_from_slice(&idx_array_offset.to_be_bytes());
    cblc.extend_from_slice(&idx_tables_size.to_be_bytes());
    cblc.extend_from_slice(&1u32.to_be_bytes()); // numberOfIndexSubTables
    cblc.extend_from_slice(&0u32.to_be_bytes()); // colorRef
    cblc.extend_from_slice(&[0u8; 12]); // hori SbitLineMetrics
    cblc.extend_from_slice(&[0u8; 12]); // vert SbitLineMetrics
    cblc.extend_from_slice(&2u16.to_be_bytes()); // startGlyphIndex = 2
    cblc.extend_from_slice(&2u16.to_be_bytes()); // endGlyphIndex = 2
    cblc.push(16); // ppemX
    cblc.push(16); // ppemY
    cblc.push(32); // bitDepth = 32 (color PNG)
    cblc.push(1); // flags = horizontal
                  // IndexSubTableArray entry (8 bytes)
    cblc.extend_from_slice(&2u16.to_be_bytes()); // firstGlyphIndex
    cblc.extend_from_slice(&2u16.to_be_bytes()); // lastGlyphIndex
    cblc.extend_from_slice(&8u32.to_be_bytes()); // additionalOffsetToIndexSubtable
                                                 // IndexSubTableFormat1 (header 8 bytes + 2 u32 offsets)
    cblc.extend_from_slice(&1u16.to_be_bytes()); // indexFormat = 1
    cblc.extend_from_slice(&17u16.to_be_bytes()); // imageFormat = 17 (SmallGlyphMetrics + PNG)
    cblc.extend_from_slice(&glyph_off.to_be_bytes()); // imageDataOffset
    cblc.extend_from_slice(&0u32.to_be_bytes()); // sbitOffsets[0]
    cblc.extend_from_slice(&(glyph_end - glyph_off).to_be_bytes()); // sbitOffsets[1]

    build_sfnt(vec![
        (*b"CBDT", cbdt),
        (*b"CBLC", cblc),
        (*b"cmap", cmap),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"maxp", maxp),
    ])
}

#[test]
fn pure_bitmap_font_handles_empty_space_and_renders_under_bold_italic_sideways_and_transform() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let ttf_b64 = STANDARD.encode(build_pure_cbdt_png_font());
    let cases = [
        ("normal", "p{margin:20px}"),
        ("bold", "p{margin:20px;font-weight:700}"),
        ("italic", "p{margin:20px;font-style:italic}"),
        ("sideways-lr", "p{margin:20px;writing-mode:sideways-lr}"),
        ("rotated", "p{margin:20px;transform:rotate(25deg)}"),
    ];
    for (name, extra_css) in cases {
        let html = format!(
            "<!doctype html><style>\
             @font-face{{font-family:Bmp;src:url('data:font/ttf;base64,{ttf_b64}')}}\
             body{{margin:0;font-family:Bmp;font-size:24px;line-height:1}} {extra_css}\
             </style><body><p>A A</p></body>"
        );
        let (_, fonts, frame) = render_frame(
            DomTree::parse(&html),
            base_dir(),
            &opts(160., 160., 1.),
            &Axes::default(),
        )
        .unwrap();
        let pm = fl_engine::rasterize(&frame, &fonts)
            .unwrap_or_else(|e| panic!("纯位图字体 {name} 不应因空白字形中断绘制：{e}"));
        assert!(
            has_ink_in_rect(&pm, 0, 0, 160, 160, |p| p[0] > 150 && p[1] < 80),
            "纯位图字体在 {name} 状态下必须正常绘出像素"
        );
    }
}

#[test]
fn outline_text_and_rounded_clip_past_16383_device_px_remain_visible() {
    // 6000 CSS px @ DPR 3 = 18000 设备像素（远超 16383），合成斜体文字置于圆角裁剪容器内。
    let html = format!(
        "<!doctype html><style>{} body{{margin:0;font-family:Square;font-size:20px;line-height:1}}</style>\
         <body><div style='height:5800px'></div>\
         <div style='width:120px;height:60px;border-radius:8px;overflow:hidden;font-style:italic;color:#c00'>AAA</div></body>",
        ahem_css()
    );
    let (_, fonts, frame) = render_frame(
        DomTree::parse(&html),
        base_dir(),
        &opts(140., 6000., 3.),
        &Axes::default(),
    )
    .unwrap();
    let pm = fl_engine::rasterize(&frame, &fonts).unwrap();
    assert!(
        has_ink_in_rect(&pm, 0, 17350, 420, 17700, |p| p[0] > 150 && p[1] < 50),
        "超出 16383 设备像素处的圆角裁剪容器与斜体轮廓文字不得消失"
    );
}
