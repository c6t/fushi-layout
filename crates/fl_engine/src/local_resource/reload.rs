//! 静态文档重新加载时的资源核对。记录的是调用序列，不能按路径合并，
//! 因为相同键的用途、字节上限、授权结果和返回内容都可能变化。
use super::{ResourceKind, ResourceProvider, ResourceRoot};
use crate::{fonts::LoadedFont, glyph_metrics, style::unsupported};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};

// 只限制额外保存的历史，不限制文档原有的读取次数或资源大小。
const MAX_CALLS: usize = 128;
const MAX_BYTES: usize = 16 * 1024 * 1024;

struct Asset {
    kind: ResourceKind,
    key: String,
    limit: u64,
    data: Option<Arc<Vec<u8>>>,
}

// 这里的作用域与 source 来自同一个 ScriptReads。字体仍由本轮资源根
// 检查关闭状态、用途和上限。文件、拒绝及其他资源不改变原有读取顺序。
fn snapshot(
    source: &dyn ResourceProvider,
    scope: Option<&super::TreeProvider>,
    kind: ResourceKind,
    key: &str,
    limit: u64,
) -> Option<Arc<Vec<u8>>> {
    if kind == ResourceKind::Font {
        return match scope {
            Some(tree) => tree.font(key, limit),
            None => super::font_snapshot(source, key, limit),
        };
    }
    source.read(kind, key, limit).map(|data| {
        if data.len() <= MAX_BYTES {
            super::retained_bytes(data)
        } else {
            Arc::new(data)
        }
    })
}

enum Read {
    Asset(Asset),
    Fallback(Vec<LoadedFont>),
}

/// 只跟随已提交的静态文档保存。不得凭此记录绕过下一次资源授权。
pub struct ReadHistory {
    source: Weak<dyn ResourceProvider>,
    backend: glyph_metrics::GlyphMetricsBackend,
    tree_cache: bool,
    calls: Vec<Read>,
    bytes: usize,
}

fn same_face(a: &LoadedFont, b: &LoadedFont) -> bool {
    a.family == b.family
        && a.face_index == b.face_index
        && Arc::ptr_eq(&a.data, &b.data)
        && match (&a.instance, &b.instance) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
}

#[derive(Default)]
struct Prefix {
    calls: VecDeque<Pending>,
    fonts: Vec<Vec<LoadedFont>>,
}

enum Pending {
    Asset(Asset),
    Fallback(usize),
}

impl ReadHistory {
    /// 同一输入和完全相同的读取前缀会产生相同的下一个请求。遇到首个变化即停，
    /// 此后应读哪些资源由新内容决定，例如新样式表可能已经移除了旧的导入。
    fn changed(
        &self,
        source: &dyn ResourceProvider,
        scope: Option<&super::TreeProvider>,
    ) -> Option<Prefix> {
        let mut prefix = Prefix::default();
        for call in &self.calls {
            let equal = match call {
                Read::Asset(old) => {
                    let data = snapshot(source, scope, old.kind, &old.key, old.limit);
                    let equal = old.data == data;
                    prefix.calls.push_back(Pending::Asset(Asset {
                        kind: old.kind,
                        key: old.key.clone(),
                        limit: old.limit,
                        data,
                    }));
                    equal
                }
                Read::Fallback(old) => {
                    let faces = source.fallback_fonts();
                    let equal = old.len() == faces.len()
                        && old.iter().zip(faces).all(|(a, b)| same_face(a, b));
                    prefix
                        .calls
                        .push_back(Pending::Fallback(prefix.fonts.len()));
                    prefix.fonts.push(faces.to_vec());
                    equal
                }
            };
            if !equal {
                return Some(prefix);
            }
        }
        None
    }
}

struct State {
    pending: VecDeque<Pending>,
    history: Option<ReadHistory>,
}

impl State {
    fn remember(&mut self, cost: usize, call: impl FnOnce() -> Read) {
        if let Some(history) = &mut self.history {
            if history.calls.len() < MAX_CALLS && cost <= MAX_BYTES - history.bytes {
                history.calls.push(call());
                history.bytes += cost;
            } else {
                self.history = None;
            }
        }
    }

    fn discard(&mut self) {
        self.pending.clear();
        self.history = None;
    }
}

