//! CSS Fonts 4 §6.3.1、§6.3.2 和 §7.2。比较同一字体、方向和字串的实际字素矩形。
use super::{base_options, conformance_fonts_dir, glyph_metrics, render_html, GlyphMetricsBackend};

/// 每组仅改变字偶距或字体特性，原文、字面和段落方向完全相同。
fn pairs(
    backend: GlyphMetricsBackend,
    axis: &str,
    font: &str,
    text: &str,
    settings: &[&str],
    available: f64,
) -> Vec<Vec<(f64, f64, f64)>> {
    let vertical = axis != "horizontal-tb";
    let length = if vertical { "height" } else { "width" };
    let mut html = format!(
        r#"<!doctype html><html><link rel="stylesheet" href="fonts.css"><style>
        body,p{{margin:0}}p{{font:48px/60px var(--fl-font-{font});writing-mode:{axis};
        {length}:{available}px;word-break:break-all;text-spacing-trim:space-all}}</style><body>"#
    );
    for setting in settings {
        html.push_str(&format!(r#"<p style="{setting}">{text}</p>"#));
    }
    let fonts = conformance_fonts_dir().unwrap();
    let dump = glyph_metrics::with_backend(backend, || {
        render_html(&html, &fonts, &base_options("spec/kerning.html"))
            .unwrap()
            .layout_dump
    });
    let body = &dump.root.children[1];
    assert_eq!(body.children.len(), settings.len());
    body.children
        .iter()
        .map(|p| {
            let clusters = &p.texts[0].clusters;
            assert_eq!(clusters.len(), text.chars().count());
            clusters
                .iter()
                .map(|c| {
                    assert_eq!(c.rects.len(), 1);
                    let r = c.rects[0];
                    if vertical {
                        (r.x - p.rect.x, r.y - p.rect.y, r.height)
                    } else {
                        (r.y - p.rect.y, r.x - p.rect.x, r.width)
                    }
                })
                .collect()
        })
        .collect()
}

const DISABLE: &str = "font-kerning:none";
const EXPLICIT: &str = "font-feature-settings:'kern' 0";

#[test]
fn sideways_pairs_follow_the_shaping_axis_and_explicit_settings_win() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for axis in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let group = pairs(
            GlyphMetricsBackend::Exact,
            axis,
            "latin",
            "RWAV",
            &[
                DISABLE,
                EXPLICIT,
                "font-kerning:normal",
                "font-kerning:none;font-feature-settings:'kern' 1",
                "font-kerning:normal;font-feature-settings:'kern' 0",
                "font-kerning:none;font-feature-settings:'vkrn' 1",
            ],
            400.,
        );
        assert_ne!(group[1], group[2], "字体需含可见的字偶调整 {axis}");
        assert_eq!(group[0], group[1], "{axis}");
        assert_eq!(group[3], group[2], "{axis}");
        assert_eq!(group[4], group[1], "{axis}");
        assert_eq!(group[5], group[1], "{axis}");
    }
}

#[test]
fn sideways_kerning_also_controls_break_measurement() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for axis in ["vertical-lr", "vertical-rl"] {
        let options = [DISABLE, EXPLICIT, "font-kerning:normal"];
        let single = pairs(
            GlyphMetricsBackend::Exact,
            axis,
            "latin",
            "RW",
            &options,
            400.,
        );
        let widths = single.iter().map(|p| p[1].1 + p[1].2).collect::<Vec<_>>();
        assert!(widths[1] > widths[2] + 0.5, "{axis} {widths:?}");
        let group = pairs(
            GlyphMetricsBackend::Exact,
            axis,
            "latin",
            "RW",
            &options,
            (widths[1] + widths[2]) / 2.,
        );
        assert_eq!(group[0], group[1], "{axis} {widths:?}");
        assert_ne!(group[1][0].0, group[1][1].0);
        assert_eq!(group[2][0].0, group[2][1].0);
    }
}

#[test]
fn normal_uses_supported_proportional_widths_only_on_the_active_axis() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for (axis, feature) in [
        ("horizontal-tb", "palt"),
        ("vertical-rl", "vpal"),
        ("vertical-lr", "vpal"),
    ] {
        let enable = format!("font-feature-settings:'{feature}' 1");
        let disable = format!("font-kerning:normal;font-feature-settings:'{feature}' 0");
        let group = pairs(
            GlyphMetricsBackend::Exact,
            axis,
            "japanese",
            "カタカナ",
            &[
                "font-kerning:normal",
                &enable,
                "font-kerning:auto",
                &disable,
                &format!("font-kerning:normal;font-feature-settings:'{feature}' 0,'{feature}' 1"),
                &format!("font-kerning:normal;font-feature-settings:'{feature}' 1,'{feature}' 0"),
            ],
            400.,
        );
        assert_ne!(group[1], group[2], "{axis} 的字体需有 {feature}");
        assert_eq!(group[0], group[1], "{axis} {feature}");
        assert_eq!(group[3], group[2], "{axis} {feature}");
        assert_eq!(group[4], group[1], "{axis} {feature}");
        assert_eq!(group[5], group[2], "{axis} {feature}");
    }
}

#[test]
fn archived_metrics_keep_the_writing_mode_rule_for_sideways_text() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for backend in [
        GlyphMetricsBackend::DirectWrite,
        GlyphMetricsBackend::FreeType,
    ] {
        for axis in ["vertical-lr", "vertical-rl"] {
            let group = pairs(
                backend,
                axis,
                "latin",
                "RWAV",
                &[DISABLE, "font-kerning:auto", EXPLICIT],
                400.,
            );
            assert_eq!(group[0], group[1], "{backend:?} {axis}");
            assert_ne!(group[1], group[2], "{backend:?} {axis}");
        }
    }
}

#[test]
fn mixed_upright_and_sideways_runs_resolve_features_independently() {
    if conformance_fonts_dir().is_none() {
        return;
    }
    for axis in ["vertical-lr", "vertical-rl"] {
        let group = pairs(
            GlyphMetricsBackend::Exact,
            axis,
            "japanese",
            "カタRWカナ",
            &[
                "font-family:var(--fl-font-latin),var(--fl-font-japanese);font-kerning:normal",
                "font-family:var(--fl-font-latin),var(--fl-font-japanese);font-feature-settings:'kern' 1,'vpal' 1",
                "font-family:var(--fl-font-latin),var(--fl-font-japanese);font-kerning:none",
                "font-family:var(--fl-font-latin),var(--fl-font-japanese);font-feature-settings:'kern' 0,'vkrn' 0",
            ],
            480.,
        );
        assert_eq!(group[0], group[1], "{axis}");
        assert_eq!(group[2], group[3], "{axis}");
        assert_ne!(group[0][0].2, group[2][0].2, "{axis} 直立片假名");
        assert_ne!(group[0][2].2, group[2][2].2, "{axis} 侧转西文");
    }
}
