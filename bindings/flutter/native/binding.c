/* SPDX-License-Identifier: MPL-2.0
 * Flutter 与 fl_ffi 的进程内适配。资源表只在启动时由可信宿主填写。
 * 同步回调来自 Rust 专属线程，不能调用只允许在 Dart isolate 上执行的闭包。
 * 本文件不解释文档、不访问文件系统，也不持有会话或窗口的全局状态。
 */
#include "fushi_layout_ffi.h"
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define FL_DART_EXPORT __declspec(dllexport)
#else
#define FL_DART_EXPORT __attribute__((visibility("default"), used))
#endif

/* 同 binding.dart，由工作 isolate 分配，成功打开后所有权转给资源回调。 */
typedef struct {
    uint8_t *key;
    uint8_t *data;
    size_t key_len;
    size_t data_len;
    uint32_t kind;
} Entry;

typedef struct {
    Entry *entries;
    size_t count;
} Package;

static int compare_key(const Entry *entry, uint32_t kind,
                       const uint8_t *key, size_t len) {
    if (entry->kind != kind) return entry->kind < kind ? -1 : 1;
    size_t common = len < entry->key_len ? len : entry->key_len;
    int order = memcmp(entry->key, key, common);
    if (order != 0) return order;
    if (entry->key_len == len) return 0;
    return entry->key_len < len ? -1 : 1;
}

static uint32_t read_asset(void *user_data, uint32_t kind, const uint8_t *key,
                           size_t key_len, uint64_t max_bytes, FlWriteBytesFn write,
                           void *writer_ctx) {
    const Package *package = user_data;
    if (!package || !key || !key_len || !write) return 0;
    size_t lo = 0;
    size_t hi = package->count;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        const Entry *entry = &package->entries[mid];
        int order = compare_key(entry, kind, key, key_len);
        if (order < 0) {
            lo = mid + 1;
        } else if (order > 0) {
            hi = mid;
        } else {
            if (entry->data_len > max_bytes) return 0;
            return write(writer_ctx, entry->data, entry->data_len);
        }
    }
    return 0;
}

/* 与 allocate 使用同一个 C 运行库。即使工作线程异常退出，Rust 也会在
 * 最后一次读取结束后析构提供者。打开失败时仍由 Dart 归还这批分配。
 */
static void drop_package(void *user_data) {
    Package *package = user_data;
    for (size_t i = 0; i < package->count; i++) {
        free(package->entries[i].key);
        free(package->entries[i].data);
    }
    free(package->entries);
    free(package);
}

static uint32_t open_session(uint8_t scripts, Package *package, uint32_t *out) {
    const FlResourceCallbacks callbacks = {package, read_asset, drop_package};
    return fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, scripts,
                           package ? &callbacks : NULL, out);
}

/* 单一入口同时为静态链接（包括 iOS）保留符号。版本不符时不暴露函数表。
 * 分配与释放使用同一个 C 运行库，Rust 持有的结果只能经 fl_session_release 释放。
 */
typedef struct {
    void *(*allocate)(size_t, size_t);
    void (*deallocate)(void *);
    uint32_t (*open)(uint8_t, Package *, uint32_t *);
    uint32_t (*send)(uint32_t, uint32_t, const uint8_t *, size_t, FlOutput *);
    uint32_t (*read)(uint32_t, uint64_t, uint32_t, uint64_t, uint8_t *, size_t);
    uint32_t (*release)(uint32_t, uint64_t);
    uint32_t (*destroy)(uint32_t);
} Binding;

FL_DART_EXPORT const Binding *fl_dart_api_v1(void) {
    static const Binding api = {
        calloc, free, open_session, fl_session_send, fl_session_read,
        fl_session_release, fl_session_destroy
    };
    if (fl_abi_major() != 1 || fl_protocol_version() != 1 ||
        fl_max_request_bytes() != 1048576) return NULL;
    return &api;
}
