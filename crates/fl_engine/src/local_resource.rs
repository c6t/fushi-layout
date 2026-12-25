//! 本地资源的统一读取：子框架文档（`<iframe src>`）、作者样式表（`<link rel=stylesheet>`）、`@import`
//! 与 `@font-face` 的本地字体都经 [`ResourceRoot`] 解析与读取。
//!
//! 约束（任何一条不满足都按「资源加载失败」处理，与远程地址被离线规则拒绝同一结果）：
//! - 路径先按 [`crate::style::resolve_local_path`] 解析（去掉 `?query` / `#fragment`、解码 `%HH`、
//!   `file:///` URL）；
//! - 只接受普通本地路径：拒绝 UNC（`\\host\share`、`\\?\UNC\…`）、设备命名空间（`\\.\…`）与非盘符的
//!   逐字前缀。这一步在任何文件系统访问之前做——在 Windows 上访问 UNC 路径本身就会发起 SMB 连接、
//!   把当前用户的 NTLM 凭据发给对方；
//! - 规范化（消去 `.` / `..`、解开符号链接）后必须位于资源根之下：绝对路径、`file:///` 与 `../`
//!   都逃不出资源根；
//! - 必须是普通文件（拒绝目录、设备文件如 `/dev/zero`、命名管道）；
//! - 读取字节数有上限（用 `take` 读，超限即失败，不会先把整个文件读进内存）。
//!
//! 资源根的定义见 [`crate::RenderOptions::resource_root`]：缺省为顶层文档的基准目录，同一次渲染里的
//! 子框架文档共用顶层的资源根。

mod reload;
pub use reload::{ReadHistory, StaticLoad, StaticRecording};

use crate::style::unsupported::{denied, resource_error};
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

/// 单个子框架文档或样式表的字节上限。
pub const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;

/// 单个本地字体文件的字节上限（CJK 字体集合可达上百 MB）。
pub const MAX_FONT_BYTES: u64 = 256 * 1024 * 1024;

/// 资源用途。宿主可按类型进一步限制可访问的条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Stylesheet,
    Font,
    Image,
    Frame,
    Audio,
    Script,
}

/// 仅接收相对包根的规范键。实现方须在解压或分配前限制大小，且同一文档内内容应稳定。
pub trait ResourceProvider: Send + Sync {
    /// 宿主预先验证并加载的后备字体。按顺序追加到作者族栈之后，不能通过资源路径读取。
    fn fallback_fonts(&self) -> &[crate::fonts::LoadedFont] {
        &[]
    }

    fn read(&self, kind: ResourceKind, key: &str, max_bytes: u64) -> Option<Vec<u8>>;

    /// 返回本次授权后的只读字体字节。实现可在本次读取并逐字节核对后
    /// 沿用相同的分配。拒绝和空文件必须分别返回 None 和空向量。
    fn read_shared_font(&self, key: &str, max_bytes: u64) -> Option<Arc<Vec<u8>>> {
        self.read(ResourceKind::Font, key, max_bytes)
            .map(retained_bytes)
    }
}

/// 同一次绘制的文档树共用字体原始字节。只有宿主明确返回的正向结果可以复用。
#[derive(Default)]
struct FontBytes {
    entries: std::collections::BTreeMap<String, Arc<Vec<u8>>>,
    used: usize,
}

// 历史和缓存均按内容长度计费。不能长期持有宿主读取过程中预留的额外容量。
// 用尽容量的 Vec 直接移交原分配，不再复制字体。
fn retained_bytes(data: Vec<u8>) -> Arc<Vec<u8>> {
    Arc::new(data.into_boxed_slice().into_vec())
}

fn font_snapshot(provider: &dyn ResourceProvider, key: &str, limit: u64) -> Option<Arc<Vec<u8>>> {
    let data = provider.read_shared_font(key, limit)?;
    if data.len() as u64 > limit {
        return None;
    }
    // 实现方也可能传入有额外容量的共享向量。只保留逻辑内容。
    if data.capacity() == data.len() {
        Some(data)
    } else {
        Some(retained_bytes(Arc::unwrap_or_clone(data)))
    }
}

