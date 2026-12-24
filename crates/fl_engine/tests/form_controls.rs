//! 表单控件的尺寸、基线与绘制：列表框、多字段日期时间、color / file / number、
//! 块级控件的 fit-content 宽度、滚动容器的行内块基线与不确定进度条。
//! 字体用 Ahem（每个字形 1em 见方，上伸 0.8em、下伸 0.2em），宽度可以直接按字数推算。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

/// 字体用长写属性：引擎尚未实现 `font` 简写，写成 `font: 10px/1 A` 会整条被丢弃。
fn render(css: &str, body: &str) -> (BoxNode, Frame) {
    let html = format!(
        r#"<!doctype html><style>
         @font-face{{font-family:A;src:url('tests/corpus/assets/ahem.woff')}}
         body{{margin:0;font-family:A;font-size:10px;line-height:1}}
         input,select,textarea,button,option,optgroup{{font-family:A;font-size:10px}}
         {css}</style><body>{body}"#
    );
    let options = RenderOptions {
        case_id: "form_controls.html".into(),
        viewport_width: 400.,
        viewport_height: 600.,
        font_size_px: 16.,
        device_pixel_ratio: 1.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let (out, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &options,
        &Axes {
            theme: "light",
            ..Default::default()
        },
    )
    .unwrap();
    (out.layout_dump.root, frame)
}

/// 按文档顺序收集指定标签的 border box。
fn rects(root: &BoxNode, tag: &str) -> Vec<Rect> {
    fn walk(node: &BoxNode, tag: &str, out: &mut Vec<Rect>) {
        if node.tag == tag {
            out.push(node.rect);
        }
        for c in &node.children {
            walk(c, tag, out);
        }
    }
    let mut out = Vec::new();
    walk(root, tag, &mut out);
    out
}

fn bottom(r: &Rect) -> f64 {
    r.y + r.height
}

#[test]
fn block_controls_keep_their_intrinsic_width() {
    let (root, _) = render(
        "div{width:300px}.b{display:block}",
        r#"<div><input><input class="b"><select><option>ABCD</select><select class="b"><option>ABCD</select>
           <textarea></textarea><textarea class="b"></textarea><button>XY</button><button class="b">XY</button></div>
           <div><p class="b">p</p></div>"#,
    );
    for tag in ["input", "select", "textarea", "button"] {
        let r = rects(&root, tag);
        assert_eq!(r[0].width, r[1].width, "{tag}");
        assert!(r[1].width < 300., "{tag}");
    }
    // 普通块盒照常拉伸。
    assert_eq!(rects(&root, "p")[0].width, 300.);
}

/// textarea 默认宽度里的滚动条随 `scrollbar-width` 取经典主题厚度（auto 15 / thin 10 /
/// none 0），`overflow: hidden` 不留。CfT 158 实测（--hide-scrollbars 与否相同）：同一 textarea
/// 依次为 182 / 177 / 167，`overflow: hidden` 为 167。
#[test]
fn textarea_scrollbar_follows_scrollbar_width() {
    let (root, _) = render(
        "",
        r#"<textarea></textarea><textarea style="scrollbar-width:thin"></textarea>
           <textarea style="scrollbar-width:none"></textarea><textarea style="overflow:hidden"></textarea>"#,
    );
    let r = rects(&root, "textarea");
    assert_eq!(r[0].width - r[1].width, 5.);
    assert_eq!(r[0].width - r[2].width, 15.);
    assert_eq!(r[3].width, r[2].width);
}

#[test]
fn block_control_in_flex_container_is_not_affected() {
    let (root, _) = render(
        "div{display:flex;flex-direction:column;width:300px}",
        r#"<div><input style="display:block"></div>"#,
    );
    // 弹性容器按 align-items: stretch 拉伸交叉轴，不走块容器的 fit-content 规则。
    assert_eq!(rects(&root, "input")[0].width, 300.);
}

#[test]
fn list_box_rows_and_content_width() {
    let (root, _) = render(
        "",
        r#"<select size=3><option>AB<option>C</select>
           <select multiple><option>ABC<optgroup label="G"><option>D</optgroup></select>
           <select size=2></select>"#,
    );
    let r = rects(&root, "select");
    // 行高 = max(normal 行高 10px, 1.2em = 12px) + 下内边距 1px = 13px；边框 1px。
    assert_eq!(r[0].height, 13. * 3. + 2.);
    // 最宽选项 2 字 + 左右内边距 2px，再加边框；不预留滚动条（参考端隐藏滚动条）。
    assert_eq!(r[0].width, 20. + 4. + 2.);
    // multiple 默认 4 行；optgroup 里的选项缩进 20px。
    assert_eq!(r[1].height, 13. * 4. + 2.);
    // 最宽的是 ABC：3 字 + 左右内边距 2px = 34，宽于缩进的 D（1 字 + 20 + 2 = 32），再加边框。
    // CfT 158（Linux，--hide-scrollbars）实测 36px。
    assert_eq!(r[1].width, 30. + 4. + 2.);
    // 没有选项时行高取字体高度加 1。
    assert_eq!(r[2].height, 11. * 2. + 2.);
}

#[test]
fn list_box_selected_option_colors() {
    let (_, frame) = render(
        "",
        r#"<select size=3><option>A<option selected>B<option disabled>C</select>"#,
    );
    let has_fill = |color: [u8; 4]| {
        frame
            .commands
            .iter()
            .any(|c| matches!(c, Command::Box { widths: None, color: k, .. } if *k == color))
    };
    assert!(has_fill([0xce, 0xce, 0xce, 255]));
    let ink: Vec<[u8; 4]> = frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(
        ink,
        [
            [0, 0, 0, 255],
            [0x10, 0x10, 0x10, 255],
            [0x80, 0x80, 0x80, 255]
        ]
    );
}

#[test]
fn temporal_inputs_size_from_field_maximum_widths() {
    let (root, _) = render(
        "",
        r#"<input type=date><input type=time><input type=month><input type=week>"#,
    );
    let r = rects(&root, "input");
    // date：mm(22) / (10) dd(22) / (10) yyyy|275760(62) = 126；图标 10 + 内边距 4；
    // 宿主 padding-inline-start 1px 与左右边框 2px。
    assert_eq!(r[0].width, 126. + 14. + 1. + 4.);
    // time：--(22) :(10) --(22) U+202F(5) AM|PM|--(22) = 81；图标 10.5 + 6 + 起始外边距 8。
    // ICU en 的 `h:mm\u{202F}a` 在上下午标记前用窄不换行空格，Ahem 里它宽 0.5em。
    assert_eq!(r[1].width, 81. + 24.5 + 1. + 4.);
    // month：September(92) 空格(10) 275760(62) = 164。
    assert_eq!(r[2].width, 164. + 14. + 1. + 4.);
    // week：「Week 」(50) --|53(22) 「, 」(20) 275760(62) = 154。
    assert_eq!(r[3].width, 154. + 14. + 1. + 4.);
}

#[test]
fn color_input_is_a_square_button_with_swatch() {
    let (root, frame) = render(
        "",
        r##"<input type=color value="#12AB34"><input type=color value=red>"##,
    );
    let r = rects(&root, "input");
    assert_eq!((r[0].width, r[0].height), (50., 27.));
    let swatches: Vec<[u8; 4]> = frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::Box {
                widths: None,
                color,
                rect,
                ..
            } if rect.width < 50. && rect.height < 27. => Some(*color),
            _ => None,
        })
        .collect();
    assert!(swatches.contains(&[0x12, 0xab, 0x34, 255]));
    assert!(swatches.contains(&[0, 0, 0, 255]));
}

