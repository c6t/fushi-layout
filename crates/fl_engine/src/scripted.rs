//! 只用于仓库的离线词典对照。JS 外链按内存资源表解析，宿主动作不会在此执行。
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use std::collections::BTreeMap;

use fl_engine::dom::{DomTree, NodeKind, StyleSource};
use fl_engine::pipeline::Axes;
use fl_engine::script_layout::EngineLayout;
use fl_engine::subframe::{
    frame_source, lazy_load_deferred, FrameSource, Sandbox, SubframeDoc, MAX_FRAMES,
};
use fl_engine::RenderOptions;
use fl_script::LayoutProvider;
use fl_script::{
    settle_frames, FrameElement, FrameSet, OriginPolicy, ScriptConfig, ScriptSession, SharedClock,
};

const JQUERY: &str =
    include_str!("../../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// 路径逐级检查，避免词典或字体目录中的链接把资源指到工作区外。
fn check_components(path: &Path, allow_missing: bool) -> Result<(), String> {
    let root = repo();
    let mut file = root.clone();
    for part in path
        .strip_prefix(&root)
        .map_err(|e| e.to_string())?
        .components()
    {
        let Component::Normal(name) = part else {
            return Err("资源路径含非普通组件".into());
        };
        file.push(name);
        let meta = match file.symlink_metadata() {
            Ok(m) => m,
            Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        if meta.is_symlink() {
            return Err("资源路径含符号链接".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("资源路径含重解析点".into());
            }
        }
    }
    Ok(())
}

fn valid_component(part: Component<'_>) -> bool {
    let Component::Normal(name) = part else {
        return false;
    };
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.ends_with('.')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let port = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit();
    !(port || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL"))
}

/// 先做词法校验，拒绝 UNC、路径回跳和设备名等输入，再逐级确认无符号链接。
pub(crate) fn validate_path(path: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    let corpus = repo().join("conformance/corpus/dict");
    let rel = absolute
        .strip_prefix(&corpus)
        .map_err(|_| "仅支持仓库内词典语料")?;
    if path.components().any(|c| c == Component::ParentDir)
        || rel.extension().and_then(|x| x.to_str()) != Some("html")
        || !rel.components().all(valid_component)
    {
        return Err("词典语料路径非法".into());
    }
    check_components(&absolute, false)?;
    let canon = absolute.canonicalize().map_err(|e| e.to_string())?;
    if !canon.starts_with(corpus.canonicalize().map_err(|e| e.to_string())?) || !canon.is_file() {
        return Err("词典语料路径越界或不是普通文件".into());
    }
    Ok(())
}

#[path = "css_comments.rs"]
mod css_comments;

/// 快照允许为锁定字体注册别名和码位分段。先与样式解析器按同一规则移除注释，
/// 再检查所有候选，不能只验证第一个 src，也不接受脚本给出的任意相对路径。
fn check_inline_css(css: &str, path: &Path) -> Result<(), String> {
    let clean = css_comments::strip_css_comments(css);
    let lower = clean.to_ascii_lowercase();
    let mut has_font = false;
    for rule in lower.split('@').skip(1) {
        if rule
            .strip_prefix("font-face")
            .is_some_and(|rest| rest.trim_start().starts_with('{'))
        {
            has_font = true;
        } else {
            // 规则名：`@` 之后的标识符（`@supports(` / `@media(` 这类紧跟括号的写法同样取到名字）。
            let name: String = rule
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            // 允许的 at 规则与级联认识的 at 规则同表登记（style 的 `AT_RULES`）。
            if !fl_engine::style::snapshot_at_rules().any(|r| r == name) {
                return Err(format!(
                    "对照快照的内联样式只允许 {} 与锁定的 @font-face",
                    fl_engine::style::snapshot_at_rules()
                        .map(|r| format!("@{r}"))
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
        }
    }
    if !has_font {
        return Ok(());
    }
    if clean.contains("/*") || clean.contains('\\') {
        return Err("内联字体规则不支持嵌套注释或转义路径".into());
    }
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../conformance/fonts/fonts.json"))
            .map_err(|e| e.to_string())?;
    let fonts = manifest["files"].as_array().ok_or("无字体清单")?;
    let base = path.parent().ok_or("缺少词典目录")?;
    let root = repo().join("conformance/fonts");
    check_components(&root, false)?;
    if base
        .join("../../../fonts")
        .canonicalize()
        .map_err(|e| e.to_string())?
        != root.canonicalize().map_err(|e| e.to_string())?
    {
        return Err("词典脚本字体目录不匹配".into());
    }
    for (start, _) in lower.match_indices("url(") {
        let (raw, _) = clean[start + 4..]
            .split_once(')')
            .ok_or("字体 URL 未闭合")?;
        let raw = raw.trim();
        let url = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw);
        let name = url
            .strip_prefix("../../../fonts/files/")
            .ok_or("仅支持锁定的字体目录")?;
        if !fonts.iter().any(|f| f["file"].as_str() == Some(name)) {
            return Err("内联规则引用了未锁定的字体".into());
        }
        check_components(&root.join("files").join(name), true)?;
    }
    Ok(())
}

/// 按排版器的 HTML 解析方式重新检查快照，脚本不能通过新增样式表或字体执行本地文件读取。
fn check_resources(html: &str, path: &Path) -> Result<(), String> {
    let dom = DomTree::parse(html);
    for source in dom.stylesheet_sources() {
        match source {
            StyleSource::Link(href) => {
                let css = repo().join("conformance/fonts/fonts.css");
                check_components(&css, false)?;
                if href != "../../../fonts/fonts.css"
                    || path
                        .parent()
                        .ok_or("缺少词典目录")?
                        .join(&href)
                        .canonicalize()
                        .map_err(|e| e.to_string())?
                        != css.canonicalize().map_err(|e| e.to_string())?
                    || std::fs::read_to_string(css).map_err(|e| e.to_string())?
                        != include_str!("../../../conformance/fonts/fonts.css")
                {
                    return Err("词典脚本只能使用锁定的外部字体表".into());
                }
                let manifest: serde_json::Value =
                    serde_json::from_str(include_str!("../../../conformance/fonts/fonts.json"))
                        .map_err(|e| e.to_string())?;
                for font in manifest["files"].as_array().ok_or("无字体清单")? {
                    let name = font["file"].as_str().ok_or("缺少字体文件名")?;
                    // 未下载时没有可读取的文件；字体齐备性由提取器的确定性守卫检查。
                    check_components(&repo().join("conformance/fonts/files").join(name), true)?;
                }
            }
            StyleSource::Inline(css) => check_inline_css(&css, path)?,
        }
    }
    for node in dom.nodes {
        if let NodeKind::Element { tag, attrs } = node.kind {
            if tag == "img"
                && attrs
                    .get("src")
                    .is_some_and(|s| !s.starts_with("data:image/"))
            {
                return Err("词典脚本快照仅允许内嵌图片".into());
            }
        }
    }
    Ok(())
}

/// 脚本执行后的页面：主文档与按树序排列的子文档。
pub(crate) struct Snapshot {
    pub html: String,
    pub frames: Vec<Option<SubframeDoc>>,
}

/// 对照快照里框架的脚本配置。`layout_provider` 只给主框架：同步布局按渲染同一套矩阵参数排主文档
/// （见 `script_layout.rs`）；子框架的视口是 iframe 的内容盒，引擎还没有按子框架视口单独排版的
/// 提供者，子框架的几何读取退回 `fl_script` 的近似几何（与合并前一致）。
///
/// 只有本模块（`fl-engine --scripts`，`validate_path` 把输入限定在仓库的词典语料里）走这里，
/// 产品宿主（词典弹窗、阅读器）自己按 `ScriptConfig::default()` 构造会话，墙钟上限保持开启，
/// 防止恶意脚本占住宿主；`fl_engine` 库本身不建脚本会话。
///
/// `device_pixel_ratio` 取渲染矩阵的设备像素比（参考端 `Emulation.setDeviceMetricsOverride` 的
/// `deviceScaleFactor`），主框架与子框架相同（Chromium 的设备像素比属于整页）。
fn snapshot_script_config(
    clock: SharedClock,
    scripting: bool,
    layout_provider: Option<Arc<dyn LayoutProvider>>,
    device_pixel_ratio: f64,
) -> ScriptConfig {
    ScriptConfig {
        device_pixel_ratio,
        script_sources: Some([("vendor/jquery-3.7.1.min.js".to_owned(), JQUERY.to_owned())].into()),
        clock: Some(clock),
        host_driven: true,
        scripting,
        layout_provider,
        // 对照快照必须只由输入决定：墙钟上限是唯一与机器快慢有关的约束，并行测试或慢机器上同一
        // 词典页会因墙钟作废、快机器上却跑完（同步布局的整页重排是不经 QuickJS 轮询点的原生代码，
        // 调试构建里尤其慢）。关掉墙钟后会话仍受确定性的执行步预算（`instruction_budget`）与
        // 每个任务的同步布局次数上限（`max_sync_layouts`）约束，结果与机器负载无关。
        enforce_call_time_limit: false,
        ..ScriptConfig::default()
    }
}

/// 页面里的一个浏览上下文（主框架或子框架）。
struct Context {
    /// 脚本会话。全部框架共用主框架的工作线程与 QuickJS 运行时（各是一个 realm），同源框架之间可以
    /// 直接访问对象；沙箱禁用脚本的文档同样有会话（DOM 与垫片照常建立，`scripting` 为假：脚本不执行、
    /// 内联事件处理器不编译），同源父框架仍可经 `contentDocument` 改写它。
    session: ScriptSession,
    /// 资源检查用的文档路径（srcdoc / 空白 / data 文档取父文档的，基准 URL 继承自父文档）。
    path: PathBuf,
    base_dir: PathBuf,
    srcdoc: bool,
    sandbox: Sandbox,
    /// 是否与主框架共用虚拟时钟（同源）；不透明源的子框架用一个永不推进的独立时钟。
    shared_clock: bool,
    clock: SharedClock,
    /// 从本文档到顶层的各级本地文件文档路径（自引用判断）。
    ancestors: Vec<PathBuf>,
    /// 导航序号 → 子文档下标。不可用的来源也记一次，避免反复读取。
    children: BTreeMap<u64, Option<usize>>,
}

/// 一页的全部浏览上下文。按 `docs/interaction-steps.md` 的子框架语义：子框架照常加载、执行脚本；
/// 同源子框架与主框架共用一个虚拟时钟（同一条定时器队列、同一个 `Math.random` 序列，`performance.now()`
/// 从各自的文档创建时刻算起）；父文档的 `load` 在已插入的子框架都加载完之后派发；结算中插入的子框架
/// 在结算里加载完再继续。参考端（Chromium，`--allow-file-access-from-files`）里本地文件、srcdoc、
/// 空白子框架都与主框架同源；`data:` 与不带 `allow-same-origin` 的沙箱是不透明源。
struct Page {
    contexts: Vec<Context>,
    /// 与主框架共用时钟、有会话的上下文（结算顺序按加入先后）。
    shared: Vec<usize>,
    clock: SharedClock,
    /// 渲染矩阵的设备像素比（各框架的 `window.devicePixelRatio`）。
    device_pixel_ratio: f64,
}

impl Page {
    fn new(html: &str, path: &Path, opts: &RenderOptions, axes: &Axes<'_>) -> Result<Self, String> {
        let clock = SharedClock::new(ScriptConfig::default().random_seed);
        let base_dir = path.parent().ok_or("缺少词典目录")?.to_path_buf();
        // 脚本读几何 / 计算样式时按渲染同一套矩阵参数同步排版（见 script_layout.rs）。
        let provider: Arc<dyn LayoutProvider> = Arc::new(EngineLayout::with_axes(
            base_dir.clone(),
            opts.clone(),
            axes,
        ));
        let session = ScriptSession::new(
            html,
            snapshot_script_config(clock.clone(), true, Some(provider), opts.device_pixel_ratio),
        )?;
        let mut page = Self {
            contexts: vec![Context {
                session,
                path: path.to_path_buf(),
                base_dir,
                srcdoc: false,
                sandbox: Sandbox::NONE,
                shared_clock: true,
                clock: clock.clone(),
                ancestors: vec![fl_engine::subframe::normalized(path)],
                children: BTreeMap::new(),
            }],
            shared: vec![0],
            clock,
            device_pixel_ratio: opts.device_pixel_ratio,
        };
        page.load_context(0)?;
        page.settle()?;
        page.check_errors("词典脚本加载失败")?;
        Ok(page)
    }

    fn session(&mut self, index: usize) -> &mut ScriptSession {
        &mut self.contexts[index].session
    }

    /// 执行文档脚本与 `DOMContentLoaded`，加载已插入的子框架，再派发 `load`。
    fn load_context(&mut self, index: usize) -> Result<(), String> {
        let report = self.session(index).run_document_scripts()?;
        fl_engine::style::unsupported::script_report(&report);
        self.load_children(index)?;
        self.session(index).fire_load()?;
        // load 监听器里插入的子框架同样要加载完。
        self.load_children(index)
    }

    /// 同源窗口能改写已扫描过的祖先或兄弟。只有新加载的脚本能在扫描期间继续改树。
    fn load_all_children(&mut self) -> Result<(), String> {
        loop {
            let before = self.contexts.len();
            for index in 0..before {
                self.load_children(index)?;
            }
            if before == self.contexts.len() {
                return Ok(());
            }
        }
    }

    fn load_children(&mut self, index: usize) -> Result<(), String> {
        // 子文档脚本及 load 回调可替换后续兄弟，执行后必须重取树序。
        while self.contexts.len() <= MAX_FRAMES {
            let next = self
                .session(index)
                .frame_navigations()?
                .into_iter()
                .find(|(_, revision)| !self.contexts[index].children.contains_key(revision));
            let Some((element, revision)) = next else {
                break;
            };
            let child = self.open_child(index, &element)?;
            self.contexts[index].children.insert(revision, child);
            if let Some(child) = child {
                self.load_context(child)?;
                self.session(index)
                    .dispatch_frame_load(element.handle, revision)?;
            }
        }
        Ok(())
    }

    /// 按 iframe 属性建立子框架的上下文（与无脚本排版用同一套来源规则）。
    fn open_child(
        &mut self,
        parent: usize,
        element: &FrameElement,
    ) -> Result<Option<usize>, String> {
        let p = &self.contexts[parent];
        // 沙箱标志在导航时取（之后改 sandbox 属性不影响已加载的文档），并继承父框架已有的限制。
        let sandbox = Sandbox::parse(element.sandbox.as_deref()).within(p.sandbox);
        let source = frame_source(
            element.srcdoc.as_deref(),
            element.src.as_deref(),
            &p.base_dir,
        );
        // 视口外延迟加载只作用于 http(s) 地址，能加载的来源都立即加载（与视口、滚动无关）。
        if lazy_load_deferred(element.loading.as_deref(), &source) {
            return Ok(None);
        }
        let (source, path, base_dir, srcdoc, opaque, ancestors, inherits_origin) = match source {
            FrameSource::Srcdoc(html) => (
                html,
                p.path.clone(),
                p.base_dir.clone(),
                true,
                false,
                p.ancestors.clone(),
                true,
            ),
            FrameSource::Blank => (
                String::new(),
                p.path.clone(),
                p.base_dir.clone(),
                false,
                false,
                p.ancestors.clone(),
                true,
            ),
            FrameSource::Data(html) => (
                html,
                p.path.clone(),
                p.base_dir.clone(),
                false,
                true,
                p.ancestors.clone(),
                false,
            ),
            FrameSource::File(file) => {
                validate_path(&file).map_err(|e| format!("子框架 {}：{e}", file.display()))?;
                let normalized = fl_engine::subframe::normalized(&file);
                if !fl_engine::subframe::recursion_allowed(&normalized, &p.ancestors) {
                    return Ok(None);
                }
                let html = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
                let mut chain = vec![normalized];
                chain.extend(p.ancestors.iter().cloned());
                let base = file.parent().ok_or("缺少子框架目录")?.to_path_buf();
                (html, file, base, false, false, chain, false)
            }
            FrameSource::Unavailable => return Ok(None),
        };
        let shared_clock = p.shared_clock && sandbox.same_origin && !opaque;
        let clock = if shared_clock {
            self.clock.clone()
        } else if p.shared_clock {
            // 取不到主框架时钟的不透明源子框架：独立时钟，永不结算（时间停在起点）。
            SharedClock::new(ScriptConfig::default().random_seed)
        } else {
            // 不透明源框架里的同源后代仍取它的时钟。
            p.clock.clone()
        };
        // 文档的源（HTML「确定源」）：沙箱不带 allow-same-origin 即新的不透明源；data: URL 是新的不透明源；
        // srcdoc 与 about:blank 继承父文档的源；本地文件与主文档同源。
        let origin = if !sandbox.same_origin || opaque {
            OriginPolicy::Opaque
        } else if inherits_origin {
            OriginPolicy::Inherit
        } else {
            OriginPolicy::File
        };
        let session = self.contexts[parent].session.open_frame(
            element.handle,
            &source,
            snapshot_script_config(
                clock.clone(),
                sandbox.scripts,
                None,
                self.device_pixel_ratio,
            ),
            origin,
        )?;
        let index = self.contexts.len();
        if shared_clock {
            self.shared.push(index);
        }
        self.contexts.push(Context {
            session,
            path,
            base_dir,
            srcdoc,
            sandbox,
            shared_clock,
            clock,
            ancestors,
            children: BTreeMap::new(),
        });
        Ok(Some(index))
    }

    fn settle(&mut self) -> Result<(), String> {
        let clock = self.clock.clone();
        settle_frames(self, &clock, &ScriptConfig::default()).map(|_| ())
    }

    /// 取走所有会话的脚本错误；有任何一条即判失败（与单文档时一致）。
    fn check_errors(&mut self, what: &str) -> Result<(), String> {
        let mut count = 0;
        for context in &mut self.contexts {
            count += context.session.take_script_errors()?.len();
        }
        fl_engine::style::unsupported::script_errors(count);
        if count > 0 {
            return Err(format!("{what}（{count} 条错误）"));
        }
        Ok(())
    }

    fn step_count(&mut self) -> Result<usize, String> {
        self.session(0).step_count()
    }

    /// 逐步执行主框架声明的交互，每步后加载新插入的子框架并统一结算。
    fn run_steps(&mut self, count: usize) -> Result<(), String> {
        let total = self.step_count()?;
        if count > total {
            return Err(format!("请求第 {count} 步，只有 {total} 步"));
        }
        for step in 0..count {
            self.session(0).run_step(step)??;
            self.load_all_children()?;
            self.settle()?;
            self.check_errors(&format!("第 {} 步脚本异常", step + 1))?;
        }
        Ok(())
    }

    /// 序列化各文档，按树序组装子文档；每个子文档都过一遍与主文档相同的资源检查。
    fn snapshot(&mut self, index: usize) -> Result<(String, Vec<Option<SubframeDoc>>), String> {
        let html = self.session(index).serialize_html()?;
        let mut frames = Vec::new();
        for (_, revision) in self.session(index).frame_navigations()? {
            let Some(&Some(child)) = self.contexts[index].children.get(&revision) else {
                frames.push(None);
                continue;
            };
            let (child_html, children) = self.snapshot(child)?;
            let context = &self.contexts[child];
            check_resources(&child_html, &context.path)?;
            frames.push(Some(SubframeDoc {
                html: child_html,
                base_dir: context.base_dir.clone(),
                srcdoc: context.srcdoc,
                scripting: context.sandbox.scripts,
                children,
            }));
        }
        Ok((html, frames))
    }
}

impl FrameSet for Page {
    fn len(&self) -> usize {
        self.shared.len()
    }

    fn session(&mut self, index: usize) -> &mut ScriptSession {
        let context = self.shared[index];
        &mut self.contexts[context].session
    }

    fn after_task(&mut self, _index: usize) -> Result<(), String> {
        self.load_all_children()
    }
}

fn load(html: &str, path: &Path, opts: &RenderOptions, axes: &Axes<'_>) -> Result<Page, String> {
    validate_path(path)?;
    if std::fs::read_to_string(path).map_err(|e| e.to_string())? != html {
        return Err("输入与词典语料内容不一致".into());
    }
    Page::new(html, path, opts, axes)
}

pub(crate) fn step_count(
    html: &str,
    path: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<usize, String> {
    load(html, path, opts, axes)?.step_count()
}

pub(crate) fn snapshot(
    html: &str,
    path: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<Snapshot, String> {
    snapshot_step(html, path, 0, opts, axes)
}

pub(crate) fn snapshot_step(
    html: &str,
    path: &Path,
    step: usize,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<Snapshot, String> {
    let mut page = load(html, path, opts, axes)?;
    page.run_steps(step)?;
    let (out, frames) = page.snapshot(0)?;
    check_resources(&out, path)?;
    Ok(Snapshot { html: out, frames })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_engine::style::MatrixInjection;

    /// 测试用渲染参数：与命令行默认值（360x640、dpr 2、16px、normal、层注入）一致。
    fn opts() -> RenderOptions {
        RenderOptions {
            case_id: "scripted-test".into(),
            viewport_width: 360.0,
            viewport_height: 640.0,
            device_pixel_ratio: 2.0,
            font_size_px: 16.0,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        }
    }

    #[test]
    fn diagnostics_survive_script_failure_without_recording_source() {
        let path = repo().join("conformance/corpus/dict/mdx/iframe-content-script.html");
        let (result, report) = fl_engine::style::unsupported::collect(|| {
            Page::new("<script>document.createElement('canvas').getContext('secret')</script><script>privateName()</script>", &path, &opts(), &Axes::default())
        });
        assert!(result.is_err());
        assert_eq!(report.dom_calls, Some(1));
        assert_eq!(report.dom_apis.get("getContext"), Some(&1));
        assert_eq!(report.script_errors, Some(2));
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("secret") && !json.contains("privateName"));
    }

    #[test]
    fn scripted_frames_share_the_page_clock_and_load_before_their_parent() {
        let path = repo().join("conformance/corpus/dict/mdx/iframe-content-script.html");
        let html = std::fs::read_to_string(&path).unwrap();
        fn find(dom: &DomTree, id: &str) -> fl_engine::dom::NodeId {
            let mut stack = vec![dom.document];
            while let Some(n) = stack.pop() {
                if dom.attr(n, "id") == Some(id) {
                    return n;
                }
                stack.extend(dom.node(n).children.iter().copied());
            }
            panic!("没有 #{id}");
        }
        let text = |doc: &str, id: &str| {
            let dom = DomTree::parse(doc);
            let mut out = String::new();
            let mut stack = vec![find(&dom, id)];
            while let Some(n) = stack.pop() {
                if let NodeKind::Text(t) = &dom.node(n).kind {
                    out.push_str(t);
                }
                stack.extend(dom.node(n).children.iter().rev().copied());
            }
            out
        };
        let page = snapshot(&html, &path, &opts(), &Axes::default()).unwrap();
        assert_eq!(text(&page.html, "r"), "main 775");
        // 主框架先取第一个随机数；子框架脚本运行在 0 ms，30 ms 定时器与主框架的 40 ms 定时器交错触发。
        let frames: Vec<&SubframeDoc> = page.frames.iter().map(|f| f.as_ref().unwrap()).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(text(&frames[0].html, "t"), "random 651 perf 0 / 30");
        assert!(frames[0].srcdoc);
        assert_eq!(text(&frames[1].html, "v"), "child 0 at 0");
        assert_eq!(frames[1].base_dir, path.parent().unwrap());
        // 40 ms 时插入的子框架：performance.now() 从它的创建时刻算起。
        assert_eq!(text(&frames[2].html, "t"), "40 / 0 then 10");
        for mark in ["ma", "mb", "mc"] {
            let dom = DomTree::parse(&page.html);
            assert_eq!(dom.attr(find(&dom, mark), "class"), Some("on"), "{mark}");
        }
        let stepped = snapshot_step(&html, &path, 1, &opts(), &Axes::default()).unwrap();
        assert_eq!(stepped.frames.len(), 4);
        assert!(stepped.frames[3]
            .as_ref()
            .unwrap()
            .html
            .contains("width: 120px"));
    }

    #[test]
    fn only_the_snapshot_config_turns_off_the_wall_clock() {
        // 产品宿主用 `ScriptConfig::default()`：墙钟上限开着（2 s），防止恶意脚本占住宿主。
        let product = ScriptConfig::default();
        assert!(product.enforce_call_time_limit);
        assert_eq!(product.call_time_limit, std::time::Duration::from_secs(2));
        // 对照快照（主框架与子框架同一个构造）只由输入决定：关墙钟，其余预算与默认值相同。
        let clock = SharedClock::new(product.random_seed);
        for (scripting, provider) in [
            (true, None),
            (false, None),
            (
                true,
                Some(Arc::new(EngineLayout::new(repo(), opts())) as Arc<dyn LayoutProvider>),
            ),
        ] {
            let snap = snapshot_script_config(clock.clone(), scripting, provider, 2.0);
            assert!(!snap.enforce_call_time_limit);
            assert_eq!(snap.instruction_budget, product.instruction_budget);
            assert_eq!(snap.max_sync_layouts, product.max_sync_layouts);
            assert_eq!(snap.memory_limit, product.memory_limit);
        }
    }

    #[test]
    fn scripts_require_corpus_and_matching_input() {
        assert!(
            validate_path(&repo().join("conformance/corpus/smoke/japanese/vertical.html")).is_err()
        );
        let file = repo().join("conformance/corpus/dict/mdx/styled-entry.html");
        assert!(snapshot("<script></script>", &file, &opts(), &Axes::default()).is_err());
        assert!(check_resources("<style>@font-face { src:url(x) }</style>", &file).is_err());
        assert!(check_resources("<link rel='stylesheet' href='other.css'>", &file).is_err());
        assert!(check_resources("<img src='other.png'>", &file).is_err());
    }

    #[test]
    fn inline_font_sources_must_all_be_locked() {
        let path = repo().join("conformance/corpus/dict/mdx/styled-entry.html");
        let locked = "../../../fonts/files/NotoSerif.ttf";
        let rule = |value: &str| {
            format!("@media screen {{@font-face{{font-family:test;src:URL('{locked}') format('truetype'),{value}}}}}")
        };
        check_inline_css(&rule(&format!("url({locked})")), &path).unwrap();
        for bad in [
            "url(../../../fonts/files/no.ttf)",
            "url(../../../fonts/files/../no.ttf)",
            "u/**/rl(../../no.ttf)",
            "url('https://example.invalid/file.ttf')",
            "url(file:///no.ttf)",
            "url('x')",
        ] {
            assert!(check_inline_css(&rule(bad), &path).is_err(), "{bad}");
        }
    }

    #[test]
    fn all_dictionary_pages_produce_load_snapshots() {
        let root = repo().join("conformance/corpus/dict");
        let mut count = 0;
        for dir in std::fs::read_dir(root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_type().unwrap().is_dir())
        {
            for entry in std::fs::read_dir(dir.path()).unwrap() {
                let file = entry.unwrap().path();
                if file.extension().is_some_and(|s| s == "html") {
                    validate_path(&file).unwrap();
                    let original = std::fs::read_to_string(&file).unwrap();
                    snapshot(&original, &file, &opts(), &Axes::default())
                        .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                    count += 1;
                }
            }
        }
        assert!(count > 0);
    }

    #[test]
    fn script_snapshot_reflects_load_mutations() {
        for (file, expected) in [
            ("styled-entry.html", "show-tr"),
            ("jquery-entry.html", "jq-ready"),
        ] {
            let file = repo().join("conformance/corpus/dict/mdx").join(file);
            let original = std::fs::read_to_string(&file).unwrap();
            let snapshot = snapshot(&original, &file, &opts(), &Axes::default()).unwrap();
            let dom = DomTree::parse(&snapshot.html);
            assert!(dom.nodes.iter().any(|n| matches!(&n.kind, NodeKind::Element{attrs,..} if
                attrs.get("class").is_some_and(|s| s.split_ascii_whitespace().any(|c| c==expected)))));
        }
    }

    #[test]
    fn jquery_step_snapshots() {
        let path = repo().join("conformance/corpus/dict/mdx/jquery-entry.html");
        let html = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            step_count(&html, &path, &opts(), &Axes::default()).unwrap(),
            3
        );
        for (step, expected) in [(1, None), (2, Some("expanded")), (3, Some("collapsed"))] {
            let result = snapshot_step(&html, &path, step, &opts(), &Axes::default()).unwrap();
            let dom = DomTree::parse(&result.html);
            let by_id = |id: &str| {
                dom.nodes
                    .iter()
                    .find_map(|n| match &n.kind {
                        NodeKind::Element { attrs, .. }
                            if attrs.get("id").is_some_and(|x| x == id) =>
                        {
                            Some(attrs)
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            assert!(!by_id("toggle-tr")
                .get("class")
                .is_some_and(|s| s.contains("is-open")));
            assert_eq!(
                by_id("usage-note")
                    .get("data-anim-state")
                    .map(String::as_str),
                expected,
                "步骤 {step}"
            );
        }
        assert!(snapshot_step(&html, &path, 4, &opts(), &Axes::default()).is_err());
    }
}
