//! 离线包的交互子文档。每页共享一个脚本工作线程，资源与执行预算不随导航重置。
use crate::{Error, Resources};
use fl_engine::{
    dom::{DomTree, ParsedDocument},
    local_resource::ResourceRoot,
    style::unsupported,
    subframe::{frame_source, FrameSource, Sandbox, SubframeDoc},
};
use fl_script::{
    settle_frames, FrameElement, FrameSet, OriginPolicy, ScriptConfig, ScriptSession, SharedClock,
};
use std::{collections::BTreeMap, path::PathBuf};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHILDREN: usize = 16;
const MAX_DEPTH: usize = 6;

struct Context {
    js: ScriptSession,
    clock: SharedClock,
    shared: bool,
    sandbox: Sandbox,
    dir: PathBuf,
    srcdoc: bool,
    depth: usize,
    ancestors: Vec<PathBuf>,
    // None 表示来源不可用，不在每个计时器回调后重试读取。
    children: BTreeMap<u64, Option<usize>>,
    // 由已发布快照的树序映回稳定上下文，隐藏和不可加载的框架仍占序号。
    published: Vec<Option<usize>>,
}

pub(super) struct Page {
    contexts: Vec<Context>,
    shared: Vec<usize>,
    root: ResourceRoot,
    dpr: f64,
    enabled: bool,
    remaining: usize,
    attempts: usize,
}

impl Page {
    pub(super) fn new(
        html: &str,
        mut config: ScriptConfig,
        resources: &Resources,
        key: Option<PathBuf>,
    ) -> Result<Self, String> {
        let enabled = key.is_some();
        let clock = SharedClock::new(config.random_seed);
        if enabled {
            config.host_driven = true;
            config.clock = Some(clock.clone());
        }
        let dpr = config.device_pixel_ratio;
        let js = ScriptSession::new(html, config)?;
        Ok(Self {
            contexts: vec![Context {
                js,
                clock,
                shared: true,
                sandbox: Sandbox::NONE,
                dir: resources.dir.clone(),
                srcdoc: false,
                depth: 0,
                ancestors: key.into_iter().collect(),
                published: Vec::new(),
                children: Default::default(),
            }],
            shared: vec![0],
            root: resources.source.clone(),
            dpr,
            enabled,
            remaining: MAX_BYTES,
            attempts: 0,
        })
    }

    pub(super) fn main(&mut self) -> &mut ScriptSession {
        &mut self.contexts[0].js
    }

    pub(super) fn target(&self, route: &[usize]) -> Option<usize> {
        let mut i = 0;
        for &ordinal in route {
            i = (*self.contexts[i].published.get(ordinal)?)?;
            let context = &self.contexts[i];
            if !context.shared || !context.sandbox.scripts {
                return None;
            }
        }
        Some(i)
    }
    pub(super) fn window(&mut self, i: usize) -> &mut ScriptSession {
        &mut self.contexts[i].js
    }

    pub(super) fn load(&mut self) -> Result<(), String> {
        self.load_context(0)?;
        self.finish()
    }

    fn load_context(&mut self, i: usize) -> Result<(), String> {
        let report = self.contexts[i].js.run_document_scripts()?;
        unsupported::script_report(&report);
        if self.enabled {
            self.load_children(i)?;
            self.contexts[i].js.fire_load()?;
            self.load_children(i)?;
        }
        Ok(())
    }

    fn load_children(&mut self, i: usize) -> Result<(), String> {
        for element in self.contexts[i].js.frame_elements()? {
            if self.contexts[i].children.contains_key(&element.handle) {
                continue;
            }
            self.attempts += 1;
            if self.attempts > MAX_CHILDREN || self.contexts[i].depth >= MAX_DEPTH {
                return Err("子文档数量或深度超限".into());
            }
            let child = self.open(i, &element)?;
            self.contexts[i].children.insert(element.handle, child);
            if let Some(child) = child {
                self.load_context(child)?;
                self.contexts[i].js.dispatch_load(element.handle)?;
            }
        }
        Ok(())
    }