/// 核对失败时重新排版。已经请求过的结果按顺序转交且只消费一次，
/// 包括拒绝和空文件。没有应用到新文档的结果随本轮释放。
struct Recorder {
    source: Arc<dyn ResourceProvider>,
    scope: Option<Arc<super::TreeProvider>>,
    fonts: Vec<Vec<LoadedFont>>,
    state: Mutex<State>,
}

impl Recorder {
    fn pending(&self) -> Option<Pending> {
        // 即使临时根被克隆，也不能把重新核对时预取的结果带出本条脚本命令。
        // 锁只覆盖取出前缀的动作，不持锁调用外层资源提供方。
        let active = self
            .scope
            .as_ref()
            .map(|tree| tree.active.lock())
            .transpose()
            .ok()?;
        let mut state = self.state.lock().ok()?;
        if active.is_some_and(|active| !*active) {
            state.discard();
            return None;
        }
        state.pending.pop_front()
    }

    fn discard(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.discard();
        }
    }

    fn read_asset(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Arc<Vec<u8>>> {
        match self.pending() {
            Some(Pending::Asset(a)) if a.kind == kind && a.key == key && a.limit == limit => {
                return a.data;
            }
            Some(_) => self.discard(),
            None => {}
        }
        snapshot(
            self.source.as_ref(),
            self.scope.as_deref(),
            kind,
            key,
            limit,
        )
    }

    fn record_asset(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Arc<Vec<u8>>> {
        let data = self.read_asset(kind, key, limit);
        // 子文档有独立的转储与文档身份，不能只更新顶层编号后复用。
        if kind == ResourceKind::Frame {
            self.discard();
            return data;
        }
        let len = data.as_ref().map_or(0, |d| d.len());
        if let Ok(mut state) = self.state.lock() {
            state.remember(key.len().saturating_add(len), || {
                Read::Asset(Asset {
                    kind,
                    key: key.to_owned(),
                    limit,
                    data: data.clone(),
                })
            });
        }
        data
    }
}

impl ResourceProvider for Recorder {
    fn fallback_fonts(&self) -> &[LoadedFont] {
        let faces = match self.pending() {
            Some(Pending::Fallback(i)) => self.fonts[i].as_slice(),
            unexpected => {
                if unexpected.is_some() {
                    self.discard();
                }
                self.source.fallback_fonts()
            }
        };
        let cost = faces.iter().fold(0usize, |used, face| {
            used.saturating_add(std::mem::size_of::<LoadedFont>())
                .saturating_add(face.family.len())
                .saturating_add(face.data.len())
        });
        if let Ok(mut state) = self.state.lock() {
            state.remember(cost, || Read::Fallback(faces.to_vec()));
        }
        faces
    }

    fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
        self.record_asset(kind, key, limit)
            .map(Arc::unwrap_or_clone)
    }

    fn read_shared_font(&self, key: &str, max_bytes: u64) -> Option<Arc<Vec<u8>>> {
        self.record_asset(ResourceKind::Font, key, max_bytes)
    }
}

/// 本轮应执行的动作。只有静态请求或脚本执行后的完整排版输入（含视图、
/// 基准目录等）完全相同，调用方才可提供历史记录。
pub enum StaticLoad {
    /// 文件目录、诊断等照常排版，不记录。
    Untracked,
    /// 本轮已按相同顺序向宿主请求过全部资源且结果完全相同。
    Unchanged,
    /// 用临时资源根排版，成功后取出新的读取记录。
    Render(StaticRecording),
}

/// 单次同步静态排版的读取记录。文档后续使用原资源根。
pub struct StaticRecording {
    recorder: Arc<Recorder>,
    root: ResourceRoot,
}

impl StaticRecording {
    pub fn root(&self) -> &ResourceRoot {
        &self.root
    }

    pub fn finish(self) -> Option<ReadHistory> {
        let mut state = self.recorder.state.lock().ok()?;
        if !state.pending.is_empty() {
            state.discard();
        }
        state.history.take()
    }
}

impl ResourceRoot {
    /// 仅适用于相同输入的静态包加载，不缓存脚本执行、文件系统或诊断。
    pub fn check_static(&self, previous: Option<&ReadHistory>) -> StaticLoad {
        if self.tree_cache {
            return StaticLoad::Untracked;
        }
        self.check_inputs(previous, None)
    }

