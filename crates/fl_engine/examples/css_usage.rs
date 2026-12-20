//! X1 本机 CSS 统计。只输出固定标签，原始 CSS、选择器和 G3 私有键名均不离开进程。
#[path = "../src/css_comments.rs"]
mod css_comments;
#[path = "../src/sheet_items.rs"]
mod sheet_items;
use fl_engine::{
    data_url::{is_data_url, parse_data_url},
    dom::{DomTree, StyleSource},
    fonts::FontRegistry,
    local_resource::{ResourceKind, ResourceProvider, ResourceRoot},
    style::{load_document_styles_in, unsupported},
};
use fl_selectors::{Combinator, Complex, ParseOptions, PseudoClass, PseudoElement};
use sheet_items::{at_name, declaration_parts, items, Item};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufRead, Read, Write},
    path::Path,
    sync::{Arc, OnceLock},
};

type Counts = BTreeMap<String, usize>;
const LIMIT: u64 = 8 * 1024 * 1024;
struct Offline;
impl ResourceProvider for Offline {
    fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
        None
    }
}
fn property(key: &str) -> &str {
    static NAMES: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    if key.starts_with("--") {
        return "custom";
    }
    let names = NAMES.get_or_init(|| {
        include_str!("css_properties.txt")
            .split_ascii_whitespace()
            .collect()
    });
    if names.contains(key) {
        key
    } else {
        "other"
    }
}
fn rule(name: &str) -> &str {
    match name {
        "charset"
        | "import"
        | "namespace"
        | "media"
        | "layer"
        | "scope"
        | "supports"
        | "container"
        | "font-face"
        | "page"
        | "keyframes"
        | "-webkit-keyframes"
        | "counter-style"
        | "font-feature-values"
        | "property"
        | "document"
        | "-moz-document"
        | "starting-style"
        | "viewport"
        | "font-palette-values" => name,
        _ => "other",
    }
}

fn value_kind(value: &str) -> &str {
    match value {
        "inherit" | "initial" | "unset" | "revert" | "revert-layer" | "none" | "auto"
        | "normal" | "block" | "inline" | "inline-block" | "flex" | "inline-flex" | "grid"
        | "inline-grid" | "table" | "contents" | "absolute" | "relative" | "fixed" | "sticky"
        | "static" | "left" | "right" | "center" | "justify" | "hidden" | "visible" | "scroll"
        | "clip" | "ellipsis" | "pre" | "pre-wrap" | "pre-line" | "nowrap" | "break-word"
        | "break-all" | "keep-all" | "anywhere" | "bold" | "italic" | "underline"
        | "vertical-rl" | "vertical-lr" | "horizontal-tb" | "pointer" | "transparent"
        | "currentcolor" | "solid" | "dotted" | "dashed" | "text" | "both" | "all" | "0" => value,
        v if v.starts_with(['\'', '"']) => "string",
        v if v.contains("url(") => "url",
        v if v.contains("var(") => "variable",
        v if v.contains("gradient(") => "gradient",
        v if v.contains("calc(") => "calc",
        v if v.starts_with('#') || v.starts_with("rgb") || v.starts_with("hsl") => "color",
        v if v.contains('(') => "function",
        v if v.contains(char::is_whitespace) => "compound",
        v if v.ends_with('%') => "percent",
        v if v.ends_with("px") => "px",
        v if v.ends_with("rem") => "rem",
        v if v.ends_with("em") => "em",
        v if v.parse::<f64>().is_ok() => "number",
        _ => "other",
    }
}
fn add(counts: &mut Counts, key: impl Into<String>, n: usize) {
    if n > 0 {
        *counts.entry(key.into()).or_default() += n;
    }
}
fn selectors(counts: &mut Counts, list: &[Complex]) {
    for complex in list {
        if let Some(p) = &complex.pseudo_element {
            add(
                counts,
                match p {
                    PseudoElement::Before => "selector:before",
                    PseudoElement::After => "selector:after",
                    PseudoElement::Marker => "selector:marker",
                    PseudoElement::FirstLetter => "selector:first-letter",
                    _ => "selector:pseudo-element",
                },
                1,
            );
        }
        for (comb, s) in &complex.parts {
            if *comb != Combinator::None {
                add(
                    counts,
                    match comb {
                        Combinator::Child => "selector:child",
                        Combinator::Descendant => "selector:descendant",
                        _ => "selector:sibling",
                    },
                    1,
                );
            }
            add(counts, "selector:class", s.classes.len());
            add(counts, "selector:id", s.ids.len());
            add(counts, "selector:attribute", s.attrs.len());
            if s.tag.is_some() {
                add(counts, "selector:tag", 1);
            }
            if s.is_empty() {
                add(counts, "selector:universal", 1);
            }
            for p in &s.pseudos {
                let label = match p {
                    PseudoClass::Has(_) => "has",
                    PseudoClass::Is(_) => "is",
                    PseudoClass::Where(_) => "where",
                    PseudoClass::Not(_) => "not",
                    PseudoClass::Nth { .. } => "nth",
                    PseudoClass::Hover => "hover",
                    PseudoClass::Focus => "focus",
                    PseudoClass::Root => "root",
                    PseudoClass::Checked => "checked",
                    PseudoClass::Never => "inactive",
                    PseudoClass::Scope => continue,
                    _ => "pseudo-class",
                };
                add(counts, format!("selector:{label}"), 1);
                match p {
                    PseudoClass::Is(sub)
                    | PseudoClass::Where(sub)
                    | PseudoClass::Not(sub)
                    | PseudoClass::Has(sub)
                    | PseudoClass::Nth { of: Some(sub), .. } => selectors(counts, sub),
                    _ => (),
                }
            }
        }
    }
}

