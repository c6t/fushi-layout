//! `fl_ffi` 的最小 C ABI 边界（按 D5 / #145 批准的 `unsafe` 边界实现）。
//!
//! 约束：
//! - 全部导出函数使用固定宽度整数与显式 `#[repr(C)]` 结构，不直接暴露 Rust 的 `Output` / `Part`；
//! - 所有入口均在 `catch_unwind` 内执行，禁止 Rust panic 展开穿越 `extern "C"` 边界；
//! - 输入指针仅在当次调用期间借用。数据逐字节相同可沿用已有的 Rust 副本，否则立即复制。输出由库内缓冲句柄持有、经 `fl_session_read` 分段复制并由
//!   `fl_session_release` 释放，不发生跨分配器释放；
//! - 仅本模块的必要指针/切片转换与跨线程 C 回调适配处局部允许 `unsafe`，其余代码继续受工作区
//!   `unsafe_code = "deny"` 约束。

use crate::{
    destroy, open_with, read, release, send, Failure, Part, ABI_MAJOR, ABI_MINOR, MAX_REQUEST,
};
use fl_host::{endpoint::PROTOCOL, ResourceKind, ResourceProvider};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};

/// 成功状态码。
pub const FL_OK: u32 = 0;

/// 结果分区：UTF-8 元数据 JSON。
pub const FL_PART_METADATA: u32 = 0;
/// 结果分区：原始 PNG 字节（可为空）。
pub const FL_PART_PNG: u32 = 1;

/// 资源用途枚举（与 `include/fushi_layout_ffi.h` 中的 `FlResourceKind` 一致）。
pub const FL_RESOURCE_STYLESHEET: u32 = 0;
pub const FL_RESOURCE_FONT: u32 = 1;
pub const FL_RESOURCE_IMAGE: u32 = 2;
pub const FL_RESOURCE_FRAME: u32 = 3;
pub const FL_RESOURCE_AUDIO: u32 = 4;
pub const FL_RESOURCE_SCRIPT: u32 = 5;

/// C ABI 结果描述（对应 `include/fushi_layout_ffi.h` 的 `FlOutput`）。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlOutput {
    pub handle: u64,
    pub metadata_len: u64,
    pub png_len: u64,
}

/// 宿主在资源回调内向 Rust 写入字节的回写函数。
/// 返回 `1` 表示接受并复制成功；返回 `0` 表示拒绝（超限、重复调用或参数非法）。
pub type FlWriteBytesFn =
    unsafe extern "C" fn(writer_ctx: *mut c_void, data: *const u8, len: usize) -> u32;

/// 宿主资源读取回调（在会话专属工作线程上同步调用，不得同步重入 `fl_ffi`）。
/// 找到资源时调用一次 `write(writer_ctx, bytes, len)` 并返回 `1`；缺失或拒绝时返回 `0`。
pub type FlReadResourceFn = unsafe extern "C" fn(
    user_data: *mut c_void,
    kind: u32,
    key: *const u8,
    key_len: usize,
    max_bytes: u64,
    write: FlWriteBytesFn,
    writer_ctx: *mut c_void,
) -> u32;

/// 宿主可选的用户数据析构回调；仅在 `fl_session_open` 返回 `FL_OK` 后，由会话销毁时至多调用一次。
pub type FlDropUserDataFn = unsafe extern "C" fn(user_data: *mut c_void);

/// 宿主传入 `fl_session_open` 的资源回调表（对应 `FlResourceCallbacks`）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlResourceCallbacks {
    pub user_data: *mut c_void,
    pub read: Option<FlReadResourceFn>,
    pub drop_data: Option<FlDropUserDataFn>,
}

#[derive(Default)]
struct FontCopies(Mutex<std::collections::BTreeMap<String, Weak<Vec<u8>>>>);

impl FontCopies {
    // 只存弱引用。历史和命令均释放后不再常驻字节，也不跨会话传递。
    fn previous(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.0.lock().ok()?.get(key)?.upgrade()
    }

    fn remember(&self, key: &str, data: &Arc<Vec<u8>>) {
        if key.len() > 4096 || data.is_empty() {
            return;
        }
        let Ok(mut slots) = self.0.lock() else {
            return;
        };
        slots.retain(|_, v| v.strong_count() != 0);
        if slots.len() < 64 || slots.contains_key(key) {
            slots.insert(key.to_owned(), Arc::downgrade(data));
        }
    }
}

struct WriteState {
    max_bytes: u64,
    previous: Option<Arc<Vec<u8>>>,
    out: Option<Arc<Vec<u8>>>,
}

