/*
 * 原生 C99 链接与运行时回归测试（Issue #145 / H5）。
 * 覆盖：版本不匹配、空指针、空输入、超长消息、无效句柄、跨会话所有权、重复释放、
 * 外部资源回调（含重入拒绝与失败不误析构）、加载/取帧/脚本交互、销毁与多线程并发。
 */

#include "fushi_layout_ffi.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#endif

#define CHECK(cond)                                                            \
    do {                                                                       \
        if (!(cond)) {                                                         \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);    \
            exit(1);                                                           \
        }                                                                      \
    } while (0)

typedef struct HostCtx {
    uint8_t *font_bytes;
    size_t font_len;
    uint32_t read_calls;
    uint32_t drop_calls;
    uint32_t reenter_session;
    uint32_t reenter_rc;
} HostCtx;

static uint32_t host_read(
    void *user_data,
    uint32_t kind,
    const uint8_t *key,
    size_t key_len,
    uint64_t max_bytes,
    FlWriteBytesFn write,
    void *writer_ctx
) {
    HostCtx *ctx = (HostCtx *)user_data;
    if (!ctx) {
        return 0;
    }
    ctx->read_calls += 1;
    if (ctx->reenter_session != 0) {
        uint32_t target = ctx->reenter_session;
        ctx->reenter_session = 0;
        ctx->reenter_rc = fl_session_destroy(target);
    }
    if (kind != FL_RESOURCE_FONT || !key || !ctx->font_bytes) {
        return 0;
    }
    if (key_len == 6 && memcmp(key, "a.woff", 6) == 0 && (uint64_t)ctx->font_len <= max_bytes) {
        if (write(writer_ctx, ctx->font_bytes, ctx->font_len) != 1) {
            return 0;
        }
        /* 重复写入必须被拒绝 */
        if (write(writer_ctx, ctx->font_bytes, ctx->font_len) != 0) {
            return 0;
        }
        return 1;
    }
    return 0;
}

static void host_drop(void *user_data) {
    HostCtx *ctx = (HostCtx *)user_data;
    if (ctx) {
        ctx->drop_calls += 1;
    }
}

static uint8_t *read_file_all(const char *path, size_t *out_len) {
    FILE *fp = fopen(path, "rb");
    CHECK(fp != NULL);
    CHECK(fseek(fp, 0, SEEK_END) == 0);
    long sz = ftell(fp);
    CHECK(sz > 0);
    CHECK(fseek(fp, 0, SEEK_SET) == 0);
    uint8_t *buf = (uint8_t *)malloc((size_t)sz);
    CHECK(buf != NULL);
    CHECK(fread(buf, 1, (size_t)sz, fp) == (size_t)sz);
    fclose(fp);
    *out_len = (size_t)sz;
    return buf;
}

static const char *LOAD_STATIC_REQ =
    "{\"op\":\"load\","
    "\"html\":\"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}</style><p id=\\\"p\\\">first</p><script>document.getElementById(\\\"p\\\").textContent=\\\"changed\\\"</script>\","
    "\"view\":{\"width\":160,\"height\":128,\"font_size\":16,\"dpr\":1,\"writing_mode\":\"horizontal-tb\",\"theme\":\"light\"}}";

static const char *LOAD_INTERACTIVE_REQ =
    "{\"op\":\"load_interactive\","
    "\"html\":\"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}</style><p id=\\\"p\\\">first</p><script>document.getElementById(\\\"p\\\").textContent=\\\"value\\\"+6*7</script>\","
    "\"view\":{\"width\":160,\"height\":128,\"font_size\":16,\"dpr\":1,\"writing_mode\":\"horizontal-tb\",\"theme\":\"light\"}}";

typedef struct ThreadArg {
    uint32_t session;
    uint64_t handle;
    uint32_t rc;
    uint8_t head[8];
} ThreadArg;

#ifdef _WIN32
static DWORD WINAPI reader_thread(LPVOID p) {
    ThreadArg *arg = (ThreadArg *)p;
    memset(arg->head, 0, sizeof(arg->head));
    arg->rc = fl_session_read(
        arg->session, arg->handle, FL_PART_PNG, 0, arg->head, sizeof(arg->head));
    return 0;
}
#else
static void *reader_thread(void *p) {
    ThreadArg *arg = (ThreadArg *)p;
    memset(arg->head, 0, sizeof(arg->head));
    arg->rc = fl_session_read(
        arg->session, arg->handle, FL_PART_PNG, 0, arg->head, sizeof(arg->head));
    return NULL;
}
#endif