#[test]
fn file_input_width_and_status_text() {
    let (root, _) = render("", r#"<input type=file>"#);
    // max(34 × '0', 状态文字 140 + 按钮 (110 + 16) + 4) = 340。
    assert_eq!(rects(&root, "input")[0].width, 340.);
}

/// 作者样式经 `::file-selector-button` 与旧名 `::-webkit-file-upload-button` 命中上传按钮，
/// 按钮的内边距、边框与字号进入 `FileUploadControlIntrinsicInlineSize`；按钮的 margin 不参与
/// （间距固定 4px）。CfT 158 实测（同一 Ahem 10px 写法）：420 / 418 / 490，高 16 / 14 / 36。
#[test]
fn file_selector_button_pseudo_element_takes_author_styles() {
    let (root, _) = render(
        "#b::file-selector-button{font-family:A;padding:0 80px;border:3px solid red;background:yellow}
         #c::-webkit-file-upload-button{font-family:A;padding:0 80px}
         #d::file-selector-button{font-family:A;font-size:30px;margin-inline-end:10px}",
        r#"<div><input type=file id=b></div><div><input type=file id=c></div><div><input type=file id=d></div>"#,
    );
    let r = rects(&root, "input");
    assert_eq!([r[0].width, r[1].width, r[2].width], [420., 418., 490.]);
    assert_eq!([r[0].height, r[1].height, r[2].height], [16., 14., 36.]);
}

#[test]
fn number_input_with_finite_range_reserves_spin_button() {
    let (root, _) = render(
        "",
        r#"<input type=number min=0 max=1000><input size=4><input type=number min=0 max=1000 step=any><input size=20>"#,
    );
    let r = rects(&root, "input");
    assert_eq!(r[0].width, r[1].width + 15.);
    assert_eq!(r[2].width, r[3].width);
}

#[test]
fn scroll_container_inline_blocks_synthesize_margin_box_baseline() {
    let (root, _) = render(
        ".ib{display:inline-block;height:40px;width:40px}.m{display:inline-block;width:10px;height:10px}",
        r#"<div><span class="ib" style="overflow:hidden">X</span><span class="m"></span></div>
           <div><span class="ib" style="overflow:clip">X</span><span class="m"></span></div>"#,
    );
    let spans = rects(&root, "span");
    // overflow: hidden 是滚动容器：基线在外边距盒底，与空行内块的底边对齐。
    assert_eq!(bottom(&spans[0]), bottom(&spans[1]));
    // overflow: clip 不是滚动容器：基线取文字（上伸 8px）。
    assert_eq!(bottom(&spans[3]), spans[2].y + 8.);
}

#[test]
fn range_and_textarea_baselines() {
    let (root, _) = render(
        ".m{display:inline-block;width:10px;height:10px}",
        r#"<div><input type=range style="margin:0 0 6px"><span class="m"></span></div>
           <div><textarea style="overflow:clip;border:0;padding:0;line-height:10px">X</textarea><span class="m"></span></div>
           <div><textarea style="border:0;padding:0;margin:0 0 3px">X</textarea><span class="m"></span></div>"#,
    );
    let inputs = rects(&root, "input");
    let areas = rects(&root, "textarea");
    let spans = rects(&root, "span");
    // range：弹性布局清除基线，RangeInputType::AdjustStyle 把合成边设为边框盒，
    // 基线取边框盒底，下外边距不计入（CfT 158：form-controls-baselines 首段）。
    assert_eq!(bottom(&spans[0]), bottom(&inputs[0]));
    // overflow: clip 的 textarea 取文字基线。
    assert_eq!(bottom(&spans[1]), areas[0].y + 8.);
    // 默认 overflow: auto 的 textarea 取外边距盒底。
    assert_eq!(bottom(&spans[2]), bottom(&areas[1]) + 3.);
}

#[test]
fn indeterminate_progress_paints_the_first_animation_frame() {
    let (_, frame) = render(
        "progress{width:160px;height:16px}",
        r#"<progress></progress>"#,
    );
    let value = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Box {
                widths: None,
                color,
                rect,
                ..
            } if *color == [0, 0x75, 0xff, 255] => Some(*rect),
            _ => None,
        })
        .expect("不确定态的值块");
    // 值块宽为轨道的 1/5，虚拟时钟 0 时刻停在起始端。
    assert_eq!((value.x, value.width), (0., 32.));
}

