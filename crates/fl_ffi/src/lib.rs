//! 宿主 ABI 的安全 Rust 内核与最小 C ABI 边界（D5 / #145）。
//! 句柄表、状态机与错误映射保持 100% 安全 Rust；仅 [`c_api`] 模块在必要导出符号与指针转换处
//! 局部允许 `unsafe`，并逐处记录安全前提。
pub mod c_api;
use fl_host::{
    endpoint::{Endpoint, PROTOCOL},
    Error, ResourceProvider,
};
use std::{
    cell::Cell,
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{mpsc, Arc, LazyLock, Mutex, TryLockError},
    thread::{self, JoinHandle},
};

pub const ABI_MAJOR: u16 = 1;
pub const ABI_MINOR: u16 = 0;
pub const MAX_REQUEST: usize = 1 << 20;
const MAX_SESSIONS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Failure {
    Version = 1,
    InvalidSession = 2,
    InvalidBuffer = 3,
    WrongOwner = 4,
    Busy = 5,
    Pending = 6,
    Capacity = 7,
    OutOfBounds = 8,
    Panic = 9,
    Worker = 10,
    Closed = 11,
    Empty = 12,
    Stale = 13,
    InvalidRoot = 14,
    InvalidPoint = 15,
    InvalidRange = 16,
    QueueFull = 17,
    InvalidView = 18,
    InvalidRequest = 19,
    Render = 20,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        match e {
            Error::UnsupportedVersion => Self::Version,
            Error::Closed => Self::Closed,
            Error::Empty => Self::Empty,
            Error::Stale => Self::Stale,
            Error::Exhausted => Self::Capacity,
            Error::InvalidRoot => Self::InvalidRoot,
            Error::InvalidPoint => Self::InvalidPoint,
            Error::InvalidRange => Self::InvalidRange,
            Error::QueueFull => Self::QueueFull,
            Error::InvalidView => Self::InvalidView,
            Error::InvalidRequest => Self::InvalidRequest,
            Error::Render(_) => Self::Render,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub handle: u64,
    pub metadata_len: u64,
    pub png_len: u64,
}

#[derive(Clone, Copy)]
pub enum Part {
    Metadata,
    Png,
}

struct Bytes {
    metadata: Vec<u8>,
    png: Vec<u8>,
}

type Result<T> = std::result::Result<T, Failure>;
type Slot = Arc<Mutex<Option<Session>>>;

#[derive(Default)]
struct Registry {
    last: u32,
    slots: HashMap<u32, Slot>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

thread_local! {
    static IN_WORKER: Cell<bool> = const { Cell::new(false) };
}

// 捕获可展开的 panic。异常载荷来自外部资源提供方，析构也可能再次 panic。
fn boundary<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(move || {
        if IN_WORKER.try_with(Cell::get).unwrap_or(true) {
            // 拒绝重入时，捕获参数的析构也必须留在保护范围内。
            drop(f);
            return Err(Failure::Busy);
        }
        f()
    }))
    .unwrap_or_else(|payload| {
        discard(payload);
        Err(Failure::Panic)
    })
}

fn discard(payload: Box<dyn std::any::Any + Send>) {
    if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        std::mem::forget(second);
    }
}

// QuickJS 的构造、使用和销毁始终在同一个线程，调用方可在不同线程间交接句柄。
struct Session {
    tx: Option<mpsc::Sender<Vec<u8>>>,
    rx: mpsc::Receiver<Result<Bytes>>,
    thread: Option<JoinHandle<()>>,
    sequence: u32,
    pending: Option<Bytes>,
}

