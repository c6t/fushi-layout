/*
 * fushi-layout C ABI (fl_ffi)
 *
 * SPDX-License-Identifier: MPL-2.0
 *
 * 契约依据：GOVERNANCE.md (D5)、docs/host-api.md (H5)、Issue #145。
 * - 所有整数均采用固定宽度类型（<stdint.h> / <stddef.h>）。
 * - 输入缓冲仅在当次调用期间借用；输出缓冲由库持有，经 fl_session_read 分段复制并由
 *   fl_session_release 释放，禁止跨分配器 free()。
 * - 所有导出函数均在 Rust 边界捕获 panic，不会展开穿越 C 边界。
 */

#ifndef FUSHI_LAYOUT_FFI_H
#define FUSHI_LAYOUT_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ABI 版本与常量 */
#define FL_ABI_MAJOR 1u
#define FL_ABI_MINOR 0u
#define FL_PROTOCOL_VERSION 1u
#define FL_MAX_REQUEST_BYTES ((size_t)1048576u)

/* 状态码（0 表示成功；1..20 与 Rust fl_ffi::Failure 一一对应） */
#define FL_OK                  0u
#define FL_ERR_VERSION         1u
#define FL_ERR_INVALID_SESSION 2u
#define FL_ERR_INVALID_BUFFER  3u
#define FL_ERR_WRONG_OWNER     4u
#define FL_ERR_BUSY            5u
#define FL_ERR_PENDING         6u
#define FL_ERR_CAPACITY        7u
#define FL_ERR_OUT_OF_BOUNDS   8u
#define FL_ERR_PANIC           9u
#define FL_ERR_WORKER          10u
#define FL_ERR_CLOSED          11u
#define FL_ERR_EMPTY           12u
#define FL_ERR_STALE           13u
#define FL_ERR_INVALID_ROOT    14u
#define FL_ERR_INVALID_POINT   15u
#define FL_ERR_INVALID_RANGE   16u
#define FL_ERR_QUEUE_FULL      17u
#define FL_ERR_INVALID_VIEW    18u
#define FL_ERR_INVALID_REQUEST 19u
#define FL_ERR_RENDER          20u

/* 结果分区 */
#define FL_PART_METADATA 0u
#define FL_PART_PNG      1u

/* 资源用途（与 fl_host::ResourceKind 一致） */
#define FL_RESOURCE_STYLESHEET 0u
#define FL_RESOURCE_FONT       1u
#define FL_RESOURCE_IMAGE      2u
#define FL_RESOURCE_FRAME      3u
#define FL_RESOURCE_AUDIO      4u
#define FL_RESOURCE_SCRIPT     5u

/* 单次请求的库内结果句柄与各分区字节长度 */
typedef struct FlOutput {
    uint64_t handle;
    uint64_t metadata_len;
    uint64_t png_len;
} FlOutput;

/*
 * 由宿主在 FlReadResourceFn 回调内同步调用一次，将资源字节复制到 Rust 自有缓冲。
 * 返回 1 表示复制成功；返回 0 表示拒绝（超出 max_bytes、重复调用或空指针）。
 */
typedef uint32_t (*FlWriteBytesFn)(
    void *writer_ctx,
    const uint8_t *data,
    size_t len
);

/*
 * 宿主资源读取回调（在会话专属工作线程上同步调用）。
 * - key / key_len：规范化的相对包内 UTF-8 键（不以 '\0' 结尾，仅在本次回调内有效）。
 * - max_bytes：引擎硬上限。
 * - 找到资源时调用 write(writer_ctx, bytes, len) 并返回 1；缺失或拒绝时返回 0。
 * - 严禁在回调内同步重入 fl_ffi（会直接返回 FL_ERR_BUSY）。
 */
typedef uint32_t (*FlReadResourceFn)(
    void *user_data,
    uint32_t kind,
    const uint8_t *key,
    size_t key_len,
    uint64_t max_bytes,
    FlWriteBytesFn write,
    void *writer_ctx
);

/*
 * 可选的用户数据析构回调。
 * 仅在 fl_session_open 返回 FL_OK 后由库接管并在会话销毁后调用一次；
 * fl_session_open 失败时不调用，由调用方自行清理 user_data。
 */
typedef void (*FlDropUserDataFn)(void *user_data);

typedef struct FlResourceCallbacks {
    void *user_data;
    FlReadResourceFn read;
    FlDropUserDataFn drop_data;
} FlResourceCallbacks;

/* 版本与上限查询 */
uint16_t fl_abi_major(void);
uint16_t fl_abi_minor(void);
uint32_t fl_protocol_version(void);
size_t fl_max_request_bytes(void);

/*
 * 创建会话并校验 ABI 版本（major 必须等于 FL_ABI_MAJOR，minor 不得高于 FL_ABI_MINOR）。
 * - scripts：0 表示静态文档会话，1 表示启用受控交互脚本。
 * - callbacks：可为 NULL（表示无外部包资源）。
 * - out_session：非空；成功写入非零会话句柄，失败写入 0。
 */
uint32_t fl_session_open(
    uint16_t major,
    uint16_t minor,
    uint8_t scripts,
    const FlResourceCallbacks *callbacks,
    uint32_t *out_session
);

/*
 * 发送单条 UTF-8 JSON 命令（1 ..= FL_MAX_REQUEST_BYTES 字节）。
 * 每个会话同时至多持有一个未释放结果，未释放前再次发送返回 FL_ERR_PENDING。
 */
uint32_t fl_session_send(
    uint32_t session,
    uint32_t protocol,
    const uint8_t *request,
    size_t request_len,
    FlOutput *out_output
);

/*
 * 分段读取结果缓冲到调用方分配的 dst。
 * - part：FL_PART_METADATA 或 FL_PART_PNG。
 * - 越界时返回 FL_ERR_OUT_OF_BOUNDS 且不改写 dst。
 * - dst_len == 0 时 dst 可为 NULL。
 */
uint32_t fl_session_read(
    uint32_t session,
    uint64_t handle,
    uint32_t part,
    uint64_t offset,
    uint8_t *dst,
    size_t dst_len
);

/* 释放结果句柄对应的元数据与 PNG 缓冲。重复释放返回 FL_ERR_INVALID_BUFFER。 */
uint32_t fl_session_release(uint32_t session, uint64_t handle);

/* 销毁会话、丢弃未读结果并同步等待工作线程退出。并发访问冲突返回 FL_ERR_BUSY。 */
uint32_t fl_session_destroy(uint32_t session);

#ifdef __cplusplus
}
#endif

#endif /* FUSHI_LAYOUT_FFI_H */