struct TreeProvider {
    source: std::sync::Arc<dyn ResourceProvider>,
    fonts: std::sync::Mutex<FontBytes>,
    active: std::sync::Mutex<bool>,
    fallback: Vec<crate::fonts::LoadedFont>,
}

impl TreeProvider {
    fn new(source: std::sync::Arc<dyn ResourceProvider>) -> Self {
        Self {
            fallback: source.fallback_fonts().to_vec(),
            source,
            fonts: Default::default(),
            active: std::sync::Mutex::new(true),
        }
    }

    // 限时脚本可能在宿主放弃等待后才结束。关掉本次回调前先等已发出的读取返回。
    fn access(&self) -> Option<std::sync::MutexGuard<'_, bool>> {
        let active = self.active.lock().ok()?;
        (*active).then_some(active)
    }

    /// 授权只在本次命令内成立。读取记录与命令缓存都只读，不必各复制一份字体。
    fn font(&self, key: &str, max: u64) -> Option<Arc<Vec<u8>>> {
        let _active = self.access()?;
        if let Some(data) = self.fonts.lock().ok()?.entries.get(key) {
            return (data.len() as u64 <= max).then(|| Arc::clone(data));
        }
        // 调用包提供方时不持有字体缓存锁。容量只限制缓存，超出时仍按原规则读取。
        let data = font_snapshot(self.source.as_ref(), key, max)?;
        let mut fonts = self.fonts.lock().ok()?;
        if data.is_empty()
            || fonts.entries.len() >= 64
            || data.len() > 32 * 1024 * 1024 - fonts.used
        {
            return Some(data);
        }
        fonts.used += data.len();
        fonts.entries.insert(key.to_owned(), Arc::clone(&data));
        Some(data)
    }
}

impl ResourceProvider for TreeProvider {
    fn fallback_fonts(&self) -> &[crate::fonts::LoadedFont] {
        &self.fallback
    }

    fn read(&self, kind: ResourceKind, key: &str, max: u64) -> Option<Vec<u8>> {
        if kind == ResourceKind::Font {
            return self.font(key, max).map(Arc::unwrap_or_clone);
        }
        let _active = self.access()?;
        self.source.read(kind, key, max)
    }

    fn read_shared_font(&self, key: &str, max_bytes: u64) -> Option<Arc<Vec<u8>>> {
        self.font(key, max_bytes)
    }
}

/// 仅由发起脚本调用的宿主持有。释放后，超时退出中的脚本不能再读取包。
#[must_use]
pub struct ScriptReads {
    provider: std::sync::Arc<TreeProvider>,
    root: ResourceRoot,
}
impl ScriptReads {
    /// 最终绘制沿用当前命令已加载的字体，不得把此根存入后续文档状态。
    pub fn root(&self) -> &ResourceRoot {
        &self.root
    }
}
impl Drop for ScriptReads {
    fn drop(&mut self) {
        if let Ok(mut active) = self.provider.active.lock() {
            *active = false;
            if let Ok(mut cache) = self.provider.fonts.lock() {
                *cache = FontBytes::default();
            }
        }
    }
}

/// 文件根与宿主包互斥。包内资源不可交给文件系统。
#[derive(Clone)]
pub struct ResourceRoot {
    canonical: Option<PathBuf>,
    provider: Option<std::sync::Arc<dyn ResourceProvider>>,
    images: bool,
    pub(crate) chapter_flow: Option<crate::layout::ChapterFlow>,
    validate_images: bool,
    tree_cache: bool,
    pub(crate) package_fonts: Option<std::sync::Arc<crate::fonts::PackageFonts>>,
}

impl std::fmt::Debug for ResourceRoot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceRoot")
            .field("package", &self.is_package())
            .finish_non_exhaustive()
    }
}

impl ResourceRoot {
    /// 将静态章节的连续排版和随后一次原生分页配对。两次仍分别读取、授权资源。
    pub fn with_chapter_flow(mut self, flow: crate::layout::ChapterFlow) -> Self {
        self.chapter_flow = Some(flow);
        self
    }

    /// 以目录 `root` 为资源根。
    pub fn new(root: &Path) -> Self {
        let canonical = is_plain_local(root)
            .then(|| root.canonicalize().ok())
            .flatten()
            .filter(|c| c.is_dir());
        Self {
            canonical,
            provider: None,
            images: false,
            package_fonts: None,
            validate_images: false,
            tree_cache: false,
            chapter_flow: None,
        }
    }