#[test]
fn plain_meter_uses_gradient_bar() {
    let (_, frame) = render(
        "meter{appearance:none;width:80px;height:16px}",
        r#"<meter value=0.5></meter>"#,
    );
    // 渐变以光栅或矢量图块绘制，而不是 appearance: auto 的纯色圆角条。
    assert!(!frame
        .commands
        .iter()
        .any(|c| matches!(c, Command::Box { color, .. } if *color == [0x10, 0x7c, 0x10, 255])));
}

#[test]
fn select_width_follows_widest_option() {
    let (root, _) = render(
        "",
        r#"<select><option>AB</select><select><option>A<option>ABCD</select>"#,
    );
    let r = rects(&root, "select");
    // 影子展开把选项搬进不显示的容器后，仍按全部选项里最宽的标签定宽（Ahem 每字 10px）。
    assert_eq!(r[1].width - r[0].width, 20.);
}

#[test]
fn fieldset_places_legend_in_block_start_border() {
    let (root, _) = render(
        "fieldset{margin:0;border:4px solid;padding:0 5px 6px}legend{padding:0}.thick{border-width:20px}",
        r#"<fieldset><legend>AB</legend>X</fieldset><fieldset class="thick"><legend>AB</legend>X</fieldset>"#,
    );
    let sets = rects(&root, "fieldset");
    let legends = rects(&root, "legend");
    // legend 比边框高：边框盒顶贴 fieldset 顶，行向从边框与起始内边距之后开始，宽度按内容收缩。
    assert_eq!(
        (legends[0].x, legends[0].y, legends[0].width),
        (9., sets[0].y, 20.)
    );
    // 内容从 legend 底（10px）开始：10 + 一行 10 + 下内边距 6 + 下边框 4。
    assert_eq!(sets[0].height, 30.);
    // 边框比 legend 高：legend 在 20px 边框里居中，内容从边框底开始。
    assert_eq!(legends[1].y, sets[1].y + 5.);
    assert_eq!(sets[1].height, 20. + 10. + 6. + 20.);
}

