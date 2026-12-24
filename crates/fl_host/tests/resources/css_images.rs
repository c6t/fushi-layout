//! CSS 图片在外部声明、宿主包根与分页生成内容之间的来源与密度。
use super::{fs, Arc, Book, Kind, Session, View};

fn css_images(sheets: &[(&str, &str)], body: &str, dpr: f64) -> (Vec<String>, Vec<u8>) {
    let mut book = Book::default();
    for (key, sheet) in sheets {
        book.files.insert((*key).into(), sheet.as_bytes().to_vec());
    }
    for path in [
        "paint/low.svg",
        "paint/high.svg",
        "paint/border.svg",
        "paint/before.svg",
        "paint/after.svg",
        "paint/fallback.svg",
        "paint/imported.svg",
        "paint/list.svg",
        "inline.svg",
        "art.svg",
        "library/source.svg",
    ] {
        book.files.insert(path.into(), br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>"#.to_vec());
    }
    let book = Arc::new(book);
    let mut session = Session::default();
    let links = sheets
        .iter()
        .filter(|(k, _)| !k.contains("imported"))
        .map(|(k, _)| format!("<link rel=stylesheet href='{k}'>"))
        .collect::<String>();
    let html = format!("<!doctype html>{links}<style>body{{margin:0}}div,span{{display:block;width:40px;height:40px}}</style><body>{body}");
    let v = session
        .load_package(
            &html,
            book.clone(),
            View {
                width: 128.,
                height: 128.,
                dpr,
                ..View::default()
            },
        )
        .unwrap();
    let png = session.snapshot(v).unwrap().png().unwrap();
    let mut files = book
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| *k == Kind::Image)
        .map(|(_, v)| v.clone())
        .collect::<Vec<_>>();
    files.sort();
    files.dedup();
    (files, png)
}

#[test]
fn css_images_keep_the_consuming_rule_after_substitution_and_density_selection() {
    let sheets = [
        ("library/def.css",":root{--low:url(low.svg);--pack:image-set(var(--low) 1x,'high.svg' 2x);--edge:url(border.svg);--in:url(inline.svg);--layers:var(--pack),url(list.svg)}"),
        ("paint/main.css","div{background-image:var(--layers);border:8px solid;border-image:var(--edge) 2}span{background:var(--absent,var(--second,url(fallback.svg))) no-repeat}"),
    ];
    let body = "<div></div><span></span><b style='display:block;width:10px;height:10px;background:var(--in)'></b>";
    for dpr in [1., 1.5, 2., 3.] {
        let (keys, png) = css_images(&sheets, body, dpr);
        let chosen = if dpr == 1. {
            "paint/low.svg"
        } else {
            "paint/high.svg"
        };
        let mut expected = vec![
            "inline.svg",
            "paint/border.svg",
            "paint/fallback.svg",
            "paint/list.svg",
            chosen,
        ];
        expected.sort();
        assert_eq!(keys, expected, "{dpr}");
        let direct=css_images(&[("paint/main.css","div{background-image:image-set(url(low.svg) 1x,'high.svg' 2x),url(list.svg);border:8px solid;border-image:url(border.svg) 2}span{background:url(fallback.svg) no-repeat}")],&body.replace("var(--in)","url(inline.svg)"),dpr);
        assert_eq!(png, direct.1);
    }
}

#[test]
fn css_images_apply_to_pseudo_boxes_and_imports_without_loading_losers() {
    let sheets=[
        ("library/def.css","@import '../paint/imported.css';:root{--photo:url(before.svg)}div::after{content:'';background:url(loser.svg)}"),
        ("paint/imported.css","section{background:url(imported.svg)}"),
        ("paint/main.css","div::before,div::after{display:block;content:'';width:12px;height:10px}div::before{background-image:var(--photo)}div::after{background:url(after.svg)}"),
    ];
    let body = "<div></div><section style='width:10px;height:10px'></section>";
    let (calls, paint) = css_images(&sheets, body, 1.);
    assert_eq!(
        calls,
        ["paint/after.svg", "paint/before.svg", "paint/imported.svg"]
    );
    let without = css_images(&sheets[..2], body, 1.).1;
    assert_ne!(paint, without);
}

