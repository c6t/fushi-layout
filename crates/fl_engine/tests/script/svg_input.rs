//! SVG 2 §15.6。用 Chrome 158 逐轴实测，再用实际脚本入口核对命中顺序和计算值。
use super::scripted;

const TOP: &str = r#"<style>*{margin:0}svg{display:block}</style><svg id="outer" width="200" height="140"><rect id="bg" width="200" height="140"/>"#;

fn hit(content: &str, points: &str) -> String {
    let mut s = scripted(&format!("<!doctype html>{TOP}{content}</svg>"));
    s.eval_script(&format!(r#"[{points}].map(([x,y])=>document.elementsFromPoint(x,y).map(e=>e.id).filter(Boolean).join('/')).join('|')"#)).unwrap()
}

#[test]
fn painted_visibility_and_geometry_are_independent() {
    for (mode, visible, hidden) in [
        ("auto", "YYY-,YY--,-YY-,----", "----,----,----,----"),
        ("none", "----,----,----,----", "----,----,----,----"),
        (
            "visiblePainted",
            "YYY-,YY--,-YY-,----",
            "----,----,----,----",
        ),
        ("visible", "YYY-,YYY-,YYY-,YYY-", "----,----,----,----"),
        ("visibleFill", "YY--,YY--,YY--,YY--", "----,----,----,----"),
        (
            "visibleStroke",
            "-YY-,-YY-,-YY-,-YY-",
            "----,----,----,----",
        ),
        ("painted", "YYY-,YY--,-YY-,----", "YYY-,YY--,-YY-,----"),
        ("fill", "YY--,YY--,YY--,YY--", "YY--,YY--,YY--,YY--"),
        ("stroke", "-YY-,-YY-,-YY-,-YY-", "-YY-,-YY-,-YY-,-YY-"),
        ("all", "YYY-,YYY-,YYY-,YYY-", "YYY-,YYY-,YYY-,YYY-"),
        ("bounding-box", "YY--,YY--,YY--,YY--", "YY--,YY--,YY--,YY--"),
    ] {
        let mut s = scripted(&format!(
            r#"<!doctype html>{TOP}<style>@supports (pointer-events:{mode}){{#front{{cursor:help}}}}</style><circle id="front" cx="65" cy="65" r="40" stroke-width="10" pointer-events="{mode}"/></svg>"#
        ));
        let value=s.eval_script(r#"
            const f=document.getElementById('front');
            const hits=()=>[65,102,108,111].map(x=>document.elementFromPoint(x,65).id==="front"?"Y":"-").join("");
            function read(hidden){
                f.style.visibility=hidden?'hidden':'visible';
                return [[1,1],[1,0],[0,1],[0,0]].map(([fill,stroke])=>{
                   f.setAttribute("fill",fill?"transparent":"none");
                   f.setAttribute("stroke",stroke?"blue":"none");
                   return hits()
                }).join(',')
            }
            [getComputedStyle(f).pointerEvents,getComputedStyle(f).cursor,read(false),read(true)].join('|')
        "#).unwrap();
        assert_eq!(
            value,
            format!("{}|help|{visible}|{hidden}", mode.to_ascii_lowercase()),
            "{mode}"
        );
    }
}

#[test]
fn fill_rules_dashes_and_hidden_geometry() {
    assert_eq!(
        hit(
            r#"<path id="d" d="M0 50H100" stroke-width="10" stroke="black" stroke-dasharray="10,10"/>"#,
            "[2,50],[15,50],[22,51],[34,46]"
        ),
        "d/bg/outer|bg/outer|d/bg/outer|bg/outer"
    );
    assert_eq!(
        hit(
            r#"<path id="ring" d="M0 0H120V120H0Z M40 40H80V80H40Z" fill-rule="evenodd"/>"#,
            "[30,30],[60,60]"
        ),
        "ring/bg/outer|bg/outer"
    );
    assert_eq!(
        hit(
            r#"<g visibility="hidden"><circle id="f" cx="50" cy="50" r="15" pointer-events="all"/></g>"#,
            "[50,50],[36,36]"
        ),
        "f/bg/outer|bg/outer"
    );
}

#[test]
fn clip_path_children_form_a_union_and_transforms_map_the_actual_contour() {
    let paths = r##"<defs><clipPath id="cp"><circle cx="50" cy="50" r="2"/><rect x="80" y="45" width="10" height="10"/></clipPath></defs><path id="p" d="M0 0H120V100H0Z" clip-path="url(#cp)"/>"##;
    assert_eq!(
        hit(paths, "[50,50],[86,50],[88,75],[59,51]"),
        "p/bg/outer|p/bg/outer|bg/outer|bg/outer"
    );
    let rotated = r#"<g id="group" transform="translate(50 50) rotate(45)" pointer-events="bounding-box"><rect x="-30" y="-15" width="60" height="30" pointer-events="none"/></g>"#;
    assert_eq!(
        hit(rotated, "[50,50],[86,50],[70,30]"),
        "group/bg/outer|bg/outer|bg/outer"
    );
}

#[test]
fn use_targets_the_instance_and_never_exposes_the_referenced_definition() {
    assert_eq!(
        hit(
            r##"<defs><path id="s" d="M0 0H30V30H0Z"/></defs><use id="u" x="40" y="40" href="#s"/>"##,
            "[50,50],[80,80]"
        ),
        "u/bg/outer|bg/outer"
    );
    assert_eq!(
        hit(
            r##"<rect id="r" x="50" y="50" width="40" height="30" style="pointer-events:none"/><use id="u" href="#r" style="pointer-events:all"/>"##,
            "[55,55]"
        ),
        "bg/outer"
    );
}

#[test]
fn root_none_can_be_overridden_inside_a_transformed_svg_and_clip_still_applies() {
    let mut s = scripted(
        r#"<!doctype html><style>*{margin:0}svg{display:block;transform:translateX(50px);pointer-events:none}</style>
        <svg width=100 height=100 viewBox="0 0 50 50">
        <circle id=f cx=40 cy=25 r=20 style="pointer-events:fill;fill:none"/>
        </svg>"#,
    );
    let value = s
        .eval_script(
            r#"
        const f=document.getElementById('f');
        const read=()=>[60,130,159].map(x=>document.elementFromPoint(x,50)?.id||'-').join(',');
        const a=read();f.style.pointerEvents='none';const b=read();
        f.style.pointerEvents='visibleStroke';f.style.pointerEvents='bad';
        [a,b,f.style.pointerEvents,getComputedStyle(f).pointerEvents].join('|')
    "#,
        )
        .unwrap();
    assert_eq!(value, "-,f,-|-,-,-|visiblestroke|visiblestroke");
}

#[test]
fn fill_is_closed_even_on_a_vertical_or_horizontal_tangent() {
    assert_eq!(
        hit(
            r##"<circle id="c" cx="50" cy="50" r="20"/>"##,
            "[30,50],[70,50],[50,30],[50,70],[30,30],[70.05,50],[69.95,50]"
        ),
        "c/bg/outer|c/bg/outer|c/bg/outer|c/bg/outer|bg/outer|bg/outer|c/bg/outer",
        "edge_circle"
    );
    assert_eq!(
        hit(
            r##"<rect id="d" x="5" y="5" width="50" height="50"/>"##,
            "[5,5],[55,5],[5,55],[55,55],[56,55]"
        ),
        "d/bg/outer|d/bg/outer|d/bg/outer|d/bg/outer|bg/outer",
        "edge_rect"
    );
}

#[test]
fn painted_and_zero_width_strokes_have_distinct_boundaries() {
    assert_eq!(
        hit(
            r##"<path id="p" d="M20 30H80" stroke-width="0" stroke="red" pointer-events="stroke"/>"##,
            "[40,30],[40,31]"
        ),
        "bg/outer|bg/outer",
        "empty_width"
    );
    assert_eq!(
        hit(
            r##"<line id="ln" x1="20" x2="80" y1="50" y2="50" stroke="black" stroke-width="8"/>"##,
            "[20,50],[80,50],[30,46],[30,54],[30,55]"
        ),
        "ln/bg/outer|ln/bg/outer|ln/bg/outer|ln/bg/outer|bg/outer",
        "edge_stroke"
    );
}

#[test]
fn bounding_boxes_include_a_degenerate_segment() {
    assert_eq!(
        hit(
            r##"<line id="l" x1="20" x2="100" y1="50" y2="50" stroke="black" stroke-width="8" pointer-events="bounding-box"/>"##,
            "[50,50],[50,51],[19,50],[100,50]"
        ),
        "l/bg/outer|bg/outer|bg/outer|l/bg/outer",
        "flat_box"
    );
}

#[test]
fn non_scaling_strokes_use_viewport_caps_for_both_paint_states() {
    assert_eq!(
        hit(
            r##"<path id="p" d="M5 25H45" transform="scale(2)" vector-effect="non-scaling-stroke" stroke="blue" stroke-width="6" stroke-linecap="round"/>"##,
            "[8,50],[12,48],[25,54],[90,51],[94,51]"
        ),
        "p/bg/outer|p/bg/outer|bg/outer|p/bg/outer|bg/outer",
        "non_scaling"
    );
    assert_eq!(
        hit(
            r##"<path id="p" d="M5 25H45" transform="scale(2)" vector-effect="non-scaling-stroke" stroke-width="6" stroke-linecap="round" pointer-events="stroke"/>"##,
            "[8,50],[12,48],[25,54],[90,51],[94,51]"
        ),
        "p/bg/outer|p/bg/outer|bg/outer|p/bg/outer|bg/outer",
        "round_unpainted"
    );
}

#[test]
fn instances_keep_their_own_cascade_and_retarget_overlapping_children() {
    assert_eq!(
        hit(
            r##"<defs><g id="block"><circle cx="25" cy="25" r="12"/><circle cx="27" cy="25" r="10"/></g><use id="one" href="#block" x="40" y="20"/></defs><use id="two" href="#one" x="10" y="5"/>"##,
            "[75,50],[62,50],[30,50]"
        ),
        "two/bg/outer|bg/outer|bg/outer",
        "use_chain"
    );
    assert_eq!(
        hit(
            r##"<defs><g id="g" pointer-events="none"><circle cx="25" cy="25" r="12" pointer-events="fill" fill="none"/><circle cx="60" cy="25" r="12"/></g></defs><use id="u" href="#g" x="10" pointer-events="all"/>"##,
            "[35,25],[70,25],[19,25]"
        ),
        "u/bg/outer|bg/outer|bg/outer",
        "use_override"
    );
    assert_eq!(
        hit(
            r##"<defs><circle cx="25" cy="25" r="20" id="a" pointer-events="none"/></defs><use id="u" href="#a" x="25" y="25" pointer-events="bounding-box"/>"##,
            "[35,35],[50,50],[75,50]"
        ),
        "u/bg/outer|u/bg/outer|bg/outer",
        "use_mask"
    );
}

#[test]
fn masks_filters_and_markers_do_not_extend_or_erase_the_target() {
    assert_eq!(
        hit(
            r##"<mask id="m"><rect width="100" height="100" fill="black"/></mask><circle id="c" cx="50" cy="50" r="20" mask="url(#m)" opacity="0"/>"##,
            "[50,50],[80,50]"
        ),
        "c/bg/outer|bg/outer",
        "masked"
    );
    assert_eq!(
        hit(
            r##"<defs><marker id="head" markerWidth="20" markerHeight="20" refX="10" refY="10"><circle id="paint" cx="10" cy="10" r="10"/></marker></defs><path id="line" d="M20 30H50" stroke="red" marker-end="url(#head)"/>"##,
            "[55,30],[28,30],[50,36]"
        ),
        "bg/outer|line/bg/outer|bg/outer",
        "marker"
    );
    assert_eq!(
        hit(
            r##"<g opacity="0" display="none"><circle id="c" cx="50" cy="50" r="25" pointer-events="all"/></g>"##,
            "[50,50],[20,60]"
        ),
        "bg/outer|bg/outer",
        "invisible_child"
    );
}

#[test]
fn nested_svg_uses_object_bounds_and_resolved_viewport_clips() {
    assert_eq!(
        hit(
            r##"<svg x="30" y="30" width="40" height="40" id="nested" pointer-events="bounding-box"><circle cx="20" cy="20" r="8" id="d" pointer-events="none"/></svg>"##,
            "[50,50],[31,31],[66,66]"
        ),
        "nested/bg/outer|bg/outer|bg/outer",
        "nested_port"
    );
}

#[test]
fn clip_units_and_clip_rule_are_resolved_in_the_owning_plane() {
    assert_eq!(
        hit(
            r##"<defs><clipPath id="clip" clipPathUnits="objectBoundingBox"><rect x=".25" y="0" width=".5" height="1"/></clipPath></defs><g transform="translate(20 20) scale(2)"><rect id="rect" x="5" y="5" width="40" height="30" clip-path="url(#clip)"/></g>"##,
            "[40,50],[51,50],[69,50],[89,50],[91,50]"
        ),
        "bg/outer|rect/bg/outer|rect/bg/outer|rect/bg/outer|bg/outer",
        "nested_clip"
    );
    assert_eq!(
        hit(
            r##"<defs><clipPath id="p"><path clip-rule="evenodd" d="M0 0H100V100H0Z M20 20H60V60H20Z"/></clipPath></defs><rect id="cut" width="120" height="120" clip-path="url(#p)"/>"##,
            "[10,10],[40,40],[66,66],[110,110]"
        ),
        "cut/bg/outer|bg/outer|cut/bg/outer|bg/outer",
        "clip_hole"
    );
}

#[test]
fn an_open_segment_alone_has_no_fill_area() {
    assert_eq!(
        hit(
            r##"<path id="ln" d="M0 20L100 80" fill="red" pointer-events="fill"/>"##,
            "[50,50],[40,45]"
        ),
        "bg/outer|bg/outer",
        "line_fill"
    );
}

#[test]
fn local_viewport_at_origin_gets_its_own_object_bounds() {
    assert_eq!(
        hit(
            r##"<svg id="nest" width="80" height="80" pointer-events="bounding-box"><rect x="15" y="10" width="45" height="35" pointer-events="none"/></svg>"##,
            "[30,30],[10,25],[50,65]"
        ),
        "nest/bg/outer|bg/outer|bg/outer",
        "nested_origin"
    );
}

#[test]
fn nested_viewport_clips_and_transforms_follow_paint_order() {
    assert_eq!(
        hit(
            r##"<svg id="nest" transform="translate(30 25)" x="10" y="10" width="80" height="60" viewBox="0 0 80 60" pointer-events="bounding-box"><rect id="child" x="10" y="10" width="35" height="20" pointer-events="fill"/></svg>"##,
            "[52,47],[22,27],[55,62],[92,62]"
        ),
        "child/nest/bg/outer|bg/outer|child/nest/bg/outer|bg/outer",
        "nested_transform"
    );
    assert_eq!(
        hit(
            r##"<svg id="s" width="40" x="30" y="20" height="40"><rect id="r2" x="-20" y="-15" width="90" height="80"/></svg>"##,
            "[35,25],[20,10],[75,20],[50,65]"
        ),
        "r2/bg/outer|bg/outer|bg/outer|bg/outer",
        "nested_oversize"
    );
}

#[test]
fn markers_between_fill_and_stroke_keep_one_source_for_input() {
    assert_eq!(
        hit(
            r##"<defs><marker id="head" markerWidth="20" markerHeight="20" refX="10" refY="10"><circle id="paint" cx="10" cy="10" r="10"/></marker></defs><path id="tip" d="M20 30H50V60H20Z" fill="red" stroke="blue" stroke-width="2" marker-end="url(#head)" paint-order="fill markers stroke"/>"##,
            "[20,50],[35,40],[16,30],[25,61]"
        ),
        "tip/bg/outer|tip/bg/outer|bg/outer|tip/bg/outer",
        "marker_split"
    );
}

#[test]
fn opacity_and_absent_fill_are_independent_of_geometry() {
    assert_eq!(
        hit(
            r##"<rect id="b" pointer-events="stroke" width="100" height="100"/><rect id="f" width="50" height="50" fill-opacity="0" pointer-events="painted"/>"##,
            "[25,25],[99,70],[100,70]"
        ),
        "f/bg/outer|bg/outer|b/bg/outer",
        "layer"
    );
    assert_eq!(
        hit(
            r##"<path d="M15 15H55V55H15Z" fill-rule="evenodd" fill="none" stroke="none" pointer-events="fill" id="f"/>"##,
            "[20,20],[50,25],[60,25]"
        ),
        "f/bg/outer|f/bg/outer|bg/outer",
        "root_width"
    );
}

#[test]
fn an_even_number_of_coincident_paths_cancels_the_boundary_too() {
    assert_eq!(
        hit(
            r##"<path id="empty" d="M5 5H50V50H5Z M5 5H50V50H5Z" fill-rule="evenodd"/>"##,
            "[5,5],[20,20],[50,30]"
        ),
        "bg/outer|bg/outer|bg/outer",
        "zero_area"
    );
}

#[test]
fn symbol_instances_use_their_own_viewport_and_bounding_box() {
    assert_eq!(
        hit(
            r##"<defs><symbol id="sym" viewBox="0 0 10 10"><rect width="10" height="10" pointer-events="none"/></symbol></defs><use id="u" href="#sym" x="40" y="30" width="50" height="50" pointer-events="bounding-box"/>"##,
            "[50,50],[8,8],[100,30]"
        ),
        "u/bg/outer|bg/outer|bg/outer",
        "symbol"
    );
}

#[test]
fn bezier_contours_follow_nested_transforms() {
    assert_eq!(
        hit(
            r##"<g transform="translate(20 10)"><path id="nn" d="M10 40Q30 0 50 40Z" transform="translate(0,10)" /></g>"##,
            "[50,46],[31,38],[40,59]"
        ),
        "nn/bg/outer|bg/outer|nn/bg/outer",
        "perspective"
    );
}

#[test]
fn image_hits_use_the_full_image_viewport_and_respect_sandbox_selection() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let png = tiny_skia::Pixmap::new(16, 4).unwrap().encode_png().unwrap();
    let src = format!("data:image/png;base64,{}", STANDARD.encode(png));
    let draw = |uri: &str, policy: &str| {
        hit(
            &format!(
                r#"<image id="cover" href="{uri}" x="20" y="20" width="60" height="60" {policy}/>"#
            ),
            "[25,25],[40,49],[83,25]",
        )
    };
    for policy in [
        "",
        r#"visibility="hidden" pointer-events="stroke""#,
        r#"pointer-events="bounding-box" preserveAspectRatio="xMidYMid slice""#,
    ] {
        assert_eq!(
            draw(&src, policy),
            "cover/bg/outer|cover/bg/outer|bg/outer",
            "{policy}"
        );
    }
    assert_eq!(
        draw(&src, r#"visibility="hidden" pointer-events="visibleFill""#),
        "bg/outer|bg/outer|bg/outer"
    );
    assert_eq!(
        draw("missing.svg", r#"pointer-events="all""#),
        "bg/outer|bg/outer|bg/outer"
    );
}

#[test]
fn presentation_attributes_declarations_and_cssom_share_one_grammar() {
    let mut s = scripted(
        r#"<!doctype html><style>
        @layer low, high;
        @layer low{#f{pointer-events:visiblePainted}}
        @layer high{#f{pointer-events:none;pointer-events:revert-layer}}
        *{margin:0}svg{display:block;pointer-events:none}
        </style><svg width=100 height=100><circle id=f cx=50 cy=50 r=35 pointer-events="none"/></svg>"#,
    );
    let got=s.eval_script(r#"
      const f=document.getElementById('f');
      const read=()=>getComputedStyle(f).pointerEvents+'/'+(document.elementFromPoint(50,50)?.id||'-');
      const checks=[read()];
      f.style.cssText='pointer-events:visibleStroke;pointer-events:garbage';
      checks.push(f.style.pointerEvents,read());
      f.style.setProperty('--Policy','all');
      f.style.setProperty('pointer-events','var(--Policy)');
      checks.push(f.style.pointerEvents,read());
      f.style.setProperty('--Policy','garbage');
      checks.push(read());
      f.style.pointerEvents='initial';
      checks.push(read());
      f.style.removeProperty('pointer-events');
      checks.push(read());
      checks.join('|')
    "#).unwrap();
    assert_eq!(got,"visiblepainted/f|visiblestroke|visiblestroke/-|var(--Policy)|all/f|none/-|auto/f|visiblepainted/f");
}