    fn open(&mut self, i: usize, element: &FrameElement) -> Result<Option<usize>, String> {
        let parent = &self.contexts[i];
        let sandbox = Sandbox::parse(element.sandbox.as_deref()).within(parent.sandbox);
        let mut dir = parent.dir.clone();
        let mut ancestors = parent.ancestors.clone();
        let (html, srcdoc, origin) =
            match frame_source(element.srcdoc.as_deref(), element.src.as_deref(), &dir) {
                FrameSource::Unavailable => return Ok(None),
                FrameSource::Blank => (String::new(), false, OriginPolicy::Inherit),
                FrameSource::Srcdoc(html) => (html, true, OriginPolicy::Inherit),
                FrameSource::Data(html) => (html, false, OriginPolicy::Opaque),
                FrameSource::File(path) => {
                    let Some((key, html)) =
                        self.root
                            .package_frame(&path, self.remaining as u64, &ancestors)
                    else {
                        return Ok(None);
                    };
                    dir = key.parent().ok_or("无效包路径")?.to_owned();
                    ancestors.push(key);
                    (html, false, OriginPolicy::File)
                }
            };
        self.remaining = self
            .remaining
            .checked_sub(html.len())
            .ok_or("子文档总大小超限")?;
        let origin = if sandbox.same_origin {
            origin
        } else {
            OriginPolicy::Opaque
        };
        let shared = parent.shared && !matches!(origin, OriginPolicy::Opaque);
        let clock = if !shared && parent.shared {
            SharedClock::new(ScriptConfig::default().random_seed)
        } else {
            parent.clock.clone()
        };
        let depth = parent.depth + 1;
        // 不继承主文档脚本表、媒体动作或卡片命令，不允许回退到磁盘。
        let config = ScriptConfig {
            device_pixel_ratio: self.dpr,
            clock: Some(clock.clone()),
            host_driven: true,
            scripting: sandbox.scripts,
            script_sources: Some(BTreeMap::new()),
            ..ScriptConfig::default()
        };
        let js = self.contexts[i]
            .js
            .open_frame(element.handle, &html, config, origin)?;
        let child = self.contexts.len();
        self.contexts.push(Context {
            js,
            clock,
            shared,
            sandbox,
            dir,
            srcdoc,
            depth,
            ancestors,
            published: Vec::new(),
            children: Default::default(),
        });
        if shared {
            self.shared.push(child);
        }
        Ok(Some(child))
    }

    fn discover(&mut self) -> Result<(), String> {
        let mut i = 0;
        while i < self.contexts.len() {
            self.load_children(i)?;
            i += 1;
        }
        Ok(())
    }

    pub(super) fn finish(&mut self) -> Result<(), String> {
        if self.enabled {
            self.discover()?;
            let clock = self.contexts[0].clock.clone();
            settle_frames(self, &clock, &ScriptConfig::default())?;
        }
        let mut errors = 0;
        for context in &mut self.contexts {
            errors += context.js.take_script_errors()?.len();
        }
        unsupported::script_errors(errors);
        if errors > 0 {
            return Err("页面脚本失败".into());
        }
        Ok(())
    }

    pub(super) fn snapshot(&mut self, root: &mut Resources) -> Result<ParsedDocument, Error> {
        let mut left = MAX_BYTES;
        let html = self.serialize(0, &mut left)?;
        root.frames = if self.enabled {
            Some(self.children(0, &mut left)?)
        } else {
            None
        };
        Ok(DomTree::parse_document_scripting(&html, true))
    }

    fn serialize(&mut self, i: usize, left: &mut usize) -> Result<String, Error> {
        let html = self.contexts[i]
            .js
            .serialize_html()
            .map_err(super::interactive::failed)?;
        *left = left.checked_sub(html.len()).ok_or(Error::InvalidRequest)?;
        Ok(html)
    }

    fn children(&mut self, i: usize, left: &mut usize) -> Result<Vec<Option<SubframeDoc>>, Error> {
        let mut frames = Vec::new();
        let mut published = Vec::new();
        for el in self.contexts[i]
            .js
            .frame_elements()
            .map_err(super::interactive::failed)?
        {
            let child = self.contexts[i].children.get(&el.handle).copied().flatten();
            published.push(child);
            let Some(child) = child else {
                frames.push(None);
                continue;
            };
            frames.push(Some(SubframeDoc {
                html: self.serialize(child, left)?,
                base_dir: self.contexts[child].dir.clone(),
                srcdoc: self.contexts[child].srcdoc,
                scripting: self.contexts[child].sandbox.scripts,
                children: self.children(child, left)?,
            }));
        }
        self.contexts[i].published = published;
        Ok(frames)
    }
}

impl FrameSet for Page {
    fn len(&self) -> usize {
        self.shared.len()
    }
    fn session(&mut self, index: usize) -> &mut ScriptSession {
        &mut self.contexts[self.shared[index]].js
    }
    fn after_task(&mut self, _: usize) -> Result<(), String> {
        self.discover()
    }
}