int main(int argc, char **argv) {
    CHECK(argc >= 2);
    size_t font_len = 0;
    uint8_t *font_bytes = read_file_all(argv[1], &font_len);

    /* 1. 版本握手与常量一致性 */
    CHECK(fl_abi_major() == FL_ABI_MAJOR);
    CHECK(fl_abi_minor() == FL_ABI_MINOR);
    CHECK(fl_protocol_version() == FL_PROTOCOL_VERSION);
    CHECK(fl_max_request_bytes() == FL_MAX_REQUEST_BYTES);

    /* 2. 空指针与版本不匹配（失败不得调用 drop_data） */
    HostCtx ctx = {font_bytes, font_len, 0, 0, 0, 0};
    FlResourceCallbacks cb = {&ctx, host_read, host_drop};
    uint32_t session = 999u;
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, 0, &cb, NULL) == FL_ERR_INVALID_REQUEST);
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, 2, &cb, &session) == FL_ERR_INVALID_REQUEST);
    CHECK(session == 0u);
    CHECK(fl_session_open(0, 0, 0, &cb, &session) == FL_ERR_VERSION);
    CHECK(fl_session_open(FL_ABI_MAJOR + 1, 0, 0, &cb, &session) == FL_ERR_VERSION);
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR + 1, 0, &cb, &session) == FL_ERR_VERSION);
    CHECK(ctx.drop_calls == 0u);

    /* 3. 打开两个独立会话 */
    uint32_t s1 = 0u, s2 = 0u;
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, 0, &cb, &s1) == FL_OK);
    CHECK(s1 != 0u);
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, 0, NULL, &s2) == FL_OK);
    CHECK(s2 != 0u && s2 != s1);

    /* 4. 空输入、超长消息、无效句柄、错误协议版本 */
    FlOutput out = {1, 2, 3};
    size_t static_len = strlen(LOAD_STATIC_REQ);
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_STATIC_REQ, static_len, NULL) ==
          FL_ERR_INVALID_REQUEST);
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, NULL, 0, &out) == FL_ERR_INVALID_REQUEST);
    CHECK(out.handle == 0 && out.metadata_len == 0 && out.png_len == 0);
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, NULL, 4, &out) == FL_ERR_INVALID_REQUEST);
    uint8_t *too_big = (uint8_t *)malloc(FL_MAX_REQUEST_BYTES + 1);
    CHECK(too_big != NULL);
    memset(too_big, ' ', FL_MAX_REQUEST_BYTES + 1);
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, too_big, FL_MAX_REQUEST_BYTES + 1, &out) ==
          FL_ERR_INVALID_REQUEST);
    free(too_big);
    CHECK(fl_session_send(0, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_STATIC_REQ, static_len, &out) ==
          FL_ERR_INVALID_SESSION);
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION + 1, (const uint8_t *)LOAD_STATIC_REQ, static_len, &out) ==
          FL_ERR_VERSION);

    /* 5. 加载文档 + 回调重入拦截 + 分段取帧与元数据 */
    ctx.reenter_session = s2;
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_STATIC_REQ, static_len, &out) == FL_OK);
    CHECK(ctx.read_calls >= 1u);
    CHECK(ctx.reenter_rc == FL_ERR_BUSY);
    CHECK(out.handle != 0u && out.metadata_len > 0u && out.png_len > 8u);

    /* 未释放前禁止再次发送，跨会话拒绝访问 */
    FlOutput pending = {0, 0, 0};
    CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_STATIC_REQ, static_len, &pending) ==
          FL_ERR_PENDING);
    CHECK(fl_session_release(s2, out.handle) == FL_ERR_WRONG_OWNER);
    CHECK(fl_session_read(s2, out.handle, FL_PART_PNG, 0, NULL, 0) == FL_ERR_WRONG_OWNER);

    /* 越界读取不得改写目标缓冲 */
    uint8_t guard[4] = {0x5Au, 0x5Au, 0x5Au, 0x5Au};
    CHECK(fl_session_read(s1, out.handle, FL_PART_PNG, out.png_len - 1, guard, sizeof(guard)) ==
          FL_ERR_OUT_OF_BOUNDS);
    CHECK(guard[0] == 0x5Au && guard[3] == 0x5Au);
    CHECK(fl_session_read(s1, out.handle, FL_PART_PNG, out.png_len, NULL, 0) == FL_OK);

    /* 验证 PNG 文件头与元数据正文 */
    uint8_t *png = (uint8_t *)malloc((size_t)out.png_len);
    CHECK(png != NULL);
    CHECK(fl_session_read(s1, out.handle, FL_PART_PNG, 0, png, (size_t)out.png_len) == FL_OK);
    const uint8_t png_sig[8] = {0x89u, 'P', 'N', 'G', '\r', '\n', 0x1Au, '\n'};
    CHECK(memcmp(png, png_sig, 8) == 0);
    const uint64_t original_len = out.png_len;

    char *meta = (char *)malloc((size_t)out.metadata_len + 1);
    CHECK(meta != NULL);
    size_t pos = 0;
    while (pos < (size_t)out.metadata_len) {
        size_t chunk = (size_t)out.metadata_len - pos;
        if (chunk > 19) chunk = 19;
        CHECK(fl_session_read(s1, out.handle, FL_PART_METADATA, (uint64_t)pos,
                              (uint8_t *)(meta + pos), chunk) == FL_OK);
        pos += chunk;
    }
    meta[out.metadata_len] = '\0';
    CHECK(strstr(meta, "\"first\"") != NULL);
    free(meta);

    /* 释放与重复释放 */
    CHECK(fl_session_release(s1, out.handle) == FL_OK);
    CHECK(fl_session_release(s1, out.handle) == FL_ERR_INVALID_BUFFER);
    CHECK(fl_session_read(s1, out.handle, FL_PART_PNG, 0, NULL, 0) == FL_ERR_INVALID_BUFFER);

    /* 内容相同也必须复核授权。同地址同长度替换、拒绝、恢复后逐帧核对。 */
    CHECK(font_len > 0u);
    const uint8_t signature = font_bytes[0];
    for (int step = 0; step < 5; ++step) {
        const uint32_t reads = ctx.read_calls;
        font_bytes[0] = step == 1 ? 0u : signature;
        ctx.font_bytes = step == 3 ? NULL : font_bytes;
        CHECK(fl_session_send(s1, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_STATIC_REQ,
                              static_len, &out) == FL_OK);
        CHECK(ctx.read_calls > reads);
        CHECK(out.png_len > 8u);
        uint8_t *fresh = (uint8_t *)malloc((size_t)out.png_len);
        CHECK(fresh != NULL);
        CHECK(fl_session_read(s1, out.handle, FL_PART_PNG, 0, fresh, (size_t)out.png_len) == FL_OK);
        const int same = out.png_len == original_len && memcmp(png, fresh, (size_t)original_len) == 0;
        CHECK(same == (step != 1 && step != 3));
        free(fresh);
        CHECK(fl_session_release(s1, out.handle) == FL_OK);
    }
    free(png);

    /* 销毁与重复销毁，确认 drop_data 仅触发一次 */
    CHECK(fl_session_destroy(s1) == FL_OK);
    CHECK(fl_session_destroy(s1) == FL_ERR_INVALID_SESSION);
    CHECK(ctx.drop_calls == 1u);
    CHECK(fl_session_destroy(s2) == FL_OK);

    /* 6. 交互脚本会话 + 并发读取与销毁 */
    HostCtx ctx2 = {font_bytes, font_len, 0, 0, 0, 0};
    FlResourceCallbacks cb2 = {&ctx2, host_read, host_drop};
    uint32_t s3 = 0u;
    CHECK(fl_session_open(FL_ABI_MAJOR, FL_ABI_MINOR, 1, &cb2, &s3) == FL_OK);
    FlOutput out3 = {0, 0, 0};
    CHECK(fl_session_send(s3, FL_PROTOCOL_VERSION, (const uint8_t *)LOAD_INTERACTIVE_REQ,
                          strlen(LOAD_INTERACTIVE_REQ), &out3) == FL_OK);
    char *meta3 = (char *)malloc((size_t)out3.metadata_len + 1);
    CHECK(meta3 != NULL);
    CHECK(fl_session_read(s3, out3.handle, FL_PART_METADATA, 0, (uint8_t *)meta3,
                          (size_t)out3.metadata_len) == FL_OK);
    meta3[out3.metadata_len] = '\0';
    CHECK(strstr(meta3, "\"value42\"") != NULL);
    free(meta3);

    ThreadArg arg = {s3, out3.handle, 0, {0}};