impl Session {
    fn start(
        scripts: bool,
        make_provider: impl FnOnce() -> Arc<dyn ResourceProvider> + Send + 'static,
    ) -> Result<Self> {
        let (tx, requests) = mpsc::channel::<Vec<u8>>();
        let (responses, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("fl-session".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                IN_WORKER.set(true);
                let provider = make_provider();
                let mut endpoint = if scripts {
                    Endpoint::interactive(provider)
                } else {
                    Endpoint::package(provider)
                };
                for request in requests {
                    let response = endpoint
                        .dispatch(PROTOCOL, &request)
                        .map_err(Failure::from)
                        .and_then(|reply| {
                            Ok(Bytes {
                                metadata: serde_json::to_vec(&reply.metadata)
                                    .map_err(|_| Failure::Render)?,
                                png: reply.png,
                            })
                        });
                    if responses.send(response).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| Failure::Worker)?;
        Ok(Self {
            tx: Some(tx),
            rx,
            thread: Some(thread),
            sequence: 0,
            pending: None,
        })
    }

    fn stop(&mut self) -> Result<()> {
        // 关闭发送端后再等待，避免空闲会话永久阻塞。
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            if let Err(payload) = thread.join() {
                discard(payload);
                return Err(Failure::Panic);
            }
        }
        Ok(())
    }

    fn output(&self, id: u32, handle: u64) -> Result<&Bytes> {
        if handle == 0 {
            return Err(Failure::InvalidBuffer);
        }
        if handle >> 32 != u64::from(id) {
            return Err(Failure::WrongOwner);
        }
        if handle as u32 != self.sequence {
            return Err(Failure::InvalidBuffer);
        }
        self.pending.as_ref().ok_or(Failure::InvalidBuffer)
    }
}

pub(crate) fn open_with(
    major: u16,
    minor: u16,
    scripts: bool,
    make_provider: impl FnOnce() -> Arc<dyn ResourceProvider> + Send + 'static,
) -> Result<u32> {
    boundary(|| {
        if major != ABI_MAJOR || minor > ABI_MINOR {
            return Err(Failure::Version);
        }
        let mut registry = REGISTRY.lock().map_err(|_| Failure::Panic)?;
        if registry.slots.len() >= MAX_SESSIONS {
            return Err(Failure::Capacity);
        }
        let id = registry.last.checked_add(1).ok_or(Failure::Capacity)?;
        registry.last = id;
        let slot = Arc::new(Mutex::new(None));
        // 先持有该新建槽位锁再放入注册表：线程一旦创建成功，写回槽位不再存在失败路径，
        // 保证工作线程接管提供方所有权与返回 `Ok(id)` 严格一致。
        let mut guard = slot.lock().map_err(|_| Failure::Panic)?;
        registry.slots.insert(id, slot.clone());
        drop(registry);
        // 创建线程失败时闭包会在调用线程释放，提供方的析构异常也须回收预留名额。
        let session = match boundary(|| Session::start(scripts, make_provider)) {
            Ok(session) => session,
            Err(e) => {
                drop(guard);
                REGISTRY
                    .lock()
                    .map_err(|_| Failure::Panic)?
                    .slots
                    .remove(&id);
                return Err(e);
            }
        };
        *guard = Some(session);
        Ok(id)
    })
}

pub fn open(
    major: u16,
    minor: u16,
    provider: Arc<dyn ResourceProvider>,
    scripts: bool,
) -> Result<u32> {
    open_with(major, minor, scripts, move || provider)
}

// 全局锁只用于查表。并发访问同一会话立即返回忙，销毁先取走会话再等待线程退出。
fn access<T>(id: u32, f: impl FnOnce(&mut Option<Session>) -> Result<T>) -> Result<T> {
    boundary(|| {
        let slot = REGISTRY
            .lock()
            .map_err(|_| Failure::Panic)?
            .slots
            .get(&id)
            .cloned()
            .ok_or(Failure::InvalidSession)?;
        let mut guard = slot.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Failure::Busy,
            TryLockError::Poisoned(_) => Failure::Panic,
        })?;
        if guard.is_none() {
            return Err(Failure::InvalidSession);
        }
        f(&mut guard)
    })
}