#[test]
fn css_images_inheritance_preserves_source_and_internal_addresses_are_not_css() {
    let sheets=[
        ("library/def.css",".absent{background:url(source.svg)}div{background-image:url(source.svg);border-image-source:url(source.svg)}"),
        ("paint/main.css","span{background-image:inherit;border-image-source:inherit}aside{background:url(fl-image:0)}")
    ];
    let calls = css_images(&sheets, "<div><span></span></div><aside></aside>", 1.).0;
    assert_eq!(calls, ["library/source.svg"]);
    let private = css_images(&sheets, "<aside></aside>", 1.).0;
    assert!(private.is_empty(), "{private:?}");
    let replaced = css_images(
        &[
            ("library/def.css", "div{background-image:url(source.svg)}"),
            ("paint/main.css", "div{background-image:invalid-value}"),
        ],
        "<div></div>",
        1.,
    )
    .0;
    assert_eq!(replaced, ["library/source.svg"]);
}

#[test]
fn css_images_follow_generated_content_counters_inherited_markers_and_floats() {
    let rules = r#"
        body{counter-reset:n}
        div::before{content:counter(n) url(before.svg)}
        div::after{content:image-set('low.svg' 1x,url(high.svg) 2x)}
        ol{list-style-image:url(list.svg)}
        .own::marker{content:url(after.svg)}
        span{float:left;shape-outside:url(imported.svg)}
    "#;
    let body = "<div></div><span></span><ol><li>A<li class=own>B</ol>";
    for (dpr, selected) in [(1., "paint/low.svg"), (2., "paint/high.svg")] {
        let (keys, paint) = css_images(&[("paint/main.css", rules)], body, dpr);
        let mut targets = vec![
            "paint/after.svg",
            "paint/before.svg",
            "paint/list.svg",
            "paint/imported.svg",
            selected,
        ];
        targets.sort();
        assert_eq!(keys, targets);
        let single = rules.replace("image-set('low.svg' 1x,url(high.svg) 2x)", "url(low.svg)");
        let one = css_images(&[("paint/main.css", &single)], body, dpr).1;
        assert_eq!(paint == one, dpr == 1.);
    }
}

