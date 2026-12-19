//! `fl_ffi` C ABI 导出符号集成测试（#145 / H5）。
//! 直接经 `extern "C"` 入口验证版本握手、空指针、空/超长消息、无效句柄、跨会话隔离、
//! 重复释放、外部资源回调（含重入拒绝与失败不误析构）、加载/取帧/脚本交互、销毁与并发。

use fl_ffi::c_api::{
    fl_abi_major, fl_abi_minor, fl_max_request_bytes, fl_protocol_version, fl_session_destroy,
    fl_session_open, fl_session_read, fl_session_release, fl_session_send, FlOutput,
    FlResourceCallbacks, FlWriteBytesFn, FL_OK, FL_PART_METADATA, FL_PART_PNG, FL_RESOURCE_FONT,
};
use fl_ffi::Failure;
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    ptr, slice,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Barrier,
    },
    thread,
};

const AHEM_WOFF: &[u8] = include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff");

struct HostState {
    reads: AtomicU32,
    drops: AtomicU32,
    reenter_target: AtomicU32,
    reenter_code: AtomicU32,
}

#[allow(unsafe_code)]
unsafe extern "C" fn read_font_cb(
    user_data: *mut c_void,
    kind: u32,
    key: *const u8,
    key_len: usize,
    max_bytes: u64,
    write: FlWriteBytesFn,
    writer_ctx: *mut c_void,
) -> u32 {
    if user_data.is_null() {
        return 0;
    }
    // SAFETY: 测试把 `Arc::into_raw` 传入 `user_data`，会话销毁前保持存活。
    let state = unsafe { &*user_data.cast::<HostState>() };
    state.reads.fetch_add(1, Ordering::Relaxed);
    let target = state.reenter_target.swap(0, Ordering::AcqRel);
    if target != 0 {
        let code = fl_session_destroy(target);
        state.reenter_code.store(code, Ordering::Release);
    }
    if kind != FL_RESOURCE_FONT || key.is_null() {
        return 0;
    }
    // SAFETY: `fl_ffi` 保证 `key` 在同步回调期间指向 `key_len` 字节有效 UTF-8。
    let name = unsafe { slice::from_raw_parts(key, key_len) };
    if name != b"a.woff" || (AHEM_WOFF.len() as u64) > max_bytes {
        return 0;
    }
    // SAFETY: `write` 与 `writer_ctx` 由 `fl_ffi` 提供，在本次回调内有效。
    let first = unsafe { write(writer_ctx, AHEM_WOFF.as_ptr(), AHEM_WOFF.len()) };
    assert_eq!(first, 1);
    // 第二次重复写入应被拒绝且不覆盖第一次写入的字节。
    let second = unsafe { write(writer_ctx, AHEM_WOFF.as_ptr(), AHEM_WOFF.len()) };
    assert_eq!(second, 0);
    1
}

#[allow(unsafe_code)]
unsafe extern "C" fn drop_state_cb(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `open` 成功后接管一次 `Arc::into_raw` 计数，此处只归还一次。
    let arc = unsafe { Arc::from_raw(user_data.cast::<HostState>()) };
    arc.drops.fetch_add(1, Ordering::Release);
}

fn load_json(scripts: bool) -> Vec<u8> {
    let html = r#"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}</style><p id="p">hello</p><script>document.getElementById("p").textContent="c-abi-"+6*7</script>"#;
    serde_json::to_vec(&json!({
        "op": if scripts { "load_interactive" } else { "load" },
        "html": html,
        "view": {
            "width": 160,
            "height": 128,
            "font_size": 16,
            "dpr": 1,
            "writing_mode": "horizontal-tb",
            "theme": "light"
        }
    }))
    .unwrap()
}

#[allow(unsafe_code)]
fn open_with_state(scripts: u8, state: &Arc<HostState>) -> (u32, u32) {
    let raw = Arc::into_raw(Arc::clone(state)).cast_mut().cast::<c_void>();
    let cb = FlResourceCallbacks {
        user_data: raw,
        read: Some(read_font_cb),
        drop_data: Some(drop_state_cb),
    };
    let mut id = 999_u32;
    let code = unsafe { fl_session_open(fl_abi_major(), fl_abi_minor(), scripts, &cb, &mut id) };
    if code != FL_OK {
        // 契约：open 失败不会调用 drop_data，调用方回收自己的引用。
        let _ = unsafe { Arc::from_raw(raw.cast::<HostState>()) };
    }
    (code, id)
}