    fn check_inputs(
        &self,
        previous: Option<&ReadHistory>,
        scope: Option<&Arc<super::TreeProvider>>,
    ) -> StaticLoad {
        let Some(source) = &self.provider else {
            return StaticLoad::Untracked;
        };
        if self.validate_images || unsupported::collecting() {
            return StaticLoad::Untracked;
        }
        let backend = glyph_metrics::backend();
        let owner = Arc::downgrade(scope.map_or(source, |tree| &tree.source));
        let prefix = match previous {
            Some(old)
                if old.backend == backend
                    && old.tree_cache == self.tree_cache
                    && old.source.ptr_eq(&owner) =>
            {
                let Some(prefix) = old.changed(source.as_ref(), scope.map(Arc::as_ref)) else {
                    return StaticLoad::Unchanged;
                };
                prefix
            }
            _ => Prefix::default(),
        };
        let history = ReadHistory {
            source: owner,
            backend,
            tree_cache: self.tree_cache,
            calls: Vec::new(),
            bytes: 0,
        };
        let recorder = Arc::new(Recorder {
            source: source.clone(),
            scope: scope.cloned(),
            fonts: prefix.fonts,
            state: Mutex::new(State {
                pending: prefix.calls,
                history: Some(history),
            }),
        });
        let mut root = self.clone();
        root.provider = Some(recorder.clone());
        StaticLoad::Render(StaticRecording { recorder, root })
    }
}

impl super::ScriptReads {
    /// 只核对脚本运行结束后生成的静态排版输入。同一包每轮都有新的读取作用域，
    /// 因此按最外层提供方核对身份，实际读取仍通过本次作用域，遵守当轮共享字体及关闭规则。
    pub fn check_result(&self, previous: Option<&ReadHistory>) -> StaticLoad {
        self.root.check_inputs(previous, Some(&self.provider))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Source {
        next: Mutex<VecDeque<Option<Vec<u8>>>>,
        calls: Mutex<Vec<(ResourceKind, String, u64)>>,
        names: Vec<LoadedFont>,
        fonts: AtomicUsize,
        swapped: AtomicUsize,
    }

    impl ResourceProvider for Source {
        fn fallback_fonts(&self) -> &[LoadedFont] {
            self.fonts.fetch_add(1, Ordering::Relaxed);
            &self.names[self.swapped.load(Ordering::Relaxed)..]
        }

        fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
            self.calls.lock().unwrap().push((kind, key.into(), limit));
            self.next.lock().unwrap().pop_front().expect("额外读取")
        }
    }

    fn recording(root: &ResourceRoot, last: Option<&ReadHistory>) -> StaticRecording {
        let StaticLoad::Render(record) = root.check_static(last) else {
            panic!("应重新排版");
        };
        record
    }