    /// 显式启用宿主本地图片。返回经校验的基准目录和资源根。
    pub fn directory(dir: &Path) -> Option<(PathBuf, Self)> {
        let mut root = Self::new(dir);
        root.images = true;
        Some((root.canonical.clone()?, root))
    }

    pub fn package(provider: std::sync::Arc<dyn ResourceProvider>) -> Self {
        Self {
            canonical: None,
            provider: Some(provider),
            package_fonts: Some(std::sync::Arc::default()),
            images: true,
            validate_images: false,
            tree_cache: false,
            chapter_flow: None,
        }
    }

    pub(crate) fn fallback_fonts(&self) -> &[crate::fonts::LoadedFont] {
        self.provider
            .as_deref()
            .map_or(&[], ResourceProvider::fallback_fonts)
    }

    /// 容错文档在选图时排除解码失败的来源。后续重排继承这一策略。
    pub fn with_image_validation(mut self) -> Self {
        self.validate_images = true;
        self
    }

    pub(crate) fn valid_image(&self, url: &str) -> bool {
        if self.validate_images && crate::images::Image::from_data_url(url).is_err() {
            resource_error();
            return false;
        }
        true
    }

    /// 只在脚本调用期间提供当前包，不允许切换到目录读取。
    pub(crate) fn script_resources(&self) -> Option<(Self, ScriptReads)> {
        let source = self.provider.clone()?;
        let provider = std::sync::Arc::new(TreeProvider::new(source));
        let mut root = self.clone();
        root.provider = Some(provider.clone());
        root.tree_cache = true;
        Some((root.clone(), ScriptReads { root, provider }))
    }

    pub(crate) fn share_tree_fonts(mut self) -> Self {
        if self.tree_cache {
            return self;
        }
        self.tree_cache = true;
        self.provider = self.provider.map(|source| {
            std::sync::Arc::new(TreeProvider::new(source)) as std::sync::Arc<dyn ResourceProvider>
        });
        self
    }

    pub(crate) fn host_images(&self) -> bool {
        self.images
    }

    pub(crate) fn is_package(&self) -> bool {
        self.provider.is_some()
    }

    pub(crate) fn key(&self, path: &Path, max: u64) -> Option<PathBuf> {
        if !self.is_package() {
            return self.check(path, max);
        }
        let mut key = PathBuf::new();
        for c in path.components() {
            match c {
                Component::Normal(name) if !name.to_str()?.contains([':', '\\', '\0']) => {
                    key.push(name)
                }
                Component::CurDir => (),
                Component::ParentDir if key.pop() => (),
                _ => {
                    denied();
                    return None;
                }
            }
        }
        (!key.as_os_str().is_empty()).then_some(key).or_else(|| {
            denied();
            None
        })
    }

    /// 包内的 @font-face 经由与普通读取相同的路径和大小检查。保留提供方本次
    /// 授权的不可变字节，避免为了传给字面注册表而复制完整的 SFNT。
    pub(crate) fn package_font(&self, path: &Path) -> Option<Arc<Vec<u8>>> {
        let provider = self.provider.as_deref()?;
        let key = self.key(path, MAX_FONT_BYTES)?;
        font_snapshot(provider, &key.to_str()?.replace('\\', "/"), MAX_FONT_BYTES).or_else(|| {
            resource_error();
            None
        })
    }

    pub(crate) fn bytes(&self, kind: ResourceKind, path: &Path, max: u64) -> Option<Vec<u8>> {
        match &self.provider {
            None => self.read(path, max).map(|(bytes, _)| bytes),
            Some(provider) => {
                let key = self.key(path, max)?;
                let bytes = provider
                    .read(kind, &key.to_str()?.replace('\\', "/"), max)
                    .or_else(|| {
                        resource_error();
                        None
                    })?;
                (bytes.len() as u64 <= max).then_some(bytes).or_else(|| {
                    resource_error();
                    None
                })
            }
        }
    }