#[allow(unsafe_code)]
fn read_metadata(id: u32, out: FlOutput) -> Value {
    let mut buf = vec![0_u8; out.metadata_len as usize];
    for (idx, chunk) in buf.chunks_mut(17).enumerate() {
        let off = (idx * 17) as u64;
        let code = unsafe {
            fl_session_read(
                id,
                out.handle,
                FL_PART_METADATA,
                off,
                chunk.as_mut_ptr(),
                chunk.len(),
            )
        };
        assert_eq!(code, FL_OK);
    }
    serde_json::from_slice(&buf).unwrap()
}

#[test]
#[allow(unsafe_code)]
fn c_abi_validates_versions_nulls_limits_and_ownership() {
    assert_eq!(fl_abi_major(), 1);
    assert_eq!(fl_abi_minor(), 0);
    assert_eq!(fl_protocol_version(), 1);
    assert_eq!(fl_max_request_bytes(), 1 << 20);

    // 空输出指针与非法参数
    assert_eq!(
        unsafe { fl_session_open(1, 0, 0, ptr::null(), ptr::null_mut()) },
        Failure::InvalidRequest as u32
    );
    let mut id = 42_u32;
    assert_eq!(
        unsafe { fl_session_open(1, 0, 2, ptr::null(), &mut id) },
        Failure::InvalidRequest as u32
    );
    assert_eq!(id, 0);

    // 版本不匹配不得调用 drop_data
    let state = Arc::new(HostState {
        reads: AtomicU32::new(0),
        drops: AtomicU32::new(0),
        reenter_target: AtomicU32::new(0),
        reenter_code: AtomicU32::new(0),
    });
    for (maj, min) in [(0, 0), (2, 0), (1, 1)] {
        let raw = Arc::into_raw(Arc::clone(&state))
            .cast_mut()
            .cast::<c_void>();
        let cb = FlResourceCallbacks {
            user_data: raw,
            read: Some(read_font_cb),
            drop_data: Some(drop_state_cb),
        };
        let mut bad_id = 77_u32;
        assert_eq!(
            unsafe { fl_session_open(maj, min, 0, &cb, &mut bad_id) },
            Failure::Version as u32
        );
        assert_eq!(bad_id, 0);
        assert_eq!(state.drops.load(Ordering::Acquire), 0);
        let _ = unsafe { Arc::from_raw(raw.cast::<HostState>()) };
    }

    // 正常打开两个会话，测试跨会话所有权、空/超长消息与边界读取
    let (code_a, a) = open_with_state(0, &state);
    assert_eq!(code_a, FL_OK);
    assert_ne!(a, 0);
    let mut b = 0_u32;
    assert_eq!(
        unsafe { fl_session_open(1, 0, 0, ptr::null(), &mut b) },
        FL_OK
    );
    assert_ne!(b, 0);
    assert_ne!(a, b);

    let mut out = FlOutput {
        handle: 1,
        metadata_len: 2,
        png_len: 3,
    };
    let req = load_json(false);
    // 空输出指针
    assert_eq!(
        unsafe { fl_session_send(a, 1, req.as_ptr(), req.len(), ptr::null_mut()) },
        Failure::InvalidRequest as u32
    );
    // 空输入与非空长度空指针与超长消息
    assert_eq!(
        unsafe { fl_session_send(a, 1, ptr::null(), 0, &mut out) },
        Failure::InvalidRequest as u32
    );
    assert_eq!(out, FlOutput::default());
    assert_eq!(
        unsafe { fl_session_send(a, 1, ptr::null(), 8, &mut out) },
        Failure::InvalidRequest as u32
    );
    let big = vec![b' '; fl_max_request_bytes() + 1];
    assert_eq!(
        unsafe { fl_session_send(a, 1, big.as_ptr(), big.len(), &mut out) },
        Failure::InvalidRequest as u32
    );
    // 协议版本不符与无效会话句柄
    assert_eq!(
        unsafe {
            fl_session_send(
                a,
                fl_protocol_version() + 1,
                req.as_ptr(),
                req.len(),
                &mut out,
            )
        },
        Failure::Version as u32
    );
    assert_eq!(
        unsafe { fl_session_send(0, fl_protocol_version(), req.as_ptr(), req.len(), &mut out) },
        Failure::InvalidSession as u32
    );

    // 正常加载（带外部字体回调 + 重入守卫）
    state.reenter_target.store(b, Ordering::Release);
    assert_eq!(
        unsafe { fl_session_send(a, fl_protocol_version(), req.as_ptr(), req.len(), &mut out) },
        FL_OK
    );
    assert_eq!(
        state.reenter_code.load(Ordering::Acquire),
        Failure::Busy as u32
    );
    assert!(state.reads.load(Ordering::Relaxed) >= 1);
    assert_ne!(out.handle, 0);
    assert!(out.metadata_len > 0);
    assert!(out.png_len > 0);

    // 未释放前再次发送返回 Pending
    let mut out2 = FlOutput::default();
    assert_eq!(
        unsafe { fl_session_send(a, fl_protocol_version(), req.as_ptr(), req.len(), &mut out2) },
        Failure::Pending as u32
    );
    // 跨会话读取/释放返回 WrongOwner
    assert_eq!(
        fl_session_release(b, out.handle),
        Failure::WrongOwner as u32
    );
    assert_eq!(
        unsafe { fl_session_read(b, out.handle, FL_PART_PNG, 0, ptr::null_mut(), 0) },
        Failure::WrongOwner as u32
    );
    // 非法分区、空指针非零长度、越界读不污染目标缓冲
    assert_eq!(
        unsafe { fl_session_read(a, out.handle, 99, 0, ptr::null_mut(), 0) },
        Failure::InvalidRequest as u32
    );
    assert_eq!(
        unsafe { fl_session_read(a, out.handle, FL_PART_PNG, 0, ptr::null_mut(), 4) },
        Failure::InvalidRequest as u32
    );
    let mut guard = [0xAA_u8; 4];
    assert_eq!(
        unsafe {
            fl_session_read(
                a,
                out.handle,
                FL_PART_PNG,
                out.png_len - 1,
                guard.as_mut_ptr(),
                guard.len(),
            )
        },
        Failure::OutOfBounds as u32
    );
    assert_eq!(guard, [0xAA; 4]);
    // 零长度末尾读取允许 NULL dst
    assert_eq!(
        unsafe { fl_session_read(a, out.handle, FL_PART_PNG, out.png_len, ptr::null_mut(), 0) },
        FL_OK
    );

    // 读取 PNG 与元数据
    let mut png = vec![0_u8; out.png_len as usize];
    assert_eq!(
        unsafe { fl_session_read(a, out.handle, FL_PART_PNG, 0, png.as_mut_ptr(), png.len(),) },
        FL_OK
    );
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let meta = read_metadata(a, out);
    assert_eq!(meta["semantics"][0]["label"], "hello");

    // 释放与重复释放
    assert_eq!(fl_session_release(a, out.handle), FL_OK);
    assert_eq!(
        fl_session_release(a, out.handle),
        Failure::InvalidBuffer as u32
    );
    assert_eq!(
        unsafe { fl_session_read(a, out.handle, FL_PART_PNG, 0, ptr::null_mut(), 0) },
        Failure::InvalidBuffer as u32
    );

    // 销毁与重复销毁 + 确认 drop_data 恰好调用一次
    assert_eq!(fl_session_destroy(a), FL_OK);
    assert_eq!(fl_session_destroy(a), Failure::InvalidSession as u32);
    assert_eq!(state.drops.load(Ordering::Acquire), 1);
    assert_eq!(fl_session_destroy(b), FL_OK);
}

