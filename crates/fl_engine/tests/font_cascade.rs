//! CSS Fonts 4 §2.7。标题不是普通 div，在忽略简写时会采用 UA 的字号和字重。
use std::path::PathBuf;
use std::sync::Arc;

use fl_engine::script_layout::EngineLayout;
use fl_engine::{style::MatrixInjection, RenderOptions};
use fl_script::{LayoutProvider, ScriptConfig, ScriptSession};

fn session(css: &str) -> ScriptSession {
    let html = format!(
        "<!doctype html><html><head><style>\
        @font-face{{font-family:T;src:url(assets/ahem.woff)}}\
        body{{margin:0;font:10px/20px T}} h2{{margin:0;width:170px;word-break:break-all}}{css}\
        </style></head><body><h2 id=h>ZZZZZZZZZZZZZ</h2></body></html>"
    );
    let options = RenderOptions {
        case_id: "unit/font-cascade.html".into(),
        viewport_width: 400.,
        viewport_height: 320.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
    };
    let config = ScriptConfig {
        layout_provider: Some(Arc::new(EngineLayout::new(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus"),
            options,
        )) as Arc<dyn LayoutProvider>),
        ..ScriptConfig::default()
    };
    ScriptSession::new(&html, config).unwrap()
}

#[test]
fn heading_line_breaks_are_measured_with_the_winning_font() {
    let mut s = session("h2{font:inherit}");
    let result=s.eval_script(r#"
        var h=document.getElementById('h'),style=getComputedStyle(h);
        function measure(){return [style.fontSize,style.lineHeight,style.fontWeight,h.offsetHeight].join('/')}
        var out=[measure()];
        h.style.cssText='font:revert';out.push(measure());
        h.style.cssText='font:16px/25px T;font:var(--missing)';out.push(measure());
        h.style.cssText='font:var(--header,inherit);line-height:22px';out.push(measure());
        h.style.setProperty('--header','italic 20px/30px T');out.push(measure());
        h.style.removeProperty('--header');out.push(measure());
        out.join('|')
    "#).unwrap();
    assert_eq!(result,"10px/20px/400/20|15px/20px/700/40|10px/20px/400/20|10px/22px/400/22|20px/22px/400/44|10px/22px/400/22");
}

#[test]
fn cssom_inherits_the_computed_values_and_resets_omitted_components() {
    let mut s = session(
        r#"body{font:italic small-caps 510 condensed 10px/20px T;font-optical-sizing:none;font-kerning:none;font-variant-numeric:tabular-nums;font-variation-settings:"wght" 570;font-feature-settings:"liga" 0;font-variant-east-asian:ruby;font-variant-position:super;font-language-override:"JPN";font-size-adjust:0.48}
        h2{font:inherit}"#,
    );
    let out=s.eval_script(r#"
        var h=document.getElementById('h'),c=getComputedStyle(h);
        function fonts(){return [c.fontStyle,c.fontVariantCaps,c.fontWeight,c.fontStretch,c.fontSize,c.lineHeight,c.fontFamily,
           c.fontOpticalSizing,c.fontKerning,c.fontVariantNumeric,c.fontVariationSettings,c.fontFeatureSettings,
           c.fontVariantEastAsian,c.fontVariantPosition,c.fontLanguageOverride,c.fontSizeAdjust].join('|')}
        var result=[fonts()];h.style.cssText='font:12px/20px T';result.push(fonts());result.join(';')
    "#).unwrap();
    assert_eq!(
        out,
        r#"italic|small-caps|510|75%|10px|20px|T|none|none|tabular-nums|"wght" 570|"liga" 0|ruby|super|"JPN"|0.48;normal|normal|400|100%|12px|20px|T|auto|auto|normal|normal|normal|normal|normal|normal|none"#
    );
}

#[test]
fn feature_queries_use_the_same_grammar_as_the_cascade() {
    let mut s=session("@supports (font:inherit){h2{font:inherit}}@supports (font:italic 12px/20px T){h2{line-height:21px}}@supports (font:10px inherit){h2{line-height:99px}}");
    let out = s
        .eval_script(
            "var c=getComputedStyle(document.getElementById('h')); c.fontSize+' '+c.lineHeight",
        )
        .unwrap();
    assert_eq!(out, "10px 21px");
}

#[test]
fn variant_shorthand_and_font_shorthand_require_representable_components() {
    let mut s = session("h2{font:inherit}");
    let result=s.eval_script(r#"
        var h=document.getElementById('h'),c=getComputedStyle(h),result=[];
        function check(decl){h.style.cssText=decl;result.push(c.font+'/'+c.fontVariant);}
        check('font:italic small-caps 12px T');
        check('font:inherit;font-kerning:none');
        check('font:inherit;font-variant:small-caps ruby super tabular-nums text');
        check('font:inherit;font-variant:none');
        check('font:inherit;font-variant:none;font-variant-position:sub');
        check('font:inherit;font-variant-alternates:swash(a) historical-forms stylistic(A)');
        check('font:inherit;font-variant:var(--missing,small-caps ruby);font-variant-east-asian:normal');
        check('font:inherit;font-width:75%');
        result.join('|')
    "#).unwrap();
    assert_eq!(result,concat!(
        "italic small-caps 12px T/small-caps|/normal|/small-caps tabular-nums ruby super text|/none|/|",
        "/stylistic(A) historical-forms swash(a)|small-caps 10px / 20px T/small-caps|condensed 10px / 20px T/normal"));
}

#[test]
fn literal_names_and_generics_keep_their_identity_across_inheritance() {
    let mut s = session("h2{font:inherit}");
    let result=s.eval_script(r#"
        var h=document.getElementById('h'), c=getComputedStyle(h),result=[];
        for (let f of ['"inherit"','"default"','"monospace"','monospace','"A,B", serif','"A B"','"var(--face)"']) {
            document.body.style.cssText = 'font:medium '+f;
            result.push(c.fontFamily+':'+c.fontSize);
        }
        h.style.cssText='font:10px MyFont;font:var(--f,initial)';result.push(c.fontFamily);
        result.join('|')
    "#).unwrap();
    assert_eq!(
        result,
        r#""inherit":16px|"default":16px|"monospace":16px|monospace:13px|"A,B", serif:16px|"A B":16px|"var(--face)":16px|serif"#
    );
}

#[test]
fn width_alias_and_font_variants_participate_in_the_cascade() {
    let mut s = session(
        r#"
      @layer base,override;
      @layer base{h2{font-width:condensed;font-variant:tabular-nums small-caps jis04 emoji}}
      @layer override{h2{font-width:expanded;font-variant:none;font:var(--absent, revert-layer)}}
    "#,
    );
    let out=s.eval_script(r#"
       var h=document.getElementById('h'),c=getComputedStyle(h);
       function show(){return [c.fontWidth,c.fontStretch,c.fontVariant,c.fontVariantEmoji].join('/')}
       var res=[show()];
       h.style.cssText='font-width:130% !important;font:initial';
       res.push(show());
       h.style.cssText='font:inherit;font-variant-emoji:unicode;font:var(--bad)';
       res.push(show());
       res.join('|')
    "#).unwrap();
    assert_eq!(out,"75%/75%/small-caps tabular-nums jis04 emoji/emoji|130%/130%/normal/normal|100%/100%/normal/normal");
}

#[test]
fn opentype_tags_roundtrip_in_stylesheets_supports_and_computed_style() {
    let mut s = session(
        r#"
        body {
            font-feature-settings: 'kern' 2, 'a,bc', '\6b ern' off;
            font-variation-settings: 'w\67 ht' 200, 'a,bc' -.5, 'wght' 6.25e2, 'a\'bc' +2;
            font-language-override: '\54 RK';
            font-variant: small-caps styleset(\31 old,Pi\,a,Pi\)b,a\:b,left\;right);
        }
        h2 { font: inherit; font-language-override: 'TRK extra'; font-feature-settings: 'kern' 9, 'bad'; }
        @supports (font-feature-settings: 'say\'' on) { h2 { line-height: 21px; } }
        @supports (font-variation-settings: 'wght' 4.) { h2 { line-height: 88px; } }
    "#,
    );
    let result = s
        .eval_script(
            r#"
        var h=document.getElementById('h'), c=getComputedStyle(h);
        [c.fontFeatureSettings,c.fontVariationSettings,c.fontLanguageOverride,
            c.fontVariantCaps,c.fontVariantAlternates,c.lineHeight].join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#""a,bc", "kern" 0|"a'bc" 2, "a,bc" -0.5, "wght" 625|"TRK"|small-caps|styleset(\31 old, Pi\,a, Pi\)b, a\:b, left\;right)|21px"#
    );
}

#[test]
fn escaped_feature_names_survive_variable_substitution_and_computed_reassignment() {
    let mut s = session(
        r#"
        h2 {
            --alt: styleset(S\,T)stylistic(a\ b);
            font-variant: small-caps var(--alt);
            font-feature-settings: "k\65 rn" off, "say\"" \6f n;
        }
    "#,
    );
    let result = s.eval_script(r#"
        var h=document.getElementById('h'), c=getComputedStyle(h);
        function values(){return c.fontVariantAlternates+'|'+c.fontFeatureSettings;}
        var initial=values();
        h.style.cssText='font-variant-alternates:'+c.fontVariantAlternates+';font-feature-settings:'+c.fontFeatureSettings;
        initial+';'+values()
    "#).unwrap();
    let expected = r#"stylistic(a\ b) styleset(S\,T)|"kern" 0, "say\"""#;
    assert_eq!(result, format!("{expected};{expected}"));
}