impl WriteState {
    fn copy_bytes(&mut self, bytes: &[u8]) {
        self.out = Some(
            self.previous
                .take()
                .filter(|old| old.as_slice() == bytes)
                .unwrap_or_else(|| Arc::new(bytes.to_vec())),
        );
    }
}

#[allow(unsafe_code)]
unsafe extern "C" fn write_bytes(writer_ctx: *mut c_void, data: *const u8, len: usize) -> u32 {
    let ok = catch_unwind(AssertUnwindSafe(|| {
        if writer_ctx.is_null() {
            return false;
        }
        // SAFETY: `writer_ctx` 仅由 `CProvider::request` 同步传入，指向其栈上独占的 `WriteState`，
        // 生命周期覆盖整个 `read_fn` 调用且工作线程串行执行，不存在别名或并发访问。
        let state = unsafe { &mut *writer_ctx.cast::<WriteState>() };
        if state.out.is_some() {
            return false;
        }
        if (len as u64) > state.max_bytes {
            return false;
        }
        if len == 0 {
            state.copy_bytes(&[]);
            return true;
        }
        if data.is_null() || len > isize::MAX as usize {
            return false;
        }
        // SAFETY: 调用方遵守 `FlWriteBytesFn` 契约，在本次同步调用期间保证 `data` 指向至少
        // `len` 字节可读内存。同步比较或复制，返回前结束借用，不保留指针。
        let bytes = unsafe { slice::from_raw_parts(data, len) };
        state.copy_bytes(bytes);
        true
    }));
    u32::from(ok.unwrap_or(false))
}

struct CProvider {
    user_data: *mut c_void,
    read: Option<FlReadResourceFn>,
    drop_data: Option<FlDropUserDataFn>,
    armed: AtomicBool,
    fonts: FontCopies,
}

// SAFETY: `fl_ffi` 的会话架构保证 `CProvider::request` 只在该会话唯一的工作线程上串行调用，
// `drop_data` 仅在工作线程退出、所有读取结束后最多调用一次；调用方按 `FlResourceCallbacks`
// 契约保证 `user_data` 可移交至会话工作线程并在 `drop_data` 前保持有效。
#[allow(unsafe_code)]
unsafe impl Send for CProvider {}
#[allow(unsafe_code)]
unsafe impl Sync for CProvider {}

impl CProvider {
    fn empty() -> Self {
        Self {
            user_data: ptr::null_mut(),
            read: None,
            drop_data: None,
            armed: AtomicBool::new(false),
            fonts: Default::default(),
        }
    }

    fn from_callbacks(cb: FlResourceCallbacks) -> Self {
        Self {
            user_data: cb.user_data,
            read: cb.read,
            drop_data: cb.drop_data,
            armed: AtomicBool::new(false),
            fonts: Default::default(),
        }
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    #[allow(unsafe_code)]
    fn request(
        &self,
        kind: ResourceKind,
        key: &str,
        max_bytes: u64,
        previous: Option<Arc<Vec<u8>>>,
    ) -> Option<Arc<Vec<u8>>> {
        let read_fn = self.read?;
        let kind_code = match kind {
            ResourceKind::Stylesheet => FL_RESOURCE_STYLESHEET,
            ResourceKind::Font => FL_RESOURCE_FONT,
            ResourceKind::Image => FL_RESOURCE_IMAGE,
            ResourceKind::Frame => FL_RESOURCE_FRAME,
            ResourceKind::Audio => FL_RESOURCE_AUDIO,
            ResourceKind::Script => FL_RESOURCE_SCRIPT,
        };
        let key_bytes = key.as_bytes();
        let mut state = WriteState {
            max_bytes,
            out: None,
            previous,
        };
        // SAFETY: `key_bytes.as_ptr()` 在本次同步调用期间指向 `key_bytes.len()` 字节有效 UTF-8；
        // `writer_ctx` 指向栈上 `state`；`read_fn` 与 `user_data` 由调用方在 `fl_session_open`
        // 时保证有效直至 `drop_data` 被调用。
        let found = unsafe {
            read_fn(
                self.user_data,
                kind_code,
                key_bytes.as_ptr(),
                key_bytes.len(),
                max_bytes,
                write_bytes,
                (&mut state as *mut WriteState).cast::<c_void>(),
            )
        };
        if found == 1 {
            state.out
        } else {
            None
        }
    }
}

impl ResourceProvider for CProvider {
    fn read(&self, kind: ResourceKind, key: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.request(kind, key, max_bytes, None)
            .map(Arc::unwrap_or_clone)
    }