pub fn send(id: u32, protocol: u32, request: &[u8]) -> Result<Output> {
    access(id, |slot| {
        if protocol != PROTOCOL {
            return Err(Failure::Version);
        }
        if request.is_empty() || request.len() > MAX_REQUEST {
            return Err(Failure::InvalidRequest);
        }
        let state = slot.as_mut().ok_or(Failure::InvalidSession)?;
        if state.pending.is_some() {
            return Err(Failure::Pending);
        }
        let next = state.sequence.checked_add(1).ok_or(Failure::Capacity)?;
        if state
            .tx
            .as_ref()
            .ok_or(Failure::Closed)?
            .send(request.to_vec())
            .is_err()
        {
            state.stop()?;
            return Err(Failure::Closed);
        }
        let Ok(result) = state.rx.recv() else {
            state.stop()?;
            return Err(Failure::Closed);
        };
        let bytes = result?;
        let output = Output {
            handle: (u64::from(id) << 32) | u64::from(next),
            metadata_len: bytes.metadata.len() as u64,
            png_len: bytes.png.len() as u64,
        };
        state.sequence = next;
        state.pending = Some(bytes);
        Ok(output)
    })
}

pub fn read(id: u32, handle: u64, part: Part, offset: u64, dst: &mut [u8]) -> Result<()> {
    access(id, |slot| {
        let bytes = slot
            .as_ref()
            .ok_or(Failure::InvalidSession)?
            .output(id, handle)?;
        let data = match part {
            Part::Metadata => &bytes.metadata,
            Part::Png => &bytes.png,
        };
        let start = usize::try_from(offset).map_err(|_| Failure::OutOfBounds)?;
        let end = start.checked_add(dst.len()).ok_or(Failure::OutOfBounds)?;
        dst.copy_from_slice(data.get(start..end).ok_or(Failure::OutOfBounds)?);
        Ok(())
    })
}

pub fn release(id: u32, handle: u64) -> Result<()> {
    access(id, |slot| {
        let state = slot.as_mut().ok_or(Failure::InvalidSession)?;
        state.output(id, handle)?;
        state.pending = None;
        Ok(())
    })
}

pub fn destroy(id: u32) -> Result<()> {
    access(id, |slot| {
        let mut state = slot.take().ok_or(Failure::InvalidSession)?;
        let stopped = state.stop();
        REGISTRY
            .lock()
            .map_err(|_| Failure::Panic)?
            .slots
            .remove(&id);
        stopped
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_host::ResourceKind;

    struct Source(bool);

    impl ResourceProvider for Source {
        fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            if self.0 {
                panic!("测试销毁资源时的异常");
            }
        }
    }

    #[test]
    fn rejected_reentry_also_contains_provider_drop_panics() {
        thread::spawn(|| {
            IN_WORKER.set(true);
            assert_eq!(
                open(ABI_MAJOR, ABI_MINOR, Arc::new(Source(true)), false),
                Err(Failure::Panic)
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn capacity_and_exhaustion_never_recycle_handles() {
        // 单元测试进程独占注册表，集成测试另起进程。
        let create = || open(ABI_MAJOR, ABI_MINOR, Arc::new(Source(false)), false);
        let ids: Vec<_> = (0..MAX_SESSIONS).map(|_| create().unwrap()).collect();
        assert_eq!(create(), Err(Failure::Capacity));
        for id in ids {
            destroy(id).unwrap();
        }
        let failing = open(ABI_MAJOR, ABI_MINOR, Arc::new(Source(true)), false).unwrap();
        assert_eq!(destroy(failing), Err(Failure::Panic));
        assert_eq!(destroy(failing), Err(Failure::InvalidSession));
        let id = create().unwrap();
        access(id, |slot| {
            slot.as_mut().unwrap().sequence = u32::MAX - 1;
            Ok(())
        })
        .unwrap();
        let command = br#"{"op":"close"}"#;
        let out = send(id, PROTOCOL, command).unwrap();
        assert_eq!(out.handle as u32, u32::MAX);
        release(id, out.handle).unwrap();
        assert_eq!(send(id, PROTOCOL, command), Err(Failure::Capacity));
        destroy(id).unwrap();
        let mut registry = REGISTRY.lock().unwrap();
        assert!(registry.slots.is_empty());
        let previous = registry.last;
        registry.last = u32::MAX;
        drop(registry);
        assert_eq!(create(), Err(Failure::Capacity));
        REGISTRY.lock().unwrap().last = previous;
    }
}