    #[test]
    fn compare_repeated_reads_in_order_and_stop_at_first_change() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        let calls = [
            (ResourceKind::Stylesheet, 11, None),
            (ResourceKind::Image, 32, Some(Vec::new())),
            (ResourceKind::Font, 22, Some(vec![1])),
            (ResourceKind::Font, 22, Some(vec![2])),
        ];
        let preset = || calls.iter().map(|(_, _, data)| data.clone()).collect();
        *source.next.lock().unwrap() = preset();
        let first = recording(&root, None);
        for (kind, max, data) in &calls {
            assert_eq!(
                &first
                    .root()
                    .provider
                    .as_ref()
                    .unwrap()
                    .read(*kind, "a", *max),
                data
            );
        }
        let history = first.finish().unwrap();
        *source.next.lock().unwrap() = preset();
        assert!(matches!(
            root.check_static(Some(&history)),
            StaticLoad::Unchanged
        ));
        let actual = source.calls.lock().unwrap().clone();
        assert_eq!(actual.len(), 8);
        assert_eq!(actual[..4], actual[4..]);
        // 空文件改为拒绝。旧的第三、四项不能再向提供方发出。
        *source.next.lock().unwrap() = [None, None, Some(vec![3])].into();
        let next = recording(&root, Some(&history));
        assert_eq!(source.calls.lock().unwrap().len(), 10);
        let provider = next.root().provider.as_ref().unwrap();
        assert_eq!(provider.read(ResourceKind::Stylesheet, "a", 11), None);
        assert_eq!(provider.read(ResourceKind::Image, "a", 32), None);
        assert_eq!(provider.read(ResourceKind::Font, "b", 33), Some(vec![3]));
        assert_eq!(next.finish().unwrap().calls.len(), 3);
        assert_eq!(source.calls.lock().unwrap().len(), 11);
    }

    #[test]
    fn prefix_cannot_cross_kind_key_or_budget() {
        for (kind, key, max) in [
            (ResourceKind::Font, "a", 10),
            (ResourceKind::Image, "b", 10),
            (ResourceKind::Image, "a", 9),
        ] {
            let source = Arc::new(Source::default());
            let root = ResourceRoot::package(source.clone());
            *source.next.lock().unwrap() = [Some(vec![1]), Some(vec![2]), None].into();
            let first = recording(&root, None);
            let provider = first.root().provider.as_ref().unwrap();
            assert_eq!(provider.read(ResourceKind::Image, "a", 10), Some(vec![1]));
            let old = first.finish().unwrap();
            let second = recording(&root, Some(&old));
            assert_eq!(
                second
                    .root()
                    .provider
                    .as_ref()
                    .unwrap()
                    .read(kind, key, max),
                None
            );
            assert!(second.finish().is_none());
            assert_eq!(source.calls.lock().unwrap().len(), 3);
        }
    }

    #[test]
    fn changing_provider_backend_or_diagnostics_prevents_reuse() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source);
        let first = recording(&root, None);
        let old = first.finish().unwrap();
        assert!(matches!(
            root.check_static(Some(&old)),
            StaticLoad::Unchanged
        ));
        let other = ResourceRoot::package(Arc::new(Source::default()));
        let _new = recording(&other, Some(&old));
        let alternate = if old.backend == glyph_metrics::GlyphMetricsBackend::Exact {
            glyph_metrics::GlyphMetricsBackend::FreeType
        } else {
            glyph_metrics::GlyphMetricsBackend::Exact
        };
        glyph_metrics::with_backend(alternate, || {
            let _new = recording(&root, Some(&old));
        });
        let (load, _) = unsupported::collect(|| root.check_static(Some(&old)));
        assert!(matches!(load, StaticLoad::Untracked));
        assert!(matches!(
            root.with_image_validation().check_static(Some(&old)),
            StaticLoad::Untracked
        ));
        assert!(matches!(
            ResourceRoot::new(std::path::Path::new(".")).check_static(None),
            StaticLoad::Untracked
        ));
    }

    #[test]
    fn fallback_registration_is_rechecked_and_consumed_once() {
        let mut fonts = crate::fonts::FontRegistry::new();
        fonts
            .load_bytes(
                "A",
                include_bytes!("../../tests/corpus/assets/ahem.woff").to_vec(),
            )
            .unwrap();
        let face = fonts.get("A").unwrap().clone();
        let mut alias = face.clone();
        alias.family = "B".into();
        assert!(same_face(&face, &face));
        assert!(!same_face(&face, &alias));
        let source = Arc::new(Source {
            names: vec![face, alias],
            ..Default::default()
        });
        let root = ResourceRoot::package(source.clone());
        let first = recording(&root, None);
        assert_eq!(first.root().fallback_fonts().len(), 2);
        let old = first.finish().unwrap();
        assert!(matches!(
            root.check_static(Some(&old)),
            StaticLoad::Unchanged
        ));
        source.swapped.store(1, Ordering::Relaxed);
        let next = recording(&root, Some(&old));
        let changed = next.root().fallback_fonts();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].family, "B");
        assert_eq!(source.fonts.load(Ordering::Relaxed), 3);
        let new = next.finish().unwrap();
        assert!(matches!(
            root.check_static(Some(&new)),
            StaticLoad::Unchanged
        ));
    }

    #[test]
    fn limits_only_drop_the_history() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        let current = recording(&root, None);
        for _ in 0..MAX_CALLS + 3 {
            assert!(current.root().fallback_fonts().is_empty());
        }
        assert!(current.finish().is_none());
        assert_eq!(source.fonts.load(Ordering::Relaxed), MAX_CALLS + 3);
        let current = recording(&root, None);
        let n = MAX_BYTES + 1;
        *source.next.lock().unwrap() = [Some(vec![7; n])].into();
        let data = current
            .root()
            .provider
            .as_ref()
            .unwrap()
            .read(ResourceKind::Font, "large", n as u64)
            .unwrap();
        assert_eq!(data.len(), n);
        assert_eq!(data[n - 1], 7);
        assert!(current.finish().is_none());
    }
    #[test]
    fn result_revalidation_preserves_tree_scope_and_drops_unconsumed_bytes_on_close() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        let kind = ResourceKind::Stylesheet;
        let read = |root: &ResourceRoot| root.provider.as_ref().unwrap().read(kind, "a", 8);
        *source.next.lock().unwrap() = [Some(vec![1]), Some(vec![2]), Some(vec![3])].into();
        let (_, first) = root.script_resources().unwrap();
        let StaticLoad::Render(start) = first.check_result(None) else {
            panic!("初次绘制")
        };
        assert_eq!(read(start.root()), Some(vec![1]));
        let old = start.finish().unwrap();
        drop(first);
        // 普通静态加载不能使用另一种回调路径留下的历史。
        assert!(matches!(
            root.check_static(Some(&old)),
            StaticLoad::Render(_)
        ));
        let (_, second) = root.script_resources().unwrap();
        let StaticLoad::Render(next) = second.check_result(Some(&old)) else {
            panic!("样式变化")
        };
        assert_eq!(source.calls.lock().unwrap().len(), 2);
        drop(second);
        assert_eq!(read(next.root()), None);
        assert!(next.finish().is_none());
        assert_eq!(source.calls.lock().unwrap().len(), 2);
        let (_, third) = root.script_resources().unwrap();
        let StaticLoad::Render(last) = third.check_result(Some(&old)) else {
            panic!("再次变更")
        };
        assert_eq!(read(last.root()), Some(vec![3]));
        assert!(last.finish().is_some());
        assert_eq!(source.calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn shared_fonts_reauthorize_and_keep_the_same_allocation_in_both_paths() {
        struct Shared {
            reads: Mutex<usize>,
            bytes: Arc<Vec<u8>>,
        }
        impl ResourceProvider for Shared {
            fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
                assert_eq!(kind, ResourceKind::Font);
                self.read_shared_font(key, limit).map(Arc::unwrap_or_clone)
            }
            fn read_shared_font(&self, key: &str, limit: u64) -> Option<Arc<Vec<u8>>> {
                assert_eq!(key, "a");
                let mut n = self.reads.lock().unwrap();
                *n += 1;
                (*n < 3 && limit >= self.bytes.len() as u64).then(|| self.bytes.clone())
            }
        }
        for script in [false, true] {
            let source = Arc::new(Shared {
                reads: Mutex::new(0),
                bytes: Arc::new(vec![7; 131072]),
            });
            let root = ResourceRoot::package(source.clone());
            let check = |prior: Option<&ReadHistory>| {
                let scope = script.then(|| root.script_resources().unwrap().1);
                let load = match &scope {
                    Some(reads) => reads.check_result(prior),
                    None => root.check_static(prior),
                };
                (scope, load)
            };
            let (_first, StaticLoad::Render(record)) = check(None) else {
                panic!("首次需读取")
            };
            let api = record.root().provider.as_ref().unwrap();
            let mut copy = api.read(ResourceKind::Font, "a", 200000).unwrap();
            copy[0] = 99;
            let history = record.finish().unwrap();
            let Read::Asset(asset) = &history.calls[0] else {
                panic!("字体记录")
            };
            assert!(Arc::ptr_eq(asset.data.as_ref().unwrap(), &source.bytes));
            assert_eq!(source.bytes[0], 7);
            assert!(matches!(check(Some(&history)).1, StaticLoad::Unchanged));
            let (_third, StaticLoad::Render(changed)) = check(Some(&history)) else {
                panic!("已撤销授权")
            };
            assert_eq!(
                changed
                    .root()
                    .provider
                    .as_ref()
                    .unwrap()
                    .read(ResourceKind::Font, "a", 200000),
                None
            );
            assert_eq!(*source.reads.lock().unwrap(), 3);
        }
    }

    #[test]
    fn history_and_tree_keep_one_font_allocation_after_each_authorization() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        let mut previous = None;
        for value in [1, 2] {
            let data = vec![value; 128 * 1024];
            let original = data.as_ptr();
            source.next.lock().unwrap().push_back(Some(data));
            let (_, reads) = root.script_resources().unwrap();
            let StaticLoad::Render(record) = reads.check_result(previous.as_ref()) else {
                panic!("字体已变化")
            };
            let api = record.root().provider.as_ref().unwrap();
            let first = api.read(ResourceKind::Font, "a", 200_000).unwrap();
            assert_eq!(first[0], value);
            assert_eq!(api.read(ResourceKind::Font, "a", 8), None);
            let mut repeated = api.read(ResourceKind::Font, "a", 200_000).unwrap();
            repeated[0] = 0;
            assert_eq!(first[0], value);
            let history = record.finish().unwrap();
            let fonts = reads.provider.fonts.lock().unwrap();
            let stored = &fonts.entries["a"];
            assert_eq!(stored[0], value);
            assert_eq!(stored.as_ptr(), original, "保留宿主已交付的字节");
            for i in [0, 2] {
                let Read::Asset(asset) = &history.calls[i] else {
                    panic!("预期字体")
                };
                assert_eq!(
                    asset.data.as_ref().unwrap().as_ptr(),
                    stored.as_ptr(),
                    "历史和本次命令共用只读字节"
                );
            }
            previous = Some(history);
        }
        assert_eq!(source.calls.lock().unwrap().len(), 2);
        source
            .next
            .lock()
            .unwrap()
            .push_back(Some(vec![2; 128 * 1024]));
        let (_, third) = root.script_resources().unwrap();
        assert!(matches!(
            third.check_result(previous.as_ref()),
            StaticLoad::Unchanged
        ));
        assert_eq!(source.calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn spare_capacity_does_not_escape_into_history_or_reduce_the_budget() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        let (_, reads) = root.script_resources().unwrap();
        let StaticLoad::Render(record) = reads.check_result(None) else {
            panic!("首次排版")
        };
        for kind in [ResourceKind::Stylesheet, ResourceKind::Font] {
            let mut bytes = Vec::with_capacity(2 * MAX_BYTES + 1);
            bytes.extend_from_slice(b"abc");
            source.next.lock().unwrap().push_back(Some(bytes));
            let api = record.root().provider.as_ref().unwrap();
            assert_eq!(api.read(kind, "a", 3).as_deref(), Some(b"abc".as_slice()));
        }
        let history = record.finish().unwrap();
        assert_eq!(history.bytes, 8);
        for call in history.calls {
            let Read::Asset(asset) = call else {
                panic!("应记录资源")
            };
            let bytes = asset.data.unwrap();
            assert_eq!(bytes.capacity(), 3);
        }
        let fonts = reads.provider.fonts.lock().unwrap();
        assert_eq!(fonts.used, 3);
        assert_eq!(fonts.entries["a"].capacity(), 3);
    }

    #[test]
    fn denied_and_empty_font_probes_remain_distinct_and_cannot_revive_on_close() {
        let source = Arc::new(Source::default());
        let root = ResourceRoot::package(source.clone());
        *source.next.lock().unwrap() = [
            None,
            Some(vec![]),
            Some(vec![4]),
            None,
            Some(vec![]),
            Some(vec![5]),
        ]
        .into();
        let (_, one) = root.script_resources().unwrap();
        let StaticLoad::Render(record) = one.check_result(None) else {
            panic!("首次排版")
        };
        let read = |root: &ResourceRoot| {
            root.provider
                .as_ref()
                .unwrap()
                .read(ResourceKind::Font, "a", 8)
        };
        assert_eq!(read(record.root()), None);
        assert_eq!(read(record.root()), Some(vec![]));
        assert_eq!(read(record.root()), Some(vec![4]));
        let old = record.finish().unwrap();
        drop(one);
        let (_, two) = root.script_resources().unwrap();
        let StaticLoad::Render(next) = two.check_result(Some(&old)) else {
            panic!("字节变化")
        };
        assert_eq!(read(next.root()), None);
        assert_eq!(read(next.root()), Some(vec![]));
        assert_eq!(
            two.provider.fonts.lock().unwrap().entries["a"].as_slice(),
            [5]
        );
        drop(two);
        assert_eq!(read(next.root()), None);
        assert!(next.finish().is_none());
        assert_eq!(source.calls.lock().unwrap().len(), 6);
    }
}