    /// 交互子文档只允许从当前包取值。路径由 frame_source 解析，返回规范键供子资源定位。
    pub fn package_frame(
        &self,
        path: &Path,
        remaining: u64,
        ancestors: &[PathBuf],
    ) -> Option<(PathBuf, String)> {
        self.provider.as_ref()?;
        let limit = remaining.min(MAX_DOCUMENT_BYTES);
        let key = self.key(path, limit)?;
        if !crate::subframe::recursion_allowed(&key, ancestors) {
            return None;
        }
        let bytes = self.bytes(ResourceKind::Frame, &key, limit)?;
        let html = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .into_owned();
        Some((key, html))
    }

    /// 静态会话仅提供脚本和音频原始字节，执行与播放由调用方控制。
    pub fn media(&self, kind: ResourceKind, dir: &Path, href: &str) -> Option<Vec<u8>> {
        if !matches!(kind, ResourceKind::Audio | ResourceKind::Script)
            || crate::data_url::is_remote_or_unsupported_scheme(href)
        {
            denied();
            return None;
        }
        self.bytes(
            kind,
            &crate::style::resolve_local_path(dir, href),
            MAX_DOCUMENT_BYTES,
        )
    }

    pub(crate) fn image(&self, dir: &Path, href: &str, remaining: &mut u64) -> Option<String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if !self.images || crate::data_url::is_remote_or_unsupported_scheme(href) {
            denied();
            return None;
        }
        let path = crate::style::resolve_local_path(dir, href);
        if *remaining == 0 {
            resource_error();
            return None;
        }
        let bytes = self.bytes(
            ResourceKind::Image,
            &path,
            (*remaining).min(crate::images::MAX_BYTES as u64),
        )?;
        *remaining -= bytes.len() as u64;
        let mime = crate::images::mime(&bytes, &path).or_else(|| {
            resource_error();
            None
        })?;
        Some(format!(
            "data:image/{mime};base64,{}",
            STANDARD.encode(bytes)
        ))
    }

    /// 把 `href`（相对 `base_dir` 的路径或 `file:///` URL）解析为资源根之下、不超过 `max_bytes` 的
    /// 普通文件的规范路径。调用方先排除 `data:` 与远程地址。
    pub fn resolve(&self, base_dir: &Path, href: &str, max_bytes: u64) -> Option<PathBuf> {
        self.check(&crate::style::resolve_local_path(base_dir, href), max_bytes)
    }

    /// 同 [`Self::resolve`]，同时返回文件长度与修改时间，并复用调用方在同一次加载内已校验的
    /// 非符号链接中间目录，避免字体共享缓存再次做 `metadata`/`canonicalize` 或重复校验 `fonts/files`。
    pub(crate) fn resolve_with_meta_cached(
        &self,
        base_dir: &Path,
        href: &str,
        max_bytes: u64,
        verified_dirs: &mut std::collections::HashSet<PathBuf>,
    ) -> Option<(PathBuf, u64, Option<std::time::SystemTime>)> {
        self.check_with_meta_inner(
            &crate::style::resolve_local_path(base_dir, href),
            max_bytes,
            Some(verified_dirs),
        )
    }

    /// 检查已解析的本地路径 `path`：返回其规范路径（见模块文档的约束）。
    pub fn check(&self, path: &Path, max_bytes: u64) -> Option<PathBuf> {
        self.check_with_meta(path, max_bytes).map(|(p, _, _)| p)
    }

    /// 检查已解析的本地路径 `path`：返回规范路径、字节长度与修改时间。
    pub(crate) fn check_with_meta(
        &self,
        path: &Path,
        max_bytes: u64,
    ) -> Option<(PathBuf, u64, Option<std::time::SystemTime>)> {
        self.check_with_meta_inner(path, max_bytes, None)
    }

    fn check_with_meta_inner(
        &self,
        path: &Path,
        max_bytes: u64,
        verified_dirs: Option<&mut std::collections::HashSet<PathBuf>>,
    ) -> Option<(PathBuf, u64, Option<std::time::SystemTime>)> {
        let root = self.canonical.as_ref().or_else(|| {
            denied();
            None
        })?;
        if !is_plain_local(path) {
            denied();
            return None;
        }
        if let Some(fast) = fast_check_under_root(root, path, max_bytes, verified_dirs) {
            return fast;
        }
        let canonical = path.canonicalize().map_err(record_io).ok()?;
        if !canonical.starts_with(root) {
            denied();
            return None;
        }
        let meta = canonical.metadata().map_err(record_io).ok()?;
        if !meta.is_file() {
            denied();
            return None;
        }
        if meta.len() <= max_bytes {
            Some((canonical, meta.len(), meta.modified().ok()))
        } else {
            resource_error();
            None
        }
    }

    /// 读取已解析的本地路径 `path`（约束同 [`Self::check`]），返回字节与规范路径。
    pub fn read(&self, path: &Path, max_bytes: u64) -> Option<(Vec<u8>, PathBuf)> {
        let canonical = self.check(path, max_bytes)?;
        let mut bytes = Vec::new();
        File::open(&canonical)
            .map_err(record_io)
            .ok()?
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(record_io)
            .ok()?;
        (bytes.len() as u64 <= max_bytes)
            .then_some((bytes, canonical))
            .or_else(|| {
                resource_error();
                None
            })
    }
}

