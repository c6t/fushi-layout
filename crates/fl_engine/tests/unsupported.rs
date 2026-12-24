use std::{fs, process::Command};

#[test]
fn diagnostic_does_not_change_layout_or_export_values() {
    let dir = std::env::temp_dir().join(format!("fl-css-diag-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let html = dir.join("sample.html");
    let report = dir.join("sub/report.json");
    let out = dir.join("tree.json");
    fs::write(&html,r#"<!doctype html><style>@unknown-rule {} @another-test; p { unknown-prop: secret; color: bad-value; width:20px; font-size:16px; direction:ltr; writing-mode:horizontal-tb; --private: secret; }</style><p>private body</p><p>private body</p>"#).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fl-engine"));
    cmd.arg(&html).arg("--out").arg(&out);
    assert!(cmd.status().unwrap().success());
    let before = fs::read(&out).unwrap();
    assert!(cmd
        .arg("--unsupported-out")
        .arg(&report)
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(out).unwrap());
    let data = fs::read_to_string(&report).unwrap();
    assert!(!data.contains("secret") && !data.contains("private") && !data.contains("bad-value"));
    let counts: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(counts["unknown_properties"]["unknown-prop"], 1);
    assert_eq!(counts["unsupported_values"]["color"], 1);
    assert_eq!(counts["unknown_at_rules"]["unknown-rule"], 1);
    assert_eq!(counts["unknown_at_rules"]["another-test"], 1);
    assert!(counts["unknown_properties"].get("width").is_none());
    assert_eq!(counts["unknown_properties"].as_object().unwrap().len(), 1);
    assert_eq!(counts["unsupported_values"].as_object().unwrap().len(), 1);
    assert!(counts["dom_calls"].is_null());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn script_counts_require_an_executed_document() {
    let dir = std::env::temp_dir().join(format!("fl-dom-diag-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("conformance/corpus/dict/mdx/iframe-content-script.html");
    let report = dir.join("script.json");
    let tree = dir.join("tree.json");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fl-engine"));
    cmd.arg(page).arg("--scripts").arg("--out").arg(&tree);
    assert!(cmd.status().unwrap().success());
    let before = fs::read(&tree).unwrap();
    assert!(cmd
        .arg("--unsupported-out")
        .arg(&report)
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(tree).unwrap());
    let data: serde_json::Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(data["dom_calls"], 0);
    assert_eq!(data["script_errors"], 0);
    assert_eq!(data["media_denied"], 0);
    assert_eq!(data["render_succeeded"], true);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn transition_support_does_not_hide_invalid_values_or_unknown_properties() {
    let dir = std::env::temp_dir().join(format!("fl-transition-diag-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let html = dir.join("test.html");
    let report = dir.join("report.json");
    let out = dir.join("tree.json");
    fs::write(
        &html,
        r#"<!doctype html><style>
    p { transition: opacity .35s ease-out, filter .2s linear;
        transition: opacity 2s, none; transition-duration: -100ms;
        transition-mystery: 2s; transition-behavior: allow-discrete; }
    @supports (transition:opacity .2s ease-out) {p { height: 19px; }}
    @supports (transition:opacity .2s, none) {p { never-supported: no; }}
    </style><p>ABC</p>"#,
    )
    .unwrap();
    assert!(Command::new(env!("CARGO_BIN_EXE_fl-engine"))
        .arg(&html)
        .arg("--out")
        .arg(&out)
        .arg("--unsupported-out")
        .arg(&report)
        .status()
        .unwrap()
        .success());
    let counts: serde_json::Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(
        counts["unknown_properties"],
        serde_json::json!({"transition-mystery":1})
    );
    assert_eq!(
        counts["unsupported_values"],
        serde_json::json!({"transition":1,"transition-duration":1})
    );
    fs::remove_dir_all(dir).unwrap();
}