#[test]
fn css_images_reject_missing_or_outside_generated_resources_without_document_retry() {
    let rules = r#"
        div::before{content:url(art.svg) url(../../art.svg)}
        div::after{content:url(https://example.invalid/art.svg)}
        ol{list-style:inside url(list.svg)}
        li::marker{content:'x'}
    "#;
    let (keys, _) = css_images(
        &[("paint/page.css", rules)],
        "<div></div><ol><li>ok</ol>",
        1.,
    );
    assert_eq!(keys, ["paint/art.svg"]);
}

fn swatch(color: &str) -> Vec<u8> {
    let mut session = Session::default();
    let view = View {
        width: 16.,
        height: 12.,
        dpr: 1.,
        ..View::default()
    };
    let version = session
        .load_package(
            &format!("<!doctype html><style>body{{background:{color}}}</style>"),
            Arc::new(Book::default()),
            view,
        )
        .unwrap();
    session.snapshot(version).unwrap().png().unwrap()
}

#[test]
fn css_images_nested_sheet_has_same_files_and_pixels_on_disk_and_in_a_book() {
    let html = r#"<!doctype html><link rel=stylesheet href="css/start.css"><body><div>A</div><span></span>"#;
    let mut book = Book::default();
    let sheet = r#"
        @font-face{font-family:Fn;src:url(letters\20 A.woff)}
        body{margin:0;font:14px Fn}
        div::before{content:image-set("red\20 square.png" 1x,url(blue\ square.png) 2x)}
        span{display:block;width:40px;height:24px;background:url(icon\)a.png) no-repeat}
    "#;
    book.files.insert(
        "css/start.css".into(),
        br#"@import 'sub/new\20 sheet.css';"#.to_vec(),
    );
    book.files
        .insert("css/sub/new sheet.css".into(), sheet.as_bytes().to_vec());
    book.files.insert(
        "css/sub/letters A.woff".into(),
        include_bytes!("../../../fl_engine/tests/corpus/assets/ahem.woff").to_vec(),
    );
    for (file, color) in [
        ("red square.png", "red"),
        ("blue square.png", "blue"),
        ("icon)a.png", "green"),
    ] {
        book.files.insert(format!("css/sub/{file}"), swatch(color));
    }
    let dir = std::env::temp_dir().join(format!("fl-images-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (key, data) in &book.files {
        let path = dir.join(key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let book = Arc::new(book);
    let mut disk = Session::default();
    let mut package = Session::default();
    let mut view = View {
        width: 94.,
        height: 58.,
        dpr: 1.,
        ..View::default()
    };
    let mut a = disk.load(html, &dir, view.clone()).unwrap();
    let mut b = package
        .load_package(html, book.clone(), view.clone())
        .unwrap();
    let mut observed = Vec::new();
    for dpr in [1., 2., 1.] {
        if view.dpr != dpr {
            view.dpr = dpr;
            a = disk.reflow(a, view.clone()).unwrap();
            b = package.reflow(b, view.clone()).unwrap();
        }
        let direct = disk.snapshot(a).unwrap();
        let bundled = package.snapshot(b).unwrap();
        assert_eq!(direct.frame, bundled.frame);
        assert_eq!(direct.png().unwrap(), bundled.png().unwrap());
        let files = std::mem::take(&mut *book.calls.lock().unwrap());
        observed.push((files, bundled.png().unwrap()));
    }
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(observed[0].1, observed[2].1);
    assert!(observed[0]
        .0
        .contains(&(Kind::Font, "css/sub/letters A.woff".into())));
    for ((files, _), pick) in observed.iter().zip(["red", "blue", "red"]) {
        let mut images = files
            .iter()
            .filter(|(kind, _)| *kind == Kind::Image)
            .map(|(_, key)| key.clone())
            .collect::<Vec<_>>();
        images.sort();
        images.dedup();
        let mut wanted = vec![
            format!("css/sub/{pick} square.png"),
            "css/sub/icon)a.png".into(),
        ];
        wanted.sort();
        assert_eq!(images, wanted, "{files:?}");
    }
}

#[test]
fn css_images_margin_boxes_keep_page_counters_and_per_property_stylesheet_urls() {
    use fl_engine::{
        dom::DomTree,
        local_resource::ResourceRoot,
        paged::PageOptions,
        pipeline::{render_host_pages, Axes},
        style::{MatrixInjection, Pointers},
        RenderOptions,
    };
    let mut book = Book::default();
    for (name, css) in [
        (
            "skin/layout.css",
            r#"
            @font-face{font-family:Square;src:url(numbers.woff)}
            @page {size:200px 160px; margin:36px 8px; font-size:10px; line-height:10px; font-family:Square; --paper:url(tile.png);
                @top-center { width:90px; background:var(--paper); content:url(loser.png) }
            }
            p{break-before:page}
        "#,
        ),
        (
            "title/logo.css",
            r#"
            @page { @top-center { --badge:image-set('lo.png' 1x,url(hi.png) 2x);
                content:counter(page,upper-roman) var(--badge) "/" counter(pages);
            }}
        "#,
        ),
    ] {
        book.files.insert(name.into(), css.as_bytes().to_vec());
    }
    // 只依赖仓库自带的 Ahem。罗马数字 I、II 的方块数不同，可直接核对页码墨迹。
    book.files.insert(
        "skin/numbers.woff".into(),
        include_bytes!("../../../fl_engine/tests/corpus/assets/ahem.woff").to_vec(),
    );
    for (file, color) in [("skin/tile.png", "blue"), ("title/hi.png", "red")] {
        book.files.insert(file.into(), swatch(color));
    }
    let html="<!doctype html><link rel=stylesheet href=skin/layout.css><link rel=stylesheet href=title/logo.css><body>First<p>Next</p>";
    let book = Arc::new(book);
    let opts = RenderOptions {
        case_id: "page-resources".into(),
        viewport_width: 200.,
        viewport_height: 160.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: None,
    };
    let mut result = render_host_pages(
        DomTree::parse_document(html),
        std::path::Path::new(""),
        &opts,
        &Axes::default(),
        ResourceRoot::package(book.clone()),
        Pointers::NONE,
        &PageOptions::default(),
    )
    .unwrap();
    assert_eq!(result.paint.pages().len(), 2);
    let mut images = book
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(kind, _)| *kind == Kind::Image)
        .map(|(_, k)| k.clone())
        .collect::<Vec<_>>();
    images.sort();
    assert_eq!(
        images,
        [
            "skin/tile.png",
            "skin/tile.png",
            "title/hi.png",
            "title/hi.png"
        ]
    );
    let mut headers = Vec::new();
    for index in 0..2 {
        let (frame, fonts) = result.paint.page_frame(index).unwrap();
        let pixels = fl_engine::rasterize(frame, fonts).unwrap();
        let header = &pixels.data()[..pixels.width() as usize * 72 * 4];
        assert!(header.chunks_exact(4).any(|p| p == [0, 0, 255, 255]));
        assert_eq!(
            header
                .chunks_exact(4)
                .filter(|p| *p == [255, 0, 0, 255])
                .count(),
            16 * 12
        );
        let ink = header
            .chunks_exact(4)
            .filter(|p| *p == [0, 0, 0, 255])
            .count();
        assert_eq!(ink, (3 + index) * 20 * 20);
        headers.push(header.to_vec());
    }
    assert!(headers[0] != headers[1], "页码必须随页号变化");
}

#[test]
fn css_images_filter_types_and_duplicate_resolutions_before_picking_a_layer() {
    let rules = r#"
        div{background-image:image-set(
            'unused.svg' type("image/unsupported") 1x, url(low.svg) 96dpi,
            url(loser.svg) 1x, "high.svg" type("image/svg+xml") 2x, "duplicate.svg" 192dpi)}
        span{background-image:image-set(url(list.svg) 1x, linear-gradient(lime,lime) 2x)}
    "#;
    let body = "<div></div><span></span>";
    for dpr in [1., 1.25, 3.] {
        let (files, png) = css_images(&[("paint/shade.css", rules)], body, dpr);
        let exact = if dpr == 1. {
            assert_eq!(files, ["paint/list.svg", "paint/low.svg"]);
            "div{background-image:url(low.svg)}span{background-image:url(list.svg)}"
        } else {
            assert_eq!(files, ["paint/high.svg"]);
            "div{background-image:image-set(url(high.svg) 2x)}span{background-image:linear-gradient(lime,lime)}"
        };
        let reference = css_images(&[("paint/shade.css", exact)], body, dpr);
        assert!(png == reference.1, "错误的取图或绘制密度 {dpr}");
    }
}

#[test]
fn css_images_invalid_layer_does_not_apply_the_final_color_or_erase_prior_images() {
    // CSS Syntax 3 §4.3.6、CSS Backgrounds 3 §2.10。一个 bad-url-token 使整条简写无效。
    let baseline = "div{background:url(before.svg) no-repeat #456; border:5px solid; border-image:url(border.svg) 2}";
    let svg = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12'%3E%3Crect width='12' height='12' fill='green'/%3E%3C/svg%3E";
    let html = "<div></div>";
    let render = |css: &str| css_images(&[("paint/main.css", css)], html, 1.);
    let (keys, old) = render(baseline);
    assert_eq!(keys, ["paint/before.svg", "paint/border.svg"]);
    for invalid in [
        format!("background:url({svg}) space, url(after.svg) center red"),
        format!("background-image:url({svg}), url(after.svg)"),
        format!("border-image:url({svg}) 2"),
        "background:image-set(url(after.svg) 1x 2x) lime".to_owned(),
        "background:url(after.svg) 0 0 / / cover lime".to_owned(),
        "background:radial-gradient(circle, red, blue) round / 22px 22px lime".to_owned(),
    ] {
        let (files, pixels) = render(&format!("{baseline}div{{{invalid}}}"));
        assert_eq!(files, keys, "{invalid}");
        assert!(pixels == old, "简写不能只应用其中的颜色或一层");
    }
    let quoted =
        format!(r#"{baseline}div{{background:url("{svg}") space, url(after.svg) center red}}"#);
    let (files, pixels) = render(&quoted);
    assert_eq!(files, ["paint/after.svg", "paint/border.svg"]);
    assert!(pixels != old);
}
#[test]
fn css_images_container_queries_use_generated_sibling_intrinsic_sizes() {
    // CSS Containment 3 §5。兄弟的替换元素占用空间之后，才知道查询容器的内容盒宽度。
    let html = "<main><section></section><article><aside></aside></article></main>";
    let render = |content: &str, threshold: u32| {
        let css=format!("main{{display:flex;width:100px}}section{{flex:none}}section::before{{content:{content}}}article{{flex:1;container-type:inline-size;min-width:0}}aside{{height:34px;background:blue}}@container (max-width:{threshold}px){{aside{{background:url(after.svg) lime}}}}");
        css_images(&[("paint/main.css", &css)], html, 1.)
    };
    for (content, width) in [("url(before.svg)", 10), ("image-set('before.svg' 2x)", 5)] {
        for threshold in [100 - width - 1, 100 - width] {
            let (keys, png) = render(content, threshold);
            if threshold == 100 - width {
                assert_eq!(
                    keys,
                    ["paint/after.svg", "paint/before.svg"],
                    "{content}, {threshold}"
                );
            } else {
                assert_eq!(keys, ["paint/before.svg"], "{content}, {threshold}");
            }
            assert_eq!(
                png,
                render(content, if threshold == 100 - width { 100 } else { 0 }).1
            );
        }
    }
}
#[test]
fn css_images_queries_share_layout_reads_but_skip_transient_paint() {
    let css = r#"
      main{display:flex;width:100px}
      section{flex:none}
      section::before{content:url(before.svg)}
      section::after{content:url(unavailable.png)}
      article{flex:1;container-type:inline-size;min-width:0}
      aside{height:34px;background:url(initial.svg)}
      @container (max-width:90px){aside{background:url(after.svg)}}
    "#;
    let mut book = Book::default();
    book.files
        .insert("images/theme.css".into(), css.as_bytes().to_vec());
    for name in ["before.svg", "after.svg"] {
        book.files.insert(format!("images/{name}"),br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>"#.to_vec());
    }
    let book = Arc::new(book);
    Session::default().load_package(
      "<!doctype html><link rel=stylesheet href=images/theme.css><main><section></section><article><aside></aside></article></main>",
      book.clone(), View::default()
    ).unwrap();
    let mut files: Vec<_> = book
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(kind, _)| *kind == Kind::Image)
        .map(|(_, name)| name.clone())
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "images/after.svg",
            "images/before.svg",
            "images/unavailable.png"
        ]
    );
}

#[test]
fn css_images_generated_gradients_use_the_pseudo_box_and_only_the_chosen_resource() {
    let body = "<div></div>";
    for dpr in [1., 2.] {
        let render = |value: &str| {
            css_images(
                &[(
                    "paint/main.css",
                    &format!(r#"div::before{{display:block;width:32px;height:16px;{value}}}"#),
                )],
                body,
                dpr,
            )
        };
        let gradient = render("content:linear-gradient(red,blue) / '色板'");
        let background = render(r#"content:"";background:linear-gradient(red,blue)"#);
        assert!(gradient.0.is_empty());
        assert!(gradient.1 == background.1, "渐变应当铺满伪元素 {dpr}");
        assert!(gradient.1 != render("content:none").1);
        let selected = render("content:image-set(url(low.svg) 1x,linear-gradient(red,blue) 2x)");
        if dpr == 1. {
            assert_eq!(selected.0, ["paint/low.svg"]);
            assert!(selected.1 == render("content:url(low.svg)").1);
        } else {
            assert!(selected.0.is_empty());
            assert!(selected.1 == gradient.1);
        }
        let invalid = render("content:url(before.svg);content:url(after.svg) / url(high.svg)");
        assert_eq!(invalid.0, ["paint/before.svg"]);
    }
}

#[test]
fn css_images_marker_gradients_use_the_marker_slot_and_correct_density() {
    let body = "<ul><li>x</li></ul>";
    for dpr in [1., 2.] {
        let render = |css: &str| {
            css_images(&[("paint/main.css",&format!("ul{{margin:0;padding-inline-start:23px}}li{{font-size:24px;line-height:32px}}{css}"))],body,dpr)
        };
        let gradient = render("li{list-style-image:linear-gradient(red,blue)}");
        let custom = render(
            "li{list-style-image:url(list.svg)}li::marker{content:linear-gradient(red,blue)}",
        );
        let shorthand = render("li{list-style:outside linear-gradient(red,blue)}");
        assert!(gradient.0.is_empty() && custom.0.is_empty());
        // CSS Lists 3 §3.2。默认图片后有间隙，作者的 content 不追加默认分隔符。
        assert!(gradient.1 == shorthand.1);
        assert!(custom.1 == render("li::marker{content:linear-gradient(red,blue)}").1);
        assert!(custom.1 != gradient.1);
        assert!(custom.1 != render("li{list-style:none}").1);
        let chosen =
            render("li::marker{content:image-set(url(high.svg) 2x,linear-gradient(red,blue) 1x)}");
        if dpr == 1. {
            assert!(chosen.0.is_empty() && chosen.1 == custom.1);
        } else {
            assert_eq!(chosen.0, ["paint/high.svg"]);
            assert!(chosen.1 == render("li::marker{content:image-set(url(high.svg) 2x)}").1);
            assert!(chosen.1 != render("li{list-style-image:image-set(url(high.svg) 2x)}").1);
        }
    }
}
