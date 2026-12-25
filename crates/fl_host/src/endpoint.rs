//! 宿主命令与回复。传输由调用端负责。资源根由宿主在构建实例时锁定，消息不能更改。
use crate::{
    overlay::{Highlight, Track},
    Error, Session, Snapshot, Version, View,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{ops::Range, path::Path};

pub(crate) mod chapter;
mod frames;
pub(crate) mod initial;
mod interactive;
mod patch;
use interactive::Scripts;

pub const PROTOCOL: u32 = 1;

fn package_parent(name: &str) -> Result<std::path::PathBuf, Error> {
    if name.contains(['\\', ':', '\0', '?', '#'])
        || name.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(Error::InvalidRequest);
    }
    Ok(Path::new(name)
        .parent()
        .ok_or(Error::InvalidRequest)?
        .to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    width: f64,
    height: f64,
    dpr: f64,
    font_size: f64,
    writing_mode: String,
    theme: String,
    #[serde(default)]
    pointers: Vec<crate::Pointer>,
    #[serde(default)]
    default_lang: Option<String>,
    #[serde(default)]
    kihon_hanmen: bool,
    #[serde(default)]
    hanging_punctuation: Option<bool>,
    #[serde(default)]
    harmonize_fonts: bool,
    #[serde(default)]
    punctuation_style: Option<String>,
}

impl Settings {
    fn checked(self) -> Result<View, Error> {
        if ![self.width, self.height, self.dpr, self.font_size]
            .into_iter()
            .all(|n| n.is_finite() && n > 0.)
            || !(6.0..=160.0).contains(&self.font_size)
            || !(0.5..=8.0).contains(&self.dpr)
            || !(1.0..=16384.0).contains(&(self.width * self.dpr))
            || !(1.0..=16384.0).contains(&(self.height * self.dpr))
            || (self.width * self.dpr).ceil() * (self.height * self.dpr).ceil() > 16_777_216.
        {
            return Err(Error::InvalidView);
        }
        let default_lang = match self.default_lang {
            Some(s) => {
                if s.len() > 64 || s.chars().any(char::is_control) {
                    return Err(Error::InvalidView);
                }
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let punctuation_style = match self.punctuation_style {
            Some(s) => {
                if s.chars().any(char::is_control) {
                    return Err(Error::InvalidView);
                }
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.eq_ignore_ascii_case("normal") {
                    Some("normal".to_owned())
                } else if trimmed.eq_ignore_ascii_case("kaiming") {
                    Some("kaiming".to_owned())
                } else if trimmed.eq_ignore_ascii_case("fullwidth") {
                    Some("fullwidth".to_owned())
                } else {
                    return Err(Error::InvalidView);
                }
            }
            None => None,
        };
        Ok(View {
            width: self.width,
            height: self.height,
            dpr: self.dpr,
            font_size: self.font_size,
            writing_mode: self.writing_mode,
            theme: self.theme,
            pointers: crate::Pointers::new(&self.pointers),
            default_lang,
            kihon_hanmen: self.kihon_hanmen,
            hanging_punctuation: self.hanging_punctuation,
            harmonize_fonts: self.harmonize_fonts,
            punctuation_style,
            ..View::default()
        })
    }
}

/// 客户端仍持有的解码位图，按最近使用顺序排列。只能在同一个排版版本内拼接。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retained {
    generation: u64,
    offsets: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum Request {
    LoadChapter {
        html: String,
        view: Settings,
        chapter: String,
        units: usize,
        entry: Option<String>,
    },
    PagePick {
        version: Version,
        page: usize,
        origin: chapter::pages::Point,
        focus: Option<chapter::pages::Point>,
    },
    NativePage {
        version: Version,
        target: chapter::pages::Target,
        retained: Option<chapter::pages::RetainedPages>,
    },
    FlowSelect {
        version: Version,
        origin: chapter::Boundary,
        focus: chapter::Boundary,
    },
    ChapterExtent {
        version: Version,
    },
    ReadingNodes {
        version: Version,
        visible: [f64; 2],
    },
    ReadingLink {
        version: Version,
        path: String,
        page: Option<usize>,
        visible: Option<[f64; 2]>,
    },
    ReadingWindow {
        version: Version,
        visible: Option<[f64; 2]>,
    },
    FirstVisibleUnit {
        version: Version,
    },
    ChapterPoints {
        version: Version,
        offsets: Vec<usize>,
    },
    RestoreProgress {
        version: Version,
        chapter: String,
        norm: u16,
    },
    RefreshChapter {
        version: Version,
        anchor: Option<chapter::Anchor>,
    },
    FreezeChapter {
        version: Version,
        chapter: String,
        units: Option<usize>,
    },
    RestoreFragment {
        version: Version,
        chapter: String,
        fragment: String,
    },
    RestoreAnchor {
        version: Version,
        anchor: chapter::Anchor,
    },
    Load {
        html: String,
        view: Settings,
        #[serde(default)]
        entry: Option<String>,
    },
    LoadResilient {
        #[serde(default)]
        report_console: bool,
        #[serde(default)]
        frame_document: Option<String>,
        #[serde(default)]
        script_preloads: Vec<String>,
        #[serde(default)]
        entry: Option<String>,
        html: String,
        view: Settings,
        scripts: bool,
    },
    LoadInteractive {
        #[serde(default)]
        frame_document: Option<String>,
        #[serde(default)]
        script_preloads: Vec<String>,
        html: String,
        view: Settings,
    },
    LoadRealtime {
        #[serde(default)]
        frame_document: Option<String>,
        #[serde(default)]
        script_preloads: Vec<String>,
        html: String,
        view: Settings,
    },
    Tick {
        version: Version,
        retained_views: Option<initial::RetainedViews>,
        elapsed_ms: u64,
    },
    Activate {
        version: Version,
        retained_views: Option<initial::RetainedViews>,
        x: f64,
        y: f64,
    },
    SetValue {
        version: Version,
        retained_views: Option<initial::RetainedViews>,
        x: f64,
        y: f64,
        value: String,
    },
    Reflow {
        version: Version,
        retained_views: Option<initial::RetainedViews>,
        view: Settings,
    },
    PreviewScroll {
        version: Version,
        x: f64,
        y: f64,
    },
    Scroll {
        version: Version,
        retained: Option<Retained>,
        x: f64,
        y: f64,
    },
    Hit {
        version: Version,
        x: f64,
        y: f64,
    },
    Highlight {
        version: Version,
        start: usize,
        end: usize,
        color: [u8; 4],
    },
    Search {
        version: Version,
        query: String,
    },
    Frame {
        version: Version,
    },
    Close,
}

pub struct Reply {
    pub metadata: Value,
    pub png: Vec<u8>,
}

impl Snapshot {
    pub fn metadata(&self) -> Value {
        self.frame_metadata(self.reading_metadata())
    }

    fn reading_metadata(&self) -> Value {
        Value::Array(crate::semantics::metadata(&self.text.semantics))
    }

    // 已经交付过的版面可以把节点展开推迟到派发出口。空值只在端点内部存在。
    fn retained_metadata(&self) -> Value {
        self.frame_metadata(Value::Null)
    }

    fn frame_metadata(&self, reading: Value) -> Value {
        let mut result = json!({"scroll":self.layout.script_geometry.viewport_scroll,
            "limits":self.layout.script_geometry.viewport_scroll_range,
            "document":self.version.document,"revision":self.version.revision,
            "schema":self.frame.schema,"viewport":self.frame.viewport,"dpr":self.frame.dpr});
        result["semantics"] = reading;
        let layer = self.layout.hit_map.pointer_layer(|route| {
            route
                .iter()
                .try_fold(&self.text.frame_access, |scope, ordinal| {
                    scope.0.get(ordinal)
                })
                .is_some()
        });
        if let Some(pointer) = layer {
            result["pointer"] = pointer;
        }
        if self.scroll_plan.is_some() {
            result["generation"] = json!(self.layout_revision);
            result["preview_scroll"] = json!(true);
            if self.page_origin.available() {
                result["page_origin"] = json!(true);
            }
        }
        result
    }

    pub fn png(&self) -> Result<Vec<u8>, Error> {
        let pixels = match &self.scroll_plan {
            Some(plan) => plan.rasterize(
                &self.frame,
                &self.fonts,
                self.layout.script_geometry.viewport_scroll,
            ),
            None => self.rasters.rasterize(&self.frame, &self.fonts),
        };
        let pixels = pixels.map_err(Error::Render)?;
        let png = pixels
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))?;
        if self.chapter_flow.is_some()
            && self.scroll_plan.is_some()
            && self.layout.script_geometry.viewport_scroll == [0., 0.]
        {
            self.page_origin.remember(pixels);
        }
        Ok(png)
    }
}

pub struct Endpoint {
    scripts: Scripts,
    card_commands: std::collections::BTreeSet<String>,
    session: Session,
    root: crate::Resources,
}

impl Endpoint {
    pub fn new(root: &Path) -> Result<Self, Error> {
        let root = crate::Resources::directory(root)?;
        Ok(Self {
            scripts: Scripts::Disabled,
            card_commands: Default::default(),
            session: Session::default(),
            root,
        })
    }

    /// 资源提供方由宿主指定，协议内的文档无法更改。
    pub fn package(provider: std::sync::Arc<dyn crate::ResourceProvider>) -> Self {
        Self {
            scripts: Scripts::Disabled,
            card_commands: Default::default(),
            session: Session::default(),
            root: crate::Resources::package(provider),
        }
    }

    /// 包模式下按可选条目键解析资源基准目录；目录模式拒绝传入 `entry`。
    fn package_root(&self, entry: Option<&str>) -> Result<crate::Resources, Error> {
        let mut root = self.root.clone();
        if let Some(key) = entry {
            if !root.dir.as_os_str().is_empty() {
                return Err(Error::InvalidRequest);
            }
            root.dir = package_parent(key)?;
        }
        Ok(root)
    }

    fn decode_request(protocol: u32, request: &[u8]) -> Result<Request, Error> {
        if protocol != PROTOCOL {
            return Err(Error::UnsupportedVersion);
        }
        if request.len() > 1_048_576 {
            return Err(Error::InvalidRequest);
        }
        serde_json::from_slice(request).map_err(|_| Error::InvalidRequest)
    }

    /// 静态加载成功后才释放上一个交互文档的脚本环境。
    fn load_static(&mut self, html: &str, view: View, entry: Option<&str>) -> Result<Reply, Error> {
        if self.session.closed {
            return Err(Error::Closed);
        }
        let root = self.package_root(entry)?;
        let reply = self.session.load_in(html, root, view, Self::frame)?;
        self.scripts.reset();
        Ok(reply)
    }

    /// 每个请求都检查协议版本，错误不包含输入正文或本机路径。
    pub fn dispatch(&mut self, protocol: u32, request: &[u8]) -> Result<Reply, Error> {
        let cmd = Self::decode_request(protocol, request)?;
        let delivery = cmd.view_delivery();
        let mut reply = match cmd {
            Request::Load { .. } | Request::LoadChapter { .. }
                if !self.session.closed && self.root.dir.as_os_str().is_empty() =>
            {
                self.static_request(request, cmd)
            }
            Request::LoadChapter {
                html,
                view,
                chapter,
                units,
                entry,
            } => self.load_chapter(&html, view.checked()?, chapter, units, entry),
            Request::PagePick {
                version,
                page,
                origin,
                focus,
            } => self.page_pick(version, page, origin, focus),
            Request::NativePage {
                version,
                target,
                retained,
            } => self.native_page(version, target, retained),
            Request::FlowSelect {
                version,
                origin,
                focus,
            } => self.flow_select(version, origin, focus),
            Request::ChapterExtent { version } => self.chapter_extent(version),
            Request::ReadingNodes { version, visible } => self.reading_nodes(version, visible),
            Request::ReadingLink {
                version,
                path,
                page,
                visible,
            } => self.reading_link(version, &path, page, visible),
            Request::ReadingWindow { version, visible } => self.reading_window(version, visible),
            Request::FirstVisibleUnit { version } => self.first_visible_unit(version),
            Request::ChapterPoints { version, offsets } => self.chapter_points(version, &offsets),
            Request::RestoreProgress {
                version,
                chapter,
                norm,
            } => self.restore_progress(version, &chapter, norm),
            Request::RefreshChapter { version, anchor } => self.refresh_chapter(version, anchor),
            Request::FreezeChapter {
                version,
                chapter,
                units,
            } => self.freeze_chapter(version, chapter, units),
            Request::RestoreFragment {
                version,
                chapter,
                fragment,
            } => self.restore_fragment(version, &chapter, &fragment),
            Request::RestoreAnchor { version, anchor } => self.restore_anchor(version, anchor),
            Request::Load { html, view, entry } => {
                self.load_static(&html, view.checked()?, entry.as_deref())
            }
            Request::LoadResilient {
                report_console,
                frame_document,
                entry,
                html,
                view,
                scripts,
                script_preloads,
            } => self.load_resilient(
                &html,
                view.checked()?,
                interactive::LoadOptions {
                    scripts,
                    report_console,
                    preloads: &script_preloads,
                    frames: frame_document,
                    entry,
                },
            ),
            Request::LoadInteractive {
                frame_document,
                html,
                view,
                script_preloads,
            } => self.load_interactive(
                &html,
                view.checked()?,
                false,
                &script_preloads,
                frame_document,
            ),
            Request::LoadRealtime {
                html,
                view,
                script_preloads,
                frame_document,
            } => self.load_interactive(
                &html,
                view.checked()?,
                true,
                &script_preloads,
                frame_document,
            ),
            Request::Tick {
                version,
                elapsed_ms,
                ..
            } => self.tick(version, elapsed_ms),
            Request::Activate { version, x, y, .. } => self.interact(version, x, y, None),
            Request::SetValue {
                version,
                x,
                y,
                value,
                ..
            } => self.interact(version, x, y, Some(value)),
            Request::Reflow { version, view, .. } => {
                let view = view.checked()?;
                if matches!(self.scripts, Scripts::Running(..)) {
                    self.reflow_interactive(version, view)
                } else {
                    self.reflow_static(version, view)
                }
            }
            Request::Scroll {
                version,
                x,
                y,
                retained,
            } => {
                if matches!(self.scripts, Scripts::Running(..)) {
                    self.scroll_interactive(version, [x, y], retained.as_ref())
                } else {
                    self.session.scroll_with(version, [x, y], |snapshot| {
                        Self::scrolled(snapshot, retained.as_ref())
                    })
                }
            }
            Request::PreviewScroll { version, x, y } => self.preview_scroll(version, [x, y]),
            Request::Frame { version } => Self::frame(self.session.snapshot(version)?),
            Request::Hit { version, x, y } => {
                let hit = self.session.hit(version, x, y)?;
                let s = self.session.snapshot(version)?;
                let position = hit.as_ref().and_then(|h| h.position);
                let target = position.and_then(|p| s.text.track(p));
                let (track, ranges) = match target {
                    Some((text, span, ruby)) => (
                        if ruby { Track::Ruby } else { Track::Body },
                        text.user_ranges(span.range.start),
                    ),
                    None => (Track::Body, Vec::new()),
                };
                let selected = !ranges.is_empty();
                let mut result = self.highlight(version, track, ranges, [241, 177, 37, 92])?;
                // 排除不可选片段后可能留下几段矩形，仍是一次点选。
                result.metadata["matches"] = json!(usize::from(selected));
                if let Some((text, span, _)) = target {
                    result.metadata["position"] = json!(span.source);
                    result.metadata["cluster_end"] = json!(text.cluster_end(span));
                }
                if let Some(point) = position.and_then(|pos| {
                    self.session
                        .document
                        .as_ref()?
                        .chapter
                        .as_ref()?
                        .at(&s.text, pos)
                }) {
                    result.metadata["anchor"] = point;
                }
                if let Some(h) = hit {
                    result.metadata["path"] = json!(h.path);
                    if let Some(kind) = self.interactive_field(version, x, y)? {
                        result.metadata["field"] = json!(kind);
                    }
                    if let Some(caret) = h.caret {
                        result.metadata["caret"] = json!(caret);
                    }
                }
                Ok(result)
            }
            Request::Highlight {
                version,
                start,
                end,
                color,
            } => self.highlight(
                version,
                Track::Body,
                std::iter::once(start..end).collect(),
                color,
            ),
            Request::Search { version, query } => {
                let text = &self.session.snapshot(version)?.text.body;
                let ranges = text.find_ranges(&query);
                self.highlight(version, Track::Body, ranges, [81, 178, 235, 105])
            }
            Request::Close => {
                self.scripts.reset();
                self.session.close();
                Ok(Reply {
                    metadata: json!({"closed":true}),
                    png: vec![],
                })
            }
        }?;
        if !reply.png.is_empty() {
            self.scripts.annotate(&mut reply);
        }
        // 缓存生命周期跟随成功发布的版本。零字节的整图复用和只含补片的回复同样要核对。
        self.session.discard_stale_record();
        delivery.finish(&mut self.session, &mut reply)?;
        Ok(reply)
    }

    fn frame(s: &Snapshot) -> Result<Reply, Error> {
        let png = s.png()?;
        Ok(Reply {
            metadata: s.metadata(),
            png,
        })
    }

    fn highlight(
        &self,
        v: Version,
        track: Track,
        ranges: Vec<Range<usize>>,
        color: [u8; 4],
    ) -> Result<Reply, Error> {
        let count = ranges.len();
        let overlay = self.session.overlay_commands(
            v,
            &[Highlight {
                track,
                ranges,
                color,
            }],
        )?;
        Ok(Reply {
            metadata: json!({"document":v.document,"revision":v.revision,"overlay":overlay,"matches":count}),
            png: vec![],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_settings(default_lang: Option<Value>) -> Result<View, Error> {
        let mut raw = json!({
            "width": 360.0,
            "height": 640.0,
            "dpr": 1.0,
            "font_size": 16.0,
            "writing_mode": "horizontal-tb",
            "theme": "light",
        });
        if let Some(lang) = default_lang {
            raw["default_lang"] = lang;
        }
        let settings: Settings = serde_json::from_value(raw).unwrap();
        settings.checked()
    }

    #[test]
    fn settings_default_lang_normalizes_and_rejects_invalid_tags() {
        assert_eq!(parse_settings(None).unwrap().default_lang, None);
        assert_eq!(
            parse_settings(Some(Value::Null)).unwrap().default_lang,
            None
        );
        assert_eq!(parse_settings(Some(json!(""))).unwrap().default_lang, None);
        assert_eq!(
            parse_settings(Some(json!("   "))).unwrap().default_lang,
            None
        );
        assert_eq!(
            parse_settings(Some(json!("  zh-Hans  ")))
                .unwrap()
                .default_lang
                .as_deref(),
            Some("zh-Hans")
        );
        let exact_64 = "a".repeat(64);
        assert_eq!(
            parse_settings(Some(json!(exact_64)))
                .unwrap()
                .default_lang
                .as_deref(),
            Some(exact_64.as_str())
        );
        let over_64 = "a".repeat(65);
        assert_eq!(
            parse_settings(Some(json!(over_64))),
            Err(Error::InvalidView)
        );
        for bad in ["ja\n", "zh\rHans", "ar\t", "en\0US", "ja\x7f"] {
            assert_eq!(
                parse_settings(Some(json!(bad))),
                Err(Error::InvalidView),
                "应拒绝含控制字符的标签：{bad:?}"
            );
        }
    }

    #[test]
    fn settings_typography_controls_normalize_and_reject_invalid_punctuation_style() {
        let parse_with = |extra: Value| -> Result<View, Error> {
            let mut raw = json!({
                "width": 360.0,
                "height": 640.0,
                "dpr": 1.0,
                "font_size": 16.0,
                "writing_mode": "horizontal-tb",
                "theme": "light",
            });
            for (k, v) in extra.as_object().unwrap() {
                raw[k] = v.clone();
            }
            let settings: Settings = serde_json::from_value(raw).unwrap();
            settings.checked()
        };

        let defaults = parse_with(json!({})).unwrap();
        assert!(!defaults.kihon_hanmen);
        assert_eq!(defaults.hanging_punctuation, None);
        assert!(defaults.host_matrix_css().is_none());
        let disabled = parse_with(json!({"hanging_punctuation":false})).unwrap();
        assert_eq!(disabled.hanging_punctuation, Some(false));
        assert!(disabled
            .host_matrix_css()
            .unwrap()
            .contains("hanging-punctuation: none"));
        assert!(!defaults.harmonize_fonts);
        assert_eq!(defaults.punctuation_style, None);

        let enabled = parse_with(json!({
            "kihon_hanmen": true,
            "hanging_punctuation": true,
            "harmonize_fonts": true,
            "punctuation_style": "  KaiMing  ",
        }))
        .unwrap();
        assert!(enabled.kihon_hanmen);
        assert_eq!(enabled.hanging_punctuation, Some(true));
        assert!(enabled.harmonize_fonts);
        assert_eq!(enabled.punctuation_style.as_deref(), Some("kaiming"));

        for (raw, expected) in [
            (Value::Null, None),
            (json!(""), None),
            (json!("   "), None),
            (json!("normal"), Some("normal")),
            (json!("NORMAL"), Some("normal")),
            (json!("fullwidth"), Some("fullwidth")),
            (json!(" FullWidth "), Some("fullwidth")),
        ] {
            assert_eq!(
                parse_with(json!({ "punctuation_style": raw }))
                    .unwrap()
                    .punctuation_style
                    .as_deref(),
                expected
            );
        }

        for bad in [
            "auto",
            "compact",
            "halfwidth",
            "kaiming; body { color: red; }",
            "kaiming\n",
            "normal\t",
            "fullwidth\0",
        ] {
            assert_eq!(
                parse_with(json!({ "punctuation_style": bad })),
                Err(Error::InvalidView),
                "应拒绝非法 punctuation_style：{bad:?}"
            );
        }
    }

    #[test]
    fn package_parent_resolves_nested_and_top_level_and_rejects_invalid_keys() {
        assert_eq!(
            package_parent("OEBPS/Text/ch01.xhtml").unwrap(),
            Path::new("OEBPS/Text")
        );
        assert_eq!(
            package_parent("EPUB/content_001.xhtml").unwrap(),
            Path::new("EPUB")
        );
        assert_eq!(package_parent("content.xhtml").unwrap(), Path::new(""));
        for bad in [
            "",
            "/",
            "/OEBPS/ch01.xhtml",
            "OEBPS/",
            "OEBPS//ch01.xhtml",
            "./ch01.xhtml",
            "OEBPS/./ch01.xhtml",
            "../ch01.xhtml",
            "OEBPS/../ch01.xhtml",
            "OEBPS\\ch01.xhtml",
            "C:/ch01.xhtml",
            "file:///ch01.xhtml",
            "OEBPS/ch01.xhtml?v=1",
            "OEBPS/ch01.xhtml#sec1",
            "OEBPS/ch\0b.xhtml",
        ] {
            assert_eq!(
                package_parent(bad),
                Err(Error::InvalidRequest),
                "应拒绝非法包内条目键：{bad:?}"
            );
        }
    }
}