    fn read_shared_font(&self, key: &str, max_bytes: u64) -> Option<Arc<Vec<u8>>> {
        let prior = self.fonts.previous(key);
        // 每次都调用宿主。上次的字节仅用于比较，不能代替本次授权。
        let bytes = self.request(ResourceKind::Font, key, max_bytes, prior)?;
        self.fonts.remember(key, &bytes);
        Some(bytes)
    }
}

impl Drop for CProvider {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.armed.load(Ordering::Acquire) {
            if let Some(drop_fn) = self.drop_data {
                // SAFETY: 仅在 `fl_session_open` 返回 `FL_OK` 后才 arm；此时所有回调调用已结束，
                // `drop_data` 与 `user_data` 由调用方保证有效且只在此释放一次。
                unsafe { drop_fn(self.user_data) };
            }
        }
    }
}

fn c_boundary(f: impl FnOnce() -> Result<(), Failure>) -> u32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => FL_OK,
        Ok(Err(e)) => e as u32,
        Err(payload) => {
            crate::discard(payload);
            Failure::Panic as u32
        }
    }
}

/// 返回库实现的 C ABI 主版本号。
/// 导出符号均使用 `fl_` 命名空间前缀，由链接期契约保证不与其他库重名。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_abi_major() -> u16 {
    ABI_MAJOR
}

/// 返回库实现的 C ABI 次版本号。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_abi_minor() -> u16 {
    ABI_MINOR
}

/// 返回消息协议版本号（`Endpoint::dispatch` 的 `protocol` 参数）。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_protocol_version() -> u32 {
    PROTOCOL
}

/// 返回单次 JSON 请求允许的最大字节数（`1 MiB`）。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_max_request_bytes() -> usize {
    MAX_REQUEST
}

/// 创建文档会话并完成主次版本握手。
///
/// # Safety
/// - `out_session` 必须为有效且对齐的可写 `uint32_t *`（为空时返回 `FL_ERR_INVALID_REQUEST`）。
/// - `callbacks` 可为空；非空时必须指向有效的 `FlResourceCallbacks`，且其中的函数指针与
///   `user_data` 须在会话存续期间保持有效（`fl_session_open` 失败时不会调用 `drop_data`，
///   所有权归还调用方）。
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn fl_session_open(
    major: u16,
    minor: u16,
    scripts: u8,
    callbacks: *const FlResourceCallbacks,
    out_session: *mut u32,
) -> u32 {
    c_boundary(|| {
        if out_session.is_null() {
            return Err(Failure::InvalidRequest);
        }
        // SAFETY: 已检查 `out_session` 非空；调用方按契约保证其对齐且可写。先清零确保失败时无脏值。
        unsafe { *out_session = 0 };
        let enable_scripts = match scripts {
            0 => false,
            1 => true,
            _ => return Err(Failure::InvalidRequest),
        };
        let provider = if callbacks.is_null() {
            Arc::new(CProvider::empty())
        } else {
            // SAFETY: 已检查 `callbacks` 非空；调用方保证其在本次调用期间指向可读的 `FlResourceCallbacks`。
            let cb = unsafe { *callbacks };
            Arc::new(CProvider::from_callbacks(cb))
        };
        // 将唯一 `Arc<CProvider>` 移交给工作线程，仅在工作线程启动后 arm，不在调用线程保留副本：
        // - 打开失败时闭包在调用线程未 arm 即析构，绝不调用 `drop_data`；
        // - 打开成功后工作线程独占唯一引用，确保 `drop_data` 在工作线程执行并早于 `fl_session_destroy` 返回完成。
        let id = open_with(major, minor, enable_scripts, move || {
            provider.arm();
            provider
        })?;
        // SAFETY: 同上，`out_session` 有效可写。
        unsafe { *out_session = id };
        Ok(())
    })
}

