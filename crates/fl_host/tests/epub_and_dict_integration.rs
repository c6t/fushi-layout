use base64::{engine::general_purpose::STANDARD, Engine};
use fl_engine::dom::{DomTree, NodeKind};
use fl_engine::fonts::{FontRegistry, LoadedFont};
use fl_engine::images::Image;
use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider, Session, View,
};
use icu_properties::{maps, script, GeneralCategoryGroup as Group, Script};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path, sync::Arc};

/// 内存资源包，模拟 EPUB 3 与多格式离线词典的沙箱包读取与宿主后备字体挂载。
struct MemoryPackage {
    files: BTreeMap<String, Vec<u8>>,
    fallback: Vec<LoadedFont>,
}

impl MemoryPackage {
    fn new(fallback: Vec<LoadedFont>) -> Self {
        Self {
            files: BTreeMap::new(),
            fallback,
        }
    }

    fn with_str(mut self, key: &str, content: &str) -> Self {
        self.files
            .insert(key.to_owned(), content.as_bytes().to_vec());
        self
    }

    fn with_bytes(mut self, key: &str, bytes: Vec<u8>) -> Self {
        self.files.insert(key.to_owned(), bytes);
        self
    }
}

impl ResourceProvider for MemoryPackage {
    fn fallback_fonts(&self) -> &[LoadedFont] {
        &self.fallback
    }

    fn read(&self, _kind: ResourceKind, key: &str, max_bytes: u64) -> Option<Vec<u8>> {
        let data = self.files.get(key)?;
        (data.len() as u64 <= max_bytes).then(|| data.clone())
    }
}

/// 从仓库锁定字体目录加载指定后备字体；若本地未拉取 `conformance/fonts/files` 则返回 `None`。
fn load_fallback_fonts(names: &[&str]) -> Option<Vec<LoadedFont>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
    if !dir.exists() {
        return None;
    }
    let mut registry = FontRegistry::new();
    let mut loaded = Vec::with_capacity(names.len());
    for (idx, file) in names.iter().enumerate() {
        let path = dir.join(file);
        if !path.is_file() {
            return None;
        }
        let family = format!("host-fallback-{idx}");
        registry.load_file(&family, &path).ok()?;
        loaded.push(registry.get(&family)?.clone());
    }
    Some(loaded)
}

fn call(host: &mut Endpoint, request: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
}

fn version(reply: &Reply) -> Value {
    json!({
        "document": reply.metadata["document"],
        "revision": reply.metadata["revision"],
    })
}

fn view_settings(width: f64, height: f64, font_size: f64, writing_mode: &str) -> Value {
    json!({
        "width": width,
        "height": height,
        "dpr": 1.0,
        "font_size": font_size,
        "writing_mode": writing_mode,
        "theme": "light",
    })
}

/// 生成合法的纯色 PNG 字节（供 EPUB 封面位图测试使用，避免依赖外部临时文件）。
fn solid_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let html = format!(
        "<!doctype html><style>html,body{{margin:0;width:100%;height:100%;background:rgb({},{},{})}}</style><body></body>",
        rgb[0], rgb[1], rgb[2]
    );
    let mut session = Session::default();
    let view = View {
        width: f64::from(width),
        height: f64::from(height),
        ..View::default()
    };
    let ver = session
        .load_package(&html, Arc::new(MemoryPackage::new(Vec::new())), view)
        .unwrap();
    session.snapshot(ver).unwrap().png().unwrap()
}