fn record_io(err: std::io::Error) {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        denied();
    } else {
        resource_error();
    }
}

/// 路径分量是否为符号链接或 Windows 重解析点（含目录联接点 / 挂载点）。
#[inline]
fn is_reparse_or_symlink(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || meta.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// 快路径：当 `path` 字面落在已规范化的 `root` 下且相对段全为普通分量、沿途无任何符号链接或
/// 重解析点时，直接经 `symlink_metadata` 校验（Windows 上避免 `canonicalize` 的 `CreateFileW`
/// 句柄开销）。任何不确定情况返回 `None`，交由 `canonicalize()` 兜底。
fn fast_check_under_root(
    root: &Path,
    path: &Path,
    max_bytes: u64,
    mut verified_dirs: Option<&mut std::collections::HashSet<PathBuf>>,
) -> Option<Option<(PathBuf, u64, Option<std::time::SystemTime>)>> {
    let rel = path.strip_prefix(root).ok();
    #[cfg(windows)]
    let rel = rel.or_else(|| {
        let root_str = root.to_str()?;
        let plain = root_str.strip_prefix(r"\\?\")?;
        if plain.starts_with("UNC\\") {
            return None;
        }
        path.strip_prefix(Path::new(plain)).ok()
    });
    let rel = rel?;
    let mut segments = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(seg) => segments.push(seg),
            _ => return None,
        }
    }
    if segments.is_empty() {
        return None;
    }
    let last = segments.len() - 1;
    let mut cur = root.to_path_buf();
    let skip_parent_checks = if last > 0 {
        if let Some(dirs) = verified_dirs.as_deref() {
            let mut parent = root.to_path_buf();
            for &seg in &segments[..last] {
                parent.push(seg);
            }
            if dirs.contains(&parent) {
                cur = parent;
                true
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    };
    if !skip_parent_checks {
        for &seg in &segments[..last] {
            cur.push(seg);
            if verified_dirs.as_deref().is_some_and(|d| d.contains(&cur)) {
                continue;
            }
            let meta = std::fs::symlink_metadata(&cur).ok()?;
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return None;
            }
            if let Some(dirs) = verified_dirs.as_deref_mut() {
                dirs.insert(cur.clone());
            }
        }
    }
    cur.push(segments[last]);
    let meta = std::fs::symlink_metadata(&cur).ok()?;
    if is_reparse_or_symlink(&meta) || !meta.is_file() {
        return None;
    }
    if meta.len() > max_bytes {
        resource_error();
        return Some(None);
    }
    Some(Some((cur, meta.len(), meta.modified().ok())))
}

/// 普通本地路径：没有前缀，或前缀是盘符（`D:`、`\\?\D:`）。UNC、设备命名空间与其它逐字前缀都不是。
fn is_plain_local(path: &Path) -> bool {
    path.components().all(|c| match c {
        Component::Prefix(p) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
        _ => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_access_ends_with_the_host_call_even_for_cached_fonts() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        #[derive(Default)]
        struct Pack(AtomicUsize);
        impl ResourceProvider for Pack {
            fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some(vec![1, 2])
            }
        }
        let pkg = Arc::new(Pack::default());
        let root = ResourceRoot::package(pkg.clone());
        let (worker, reads) = root.script_resources().unwrap();
        let file = Path::new("a.ttf");
        assert!(worker.bytes(ResourceKind::Font, file, 10).is_some());
        assert!(worker.bytes(ResourceKind::Font, file, 1).is_none());
        drop(reads);
        assert!(worker.bytes(ResourceKind::Font, file, 10).is_none());
        assert!(worker
            .bytes(ResourceKind::Stylesheet, Path::new("b.css"), 10)
            .is_none());
        assert_eq!(pkg.0.load(Ordering::Relaxed), 1);
        assert!(root.bytes(ResourceKind::Font, file, 10).is_some());
        assert!(ResourceRoot::new(Path::new("."))
            .script_resources()
            .is_none());
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fl_local_resource_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root/sub")).unwrap();
        std::fs::write(dir.join("root/a.css"), "a{}").unwrap();
        std::fs::write(dir.join("root/sub/b.css"), "b{}").unwrap();
        std::fs::write(dir.join("outside.css"), "x{}").unwrap();
        dir
    }

    #[test]
    fn package_enforces_limits_even_when_provider_ignores_them() {
        struct Oversize;
        impl ResourceProvider for Oversize {
            fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
                Some(vec![1, 2, 3])
            }
        }
        let root = ResourceRoot::package(std::sync::Arc::new(Oversize));
        assert!(root.bytes(ResourceKind::Font, Path::new("f"), 2).is_none());
        assert!(root.read(Path::new("Cargo.toml"), u64::MAX).is_none());
        assert!(root
            .resolve(Path::new("."), "Cargo.toml", u64::MAX)
            .is_none());
    }

    #[test]
    fn resources_stay_under_the_root() {
        let dir = scratch("root");
        let root = ResourceRoot::new(&dir.join("root"));
        let sub = dir.join("root/sub");
        assert!(root.resolve(&sub, "b.css", 100).is_some());
        assert!(root.resolve(&sub, "../a.css?x=1#y", 100).is_some());
        // `..` 逃出资源根、绝对路径、file:/// URL 都拒绝。
        assert!(root.resolve(&sub, "../../outside.css", 100).is_none());
        let outside = dir.join("outside.css");
        assert!(root.resolve(&sub, outside.to_str().unwrap(), 100).is_none());
        let url = format!(
            "file:///{}",
            outside.to_str().unwrap().trim_start_matches('/')
        );
        assert!(root.resolve(&sub, &url, 100).is_none());
        // 目录不是普通文件；超过字节上限的拒绝。
        assert!(root.resolve(&dir.join("root"), "sub", 100).is_none());
        assert!(root.resolve(&sub, "b.css", 2).is_none());
        let (bytes, _) = root.read(&sub.join("b.css"), 3).unwrap();
        assert_eq!(bytes, b"b{}");
        assert!(root.read(&sub.join("b.css"), 2).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UNC 与设备路径在访问文件系统之前就被拒绝（访问 UNC 会泄露 NTLM 凭据）。
    #[test]
    fn unc_and_device_paths_are_rejected_before_any_access() {
        assert!(is_plain_local(Path::new("a/b.css")));
        assert!(is_plain_local(Path::new("/abs/b.css")));
        #[cfg(windows)]
        {
            assert!(is_plain_local(Path::new(r"D:\x\b.css")));
            assert!(is_plain_local(Path::new(r"\\?\D:\x\b.css")));
            assert!(!is_plain_local(Path::new(r"\\host\share\b.css")));
            assert!(!is_plain_local(Path::new("//host/share/b.css")));
            assert!(!is_plain_local(Path::new(r"\\?\UNC\host\share\b.css")));
            assert!(!is_plain_local(Path::new(r"\\.\NUL")));
            // 相对基准目录拼上以 `//` 开头的地址会整个替换成 UNC 路径。
            let joined =
                crate::style::resolve_local_path(Path::new(r"D:\docs"), "//host/share/x.css");
            assert!(!is_plain_local(&joined));
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_files_are_not_regular_files() {
        let root = ResourceRoot::new(Path::new("/"));
        assert!(root.check(Path::new("/dev/zero"), u64::MAX).is_none());
    }
}
