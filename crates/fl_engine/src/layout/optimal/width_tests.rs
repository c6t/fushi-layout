//! 对照最终绘制的整形路径，既检查数值相等，也限制逐行重算的比例。
use std::cell::Cell;

thread_local! {
    static CHECK_WIDTHS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

pub(super) fn observe(quick: Option<f64>, direct: impl FnOnce() -> f64, start: usize, fit: usize) {
    if let Some((count, hits)) = CHECK_WIDTHS.get() {
        CHECK_WIDTHS.set(Some((count + 1, hits + usize::from(quick.is_some()))));
        if let Some(width) = quick {
            assert_eq!(width, direct(), "候选区间 {start}..{fit}");
        }
    }
}

/// 使用真实字体和实际候选。不能把含西文标点的长段全部退回逐行整形。
#[test]
fn line_widths_reuse_interior_punctuation_without_rounding_drift() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts = root.join("conformance/fonts");
    if !fonts.join("files").exists() {
        return;
    }
    let options = crate::RenderOptions {
        case_id: "spec/paragraph-widths.html".to_owned(),
        viewport_width: 420.,
        viewport_height: 520.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "1.6".to_owned(),
        matrix_injection: crate::style::MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(root),
    };
    for (lang, style, passage, font, min_percent) in [
        (
            "en",
            "",
            "“I’ll take it,” said the office clerk. He can’t see the co‑author’s note — it’s still in the box. ",
            "NotoSerif",
            80,
        ),
        (
            "el",
            "word-break:break-all;letter-spacing:-.2px",
            "Latin <span>’Αoz</span> τη <span>’äο</span> τέλος. ",
            "NotoSerif",
            50,
        ),
        (
            "zh",
            "writing-mode:vertical-lr;height:235px;text-spacing-trim:trim-all",
            "抬头看，白云在天上随风而动。·小鸟向南飞。",
            "NotoSansSC",
            35,
        ),
        (
            "fr",
            "letter-spacing:0.075px",
            "« Voici l’été », dit l’élève. Il s’arrête à côté du café — un après-midi à l’ombre. ",
            "NotoSerif",
            80,
        ),
        (
            "de",
            "font-size:17.25px",
            "„Schöne Grüße“, ruft die Ärztin. Für diese Straße gibt’s heute keine Pläne mehr. ",
            "NotoSerif",
            80,
        ),
        (
            "fr",
            "word-spacing:0.2px",
            "Les fêtes d’été, la fête d’hiver et leurs chansons. ",
            "NotoSerif",
            80,
        ),
        (
            "el",
            "",
            "Τα παιδιά παίζουν μαζί και διαβάζουν ένα βιβλίο. ",
            "NotoSerif",
            80,
        ),
        (
            "ru",
            "",
            "Подходит поезд. «Пора!» — напомнил проводник. ",
            "NotoSerif",
            80,
        ),
        (
            "ja",
            "text-spacing-trim:trim-start",
            "「朝の空は青い。」『今日は晴れ』と書いた。",
            "NotoSansJP",
            45,
        ),
        (
            "zh",
            "text-spacing-trim:space-all",
            "“春天”，有人说。『花开了』，他又说。甲A和B乙。",
            "NotoSansSC",
            45,
        ),
        (
            "ko",
            "font-variant:small-caps;word-break:break-all;letter-spacing:1.25px",
            "ßｰ 책ｰ! 헤어지다. äｰ Ω습, 오래된 책을 읽고. ",
            "NotoSansKR",
            60,
        ),
        (
            "ko",
            "word-break:break-all",
            "한글과 English 단어를 섞어 쓴다. ‘구절’을 다시 읽는다. ",
            "NotoSansKR",
            45,
        ),
        (
            "ja",
            "writing-mode:vertical-rl;height:330px;text-spacing-trim:trim-start",
            "「あかい。」『青い』。山々の向こうに、青い岩があります。",
            "NotoSansJP",
            35,
        ),
        (
            "zh",
            "writing-mode:vertical-lr;height:264px;",
            "“春天”，有人说。『花开了』，他又说。甲A和B乙。",
            "NotoSansSC",
            20,
        ),
        (
            "fr",
            "",
            "«\u{202f}Il faut\u{202f}», dit-elle, «\u{202f}tout faire\u{202f}!\u{202f}» La forêt est pleine de sons. ",
            "NotoSerif",
            80,
        ),
        (
            "en",
            "overflow-wrap:anywhere;word-break:break-all",
            "o<span>ffi</span>ce, e&#x301;tude, an o<b>ffi</b>cial’s rôle. ",
            "NotoSerif",
            32,
        ),
        (
            "ja",
            "text-spacing-trim:trim-all",
            "全角１２３は、漢字（横組）と「句読点」を含む…［１］。",
            "NotoSansJP",
            45,
        ),
        (
            "zh",
            "text-spacing-trim:trim-start",
            "吴·林说：“你看，这是谁？”她道：‘老李。’新年！",
            "NotoSansSC",
            45,
        ),
        (
            "ja",
            "writing-mode:vertical-rl;height:311px;font-size:18.3px;letter-spacing:0.17px",
            "この本は、昨日読んだ本と違うものです。東京駅で買いました。",
            "NotoSansJP",
            60,
        ),
        (
            "ja",
            "line-break:strict",
            "前文<ruby>東京<rt>とうきょう</rt></ruby>の駅に着いた。『朝』に読む本。",
            "NotoSansJP",
            30,
        ),
        (
            "zh",
            "text-autospace:normal",
            "甲<span>AB</span><i>乙</i>丙丁<span>CD</span><b>戊</b>字间。 人们说，气候温和，风景清新。",
            "NotoSansSC",
            15,
        ),
        (
            "en",
            "font-variant:small-caps;font-size:17.9px",
            "A Short Experimental Phrase — it's the New York office. ",
            "NotoSerif",
            60,
        ),
        (
            "en",
            "writing-mode:vertical-rl;height:300px;font-size:17px",
            "Reading in Paris — A story in the late summer. ",
            "NotoSerif",
            55,
        ),
    ] {
        let text = passage.repeat(4);
        let html = format!(
            r#"<!doctype html><html lang="{lang}"><style>
              @font-face{{font-family:T;src:url(files/{font}.ttf)}}
              p{{font:16px/1.5 T;width:360px;text-align:justify;text-wrap-style:pretty;{style}}}
              </style><body><p>{text}</p></body>"#
        );
        CHECK_WIDTHS.set(Some((0, 0)));
        crate::render_html(&html, &fonts, &options).unwrap();
        let (count, hits) = CHECK_WIDTHS.take().unwrap();
        assert!(count > 40 && hits * 100 >= count * min_percent, "{lang} {hits}/{count}");
    }
}