/// 校验 PNG 魔数并解码为预乘 RGBA 像素缓冲。
fn decode_png_rgba(png: &[u8]) -> (u32, u32, Vec<u8>) {
    assert!(
        png.starts_with(b"\x89PNG\r\n\x1a\n"),
        "输出必须为合法 PNG 字节流"
    );
    let url = format!("data:image/png;base64,{}", STANDARD.encode(png));
    let image = Image::from_data_url(&url).expect("PNG 应可正常解码");
    let (pixmap, _) = image.pixels(1.0).expect("PNG 应可提取像素");
    (pixmap.width(), pixmap.height(), pixmap.data().to_vec())
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

fn assert_zero_css_diagnostics(reply: &Reply, context: &str, expect_scripts: bool) {
    let diag = &reply.metadata["diagnostics"];
    assert_eq!(
        diag["unknown_properties"], 0,
        "{context} 不应出现未知 CSS 属性：{diag}"
    );
    assert_eq!(
        diag["unsupported_values"], 0,
        "{context} 不应出现不支持 CSS 属性值：{diag}"
    );
    assert_eq!(
        diag["unknown_at_rules"], 0,
        "{context} 不应出现未知 @ 规则：{diag}"
    );
    assert_eq!(
        diag["rejected_selectors"], 0,
        "{context} 不应出现被拒绝选择器：{diag}"
    );
    assert_eq!(
        diag["resource_errors"], 0,
        "{context} 不应出现资源加载错误：{diag}"
    );
    assert_eq!(
        diag["permission_denied"], 0,
        "{context} 不应出现越权资源拒绝：{diag}"
    );
    assert_eq!(
        diag["static_fallback"], false,
        "{context} 不应触发静态回退：{diag}"
    );
    if expect_scripts {
        assert_eq!(
            diag["script_errors"], 0,
            "{context} 脚本执行不应报错：{diag}"
        );
    } else {
        assert!(
            diag["script_errors"].is_null(),
            "{context} 静态预检的 script_errors 应为 null：{diag}"
        );
    }
}

/// 与 `fl_host::endpoint::chapter::Index` 完全一致的静态章节学习单位统计。
fn count_study_units(html: &str) -> usize {
    fn unspaced(c: char) -> bool {
        if c.is_ascii() {
            return false;
        }
        let ext = script::script_with_extensions();
        [
            Script::Han,
            Script::Hiragana,
            Script::Katakana,
            Script::Hangul,
            Script::Bopomofo,
            Script::Yi,
            Script::Thai,
            Script::Lao,
            Script::Khmer,
            Script::Myanmar,
            Script::Tibetan,
        ]
        .iter()
        .any(|&s| ext.has_script(c as u32, s))
    }

    let dom = DomTree::parse_document_scripting(html, false).dom;
    let body = dom
        .document_element()
        .and_then(|id| {
            dom.node(id)
                .children
                .iter()
                .copied()
                .find(|&child| dom.tag_name(child) == Some("body"))
        })
        .expect("章节文档应包含 <body>");
    let mut stack = vec![body];
    let mut units = 0usize;
    while let Some(id) = stack.pop() {
        let node = dom.node(id);
        match &node.kind {
            NodeKind::Element { tag, .. } => {
                if matches!(
                    tag.as_str(),
                    "rt" | "rp"
                        | "rtc"
                        | "style"
                        | "script"
                        | "template"
                        | "noscript"
                        | "title"
                        | "noembed"
                        | "noframes"
                        | "datalist"
                ) || dom.attr(id, "data-fushi-chrome").is_some()
                {
                    continue;
                }
                stack.extend(node.children.iter().rev().copied());
            }
            NodeKind::Text(text) => {
                let mut in_word = false;
                for cp in text.chars() {
                    let gc = maps::general_category().get(cp);
                    if Group::Mark.contains(gc)
                        || matches!(cp, '\u{200c}' | '\u{200d}' | '\'' | '\u{2019}' | '\u{02bc}')
                    {
                        continue;
                    }
                    if Group::Letter.contains(gc) || Group::Number.contains(gc) {
                        let single = unspaced(cp);
                        if !in_word || single {
                            units += 1;
                            in_word = !single;
                        }
                    } else {
                        in_word = false;
                    }
                }
            }
            _ => {}
        }
    }
    units
}

fn center_point(page_reply: &Reply, which: &str) -> Value {
    let rect = &page_reply.metadata[which]["rect"];
    json!({
        "page": page_reply.metadata["page"],
        "x": rect["x"].as_f64().unwrap() + rect["width"].as_f64().unwrap() / 2.0,
        "y": rect["y"].as_f64().unwrap() + rect["height"].as_f64().unwrap() / 2.0,
    })
}

fn first_overlay_rect(reply: &Reply) -> &Value {
    reply.metadata["overlay"]
        .as_array()
        .expect("overlay 应为数组")
        .iter()
        .find_map(|cmd| cmd.get("rect"))
        .expect("overlay 应包含至少一个矩形绘制命令")
}

fn semantics_labels(reply: &Reply) -> Vec<String> {
    reply.metadata["semantics"]
        .as_array()
        .expect("semantics 应为数组")
        .iter()
        .filter_map(|e| e["label"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn epub3_japanese_vertical_book_cover_xhtml_anchors_and_native_pagination() {
    let Some(fonts) = load_fallback_fonts(&["NotoSansJP.ttf", "NotoSerif.ttf"]) else {
        return;
    };

    // 动态生成纯深红色 64x96 封面位图，并先验证源图像素合法。
    let cover_png = solid_png(64, 96, [210, 36, 48]);
    let (cw, ch, cover_rgba) = decode_png_rgba(&cover_png);
    assert_eq!((cw, ch), (64, 96));
    assert_eq!(pixel_at(&cover_rgba, cw, 32, 48), [210, 36, 48, 255]);

    let book_css = r#"
html {
  -epub-writing-mode: vertical-rl;
  -epub-line-break: strict;
  -epub-word-break: normal;
  -epub-ruby-position: over;
}
body {
  margin: 5% 4%;
  padding: 2%;
  line-height: 1.85;
  background: #ffffff;
  color: #111111;
}
h1, h2 {
  margin: 0 0 0 12px;
  font-weight: 700;
}
p {
  margin: 0;
  text-indent: 1em;
  -epub-text-combine-horizontal: digits 2;
}
.tcy {
  -epub-text-combine: horizontal;
}
.em-sesame {
  -webkit-text-emphasis-style: filled sesame;
}
.u-right {
  text-decoration: underline;
  -epub-text-underline-position: under right;
}
.fullwidth {
  text-transform: -epub-fullwidth;
}
"#;

    let cover_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="ja">
<head>
<meta charset="utf-8"/>
<title>Cover</title>
<style>
html, body { margin: 0; padding: 0; width: 100%; height: 100%; background: #ffffff; }
svg { display: block; }
</style>
</head>
<body>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100%" height="100%" viewBox="0 0 64 96" preserveAspectRatio="xMidYMid meet"><image width="64" height="96" xlink:href="../Images/cover.png"/></svg>
</body>
</html>"#;

    let ch01_xhtml = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="ja">
<head>
<meta charset="utf-8"/>
<title>第一章</title>
<link rel="stylesheet" href="../Styles/book.css"/>
</head>
<body>
<span id="mark"/>
<h1>第一節</h1>
<p>ある日の暮方の事である。<ruby>羅生門<rt>らしょうもん</rt></ruby>の下で、旅人が雨やみを待っていた。令和7年12月の夕方は冷え込みが厳しく、石段のあたりに深い影が落ちていた。</p>
<p>帳面には<span class="fullwidth">ab12</span>と記され、欄外には<span class="em-sesame">重要な覚書</span>と<span class="u-right">傍線の注記</span>が残されていた。古い時計の針は<span class="tcy">24</span>時を指している。</p>
<p>遠くの屋根瓦を打つ雨音は次第に静まり、雲の切れ間から淡い光が差し込んできた。石畳を歩く足音もやがて途絶え、通りには夜の気配だけが広がっていく。</p>
<p>軒先の灯火が風に揺れるたび、壁に映る影もゆっくりと形を変えた。旅人は衣の襟を合わせ、次の宿場までの道筋を静かに思い描いた。</p>
<a id="sec_empty"/>
<h2 id="sec2" style="break-before: page"><a id="anchor_empty" href="#should_not_leak"/>第二節</h2>
<p>第二節の本文は直前の自己閉じアンカー要素に吸収されず、通常の段落として描画される。夜明け前の静寂の中、川面に白い霧が低く立ち込めていた。</p>
<p>橋のたもとに立つ柳の枝がそよ風に揺れ、水面には細かな波紋が次々と広がった。朝の光が東の空を染め始めるころ、町にも少しずつ人の声が戻ってきた。</p>
<p>やがて市場の戸が開かれ、焼き立ての香ばしい匂いが通りいっぱいに満ちた。新しい一日の始まりを告げる鐘の音が、澄んだ空気の向こうまで響き渡った。</p>
</body>
</html>"##;

    let pkg = Arc::new(
        MemoryPackage::new(fonts)
            .with_bytes("OEBPS/Images/cover.png", cover_png)
            .with_str("OEBPS/Styles/book.css", book_css)
            .with_str("OEBPS/Text/cover.xhtml", cover_xhtml)
            .with_str("OEBPS/Text/ch01.xhtml", ch01_xhtml),
    );
    let mut host = Endpoint::package(pkg);

    // 1. 封面页：通过 entry 解析 ../Images/cover.png，校验零诊断错误与画面中心非白封面像素。
    let cover_reply = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/cover.xhtml",
            "html": cover_xhtml,
            "view": view_settings(240.0, 360.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&cover_reply, "日文 EPUB 3 封面页", false);
    let (rw, rh, rendered_cover) = decode_png_rgba(&cover_reply.png);
    assert_eq!((rw, rh), (240, 360));
    let center_px = pixel_at(&rendered_cover, rw, rw / 2, rh / 2);
    assert!(
        center_px[3] == 255 && center_px[0] > 180 && center_px[1] < 80 && center_px[2] < 80,
        "封面画布中心应绘制出深红色 cover.png 像素，实得 {center_px:?}"
    );

    // 2. 验证纯 xml:lang="ja"（无 lang 属性）与 XHTML 非 void 自闭合根元素解析生效。
    let lang_probe = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="ja">
<head><style>html,body{margin:0;width:100%;height:100%}body{background:rgb(200,0,0)}html:lang(ja) body{background:rgb(24,156,72)}</style></head>
<body/>
</html>"#;
    let probe_reply = call(
        &mut host,
        json!({
            "op": "load",
            "entry": "OEBPS/Text/lang_probe.xhtml",
            "html": lang_probe,
            "view": view_settings(40.0, 40.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    let (pw, ph, probe_rgba) = decode_png_rgba(&probe_reply.png);
    assert_eq!((pw, ph), (40, 40));
    assert_eq!(
        pixel_at(&probe_rgba, pw, 20, 20),
        [24, 156, 72, 255],
        "xml:lang=\"ja\" 必须命中 :lang(ja) 且自闭合 <body/> 正常成树"
    );

    // 3. 正文章节预检：全套 -epub-* / -webkit-* / 百分比 margin-padding 零诊断缺口。
    let preflight = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/ch01.xhtml",
            "html": ch01_xhtml,
            "view": view_settings(300.0, 320.0, 18.0, "vertical-rl"),
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&preflight, "日文直排 EPUB 3 正文预检", false);
    let (fw, fh, _) = decode_png_rgba(&preflight.png);
    assert_eq!((fw, fh), (300, 320));

    // 4. 原生分页、片段跳转 sec2、XHTML 自闭合 <a/> 防泄漏选区与重排锚点恢复。
    let units = count_study_units(ch01_xhtml);
    assert!(units > 100, "日文正文学习单位数量不足：{units}");
    let chapter_reply = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "OEBPS/Text/ch01.xhtml",
            "chapter": "epub/ch01",
            "units": units,
            "html": ch01_xhtml,
            "view": view_settings(300.0, 320.0, 18.0, "vertical-rl"),
        }),
    )
    .unwrap();
    let v0 = version(&chapter_reply);

    let p0 = call(
        &mut host,
        json!({
            "op": "native_page",
            "version": v0,
            "target": {"kind": "page", "index": 0},
        }),
    )
    .unwrap();
    let pages = p0.metadata["pages"].as_u64().unwrap() as usize;
    assert!(pages >= 2, "日文直排章节应跨多页排版，实得 {pages} 页");
    assert_eq!(p0.metadata["reverse"], true);
    assert_eq!(p0.metadata["ordered"], true);
    assert_eq!(p0.metadata["unplaced"], 0);

    let mut next_unit = 0u64;
    for idx in 0..pages {
        let p = call(
            &mut host,
            json!({
                "op": "native_page",
                "version": v0,
                "target": {"kind": "page", "index": idx},
            }),
        )
        .unwrap();
        assert_eq!(p.metadata["ordered"], true);
        assert_eq!(p.metadata["unplaced"], 0);
        let count = p.metadata["count"].as_u64().unwrap();
        if count > 0 {
            assert_eq!(p.metadata["first"]["unit"], next_unit);
            next_unit += count;
            assert_eq!(p.metadata["last"]["unit"], next_unit - 1);
        }
        decode_png_rgba(&p.png);
    }
    assert_eq!(next_unit as usize, units);

    // 精确定位到片段 sec2，并验证 <a id="anchor_empty" href="#should_not_leak"/> 未吞掉标题和后续段落。
    let sec2 = call(
        &mut host,
        json!({
            "op": "native_page",
            "version": v0,
            "target": {"kind": "fragment", "chapter": "epub/ch01", "fragment": "sec2"},
        }),
    )
    .unwrap();
    assert_eq!(sec2.metadata["landing"], "fragment");
    let sec2_page = sec2.metadata["page"].as_u64().unwrap() as usize;
    assert!(
        sec2_page >= 1,
        "sec2 应定位到后续分节页，实得第 {sec2_page} 页"
    );

    let sec2_semantics = sec2.metadata["semantics"].as_array().unwrap();
    assert!(
        sec2_semantics.iter().all(|e| e["role"] != "link"),
        "自闭合 <a/> 绝不应把标题或后续段落错误识别为 link：{sec2_semantics:?}"
    );
    assert!(
        sec2_semantics
            .iter()
            .any(|e| e["role"] == "heading" && e["label"].as_str().unwrap_or("").contains("第二節")),
        "sec2 页语义树应包含第二節标题：{sec2_semantics:?}"
    );
    assert!(
        sec2_semantics.iter().any(|e| {
            e["role"] == "text" && e["label"].as_str().unwrap_or("").contains("第二節の本文")
        }),
        "sec2 页语义树应包含后续正文段落：{sec2_semantics:?}"
    );

    let first_pt = center_point(&sec2, "first");
    let last_pt = center_point(&sec2, "last");
    let pick_heading = call(
        &mut host,
        json!({
            "op": "page_pick",
            "version": v0,
            "page": sec2_page,
            "origin": first_pt,
            "focus": null,
        }),
    )
    .unwrap();
    assert!(
        pick_heading.metadata["href"].is_null(),
        "命中第二節标题时 href 应为 None，证明 <a/> 已正确自闭合：{}",
        pick_heading.metadata
    );

    let pick_paragraph = call(
        &mut host,
        json!({
            "op": "page_pick",
            "version": v0,
            "page": sec2_page,
            "origin": last_pt,
            "focus": null,
        }),
    )
    .unwrap();
    assert!(
        pick_paragraph.metadata["href"].is_null(),
        "命中后续段落文字时 href 必须为 None，绝不能误带前驱空链接属性：{}",
        pick_paragraph.metadata
    );
    assert!(!pick_paragraph.metadata["selection"].is_null());
    let saved_anchor = pick_paragraph.metadata["anchor"].clone();
    assert_eq!(saved_anchor["chapter"], "epub/ch01");

    // 拖拽选区覆盖第二節至本页末字。
    let drag_pick = call(
        &mut host,
        json!({
            "op": "page_pick",
            "version": v0,
            "page": sec2_page,
            "origin": first_pt,
            "focus": last_pt,
        }),
    )
    .unwrap();
    let selected_text = drag_pick.metadata["selection"]["text"].as_str().unwrap();
    assert!(
        selected_text.contains("第二節"),
        "拖拽选区应包含第二節正文：{selected_text}"
    );
    assert!(!drag_pick.metadata["selection"]["rects"]
        .as_array()
        .unwrap()
        .is_empty());

    // 调整字号并启用基本版面与标点悬挂，重排后经 restore_anchor 与 native_page 精确找回学习单位。
    let mut reflow_view = view_settings(300.0, 320.0, 22.0, "vertical-rl");
    reflow_view["kihon_hanmen"] = json!(true);
    reflow_view["hanging_punctuation"] = json!(true);
    let reflowed = call(
        &mut host,
        json!({
            "op": "reflow",
            "version": v0,
            "view": reflow_view,
        }),
    )
    .unwrap();
    assert_eq!(reflowed.metadata["revision"], 1);
    let restored = call(
        &mut host,
        json!({
            "op": "restore_anchor",
            "version": version(&reflowed),
            "anchor": saved_anchor,
        }),
    )
    .unwrap();
    assert_eq!(restored.metadata["point"]["unit"], saved_anchor["unit"]);
    assert_eq!(restored.metadata["point"]["cp"], saved_anchor["cp"]);
    decode_png_rgba(&restored.png);

    let landed = call(
        &mut host,
        json!({
            "op": "native_page",
            "version": version(&restored),
            "target": {"kind": "anchor", "anchor": saved_anchor},
        }),
    )
    .unwrap();
    assert_eq!(landed.metadata["landing"], "exact");
    assert_eq!(landed.metadata["selected"]["unit"], saved_anchor["unit"]);
    assert_eq!(landed.metadata["ordered"], true);
    assert_eq!(landed.metadata["unplaced"], 0);
}

#[test]
fn epub3_chinese_and_multilingual_chapters_zero_css_gaps_and_monotonic_pages() {
    let Some(fonts) = load_fallback_fonts(&[
        "NotoSansSC.ttf",
        "NotoSansHK.ttf",
        "NotoNaskhArabic.ttf",
        "NotoSansThai.ttf",
        "NotoSansDevanagari.ttf",
        "NotoSerif.ttf",
    ]) else {
        return;
    };

    let zh_css = r#"
body {
  margin: 0;
  padding: 0;
  background: #ffffff;
  color: #1a1a1a;
  line-height: 1.8;
}
.article {
  text-align: justify;
  text-justify: inter-ideograph;
  margin: 10% auto;
  padding: 4% 6%;
  border-style: solid;
  border-width: 1px;
  border-color: #333333 #888888;
}
u {
  text-decoration: underline;
}
"#;

    let zh_vert_css = r#"
html {
  -epub-writing-mode: vertical-rl;
}
body {
  margin: 6% 4%;
  padding: 3% 4%;
  background: #ffffff;
  color: #1a1a1a;
  line-height: 1.9;
}
p {
  text-align: justify;
  text-justify: inter-ideograph;
  border-style: solid;
  border-width: 1px;
  border-color: #333333 #888888;
  padding: 4% 6%;
  margin: 4% 0;
}
u {
  text-decoration: underline;
}
"#;

    let multi_css = r#"
body {
  margin: 0;
  padding: 3%;
  background: #ffffff;
  color: #111111;
  line-height: 1.65;
}
.ar {
  text-align: justify;
  text-justify: kashida;
  margin: 3% 0;
  padding: 2% 4%;
}
.en {
  text-align: justify;
  -epub-hyphens: auto;
  -epub-text-align-last: center;
  margin: 3% 0;
  padding: 2% 4%;
}
.th, .hi {
  margin: 3% 0;
  padding: 2% 4%;
}
"#;

    let zh_hans_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh-Hans">
<head>
<meta charset="utf-8"/>
<title>中文简体章节</title>
<link rel="stylesheet" href="../Styles/zh.css"/>
</head>
<body>
<div class="article">
<p>太史公与兰台令史皆善叙事，<u>司馬遷</u><u>班固</u>并称史学双璧。山川风物、典章制度，尽录于竹帛之间！</p>
<p>甲，乙。丙、丁！古人读书讲究句读分明，标点宽度随版式制度自然收放，使整版文字疏朗均衡。</p>
</div>
</body>
</html>"#;

    let zh_hant_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh-Hant">
<head>
<meta charset="utf-8"/>
<title>中文繁體直排章節</title>
<link rel="stylesheet" href="../Styles/zh_vert.css"/>
</head>
<body>
<p>直排注音示範：<ruby>國<rt>ㄍㄨㄛˊ</rt></ruby><ruby>語<rt>ㄩˇ</rt></ruby>典籍之中，<u>司馬遷</u><u>班固</u>之文風最受後世推崇。句末停頓分明，行氣貫通！</p>
</body>
</html>"#;

    // 泰文示例避免使用 U+0E33（SARA AM）以与学习单位逐字素切分口径严格对齐。
    let multi_xhtml = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">
<head>
<meta charset="utf-8"/>
<title>Multilingual Chapter</title>
<link rel="stylesheet" href="../Styles/multi.css"/>
</head>
<body>
<p class="ar" dir="rtl" xml:lang="ar">السَّلَامُ عَلَيْكُمْ وَرَحْمَةُ اللَّهِ، هَذِهِ كُتُبٌ جَمِيلَةٌ فِي مَكْتَبَةِ الْمَدِينَةِ الْقَدِيمَةِ لِقِرَاءَةِ الْعُلُومِ وَالْأَدَبِ الْعَرَبِيِّ.</p>
<p class="ar" dir="rtl" xml:lang="ar">تَتَنَوَّعُ الْمَعَارِفُ بَيْنَ التَّارِيخِ وَالْفَلَكِ وَالْجُغْرَافِيَا فِي فُصُولٍ مُتَسَلْسِلَةٍ وَاضِحَةِ التَّنْسِيقِ.</p>
<p class="en" xml:lang="en">Internationalization and typographical hyphenation ensure comfortable multilingual reading across extraordinary documentation chapters and scholarly editions.</p>
<p class="en" xml:lang="en">Consistent pagination preserves every study unit without displacement even when paragraphs span multiple pages cleanly.</p>
<p class="th" xml:lang="th">ภาษาไทยมีระบบการเขียนที่งดงามและอ่านเข้าใจง่ายในหนังสืออิเล็กทรอนิกส์ยุคใหม่</p>
<p class="hi" xml:lang="hi">नमस्ते, भारतीय साहित्य और विज्ञान की पुस्तकें क्षत्रिय तथा विद्यार्थी सभी पाठकों के लिए उपयोगी हैं।</p>
</body>
</html>"#;

    let pkg = Arc::new(
        MemoryPackage::new(fonts)
            .with_str("OEBPS/Styles/zh.css", zh_css)
            .with_str("OEBPS/Styles/zh_vert.css", zh_vert_css)
            .with_str("OEBPS/Styles/multi.css", multi_css)
            .with_str("OEBPS/Text/zh_hans.xhtml", zh_hans_xhtml)
            .with_str("OEBPS/Text/zh_hant.xhtml", zh_hant_xhtml)
            .with_str("OEBPS/Text/multilingual.xhtml", multi_xhtml),
    );
    let mut host = Endpoint::package(pkg);

    // 1. 简体中文章节：测试 inter-ideograph、百分比 margin/padding、多值 border-color、专名号及标点制度切换。
    let mut zh_kaiming_view = view_settings(320.0, 360.0, 18.0, "horizontal-tb");
    zh_kaiming_view["punctuation_style"] = json!("kaiming");
    let zh_kaiming = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/zh_hans.xhtml",
            "html": zh_hans_xhtml,
            "view": zh_kaiming_view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&zh_kaiming, "简体中文开明制预检", false);
    decode_png_rgba(&zh_kaiming.png);

    let mut zh_fullwidth_view = view_settings(320.0, 360.0, 18.0, "horizontal-tb");
    zh_fullwidth_view["punctuation_style"] = json!("fullwidth");
    let zh_fullwidth = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/zh_hans.xhtml",
            "html": zh_hans_xhtml,
            "view": zh_fullwidth_view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&zh_fullwidth, "简体中文全角制预检", false);
    decode_png_rgba(&zh_fullwidth.png);
    assert_ne!(
        zh_kaiming.png, zh_fullwidth.png,
        "切换 punctuation_style（kaiming ↔ fullwidth）应产出不同的排版像素"
    );

    // 2. 繁体中文台湾直排注音章节：同样零 CSS 诊断缺口。
    for style in ["kaiming", "fullwidth"] {
        let mut hant_view = view_settings(320.0, 360.0, 18.0, "vertical-rl");
        hant_view["punctuation_style"] = json!(style);
        let hant_reply = call(
            &mut host,
            json!({
                "op": "load_resilient",
                "scripts": false,
                "entry": "OEBPS/Text/zh_hant.xhtml",
                "html": zh_hant_xhtml,
                "view": hant_view,
            }),
        )
        .unwrap();
        assert_zero_css_diagnostics(&hant_reply, &format!("繁体直排注音({style})"), false);
        decode_png_rgba(&hant_reply.png);
    }

    // 3. 多语种混合章节（阿拉伯语 Harakat+Kashida / 英语自动断字 / 泰语 / 天城文）：预检 + 分页 + 窗口 + 无损高亮。
    let multi_preflight = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/multilingual.xhtml",
            "html": multi_xhtml,
            "view": view_settings(280.0, 240.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&multi_preflight, "多语种混合章节预检", false);
    decode_png_rgba(&multi_preflight.png);

    let multi_units = count_study_units(multi_xhtml);
    assert!(
        multi_units > 60,
        "多语种章节学习单位数量不足：{multi_units}"
    );
    let multi_chapter = call(
        &mut host,
        json!({
            "op": "load_chapter",
            "entry": "OEBPS/Text/multilingual.xhtml",
            "chapter": "epub/multi",
            "units": multi_units,
            "html": multi_xhtml,
            "view": view_settings(280.0, 240.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    let mv = version(&multi_chapter);

    let first_page = call(
        &mut host,
        json!({
            "op": "native_page",
            "version": mv,
            "target": {"kind": "page", "index": 0},
        }),
    )
    .unwrap();
    let total_pages = first_page.metadata["pages"].as_u64().unwrap() as usize;
    assert!(
        total_pages >= 2,
        "多语种章节在 280x240 视口下应跨多页，实得 {total_pages} 页"
    );
    let mut placed = 0u64;
    for idx in 0..total_pages {
        let p = call(
            &mut host,
            json!({
                "op": "native_page",
                "version": mv,
                "target": {"kind": "page", "index": idx},
            }),
        )
        .unwrap();
        assert_eq!(p.metadata["unplaced"], 0);
        assert_eq!(p.metadata["ordered"], true);
        let count = p.metadata["count"].as_u64().unwrap();
        if count > 0 {
            assert_eq!(p.metadata["first"]["unit"], placed);
            placed += count;
            assert_eq!(p.metadata["last"]["unit"], placed - 1);
        }
        decode_png_rgba(&p.png);
    }
    assert_eq!(placed as usize, multi_units);

    let rw = call(
        &mut host,
        json!({
            "op": "reading_window",
            "version": mv,
            "visible": null,
        }),
    )
    .unwrap();
    assert_eq!(rw.metadata["total"], multi_units);
    assert_eq!(rw.metadata["read"], 0);
    assert!(rw.metadata["end"].as_u64().unwrap() > 0);
    assert!(!rw.metadata["point"].is_null());

    // 分别对首单位（阿拉伯语带音标词）与末单位（天城文词）执行无损高亮覆盖层，不改变底图帧。
    let pts = call(
        &mut host,
        json!({
            "op": "chapter_points",
            "version": mv,
            "offsets": [0, multi_units - 1],
        }),
    )
    .unwrap();
    for pt in pts.metadata["points"].as_array().unwrap() {
        let start = pt["start"].as_u64().unwrap();
        let end = pt["end"].as_u64().unwrap();
        let hl = call(
            &mut host,
            json!({
                "op": "highlight",
                "version": mv,
                "start": start,
                "end": end,
                "color": [255, 190, 0, 96],
            }),
        )
        .unwrap();
        assert!(hl.png.is_empty());
        assert_eq!(hl.metadata["matches"], 1);
        let rect = first_overlay_rect(&hl);
        assert!(rect["width"].as_f64().unwrap() > 0.0);
        assert!(rect["height"].as_f64().unwrap() > 0.0);
    }
    let after_hl_frame = call(&mut host, json!({"op": "frame", "version": mv})).unwrap();
    assert_eq!(
        after_hl_frame.png, multi_chapter.png,
        "无损覆盖层高亮不得改动已渲染正文帧"
    );

    // 验证四语种全文检索均可精确命中。
    for query in ["السَّلَامُ", "hyphenation", "ภาษาไทย", "क्षत्रिय"]
    {
        let found = call(
            &mut host,
            json!({"op": "search", "version": mv, "query": query}),
        )
        .unwrap();
        assert!(
            found.metadata["matches"].as_u64().unwrap() >= 1,
            "多语种检索应命中 {query}"
        );
    }
}

#[test]
fn dictionary_all_four_formats_mdx_yomitan_dsl_stardict_end_to_end() {
    let Some(fonts) = load_fallback_fonts(&["NotoSansJP.ttf", "NotoSerif.ttf"]) else {
        return;
    };

    let oald_css = r#"
body {
  margin: 0;
  padding: 0;
  font-size: 16px;
  line-height: 1.5;
  background: #ffffff;
  color: #1a1a1a;
}
.btn {
  display: block;
  width: 120px;
  height: 30px;
  margin: 0;
  padding: 0;
  background: #e8f0fe;
  color: #113366;
}
#entry-box {
  width: 200px;
  padding: 5%;
  margin: 2% 0;
  border: 0;
  background: #f5f7fa;
}
#inner-content {
  margin: 0;
  padding: 0;
}
#examples {
  margin: 4px 0;
  padding: 4px;
  border-style: solid;
  border-width: 1px;
  border-color: #336699 #99aabb;
}
#examples.collapsed {
  display: none;
}
"#;

    let mdx_html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<link rel="stylesheet" href="../styles/oald.css">
</head>
<body>
<div id="toggle-ex" class="btn">Toggle</div>
<div id="play-snd" class="btn">Audio</div>
<div id="jump-entry" class="btn">SeeAlso</div>
<div id="entry-box"><div id="inner-content">INNER_MARKER</div></div>
<div id="examples"><p>春の朝に桜が咲く。</p></div>
<p id="metrics"></p>
<script>
const box = document.getElementById('entry-box');
const inner = document.getElementById('inner-content');
const br = box.getBoundingClientRect();
const ir = inner.getBoundingClientRect();
document.getElementById('metrics').textContent =
  Math.round(br.width) + '|' + Math.round(ir.left) + '|' + Math.round(ir.width);
const ex = document.getElementById('examples');
document.getElementById('toggle-ex').onclick = () => {
  ex.classList.toggle('collapsed');
};
document.getElementById('play-snd').onclick = () => {
  new Audio('sound://audio/sakura.mp3').play();
};
document.getElementById('jump-entry').onclick = () => {
  location.href = 'entry://桜並木';
};
</script>
</body>
</html>"#;

    let yomitan_css = r#"
body {
  margin: 0;
  padding: 4%;
  font-size: 16px;
  line-height: 1.6;
  background: #ffffff;
  color: #111111;
}
.headword {
  margin: 0 0 8px 0;
  font-size: 22px;
}
.pitch-row {
  margin: 4px 0;
}
.freq-badge {
  display: inline-block;
  padding: 2px 8px;
  background: #2b6cb0;
  color: #ffffff;
  clip-path: inset(0px round 4px);
  text-shadow: 0px 1px 2px rgba(0, 0, 0, 0.35);
}
[data-sc-content="glossary"] {
  margin: 6px 0;
  padding: 4%;
  background: #f8fafc;
  border-style: solid;
  border-width: 1px;
  border-color: #cbd5e1 #94a3b8;
}
[data-sc-content="example-sentence"] {
  margin: 4px 0 0 12px;
  color: #334155;
}
.kana-full {
  text-transform: full-size-kana;
}
"#;

    let yomitan_html = r##"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<link rel="stylesheet" href="style.css">
</head>
<body>
<h2 class="headword"><ruby>図書館<rt>としょかん</rt></ruby></h2>
<div class="pitch-row">
  <svg xmlns="http://www.w3.org/2000/svg" width="72" height="24" viewBox="0 0 72 24">
    <path d="M 6 18 L 24 6 L 42 6 L 60 18" fill="none" stroke="#2255aa" stroke-width="2"/>
    <circle cx="6" cy="18" r="3" fill="#2255aa"/>
    <circle cx="24" cy="6" r="3" fill="#2255aa"/>
    <circle cx="42" cy="6" r="3" fill="#2255aa"/>
    <circle cx="60" cy="18" r="3" fill="#2255aa"/>
  </svg>
  <span class="freq-badge">頻度 #120</span>
</div>
<div data-sc-content="glossary">
  <p>本を収集して閲覧に供する施設。</p>
  <p data-sc-content="example-sentence">週末に図書館で資料を調べた。</p>
</div>
<p class="kana-normal">ちいさいっゃゅょ</p>
<p class="kana-full">ちいさいっゃゅょ</p>
</body>
</html>"##;

    let dsl_css = r#"
body {
  margin: 0;
  padding: 3%;
  font-size: 16px;
  line-height: 1.5;
  background: #ffffff;
  color: #111111;
}
.dsl-m1 { margin-left: 1em; }
.dsl-m2 { margin-left: 2em; }
.dsl-m3 { margin-left: 3em; }
table {
  table-layout: auto;
  border-collapse: separate;
  border-spacing: 2px;
  border-style: solid;
  border-width: 1px;
  border-color: blue yellow;
}
td, th {
  padding: 4px 6px;
  border-style: solid;
  border-width: 1px;
  border-color: blue yellow;
}
"#;

    let dsl_html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<link rel="stylesheet" href="style.css">
</head>
<body>
<div class="dsl-m1">M1_LEVEL primary definition</div>
<div class="dsl-m2">M2_LEVEL sub-sense explanation</div>
<div class="dsl-m3">M3_LEVEL nested usage note</div>
<table>
  <tr><th>Form</th><th>Gloss</th></tr>
  <tr><td>lexicon</td><td>structured dictionary entry</td></tr>
</table>
</body>
</html>"#;

    let stardict_html = r##"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
body { margin: 0; padding: 3%; font-size: 16px; line-height: 1.5; background: #ffffff; color: #111111; }
.plain { white-space: pre-wrap; margin: 4% 2%; padding: 2%; }
</style>
</head>
<body>
<p><font color="#0055aa" size="4">StarDict Headword</font></p>
<div class="plain">Line 1: definition
Line 2: example sentence
Line 3: etymology</div>
</body>
</html>"##;

    let pkg = Arc::new(
        MemoryPackage::new(fonts)
            .with_str("dict/styles/oald.css", oald_css)
            .with_str("dict/oald/entry.html", mdx_html)
            .with_str("dict/yomitan/style.css", yomitan_css)
            .with_str("dict/yomitan/entry.html", yomitan_html)
            .with_str("dict/dsl/style.css", dsl_css)
            .with_str("dict/dsl/entry.html", dsl_html)
            .with_str("dict/stardict/entry.html", stardict_html),
    );
    let mut host = Endpoint::interactive(pkg);

    // 1. MDX：相对样式解析、百分比 padding 的 JS 几何一致性、折叠例句、sound:// 与 entry:// 交互。
    let mut mdx_view = view_settings(400.0, 480.0, 16.0, "horizontal-tb");
    mdx_view["default_lang"] = json!("ja");
    mdx_view["harmonize_fonts"] = json!(true);
    let mdx = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": true,
            "entry": "dict/oald/entry.html",
            "html": mdx_html,
            "view": mdx_view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&mdx, "MDX 交互词典", true);
    let (mw, mh, _) = decode_png_rgba(&mdx.png);
    assert_eq!((mw, mh), (400, 480));

    let labels = semantics_labels(&mdx);
    assert!(
        labels.iter().any(|s| s == "240|20|200"),
        "JS getBoundingClientRect() 应测得 padding: 5% 容器宽 240px、内层左缘 20px、内宽 200px，实得 {labels:?}"
    );
    assert!(
        labels.iter().any(|s| s.contains("春の朝に桜が咲く。")),
        "初始状态应显示例句：{labels:?}"
    );

    let mdx_v0 = version(&mdx);
    let inner_search = call(
        &mut host,
        json!({"op": "search", "version": mdx_v0, "query": "INNER_MARKER"}),
    )
    .unwrap();
    assert_eq!(inner_search.metadata["matches"], 1);
    let inner_x = first_overlay_rect(&inner_search)["x"].as_f64().unwrap();
    assert!(
        (inner_x - 20.0).abs() < 0.5,
        "最终渲染帧中 INNER_MARKER 左缘应与 JS getBoundingClientRect().left（20px）一致，实得 {inner_x}"
    );

    // 点击折叠例句按钮。
    let toggled = call(
        &mut host,
        json!({"op": "activate", "version": mdx_v0, "x": 20.0, "y": 15.0}),
    )
    .unwrap();
    assert_ne!(toggled.png, mdx.png);
    let toggled_labels = semantics_labels(&toggled);
    assert!(
        toggled_labels
            .iter()
            .all(|s| !s.contains("春の朝に桜が咲く。")),
        "点击折叠按钮后例句应被隐藏：{toggled_labels:?}"
    );

    // 点击发音按钮触发 sound:// 宿主动作。
    let sound_reply = call(
        &mut host,
        json!({"op": "activate", "version": version(&toggled), "x": 20.0, "y": 45.0}),
    )
    .unwrap();
    assert_eq!(
        sound_reply.metadata["action"],
        json!({"kind": "sound", "target": "audio/sakura.mp3"})
    );

    // 点击跳词按钮触发 entry:// 宿主动作。
    let entry_reply = call(
        &mut host,
        json!({"op": "activate", "version": version(&sound_reply), "x": 20.0, "y": 75.0}),
    )
    .unwrap();
    assert_eq!(
        entry_reply.metadata["action"],
        json!({"kind": "entry", "target": "桜並木"})
    );

    // 2. Yomitan：[data-sc-content]、内联音调 <svg>、clip-path+text-shadow、<ruby>、full-size-kana、朗读不重读 <rt>。
    let mut yomi_view = view_settings(360.0, 420.0, 16.0, "horizontal-tb");
    yomi_view["default_lang"] = json!("ja");
    let yomi = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "dict/yomitan/entry.html",
            "html": yomitan_html,
            "view": yomi_view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&yomi, "Yomitan 词典", false);
    decode_png_rgba(&yomi.png);

    let yomi_labels = semantics_labels(&yomi);
    assert!(
        yomi_labels.iter().any(|s| s == "図書館"),
        "Yomitan 词头朗读节点应为基字「図書館」：{yomi_labels:?}"
    );
    assert!(
        yomi_labels.iter().all(|s| !s.contains("としょかん")),
        "Yomitan 语义朗读节点绝不得重复朗读 <rt> 注音：{yomi_labels:?}"
    );

    let yv = version(&yomi);
    let yomi_search = call(
        &mut host,
        json!({"op": "search", "version": yv, "query": "図書館"}),
    )
    .unwrap();
    assert_eq!(yomi_search.metadata["matches"], 2);
    let head_rect = first_overlay_rect(&yomi_search);
    let yomi_hit = call(
        &mut host,
        json!({
            "op": "hit",
            "version": yv,
            "x": head_rect["x"].as_f64().unwrap() + head_rect["width"].as_f64().unwrap() / 2.0,
            "y": head_rect["y"].as_f64().unwrap() + head_rect["height"].as_f64().unwrap() / 2.0,
        }),
    )
    .unwrap();
    assert_eq!(yomi_hit.metadata["matches"], 1);
    assert!(!yomi_hit.metadata["caret"].is_null());

    // 3. DSL：[m1]..[m3] 缩进层级、table-layout: auto、border-color 多值。
    let dsl = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "dict/dsl/entry.html",
            "html": dsl_html,
            "view": view_settings(360.0, 360.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&dsl, "DSL 词典", false);
    decode_png_rgba(&dsl.png);

    let dv = version(&dsl);
    let mut prev_x = -1.0f64;
    for marker in ["M1_LEVEL", "M2_LEVEL", "M3_LEVEL"] {
        let found = call(
            &mut host,
            json!({"op": "search", "version": dv, "query": marker}),
        )
        .unwrap();
        assert_eq!(found.metadata["matches"], 1);
        let x = first_overlay_rect(&found)["x"].as_f64().unwrap();
        assert!(
            x > prev_x + 8.0,
            "DSL 缩进层级 {marker} 左缘应严格递增：prev={prev_x}, cur={x}"
        );
        prev_x = x;
    }

    // 4. StarDict：旧式 <font color size> 与 white-space: pre-wrap 纯文本换行保留。
    let stardict = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "dict/stardict/entry.html",
            "html": stardict_html,
            "view": view_settings(360.0, 360.0, 16.0, "horizontal-tb"),
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&stardict, "StarDict 词典", false);
    decode_png_rgba(&stardict.png);

    let sv = version(&stardict);
    let mut prev_y = -1.0f64;
    for line in [
        "Line 1: definition",
        "Line 2: example sentence",
        "Line 3: etymology",
    ] {
        let found = call(
            &mut host,
            json!({"op": "search", "version": sv, "query": line}),
        )
        .unwrap();
        assert_eq!(found.metadata["matches"], 1);
        let y = first_overlay_rect(&found)["y"].as_f64().unwrap();
        assert!(
            y > prev_y + 8.0,
            "StarDict pre-wrap 行 {line} 应保留独立换行：prev_y={prev_y}, cur_y={y}"
        );
        prev_y = y;
    }
}

#[test]
fn package_entry_resolution_and_security_boundaries_on_load_and_load_resilient() {
    let pkg = Arc::new(
        MemoryPackage::new(Vec::new())
            .with_str(
                "OEBPS/Styles/theme.css",
                "html,body{margin:0;width:100%;height:100%;background:rgb(16,128,224)}",
            )
            .with_str(
                "Styles/root.css",
                "html,body{margin:0;width:100%;height:100%;background:rgb(40,180,90)}",
            ),
    );
    let nested_html =
        r#"<!doctype html><link rel="stylesheet" href="../Styles/theme.css"><body></body>"#;
    let nested_failing_script_html = r#"<!doctype html><link rel="stylesheet" href="../Styles/theme.css"><body><script>throw Error('boom')</script></body>"#;
    let root_html = r#"<!doctype html><link rel="stylesheet" href="Styles/root.css"><body></body>"#;
    let view = view_settings(48.0, 48.0, 16.0, "horizontal-tb");

    // 1. 包模式：嵌套 entry、顶层 entry 与省略 entry 的行为和向后兼容性。
    let mut host = Endpoint::interactive(pkg);
    let nested_load = call(
        &mut host,
        json!({
            "op": "load",
            "entry": "OEBPS/Text/page.xhtml",
            "html": nested_html,
            "view": view,
        }),
    )
    .unwrap();
    let (w, h, rgba) = decode_png_rgba(&nested_load.png);
    assert_eq!((w, h), (48, 48));
    assert_eq!(pixel_at(&rgba, w, 24, 24), [16, 128, 224, 255]);

    let nested_resilient = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "entry": "OEBPS/Text/page.xhtml",
            "html": nested_html,
            "view": view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&nested_resilient, "静态 load_resilient 相对 entry", false);
    assert_eq!(nested_resilient.png, nested_load.png);

    // 顶层文件名 entry 与省略 entry 均以包根解析相对资源。
    let top_entry = call(
        &mut host,
        json!({
            "op": "load",
            "entry": "content.xhtml",
            "html": root_html,
            "view": view,
        }),
    )
    .unwrap();
    let (_, _, top_rgba) = decode_png_rgba(&top_entry.png);
    assert_eq!(pixel_at(&top_rgba, 48, 24, 24), [40, 180, 90, 255]);

    let omitted_entry = call(
        &mut host,
        json!({
            "op": "load",
            "html": root_html,
            "view": view,
        }),
    )
    .unwrap();
    assert_eq!(omitted_entry.png, top_entry.png);

    // scripts: true 搭配 entry 在脚本异常回退静态渲染时，仍沿用 entry 父目录加载 ../Styles/theme.css。
    let fallback_reply = call(
        &mut host,
        json!({
            "op": "load_resilient",
            "scripts": true,
            "entry": "OEBPS/Text/page.xhtml",
            "html": nested_failing_script_html,
            "view": view,
        }),
    )
    .unwrap();
    assert_eq!(
        fallback_reply.metadata["diagnostics"]["static_fallback"],
        true
    );
    assert_eq!(fallback_reply.metadata["diagnostics"]["script_errors"], 1);
    assert_eq!(fallback_reply.metadata["diagnostics"]["resource_errors"], 0);
    assert_eq!(fallback_reply.png, nested_load.png);
    let current_ver = version(&fallback_reply);

    // 2. 同时传入 entry 与 frame_document 必须拒绝，且不破坏已有会话状态。
    for scripts in [false, true] {
        assert_eq!(
            call(
                &mut host,
                json!({
                    "op": "load_resilient",
                    "scripts": scripts,
                    "entry": "OEBPS/Text/page.xhtml",
                    "frame_document": "OEBPS/Text/page.xhtml",
                    "html": nested_html,
                    "view": view,
                }),
            )
            .err(),
            Some(Error::InvalidRequest)
        );
    }

    // 保留既有安全检查：scripts: false 不允许 frame_document 或 script_preloads。
    assert_eq!(
        call(
            &mut host,
            json!({
                "op": "load_resilient",
                "scripts": false,
                "frame_document": "OEBPS/Text/page.xhtml",
                "html": nested_html,
                "view": view,
            }),
        )
        .err(),
        Some(Error::InvalidRequest)
    );
    assert_eq!(
        call(
            &mut host,
            json!({
                "op": "load_resilient",
                "scripts": false,
                "script_preloads": ["app.js"],
                "html": nested_html,
                "view": view,
            }),
        )
        .err(),
        Some(Error::InvalidRequest)
    );

    // 3. 非法 entry 键在 load 与 load_resilient 上均返回 InvalidRequest，且不污染旧快照。
    for bad in [
        "",
        "/OEBPS/page.xhtml",
        "../escape.xhtml",
        "OEBPS/../page.xhtml",
        "OEBPS/./page.xhtml",
        "OEBPS//page.xhtml",
        "OEBPS/",
        "OEBPS\\page.xhtml",
        "OEBPS/page.xhtml?v=1",
        "OEBPS/page.xhtml#sec1",
        "file:///page.xhtml",
        "OEBPS/bad\0key.xhtml",
    ] {
        assert_eq!(
            call(
                &mut host,
                json!({
                    "op": "load",
                    "entry": bad,
                    "html": nested_html,
                    "view": view,
                }),
            )
            .err(),
            Some(Error::InvalidRequest),
            "load 应拒绝非法 entry：{bad:?}"
        );
        assert_eq!(
            call(
                &mut host,
                json!({
                    "op": "load_resilient",
                    "scripts": false,
                    "entry": bad,
                    "html": nested_html,
                    "view": view,
                }),
            )
            .err(),
            Some(Error::InvalidRequest),
            "load_resilient 应拒绝非法 entry：{bad:?}"
        );
    }
    assert_eq!(
        call(&mut host, json!({"op": "frame", "version": current_ver}))
            .unwrap()
            .png,
        fallback_reply.png
    );

    // 关闭后的端点对 load / load_resilient 均返回 Closed。
    call(&mut host, json!({"op": "close"})).unwrap();
    assert_eq!(
        call(
            &mut host,
            json!({
                "op": "load",
                "entry": "OEBPS/Text/page.xhtml",
                "html": nested_html,
                "view": view,
            }),
        )
        .err(),
        Some(Error::Closed)
    );
    assert_eq!(
        call(
            &mut host,
            json!({
                "op": "load_resilient",
                "scripts": false,
                "entry": "OEBPS/Text/page.xhtml",
                "html": nested_html,
                "view": view,
            }),
        )
        .err(),
        Some(Error::Closed)
    );

    // 4. 目录模式严禁传入 entry（包括顶层文件名），省略 entry 时保持原有兼容行为。
    let mut dir_host = Endpoint::new(Path::new(".")).unwrap();
    for entry in ["OEBPS/Text/page.xhtml", "content.xhtml"] {
        assert_eq!(
            call(
                &mut dir_host,
                json!({
                    "op": "load",
                    "entry": entry,
                    "html": "<!doctype html><body>ok</body>",
                    "view": view,
                }),
            )
            .err(),
            Some(Error::InvalidRequest)
        );
        assert_eq!(
            call(
                &mut dir_host,
                json!({
                    "op": "load_resilient",
                    "scripts": false,
                    "entry": entry,
                    "html": "<!doctype html><body>ok</body>",
                    "view": view,
                }),
            )
            .err(),
            Some(Error::InvalidRequest)
        );
    }
    let dir_ok = call(
        &mut dir_host,
        json!({
            "op": "load_resilient",
            "scripts": false,
            "html": "<!doctype html><body style='margin:0;background:rgb(12,34,56)'></body>",
            "view": view,
        }),
    )
    .unwrap();
    assert_zero_css_diagnostics(&dir_ok, "目录模式省略 entry", false);
}