/// Blink `FieldsetPainter::PaintBoxDecorationBackground`：legend（高 10）比块起始边框（4）高时，
/// 背景与边框画在顶边内收 (10 − 4) / 2 = 3 的盒上，边框线穿过 legend 中线；画边框前
/// `ClipOut(legend_cutout_rect)` 把 legend 边框盒的行向范围（块向从 fieldset 顶起、高
/// max(10, 4)）挖掉，背景不受裁剪。
#[test]
fn fieldset_border_breaks_at_the_legend() {
    let (root, frame) = render(
        "fieldset{margin:0;border:4px solid #0000ff;padding:0 5px 6px;background:#00ff00}legend{padding:0}",
        r#"<fieldset><legend>AB</legend>X</fieldset>"#,
    );
    let set = rects(&root, "fieldset")[0];
    let legend = rects(&root, "legend")[0];
    assert_eq!((set.y, set.height), (0., 30.));
    let boxes: Vec<(usize, &Command)> = frame
        .commands
        .iter()
        .enumerate()
        .filter(|(_, c)| matches!(c, Command::Box { color, .. } if *color == [0, 255, 0, 255] || *color == [0, 0, 255, 255]))
        .collect();
    let background = boxes
        .iter()
        .find_map(|(_, c)| match c {
            Command::Box {
                widths: None, rect, ..
            } => Some(*rect),
            _ => None,
        })
        .expect("背景盒");
    assert_eq!((background.y, background.height), (3., 27.));
    let (border_at, border) = boxes
        .iter()
        .find_map(|(i, c)| match c {
            Command::Box {
                widths: Some(_),
                rect,
                ..
            } => Some((*i, *rect)),
            _ => None,
        })
        .expect("边框盒");
    assert_eq!((border.y, border.height), (3., 27.));
    let cutout = frame.commands[..border_at]
        .iter()
        .rev()
        .find_map(|c| match c {
            Command::PushOutside { clip } => Some(clip.rect),
            _ => None,
        })
        .expect("legend 处的裁剪");
    assert_eq!(
        (cutout.x, cutout.y, cutout.width, cutout.height),
        (legend.x, 0., legend.width, 10.)
    );
    assert!(matches!(frame.commands[border_at + 1], Command::Pop));
}