/// 向会话发送单条 UTF-8 JSON 命令并等待结果句柄与各分区字节长度。
///
/// # Safety
/// - `out_output` 必须为有效且对齐的可写 `FlOutput *`（为空时返回 `FL_ERR_INVALID_REQUEST`）。
/// - `request_len > 0` 时，`request` 必须非空且在本次调用期间指向至少 `request_len` 字节可读内存。
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn fl_session_send(
    session: u32,
    protocol: u32,
    request: *const u8,
    request_len: usize,
    out_output: *mut FlOutput,
) -> u32 {
    c_boundary(|| {
        if out_output.is_null() {
            return Err(Failure::InvalidRequest);
        }
        // SAFETY: 已检查 `out_output` 非空；失败时清零避免调用方读到未初始化字段。
        unsafe { *out_output = FlOutput::default() };
        let bytes: &[u8] = if request_len == 0 {
            &[]
        } else {
            if request.is_null() || request_len > MAX_REQUEST {
                return Err(Failure::InvalidRequest);
            }
            // SAFETY: 已检查 `request` 非空且 `request_len <= MAX_REQUEST`（远小于 `isize::MAX`）；
            // 调用方保证在本次调用期间该内存区域可读，内部 `send` 会立即复制。
            unsafe { slice::from_raw_parts(request, request_len) }
        };
        let out = send(session, protocol, bytes)?;
        let c_out = FlOutput {
            handle: out.handle,
            metadata_len: out.metadata_len,
            png_len: out.png_len,
        };
        // SAFETY: 同上，`out_output` 有效可写。
        unsafe { *out_output = c_out };
        Ok(())
    })
}

/// 从库内结果缓冲分段复制指定分区到调用方提供的目标内存。
///
/// # Safety
/// - `dst_len == 0` 时 `dst` 允许为空指针（不读写目标内存）。
/// - `dst_len > 0` 时 `dst` 必须非空且指向至少 `dst_len` 字节可写且不与库内内存重叠的缓冲区。
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn fl_session_read(
    session: u32,
    handle: u64,
    part: u32,
    offset: u64,
    dst: *mut u8,
    dst_len: usize,
) -> u32 {
    c_boundary(|| {
        let part = match part {
            FL_PART_METADATA => Part::Metadata,
            FL_PART_PNG => Part::Png,
            _ => return Err(Failure::InvalidRequest),
        };
        if dst_len == 0 {
            return read(session, handle, part, offset, &mut []);
        }
        if dst.is_null() || dst_len > isize::MAX as usize {
            return Err(Failure::InvalidRequest);
        }
        // SAFETY: 已检查 `dst` 非空且 `dst_len <= isize::MAX`；调用方保证目标缓冲在本次调用期间
        // 独占可写。越界错误在 `read` 内先于复制被拦截，不会部分改写 `dst`。
        let slice = unsafe { slice::from_raw_parts_mut(dst, dst_len) };
        read(session, handle, part, offset, slice)
    })
}

/// 同时释放结果句柄对应的元数据与 PNG 缓冲，允许同一会话继续发送下一条请求。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_session_release(session: u32, handle: u64) -> u32 {
    c_boundary(|| release(session, handle))
}

/// 销毁会话，放弃未读结果并同步等待工作线程退出。
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn fl_session_destroy(session: u32) -> u32 {
    c_boundary(|| destroy(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(previous: Option<Arc<Vec<u8>>>, input: &[u8]) -> Arc<Vec<u8>> {
        let mut state = WriteState {
            previous,
            max_bytes: input.len() as u64,
            out: None,
        };
        state.copy_bytes(input);
        state.out.unwrap()
    }

    #[test]
    fn only_an_identical_new_delivery_reuses_owned_font_bytes() {
        let mut host = vec![1; 131072];
        let first = write(None, &host);
        let next = write(Some(first.clone()), &host);
        assert!(Arc::ptr_eq(&first, &next));
        *host.last_mut().unwrap() = 2;
        let changed = write(Some(next), &host);
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(first.last(), Some(&1));
        assert_eq!(changed.last(), Some(&2));
        assert!(write(Some(changed), &[]).is_empty());
    }

    #[test]
    fn font_copies_are_scoped_to_keys_and_do_not_extend_history_lifetimes() {
        let copies = FontCopies::default();
        let bytes = write(None, &[1]);
        copies.remember("b", &bytes);
        assert!(Arc::ptr_eq(&bytes, &copies.previous("b").unwrap()));
        assert!(copies.previous("a").is_none());
        assert!(FontCopies::default().previous("b").is_none());
        drop(bytes);
        assert!(copies.previous("b").is_none());
        let mut retained = Vec::new();
        for k in 0..100 {
            let fresh = write(None, &[k]);
            copies.remember(&k.to_string(), &fresh);
            retained.push(fresh);
        }
        assert_eq!(copies.0.lock().unwrap().len(), 64);
        retained.clear();
        let latest = write(None, &[5]);
        copies.remember("again", &latest);
        assert_eq!(copies.0.lock().unwrap().len(), 1);
    }
}