#[test]
#[allow(unsafe_code)]
fn c_abi_interactive_script_handoff_and_concurrency() {
    let state = Arc::new(HostState {
        reads: AtomicU32::new(0),
        drops: AtomicU32::new(0),
        reenter_target: AtomicU32::new(0),
        reenter_code: AtomicU32::new(0),
    });
    let (code, id) = open_with_state(1, &state);
    assert_eq!(code, FL_OK);

    // 跨线程交接句柄执行交互脚本
    let out = thread::spawn(move || {
        let req = load_json(true);
        let mut out = FlOutput::default();
        let rc = unsafe {
            fl_session_send(id, fl_protocol_version(), req.as_ptr(), req.len(), &mut out)
        };
        assert_eq!(rc, FL_OK);
        out
    })
    .join()
    .unwrap();
    let meta = read_metadata(id, out);
    assert_eq!(meta["semantics"][0]["label"], "c-abi-42");

    // 并发读取与销毁不得暴露半成品或崩溃
    let barrier = Arc::new(Barrier::new(2));
    let start = Arc::clone(&barrier);
    let handle = out.handle;
    let reader = thread::spawn(move || {
        let mut head = [0_u8; 8];
        start.wait();
        let rc =
            unsafe { fl_session_read(id, handle, FL_PART_PNG, 0, head.as_mut_ptr(), head.len()) };
        (rc, head)
    });
    barrier.wait();
    let stop = fl_session_destroy(id);
    let (rc, head) = reader.join().unwrap();
    if rc == FL_OK {
        assert_eq!(&head, b"\x89PNG\r\n\x1a\n");
    } else {
        assert!(
            rc == Failure::InvalidSession as u32 || rc == Failure::Busy as u32,
            "意外错误码 {rc}"
        );
        assert_eq!(head, [0; 8]);
    }
    if stop == Failure::Busy as u32 {
        assert_eq!(fl_session_destroy(id), FL_OK);
    } else {
        assert_eq!(stop, FL_OK);
    }
    assert_eq!(state.drops.load(Ordering::Acquire), 1);
}