#[test]
fn invalid_appearance_never_reactivates_native_paint() {
    use fl_engine::style::unsupported;
    for body in [
        "<input type=checkbox checked>",
        "<input type=radio checked>",
        "<button>ok</button>",
        "<input type=range>",
        "<select><option>x</select>",
    ] {
        let (_, plain) = render("body>*{appearance:none}", body);
        let (_, widget) = render("body>*{appearance:auto}", body);
        let ((_, frame), diagnostics) = unsupported::collect(|| {
            render(
                "body>*{-webkit-appearance:none;appearance:bogus;text-size-adjust:100%;-webkit-text-size-adjust:-1%}",
                body,
            )
        });
        assert_eq!(plain.commands, frame.commands, "{body}");
        assert_ne!(widget.commands, frame.commands, "{body}");
        assert!(diagnostics.unknown_properties.is_empty());
        assert_eq!(diagnostics.unsupported_values.len(), 2);
        for name in ["appearance", "-webkit-text-size-adjust"] {
            assert_eq!(diagnostics.unsupported_values.get(name), Some(&1), "{body}");
        }
    }
}

#[test]
fn select_and_number_keep_only_the_requested_decorations() {
    let select = "<select><option>abc</option></select>";
    let (native, skin) = render("", select);
    let (custom, styled) = render("select{appearance:menulist-button}", select);
    let (plain, none) = render("select{appearance:none}", select);
    let width = |root| rects(root, "select")[0].width;
    assert_eq!(width(&native), width(&custom));
    // 下拉箭头占 16px，另一侧留白 4px。
    assert_eq!(width(&native) - width(&plain), 20.);
    assert_ne!(skin.commands, styled.commands);
    assert_ne!(none.commands, styled.commands);
    let number = "<input type=number min=0 max=1000 autofocus value=12>";
    let (with_spin, spin) = render("", number);
    let (without_spin, text) = render("input{appearance:textfield}", number);
    assert_eq!(rects(&with_spin, "input"), rects(&without_spin, "input"));
    assert_ne!(spin.commands, text.commands);
    // UA 影子树不进入公共几何转储。直接核对 15px 宽的底板与两个箭头。
    let decorations = |frame: &Frame| {
        frame
            .commands
            .iter()
            .filter(|cmd| {
                matches!(cmd,
                    Command::Image { rect, .. } if rect.width == 15.
                )
            })
            .count()
    };
    assert_eq!(decorations(&spin), 3);
    assert_eq!(decorations(&text), 0);
}

#[test]
fn adjusted_glyphs_and_line_boxes_preserve_the_authors_length_units() {
    use fl_engine::style::{Pointer, Pointers};
    let css = "div{font-size:20px;line-height:1.5;width:5em;text-size-adjust:200%}
        p{font-size:50%;margin:0;text-size-adjust:100%;width:1em}";
    let body = "<div>ab<p>c</p></div>";
    let (tree, frame) = Pointers::new(&[Pointer::Coarse]).with_file_input(|| render(css, body));
    let outer = rects(&tree, "div")[0];
    let inner = rects(&tree, "p")[0];
    assert_eq!((outer.width, outer.height), (100., 75.));
    assert_eq!((inner.width, inner.height, inner.y), (10., 15., 60.));
    let sizes: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { font_size, .. } => Some(*font_size),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [40., 10.]);
}