#ifdef _WIN32
    HANDLE th = CreateThread(NULL, 0, reader_thread, &arg, 0, NULL);
    CHECK(th != NULL);
    uint32_t stop_rc = fl_session_destroy(s3);
    CHECK(WaitForSingleObject(th, 30000) == WAIT_OBJECT_0);
    CloseHandle(th);
#else
    pthread_t th;
    CHECK(pthread_create(&th, NULL, reader_thread, &arg) == 0);
    uint32_t stop_rc = fl_session_destroy(s3);
    CHECK(pthread_join(th, NULL) == 0);
#endif
    if (arg.rc == FL_OK) {
        CHECK(memcmp(arg.head, png_sig, 8) == 0);
    } else {
        CHECK(arg.rc == FL_ERR_INVALID_SESSION || arg.rc == FL_ERR_BUSY);
        for (size_t i = 0; i < 8; ++i) {
            CHECK(arg.head[i] == 0u);
        }
    }
    if (stop_rc == FL_ERR_BUSY) {
        CHECK(fl_session_destroy(s3) == FL_OK);
    } else {
        CHECK(stop_rc == FL_OK);
    }
    CHECK(ctx2.drop_calls == 1u);

    free(font_bytes);
    printf("c_abi_test: ALL CHECKS PASSED\n");
    return 0;
}
