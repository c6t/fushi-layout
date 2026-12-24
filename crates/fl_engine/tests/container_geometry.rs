//! CSS Conditional 5 的容器尺寸取内容盒，视觉变换不能改变查询结果。
use fl_engine::{script_layout::EngineLayout, style::MatrixInjection, RenderOptions};
use fl_script::{LayoutProvider, LayoutSnapshot};
use std::path::PathBuf;

fn snapshot(source: &str) -> LayoutSnapshot {
    let opts = RenderOptions {
        case_id: "container-geometry".into(),
        viewport_width: 640.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: None,
    };
    EngineLayout::new(PathBuf::from("."), opts)
        .layout(source)
        .unwrap()
}

#[test]
fn query_uses_the_content_box_before_the_containers_visual_transform() {
    for transform in ["none", "scale(2)", "rotate(90deg)", "skewX(20deg)"] {
        let s = snapshot(&format!(
            r#"<!doctype html><style>
        .box{{container-type:size;width:120px;height:40px;padding:6px 11px;border:4px solid;transform:{transform}}}
        .probe{{width:11px;height:7px}}
        @container (width:120px) and (height:40px) {{.probe{{width:55px}}}}
        </style><div class=box><div class=probe></div></div>"#
        ));
        let probe = &s.elements["1/0/0"];
        assert_eq!(
            probe.layout_box.unwrap_or(probe.border_box).width,
            55.,
            "{transform}"
        );
    }
}

#[test]
fn container_units_do_not_inherit_the_ancestor_transform() {
    let s = snapshot(
        r#"<!doctype html><style>
    body{transform:scale(2)}.box{width:120px;height:80px;container-type:size}
    .probe{height:25cqh;width:50cqw}
    </style><div class=box><div class=probe></div></div>"#,
    );
    let probe = &s.elements["1/0/0"];
    let rect = probe.layout_box.unwrap();
    assert_eq!([rect.width, rect.height], [60., 20.]);
    assert_eq!(
        [probe.border_box.width, probe.border_box.height],
        [120., 40.]
    );
}

#[test]
fn nested_size_dependencies_reach_the_innermost_container() {
    for depth in [2, 8, 9, 22] {
        let source = format!(
            r#"<!doctype html><style>
         .c{{container-type:inline-size;width:20px}}
         .probe{{width:10px;height:4px}}
         @container (min-width:90px) {{.c{{width:90px}}.probe{{width:40px}}}}
         </style><div class=c style="width:90px">{}<div class=probe></div>{}</div>"#,
            "<div class=c>".repeat(depth - 1),
            "</div>".repeat(depth - 1)
        );
        let s = snapshot(&source);
        let path = format!("1{}", "/0".repeat(depth + 1));
        assert_eq!(s.elements[&path].border_box.width, 40., "depth={depth}");
    }
}

#[test]
fn padding_and_scrollbar_gutters_are_not_queryable_content() {
    for (gutter, width) in [
        ("auto", 150.),
        ("stable", 135.),
        ("stable both-edges", 120.),
    ] {
        let s = snapshot(&format!(
            r#"<!doctype html><style>
        body{{margin:0;width:200px}}
        .box{{box-sizing:border-box;width:200px;padding:5% 10%;border:5px solid;height:110px;overflow:auto;scrollbar-gutter:{gutter};container-type:size}}
        .child{{width:100cqw;height:100cqh}}
        </style><div class=box><div class=child></div></div>"#
        ));
        let outer = &s.elements["1/0"];
        let rect = &s.elements["1/0/0"].border_box;
        assert_eq!(outer.style["padding-left"], "20px");
        assert_eq!(outer.style["padding-top"], "10px");
        assert_eq!([rect.width, rect.height], [width, 80.], "{gutter}");
    }
}