fn sheet(counts: &mut Counts, text: &str, decls: bool, depth: usize) -> Result<(), ()> {
    if depth > 64 {
        return Err(());
    }
    for part in items(text, decls) {
        match part {
            Item::Decl(raw) => {
                let Some((key, val, important)) = declaration_parts(raw) else {
                    continue;
                };
                let name = key.to_ascii_lowercase();
                let key = property(&name);
                add(counts, format!("property:{key}"), 1);
                let lower = val.to_ascii_lowercase();
                let value = if key == "custom" || key == "other" {
                    "opaque"
                } else {
                    value_kind(&lower)
                };
                add(counts, format!("value:{key}:{value}"), 1);
                if important {
                    add(counts, "declaration:important", 1);
                }
            }
            Item::Statement(prelude) => {
                let (name, _) = at_name(prelude);
                add(counts, format!("at:{}", rule(&name)), 1);
                if name == "import" {
                    add(counts, "resource:import", 1);
                }
            }
            Item::Block(prelude, body) if prelude.starts_with('@') => {
                let (name, _) = at_name(prelude);
                add(counts, format!("at:{}", rule(&name)), 1);
                match name.as_str() {
                    "keyframes" | "-webkit-keyframes" => {
                        for frame in items(body, false) {
                            if let Item::Block(_, declarations) = frame {
                                sheet(counts, declarations, true, depth + 1)?;
                            }
                        }
                    }
                    "font-face" | "page" | "counter-style" | "property" => {
                        sheet(counts, body, true, depth + 1)?
                    }
                    "scope" => sheet(counts, body, true, depth + 1)?,
                    "layer" | "media" | "container" | "supports" | "starting-style" => {
                        sheet(counts, body, decls, depth + 1)?
                    }
                    _ => (),
                }
            }
            Item::Block(prelude, body) => {
                let parent = [Complex::scope()];
                let opts = ParseOptions {
                    nest_parent: decls.then_some(&parent),
                    namespaces: &[],
                };
                match fl_selectors::parse_selector_list(prelude, &opts) {
                    Ok(list) => selectors(counts, &list),
                    Err(_) => add(counts, "gap:selector:unparsed", 1),
                }
                sheet(counts, body, true, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn scan(html: &str) -> Result<Counts, ()> {
    let dom = DomTree::parse(html);
    if dom.nodes.len() > 100_000 {
        return Err(());
    }
    let mut counts = Counts::new();
    let mut stack = vec![(dom.document, 0)];
    while let Some((id, depth)) = stack.pop() {
        if depth > 256 {
            return Err(());
        }
        let node = dom.node(id);
        if let Some(css) = dom.attr(id, "style") {
            sheet(&mut counts, &css_comments::strip_css_comments(css), true, 0)?;
        }
        stack.extend(node.children.iter().map(|&child| (child, depth + 1)));
    }
    for (_, source) in dom.stylesheet_owners() {
        let css = match source {
            StyleSource::Inline(text) => text,
            StyleSource::Link(href) if is_data_url(&href) => {
                let data = parse_data_url(&href).map_err(|_| ())?;
                if data.media_type != "text/css" {
                    add(&mut counts, "resource:invalid", 1);
                    continue;
                }
                data.decode_text()
            }
            StyleSource::Link(_) => {
                add(&mut counts, "resource:external", 1);
                continue;
            }
        };
        sheet(
            &mut counts,
            &css_comments::strip_css_comments(&css),
            false,
            0,
        )?;
    }
    let (result, g3) = unsupported::collect(|| {
        let engine = load_document_styles_in(
            &dom,
            Path::new(""),
            &ResourceRoot::package(Arc::new(Offline)),
            None,
            &mut FontRegistry::new(),
        )?;
        engine.compute_tree_with_viewport(&dom, 360., 640.);
        Ok::<(), String>(())
    });
    result.map_err(|_| ())?;
    for (kind, entries) in [
        ("property", g3.unknown_properties),
        ("value", g3.unsupported_values),
        ("at", g3.unknown_at_rules),
    ] {
        for (name, count) in entries {
            let label = if kind == "at" {
                rule(&name)
            } else {
                property(&name)
            };
            add(&mut counts, format!("gap:{kind}:{label}"), count);
        }
    }
    Ok(counts)
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut line = Vec::new();
        let n = input
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if n as u64 > LIMIT || !line.ends_with(b"\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let result = serde_json::from_slice::<String>(&line)
            .ok()
            .and_then(|html| scan(&html).ok());
        serde_json::to_writer(&mut output, &result)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_original_declarations_but_diagnose_only_matching_rules() {
        let report=scan(r#"<style>
            /* .hidden { margin: 0; } */
            #private > .secret:is(span, i)::before { content:"hidden; name"; color: bad-private }
            .absent { invalid-secret: private; width: 8px }
            @media (min-width: 300px) {p{display:block;display:block}}
            @keyframes x {from {opacity:0} to{opacity:1}}
            @private-rule {other: 0}
        </style><p id="private" style="--secret: private; font:italic 15px serif !important"><span class="secret">private</span></p>"#).unwrap();
        assert_eq!(report["property:display"], 2);
        assert_eq!(report["property:content"], 1);
        assert_eq!(report["selector:class"], 2);
        assert_eq!(report["selector:before"], 1);
        assert_eq!(report["selector:is"], 1);
        assert_eq!(report["selector:child"], 1);
        assert_eq!(report["property:width"], 1);
        assert_eq!(report["property:font"], 1);
        assert!(!report.contains_key("property:font-size"));
        assert_eq!(report["property:custom"], 1);
        assert_eq!(report["declaration:important"], 1);
        assert_eq!(report["property:opacity"], 2);
        assert_eq!(report["at:keyframes"], 1);
        assert_eq!(report["gap:at:other"], 1);
        assert_eq!(report["gap:value:color"], 1);
        assert!(!report.contains_key("gap:property:other"));
        assert!(!report.contains_key("property:margin"));
        let serialized = serde_json::to_string(&report).unwrap();
        for secret in ["private", "secret", "hidden", "absent", "15px"] {
            assert!(!serialized.contains(secret));
        }
    }

    #[test]
    fn styles_are_offline_and_values_are_bucketed() {
        let report=scan(r#"<link rel="stylesheet" href="private.css">
            <link rel="stylesheet" href="data:text/css,p%7Bcolor:red%7D">
            <style>@import 'https://example.org/private.css'; p {background:url('private.png');color:var(--private)}
            .outer{& > a {width: 12.5rem}}
            </style><p style="color: red; border: 1px solid blue">private</p>"#).unwrap();
        assert_eq!(report["resource:external"], 1);
        assert_eq!(report["resource:import"], 1);
        assert_eq!(report["property:color"], 3);
        assert_eq!(report["value:color:variable"], 1);
        assert_eq!(report["value:background:url"], 1);
        assert_eq!(report["value:width:rem"], 1);
        assert!(!serde_json::to_string(&report).unwrap().contains("private"));
    }
}