#[test]
fn visibility_can_unlock_past_sixteen_nested_containers() {
    for depth in [1, 16, 24] {
        let s = snapshot(&format!(
            r#"<!doctype html><style>.c{{content-visibility:auto}}.probe{{width:17px;height:5px}}</style>{}<div class=probe></div>{}"#,
            "<div class=c>".repeat(depth),
            "</div>".repeat(depth)
        ));
        let path = format!("1{}", "/0".repeat(depth + 1));
        assert_eq!(s.elements[&path].border_box.width, 17., "depth={depth}");
    }
}

#[test]
fn absolute_and_generated_containers_use_the_current_cascade() {
    let s = snapshot(
        r#"<!doctype html><style>
    .outer{position:absolute;top:5px;width:120px;container-type:inline-size;transform:scale(.5)}
    .middle{width:60px}
    @container(width > 100px){.middle{container-type:inline-size}}
    .probe{width:50cqw;height:4px}
    </style><div class=outer><div class=middle><div class=probe></div></div></div>"#,
    );
    let probe = &s.elements["1/0/0/0"];
    assert_eq!(probe.layout_box.unwrap().width, 30.);
    assert_eq!(probe.border_box.width, 15.);
}

#[test]
fn vertical_inline_container_uses_its_pre_transform_physical_axis() {
    let s = snapshot(
        r#"<!doctype html><style>
    .c{writing-mode:vertical-rl;container-type:inline-size;height:100px;width:68px;transform:rotate(90deg)}
    .probe{height:10px;width:14px}
    @container (inline-size:100px) {.probe{height:50cqi}}
    </style><div class=c><div class=probe></div></div>"#,
    );
    let probe = &s.elements["1/0/0"];
    assert_eq!(probe.layout_box.unwrap().height, 50.);
    assert_eq!(probe.border_box.width, 50.);
}

#[test]
fn logical_font_units_use_the_final_axis_even_when_the_declaration_comes_first() {
    for (kind, horizontal, vertical) in [
        ("size", [12., 18.], [12., 18.]),
        ("inline-size", [12., 25.], [38., 18.]),
        ("normal", [38., 25.], [38., 25.]),
    ] {
        for (parent, wh) in [("horizontal-tb", horizontal), ("vertical-rl", vertical)] {
            for (own, [i, b]) in [("horizontal-tb", wh), ("vertical-rl", [wh[1], wh[0]])] {
                let html = format!(
                    r#"<!doctype html><style>
                .outer {{ width:380px;height:250px;container-type:size }}
                .inner {{ width:120px;height:180px;container-type:{kind};writing-mode:{parent} }}
                @supports (font-size: 10cqi) {{
                    .before {{font-size:10cqi;writing-mode:var(--own);--own:{own} }}
                    .after {{writing-mode:{own};font-size:10cqb }}
                }}
                .inner div {{ width:1em; height:1em }}
                </style><div class=outer><div class=inner><div class=before></div><div class=after></div></div></div>"#
                );
                let s = snapshot(&html);
                for (idx, size) in [i, b].into_iter().enumerate() {
                    let element = &s.elements[&format!("1/0/0/{idx}")];
                    let rect = element.border_box;
                    assert_eq!(
                        (rect.width, rect.height),
                        (size, size),
                        "{kind} / {parent} / {own}"
                    );
                }
            }
        }
    }
}

#[test]
fn value_diagnostics_share_the_same_parser_as_supports_and_cascade() {
    let (s, diag) = fl_engine::style::unsupported::collect(|| {
        snapshot(
            r#"<!doctype html>
        <style>.parent{width:240px;container-type:inline-size}
        .child{font-size:5cqi;height:1em;width:calc(5E1cqw + 1px)}</style>
        <div class=parent><div class=child></div></div>"#,
        )
    });
    let rect = s.elements["1/0/0"].border_box;
    assert_eq!((rect.width, rect.height), (121., 12.));
    assert!(
        diag.unsupported_values.is_empty(),
        "{:?}",
        diag.unsupported_values
    );
}
