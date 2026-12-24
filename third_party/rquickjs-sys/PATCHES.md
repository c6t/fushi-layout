# rquickjs-sys 内置副本的补丁说明

本目录是 crates.io 上 `rquickjs-sys 0.11.0` 的内置副本，经仓库根 `Cargo.toml` 的 `[patch.crates-io]` 替换上游包。

- 来源：`rquickjs-sys-0.11.0.crate`（sha256 `27344601ef27460e82d6a4e1ecb9e7e99f518122095f3c51296da8e9be2b9d83`，即原 `Cargo.lock` 记录的 checksum），对应上游仓库 <https://github.com/DelSkayn/rquickjs> commit `c99675e50201d74554d0f667094f800e1287001b` 的 `sys/` 目录；内置的 QuickJS-ng 为 0.11.0。
- 与发布包的差异：删去 QuickJS-ng 的网站文档 `quickjs/docs/`（不参与构建）；删去 cargo 解包标记 `.cargo-ok`；补上 rquickjs 仓库的 `LICENSE`（MIT，Mees Delzenne，发布包里没有）；Windows 目标的预生成绑定入库时换行按仓库 `.gitattributes` 归一为 LF（内容不变）；新增 `aarch64-linux-android`、`x86_64-linux-android`、`i686-linux-android`、`armv7-linux-androideabi`、`i686-pc-windows-msvc` 五个目标的预生成绑定（见「B1」）；以及下面列出的源码补丁。
- 许可证：rquickjs-sys 为 MIT（`LICENSE`）；QuickJS-ng 为 MIT（`quickjs/LICENSE`，版权归 Fabrice Bellard、Charlie Gordon、Ben Noordhuis、Saúl Ibarra Corretgé 等，各源文件头部的版权声明原样保留）。
- 补丁新增代码的许可（各文件头原样保留出处声明，汇总见仓库根 `THIRD_PARTY_NOTICES`）：
  - `src/det_math.rs`：`fl_det_acosh` / `asinh` / `atanh` / `cosh` / `sinh` 移植自 V8 `src/base/ieee754.cc`，为 V8 的 BSD-3-Clause（Copyright 2014 / 2016 the V8 project authors）加 Sun fdlibm 声明（Copyright (C) 1993 Sun Microsystems）；其余为补丁原创，随本 crate 用 MIT。
  - `src/glibc_tanh.rs`：fdlibm `s_tanh.c` / `s_expm1.c`（glibc 2.43 的 `sysdeps/ieee754/dbl-64/` 版本，含 Naohiko Shimizu 1997 年的修改），Sun fdlibm 许可（glibc `LICENSES` 把这些文件列在 Sun 声明下，不是 LGPL）。
  - `quickjs/quickjs.c` 的 `js_math_hypot()`：移植自 V8 `src/builtins/math.tq` 的 `MathHypot`，V8 的 BSD-3-Clause（Copyright 2019 the V8 project authors）。
  - 依赖 `pxfm`（BSD-3-Clause 或 Apache-2.0，见 `third_party/pxfm`）与 `libm`（MIT / Apache-2.0，上游 musl 部分为 MIT）。
- 构建：与上游相同，用 `cc` 编译 C 源码、使用 `src/bindings/` 下的预生成绑定，不需要 bindgen / libclang。补丁不改 `quickjs.h`、不改任何结构体布局，预生成绑定继续有效。P9 另加了编译选项（禁止浮点收缩、32 位 x86 用 SSE2）。
- 补丁里的 C 注释用英文，并以 `fushi-layout patch (PATCHES.md Pn)` 开头，便于 `grep` 定位和整理成上游（quickjs-ng）补丁。C 源码保持 ASCII 注释还有一个原因：MSVC 在中文系统代码页（936）下按 GBK 读无 BOM 的源文件（警告 C4819），非 ASCII 注释有被误解码的风险。`build.rs` 与 `src/*.rs` 的补丁注释用中文。

升级 rquickjs 时：换成新版发布包，按下表逐条重做（或确认上游已有等价修复），再跑 `cargo test -p fl_script`（`bigint_*` 三个回归测试覆盖 P1～P3，`interrupted_promise_job_does_not_corrupt_context` / `throwing_promise_jobs_are_reported_and_session_survives` 覆盖 P4，`linear_native_operations_are_interrupted_in_engine` 覆盖 P5，`string_transcoding_loops_are_interrupted_in_engine` / `regexp_global_delete_is_interrupted_in_engine` / `element_loops_are_interrupted_in_engine` / `string_copies_are_interrupted_in_engine` / `string_raw_out_of_memory_throws` 覆盖 P6，`regexp_steps_are_charged_across_matches` / `array_copy_methods_are_interrupted_in_engine` / `straight_line_code_is_interrupted_in_engine` / `typed_array_sort_and_json_are_interrupted_in_engine` / `p7_charged_paths_results_unchanged` 覆盖 P7，`many_small_typed_array_sorts_do_not_exhaust_budget` / `native_constructor_arguments_are_interrupted_in_engine` / `long_loop_bodies_and_generators_are_interrupted_in_engine` / `deep_prototype_chains_are_interrupted_in_engine` / `regexp_compilation_is_interrupted_in_engine` / `error_stack_construction_is_interrupted_in_engine` / `p8_charged_paths_results_unchanged` 覆盖 P8，`math_functions_use_deterministic_libm` 覆盖 P10，`json_parse_numbers_are_platform_independent` 覆盖 P11，`nan_payload_survives_float64array_roundtrip`（在 `--target i686-pc-windows-msvc` 下跑才有区分力）覆盖 P12，`p13_recursion_depth_is_deterministic` / `p13_unchecked_native_recursion_is_bounded` 覆盖 P13，`p14_gc_timing_is_deterministic` / `p14_memory_limit_trip_point_is_deterministic` 覆盖 P14，`json_parse_is_interrupted_in_engine` / `p15_json_parse_results_unchanged` 覆盖 P15，fl_script 单元测试 `gc_schedule_does_not_depend_on_shim_source_text` 覆盖 P16（P12–P14 的断言值要在 64 位与 `--target i686-pc-windows-msvc` 下都成立）；P9 与 B1 没有运行时可观察的单独用例，靠 `--target i686-pc-windows-msvc` 跑同一套测试与跨平台确定性检查覆盖；改中断间隔时同步 fl_script 的 `STEPS_PER_INTERRUPT_POLL`）。**升级到 rquickjs-core ≥ 0.14 时必须删除 P4**（见下）。

## 与原包差异的校验

全部差异登记在 `third_party/patches/rquickjs-sys.patch`（`git diff --no-index` 生成），`third_party/vendor.json` 记录原包 SHA-256 与整目录删去的 `quickjs/docs/`；`node third_party/check_vendor.mjs`（CI 的 `rust` job）校验「原包（文本换行归一为 LF）+ 补丁 = 内置副本」、补丁里每个文件都在本文点名，并检查参与构建的 C / Rust 源码里没有平台 libm 超越函数与 `strtod` / `atof` / `setlocale` 等受 locale 影响的调用（`#if 0` 块与注释除外）。改了内置源码后用 `node third_party/check_vendor.mjs --write rquickjs-sys` 重新生成补丁。补丁涉及的文件：

| 文件 | 补丁 |
|---|---|
| `Cargo.toml` | P10（`pxfm`、`libm` 依赖） |
| `LICENSE` | 新增（rquickjs 仓库的 MIT 许可证） |
| `build.rs` | P0、P9 |
| `quickjs/cutils.c`、`quickjs/cutils.h` | P7、P8 |
| `quickjs/libregexp.c`、`quickjs/libregexp.h` | P7、P8、P13、P14 |
| `quickjs/quickjs.c` | P1–P17 |
| `quickjs/quickjs.h` | P12 |
| `src/bindings/aarch64-linux-android.rs`、`src/bindings/x86_64-linux-android.rs`、`src/bindings/i686-linux-android.rs`、`src/bindings/armv7-linux-androideabi.rs` | B1（新增） |
| `src/bindings/i686-pc-windows-msvc.rs`、`src/bindings/i686-unknown-linux-gnu.rs` | B1（新增 / P12 重新生成） |
| `src/bindings/aarch64-apple-darwin.rs`、`src/bindings/aarch64-pc-windows-msvc.rs`、`src/bindings/aarch64-unknown-linux-gnu.rs`、`src/bindings/aarch64-unknown-linux-musl.rs`、`src/bindings/loongarch64-unknown-linux-gnu.rs`、`src/bindings/loongarch64-unknown-linux-musl.rs`、`src/bindings/x86_64-apple-darwin.rs`、`src/bindings/x86_64-pc-windows-gnu.rs`、`src/bindings/x86_64-pc-windows-msvc.rs`、`src/bindings/x86_64-unknown-linux-gnu.rs`、`src/bindings/x86_64-unknown-linux-musl.rs` | P12（新增常量 `JS_NAN_BOXING = 0`） |
| `src/bindings/wasm32-wasip1.rs`、`src/bindings/wasm32-wasip2.rs`、`src/inlines/ptr_32_nan_boxing.rs` | P12（删除） |
| `src/det_math.rs`、`src/glibc_tanh.rs` | P10 |
| `src/lib.rs` | P10、P12 |

## P0 `build.rs`：源文件变化时重新构建

上游 `build.rs` 输出了一批 `cargo:rerun-if-env-changed`；一旦有任何 `rerun-if-*` 指令，cargo 就不再「包内任意文件变化即重跑构建脚本」，于是改了 `quickjs/*.c` 也不会重新编译（已有构建缓存的机器上补丁会悄悄不生效）。补丁在复制源文件的循环里为每个参与构建的 `quickjs/` 源文件和头文件、`quickjs.bind.h`、`build.rs` 输出 `cargo:rerun-if-changed`。不涉及任何平台分支。

## P1 `quickjs/quickjs.c`：BigInt 运算按代价扣中断计数

**问题**：QuickJS 的 `js_poll_interrupts()` 只在函数调用、循环回跳处把 `ctx->interrupt_counter` 减 1，减到 0（`JS_INTERRUPT_COUNTER_INIT` = 10000）才调用中断回调。BigInt 运算全是教科书算法：乘、除 / 取模、十进制（以及任何非 2 的幂进制）`toString` 与十进制字符串转 BigInt 都是 O(n²)，幂是若干次乘法。原上限 1M 位下，单次乘法约 0.1～0.2 s、`toString` 约 0.6 s，`for(;;) y = x*x` 这种每轮只做一次大运算的循环要 1 万轮（数十分钟）才询问一次中断：宿主墙钟到期后只能丢弃工作线程，线程在后台继续占满一个 CPU 核。

**修改**（均在 `quickjs.c`）：

1. 在 `js_poll_interrupts()` 之后新增：
   - `JS_BIGINT_OPS_PER_TICK`（64）：64 次 limb（32 位字）运算折算为一个轮询点。按本机实测，一个 limb 运算约 0.7～4.5 ns（乘加约 0.7 ns，`toString` 里的硬件除法约 4.5 ns），一个轮询点对应的普通 JS 工作大致同量级。
   - `js_bigint_charge_slow()`：把运算次数折算成轮询点从 `ctx->interrupt_counter` 扣掉；扣到 ≤ 0 时调用 `__js_poll_interrupts()`（与普通轮询点完全相同：计数器复位为 1 万、调用中断回调，回调返回真则抛出既有的不可捕获 `InternalError: interrupted`）。
   - `js_bigint_charge()`：一次性计费（不足 64 次的忽略）。
   - `JSBigIntMeter` / `js_bigint_meter()`：长循环内累计，每满 `JS_BIGINT_CHARGE_CHUNK`（4096）次 limb 运算结算一次。
2. 计费点：
   - `js_bigint_new()`：按结果长度计 O(len)。加减、位运算、移位、取反、取负、`asUintN` 等线性运算都要分配结果，因此都被覆盖。
   - `js_mp_mul_basecase()`：增加 `ctx` 参数并返回 `int`；外层按行分块，每块约 4096 次 limb 运算计费一次（内层循环保持原样，实测与原版同速；最初逐行调用 `js_bigint_meter` 的写法在 MSVC 下慢约 30%）。调用方 `js_bigint_mul()` 被中断时释放结果并返回 `NULL`。
   - `js_mp_divnorm()`：增加 `ctx` 参数并返回 `int`；每求一个商位计 `nb` 次。调用方 `js_bigint_divrem()` 被中断时释放 `q`、`r`、`tabb` 并返回 `NULL`。
   - `js_bigint_from_string()` 十进制分支：每吸收 9 位数字计当前长度次；被中断时释放结果并返回 `NULL`。
   - `js_bigint_to_string1()` 非 2 的幂进制分支：每次 `js_mp_div1` 计当前长度次；被中断时释放临时 BigInt 与缓冲区并返回 `JS_EXCEPTION`。
   - `js_bigint_pow()`：由内部的乘法计费；同时修正原有的内存泄漏——中间乘法失败时没有释放 `r`（以前只在内存耗尽时出现，加入中断后会经常走到）。
3. 结果：任意两次调用中断回调之间的 BigInt 工作量不超过约 `10000 × 64` = 64 万次 limb 运算再加一个计费块（≤ 4096 + 一行 / 一次 div1，单行不超过 `JS_BIGINT_MAX_SIZE` = 2048 个 limb），与操作数大小无关。本机 release 实测：墙钟到期后 ≤ 2 ms 内由引擎内中断返回（理论上界按最慢的除法路径约 3 ms）。
4. 与执行步预算的关系：计数器扣满 1 万点仍然恰好调用一次中断回调，所以宿主「一次回调 = 1 万执行步」的口径不变，BigInt 计算同样消耗执行步预算（1 执行步 ≈ 64 次 limb 运算）。

被中断的路径都返回 QuickJS 现有的错误值（`NULL` / `JS_EXCEPTION`），调用方原本就要处理这些返回（内存耗尽、`RangeError`），没有新增错误类型。

## P2 `quickjs/quickjs.c`：BigInt 上限 1M 位 → 64K 位

`JS_BIGINT_MAX_SIZE` 由 `(1024 * 1024) / JS_LIMB_BITS` 改为 `(64 * 1024) / JS_LIMB_BITS`（2048 个 limb）。超出时沿用 QuickJS 现有的 `RangeError`（`BigInt is too large to allocate` / `BigInt is too large`），可被脚本捕获。

本机（Windows x64，MSVC /O2，release）实测该上限下单次运算耗时（每项 50 次取平均）：

| 运算 | 操作数 | 单次耗时 |
|---|---|---:|
| 十进制 `toString()` | 65000 位 | 9.7 ms（最慢） |
| `toString(7)` | 65000 位 | 9.3 ms |
| 十进制字符串转 BigInt | 19400 位数字 | 1.6 ms |
| 乘法 | 32767 位 × 32767 位 | 0.73 ms |
| 除法 / 取模 | 65000 位 ÷ 32500 位 | 0.75 ms |
| `3n ** 41000n` | 结果约 65000 位 | 1.2 ms |
| 加法 / 移位 | 65000 位 | < 0.01 ms |

说明：

- 上限检查发生在 `js_bigint_new()`，内部临时缓冲也受它约束，所以各运算的实际可用范围略有差异：除法的被除数最多约 2046 个 limb（临时缓冲为 `na + 2`）；十进制字符串转 BigInt 先按 `位数 × 27 / 8` 高估位数，最多约 19400 位数字（真实值虽不超过 64K 位，更长的串也会报 `RangeError`）；`js_bigint_extend()` 用 `realloc` 扩一个 limb，不经过检查，结果最多比上限多 1 个 limb。这些都是上游已有的行为，只是上限变小后更容易碰到。
- 乘法的积也受上限约束：两个 33K 位以上的数相乘会抛 `RangeError`。

## P3 `quickjs/quickjs.c`：比较运算里字符串转 BigInt 的异常不再被吞掉

`js_relational_slow()`（`<` `<=` `>` `>=`）和 `js_eq_slow()`（`==` `!=`）比较 BigInt 与字符串时调用 `JS_StringToBigInt()`。上游把它的任何非 BigInt 返回值都当作「不是合法的 BigInt 字符串」并返回 `false`，包括 `JS_EXCEPTION`：异常被留在上下文里（悬空），运算却返回成功。加入 P1 后这会让 `for (;;) s < 1n`（`s` 是长数字串）无法中断：每次中断都被吞掉，循环继续，下一次中断又被吞掉。补丁在 4 处调用后先检查 `JS_IsException()`，释放另一个操作数并走函数原有的 `exception` 出口。

行为变化：超长数字串与 BigInt 比较（如 `'9'.repeat(20000) < 1n`）由「返回 `false` 并留下悬空异常」改为抛出 `RangeError`。

## P4 `quickjs/quickjs.c`：`JS_ExecutePendingJob` 出错时返回自有的上下文引用（补偿 rquickjs-core 0.11）

**问题**：`JS_ExecutePendingJob(rt, &pctx)` 在任何返回值下都把执行任务的上下文写进 `*pctx`，**不加引用**（借出）。rquickjs-core 0.11.0 的 `Runtime::execute_pending_job()`（`src/runtime/base.rs:181-191`）在任务出错时用 `Context::from_raw` 把它包成拥有引用的 `Context` 放进 `JobException`，`JobException` 被 drop 时 `JS_FreeContext`，于是每个失败的任务都多释放一次上下文引用。fl_script 的 `run_jobs` 每次都会 drop 这个 `JobException`：一次任务被中断（Promise 回调里死循环）或几次 `queueMicrotask` 回调抛错之后，上下文引用计数被减到 0 以下，进程以 `Assertion failed: p->ref_count > 0`（`quickjs.c` 的 `JS_FreeContext`）中止，或者在发布构建里释放后继续使用。这是 rquickjs-core 0.11 的所有权缺陷，0.14.0 已在 Rust 侧修复（`base.rs:219-224` 先 `JS_DupContext` 再 `from_raw`）。本仓锁定 0.11（MSRV）且禁用 `unsafe`，只能在 C 侧补偿。

**修改**：只在出错返回（`ret < 0`）时 `*pctx = JS_DupContext(ctx)`，成功与队列为空的路径不变。已核对 rquickjs-core 0.11.0 对 `JS_ExecutePendingJob` 的全部调用：`RawRuntime::execute_pending_job()`（`src/runtime/raw.rs:209-221`）只在出错时把指针交给上面的 `from_raw`，成功时不使用；`Ctx::execute_pending_job()`（`src/context/ctx.rs:395-399`）完全不读 `*pctx`——它在出错时会因此泄漏一个上下文引用，fl_script 不调用它；`futures` 特性下的异步运行时（`src/runtime/async.rs`、`src/context/async/future.rs`）同样走 `from_raw`，fl_script 未启用该特性。

**升级注意**：升级到 rquickjs-core ≥ 0.14 后必须删除本补丁，否则每个失败任务泄漏一个上下文引用（运行时释放时可能触发上下文链表非空的断言）。

## P5 `quickjs/quickjs.c`：与输入长度成正比的原生操作按代价扣中断计数

**问题**（与 P1 同类）：下列原生操作的耗时与输入长度成正比，却各只算一个轮询点（或一个都不算），每轮只做一次的循环要 1 万轮才询问一次中断。对抗复审在本机 release 下的实测（单次耗时 / 最坏中断间隔 = 单次 × 1 万）：`+s`、`parseFloat(s)`（3000 万位）约 130～200 ms / 20～33 分钟；`s < 1n`、`BigInt(s)`（3000 万位，`RangeError` 之前的 `JS_ToCStringLen` 与解析）约 70～108 ms / 12～18 分钟；`new RegExp('a'.repeat(1e6))` 20～28 ms / 3～5 分钟；`a + 'x'`（1500 万）3.5～9 ms / 35～92 s；`new Uint8Array(16 MiB)` 复制 4～10 ms / 40～100 s；`o[s + 'z']`（2000 万字符的新属性键）约 22～30 ms / 4～5 分钟；`a === b` / `a < b`（1500 万）1.6～2.6 ms / 16～26 s；`eval` / `Function` 编译 400 万字节源码约 0.7 s / 近 2 小时；`Reflect.ownKeys`（100 万个键）约 75 ms / 12 分钟；BigInt 2 的幂进制 `toString` 0.16 ms / 1.6 s。

**机制**：大多数这类函数不能失败，或者调用方不期望在那里收到中断（例如 `js_string_compare` 返回 `int`、`js_strict_eq2` 返回 `bool`，被排序、`Map` 查找等大量路径调用；`JS_ToCStringLen2` 是公共 API，rquickjs 在 Rust 侧遇到 `NULL` 只报 `Error::Unknown`）。所以 P5 以**延后计费**为主：`js_charge_deferred(ctx, bytes)` 只把代价从 `ctx->interrupt_counter` 扣掉（下限钳在 `-2^30`，不会回绕），不调用中断回调、不引入新的失败点；计数器已 ≤ 0 时，下一个普通轮询点（函数调用、循环回跳、P5 新增的词法单元）立即调用中断回调。于是两次询问之间的间隔不超过「一次这样的操作」加约 1 万个轮询点的普通工作。单位是「memcpy 级工作的字节数」，`JS_CHARGE_BYTES_PER_TICK`（64）字节折算 1 个轮询点；更慢的逐字符工作乘权重（`JS_CHARGE_W_*`）。只有本身可失败、且循环里没有轮询点的地方用**即时计费** `js_charge_eager()`（与 P1 的 `js_bigint_charge_slow()` 相同：扣到 ≤ 0 就调用 `__js_poll_interrupts()`，被中断时走函数原有的失败出口）。

**计费点**：

| 位置 | 计费 | 方式 |
|---|---|---|
| `JS_ToCStringLen2()` | 字符串字节数（扫描非 ASCII / UTF-8 转换） | 延后 |
| `JS_ConcatString1()`、`JS_ConcatString()` 原地追加分支 | 复制的字节数（模板字符串、`+` 拼接、`String#concat` 都走这里） | 延后 |
| `js_relational_slow()` 的字符串分支、`js_strict_eq2()` 的字符串分支（`==` 也经它） | 较短一方的字节数（两个指针相同、或 `===` 长度不同时不计） | 延后 |
| 数组默认排序比较 `js_array_cmp_generic` 的字符串比较 | 较短一方的长度 | 延后 |
| `JS_NewAtomStr()` | 不是现成 atom 的字符串：长度 × 8（哈希与比较）；已是 atom 的字符串不计，避免重复访问同一个长键时虚耗执行步 | 延后 |
| `js_atof()`（`+s`、`Number()`、`parseFloat` / `parseInt`、字符串转 BigInt、词法分析里的数字字面量） | 消耗的字符数 × 32 | 延后 |
| `js_compile_regexp()` | 正则源码字节数 × 256（`lre_compile` 没有轮询钩子，编译完成后计费） | 延后 |
| `js_bigint_to_string1()` 的 2 的幂进制分支 | 输出位数 × 4 | 延后 |
| `JS_GetOwnPropertyNamesInternal()`（`Object.keys`、`Reflect.ownKeys`、`for…in` 等） | 属性数 × 64 | 延后 |
| `js_typed_array_constructor_ta()` 同类型 `memcpy` | 字节数 | 延后 |
| `js_typed_array_constructor_ta()` 异类型逐元素复制、`js_typed_array_constructor_obj()` 类数组逐元素复制 | 每 4096 个元素计 4096 × 64 | 即时（失败走原有 `goto fail`） |
| `next_token()` | 每个词法单元调用一次 `js_poll_interrupts()`，即词法单元成为普通轮询点；`eval` / `Function` / `<script>` 编译巨大源码时也会定期询问。解析器原本就把 `next_token()` 返回 -1 当作异常传播 | 轮询点 |

字符串转 BigInt 在 `JS_ToCStringLen` / `strlen` 之前的部分由前两项覆盖（`JS_ToCStringLen2` 计转换，`js_atof` 计数字串复制），超长数字串比较（`'9'.repeat(30000) < 1n`）的 `RangeError` 路径同样被计费。

**取舍**：

- 延后计费不缩短单次操作本身：一次操作内部没有询问点，中断延迟的下限就是这一次操作的耗时。默认 64 MiB JS 堆下最慢的单次操作是约 3000 万位数字串的 `+s` / `parseFloat`（约 130～170 ms）；需要更长的字符串时同时受堆上限约束。
- 没有在 `js_string_memcmp()` / `js_string_eq()` / `js_string_compare()` 本身计费（它们没有 `ctx`，调用点很多），只在上面列出的、有 `ctx` 的调用方计费；`Array#indexOf`、`Map` 查找等内部循环里的字符串比较不计费，那些 C 循环由 fl_script 垫片在调用前检查（`dom_shim.js`「C 内建长循环防护」）。
- `JSON.parse`（`json_next_token`）没有改成轮询点；它由垫片在调用前检查，单次耗时受堆上限约束。
- 计费也消耗 fl_script 的执行步预算：1 执行步约等于 64 字节的复制 / 比较工作。默认 2 亿步约合 12.8 GB 的字符串工作，正常脚本远远用不到。
- 开销：计费点只是一次长度比较（短于 64 字节的输入直接跳过）；词法单元轮询是一次计数器自减。release 微基准（短字符串拼接 / 比较 / 属性键 / `parseFloat` / `+x` / 小段 `eval` / `new RegExp` / `indexOf`，三轮交错取中位数）前后差在 ±5.5% 以内、正负都有，属于测量噪声。

本机 release 实测（`for (;;) { try { 操作 } catch (e) {} }`，墙钟 1.5 s，每项 3 次取最大值）：全部由引擎内中断返回（修复前除模板字符串与已有 atom 的 `o[s]` 外全部由宿主丢弃线程兜底），墙钟到期后的超时量最大为 `+s`（3000 万位）167 ms、`s < 1n` 74 ms、`BigInt(s)` 87 ms、`new Uint8Array(…)` 60 ms、`parseFloat` 49 ms、`Reflect.ownKeys` 48 ms、`new RegExp` 21 ms、`eval` 18 ms、`o[s + 'z']` 11 ms，其余 ≤ 6 ms；工作线程在应答后约 1～55 ms 内退出。

**词法单元轮询点的失败出口**：`next_token` 在 `free_token(s, &s->token)` 之后询问中断；被中断时必须像函数原有的 `fail:` 出口一样把 `s->token.val` 置为 `TOK_ERROR` 再返回，否则上层（`__JS_EvalInternal` 的 `fail:`、`js_parse_seek_token`）会把已释放的字符串 / 正则 / 模板 / 标识符词法单元再释放一次。回归用例在 `linear_native_operations_are_interrupted_in_engine` 里（eval 含这些词法单元的源码直到超时）。

## P6 `quickjs/quickjs.c`：没有轮询点的原生循环按块即时计费，补齐绕过 P5 的复制路径

**问题**（与 P1 / P5 同类，17d0b9c 上就有）：下列原生操作在 C 循环里逐字符 / 逐元素工作，循环内没有轮询点，整个调用只算一个轮询点（`JS_CallInternal` 入口），每轮只做一次的循环要 1 万轮才询问一次中断。对抗复审实测（release、64 MiB 堆、墙钟 1 s、`for (;;) { try { 操作 } catch (e) {} }`；单次 / 最坏间隔 = 单次 × 1 万；修复前全部要宿主丢弃线程，drop 后线程 8 s 仍未退出或退出很慢）：

| 操作 | 单次 | × 1 万 | 原因 |
|---|---|---|---|
| `encodeURIComponent` / `encodeURI`（1000 万字符） | 44～126 ms | 7～21 分钟 | `js_global_encodeURI` 逐字符循环 |
| `decodeURIComponent` / `decodeURI`（1000 万字符） | 49～184 ms | 8～31 分钟 | `js_global_decodeURI` 逐字符循环 |
| `escape` / `unescape`（1000 万字符） | 49～526 ms | 8～88 分钟 | `js_global_escape` / `js_global_unescape` |
| `RegExp.escape`（1000 万字符） | 66～72 ms | 11～12 分钟 | `js_regexp_escape` |
| `re.source`（400 万个 `/`） | 34～181 ms | 6～30 分钟 | `js_regexp_get_source` 的转义循环 |
| `s.replace(/x/g, '')` / `replaceAll(/x/g, '')`（400 万） | 0.49～1.16 s | 单次即超过墙钟 | `JS_RegExpDelete` 快路径每个匹配调一次 `lre_exec`，`lre_exec` 每次调用都把自己的中断计数复位为 1 万，短匹配永远数不到 0；外层循环没有轮询点 |
| `String.raw({raw: {length: 2 ** 40}})` | 永不返回 | — | 拼接循环没有轮询点；`string_buffer_concat_value_free` 的返回值没检查，缓冲区内存耗尽后继续空转到 2^40（上游缺陷） |
| `String.raw({raw: {length: 1e8}})` / `{raw: new Uint8Array(8e6)}` | 1.1～8.6 s | — | 同上（逐元素取值 + 转字符串 + 拼接） |
| `[...a]`（2^20 元素快数组） | 48～58 ms | 8～10 分钟 | `js_append_enumerate` 快数组分支 |
| `Symbol(1000 万字符)` | 2.3～5.6 ms | 23～56 s | `JS_NewSymbolInternal` 直接调 `__JS_NewAtom`：描述串已是 atom 时整串复制一份，绕过了 P5 在 `JS_NewAtomStr` 的计费 |
| `Math.max.apply(null, 65535 个参数)` | 0.4～3.1 ms | 4～31 s | `build_arg_list` 复制参数表，被调用的 C 函数再遍历一遍参数 |
| `f.toString()`（1 MB 源码） | 0.17～0.3 ms | 1.7～3 s | `JS_NewStringLen` 扫描 UTF-8 并复制源码 |
| `t.set({length: 3e7})` | 1.3～2.4 s | — | `js_typed_array_set_internal` 逐元素循环；垫片在调用前检查，但单次就超过墙钟 |

**机制**：沿用 P5 的两种计费，按函数能否失败选择：

- 循环所在的函数本来就有失败出口（返回 `JS_EXCEPTION` / -1）的，用**即时计费**：每 `JS_CHARGE_CHUNK`（4096）次迭代调用一次 `js_charge_eager(ctx, 4096 × weight)`，扣到 ≤ 0 就调用中断回调，被中断时走函数原有的失败出口（释放 `StringBuffer` / 临时值后返回异常）。于是这些循环内部也有询问点，单次调用再长，中断延迟也只有「一块」的工作量（4096 次迭代，微秒级），与输入长度无关。`escape` / `unescape` / `RegExp.escape` / `re.source` 原本没有失败出口，补上了与原有清理一致的出口（`JS_FreeValue` 输入串、`string_buffer_free`、返回 `JS_EXCEPTION`）。
  - 逐字符转写的紧循环（每字符几纳秒）**拆成按块的两层循环**：外层每块结算一次，内层是原来的循环体（只把上界换成块尾 `chunk_end`，缩进加一层），内层不增加任何指令。最初在循环体里加「计数 + 比较」的写法在 MSVC release 下让 `encodeURIComponent` / `decodeURIComponent` / `escape` 的长输入吞吐慢了 11～27%（代码布局变化，不是比较本身的代价），改成两层循环后回到噪声范围。
  - 逐元素的循环（每次迭代本来就有属性读写，几十纳秒）用 `js_charge_chunk()`：循环里只比较一次「位置 ≥ 本地阈值」，到阈值时调用不内联的 `js_charge_chunk()` 结算并返回下一个阈值（被中断返回 -1）。
- 不能失败、或调用方不期望失败的地方用**延后计费** `js_charge_deferred()`（不引入新的失败点，下一个普通轮询点询问）。

新增权重 `JS_CHARGE_W_CHAR`（16，逐字符转写，介于 P5 的哈希 8 与数字解析 32 之间）与块长 `JS_CHARGE_CHUNK`（4096）。

**计费点**：

| 位置 | 计费 | 方式 |
|---|---|---|
| `js_global_encodeURI()`、`js_global_decodeURI()`、`js_global_escape()`、`js_global_unescape()`、`js_regexp_escape()`、`js_regexp_get_source()` | 每 4096 个输入字符计 4096 × 16（两层循环，外层结算） | 即时（`goto fail` / 新增的同等清理出口） |
| `JS_RegExpDelete()` | 每个匹配计「本次 `lre_exec` 扫过的字节数 + 64」（回溯步数由 P7 计入） | 即时（`goto fail`） |
| `js_string_raw()` | 每 4096 个元素计 4096 × 64；**并检查 `string_buffer_concat_value_free()` 的返回值**，失败（内存耗尽 / 转字符串异常）走 `goto exception` | 即时 |
| `js_append_enumerate()` 快数组分支（`[...a]`、`f(...a)`、`new C(...a)`） | 每 4096 个元素计 4096 × 64 | 即时（`goto exception`，与原有失败一样关闭迭代器） |
| `js_typed_array_set_internal()` 逐元素分支 | 每 4096 个元素计 4096 × 64 | 即时（`goto fail`） |
| `JS_NewSymbolInternal()`（`Symbol()`、`Symbol.for()`、私有符号） | 描述串字节数 | 延后 |
| ~~`build_arg_list()`~~ | P6 最初在这里按参数个数 × 64 计费；P7 改为在 `JS_CallInternal()` 入口对所有调用按 `argc` 计费（覆盖 `apply`、字面量多参数调用、绑定函数），这里的计费删去 | — |
| `JS_NewStringLen()`（`Function#toString`、宿主传入的字符串等） | UTF-8 字节数 × 2（扫描 + 复制 / 解码） | 延后 |
| `js_array_cmp_generic()`（P5 已有） | 改为按**字节**计：较短一方长度左移「任一方为宽字符」位（P5 按字符计，宽字符串少算一半） | 延后 |

**取舍**：

- 短输入（≤ 4096 次迭代）从不进入计费分支：两层循环的外层只走一次且第一块不结算；逐元素循环的阈值比较始终为假。`JS_RegExpDelete` 每个匹配一次 `js_charge_eager()`（一次除法 + 比较），相对一次 `lre_exec` 可忽略。
- 被中断时这些函数的部分结果直接丢弃（与内存耗尽时一样），不会留下半成品：`JS_RegExpDelete` 被中断时 `lastIndex` 可能停在中间某个匹配之前的值——与原有 `goto fail`（例如 `JS_SetProperty` 失败）一致，中断不可捕获，会话随即作废，这个值不可观察。
- `JS_NewStringLen` 是公共 API，rquickjs 把 Rust 字符串传进 JS 时也经过它；延后计费不改变返回值、不引入失败，只让宿主大量传入长字符串时更早询问一次中断、多消耗执行步（1 步 ≈ 32 字节 UTF-8）。
- 参数个数的计费见 P7（`JS_CallInternal()` 入口）。

**修复后实测**见下（本机 release，64 MiB 堆，墙钟 1.5 s 的 `for (;;)` 循环，每项 3 次取最大）：

全部由引擎内中断返回，墙钟到期后的超时量：`[...a]`（2^20）≤ 5.5 ms、`String.raw`（三种）≤ 2.5 ms、`encodeURIComponent`（200 万个 `\u4e00`）≤ 2.2 ms、`Symbol(s)` ≤ 1.5 ms、`decodeURI` ≤ 1.3 ms，其余（URI 编解码、`escape` / `unescape`、`RegExp.escape`、`re.source`、`replace` / `replaceAll`、`apply`、`f.toString()`、`t.set({length: 3e7})`）≤ 1 ms；drop 后工作线程 0.5～4.4 ms 内退出。复审端到端（墙钟 1 s、默认配置）18 项修复前除 `replaceAll`（垫片检查，1119 ms 才中断）外全部要宿主丢弃线程（1.2 s），其中 13 项 drop 后 8 s 仍未退出；修复后全部在 1000～1005 ms 由引擎内中断、5 ms 内退出。

微基准（各路径的短输入，前后交错 3 轮取中位数）：18 项（URI 编解码、`escape`、`RegExp.escape`、`re.source`、`replace(/x/g, '')`、`String.raw` 模板、`[...a]`、`apply`、`f.toString()`、`Symbol()`、`t.set(数组)`、展开调用，以及 P5 的短字符串拼接 / 比较 / 属性键 / `parseFloat` / `eval`）前后差在 −6.3%～+4.9%，正负都有，属于噪声。长输入吞吐（100 万字符 / 2^18～2^20 元素）：逐字符转写在 ±20% 之间摆动且方向不稳定（不同构建 / 机器上 `encodeURIComponent` 从慢 25% 到快 23% 都测到过，`decodeURIComponent` 慢 0～15%），属于 MSVC 代码布局噪声——内层循环体没变；逐元素循环 ±3%。

## P7 `quickjs/libregexp.{c,h}`、`quickjs/cutils.{c,h}`、`quickjs/quickjs.c`：正则步数跨调用累计、直线代码与参数个数计费、复制方法 / 类型化数组排序 / JSON 分块询问

**问题**（P6 复审，17d0b9c 上就有；release、64 MiB 堆、墙钟 1 s、`for (;;) { try { 操作 } catch (e) {} }`）：

| 操作 | 修复前 | 原因 |
|---|---|---|
| `t.replace(/(?:(a\|a)+c)?a*b/g, '')` / `replace(re, 'x')` / `t.match(re)`（`t` 为 2 万段 `'a'×10 + 'b'`） | 单次 1.5 s，宿主丢弃 | `lre_exec()` 每次调用都把自己的中断计数复位为 1 万（`libregexp.c` 的 `lre_exec`），每个匹配回溯不到 1 万步就永不询问；一次全局替换 / 匹配里有上万次匹配。`split(re)`、JS 循环里的 `re.exec` / `re.test` 也因此晚 40～113 ms 才中断 |
| `a.toReversed()` / `a.with(0, 2)` / `a.toSpliced(0, 1)`（2^20 元素） | 单次 4.5 ms，宿主丢弃，drop 后 8 s 仍空转 | 复制循环没有轮询点；垫片的注释以为「每次分配先撞堆上限」，但循环调用时旧数组被回收，撞不上 |
| `Object.getOwnPropertyDescriptors(3e5 元素数组)` | 单次 169 ms，宿主丢弃 | 逐属性建描述符对象的循环没有轮询点；P5 在 `JS_GetOwnPropertyNamesInternal()` 只按形状属性数计费，没算快数组元素 |
| 函数体 1e5 条 `x = x + 1;` | 单次 1.8 ms，宿主丢弃，drop 后 8 s 仍空转 | 直线代码没有回跳，整个调用只在入口算一个轮询点 |
| 3 万个属性的对象字面量 | 单次 1.4 ms，宿主丢弃，drop 后 5.3 s 才退出 | 同上 |
| `Math.max(1, 1, …)`（3 万 / 6 万个字面量参数） | 单次 0.2～0.4 ms，宿主丢弃 | 同上，且被调用的 C 函数再遍历一遍参数；P6 只给 `apply` 的 `build_arg_list` 计了费 |
| `Uint8Array(4e7).sort()` | 单次 1.03 s | `rqsort()` 没有轮询点、也无法中途停止；垫片只在调用前检查 |
| `Float64Array(4e6).sort()` / `JSON.stringify(3e6 个 1.5)` | 单次 174 / 563 ms | 同上；`js_json_to_str()` 的数组 / 对象循环没有轮询点 |
| `[...a]` 快路径被中断 | 不可捕获的中断之后仍调用用户挂在 `%ArrayIteratorPrototype%.return` 上的代码 | P6 的即时计费走 `goto exception`，那里无条件 `JS_IteratorClose()`；解释器自己遇到不可捕获错误时跳过 close |

**改动**：

| 位置 | 计费 / 改动 | 方式 |
|---|---|---|
| `lre_exec()`（`libregexp.c`）+ 新回调 `lre_charge_steps()`（`libregexp.h` 声明，`quickjs.c` 实现） | 返回前把「上次 `lre_check_timeout()` 之后执行的步数」报给宿主，1 步 = 1 个轮询点，从 `ctx->interrupt_counter` 扣减。已经调用过 `lre_check_timeout()` 的部分不重复计（那部分已经询问过、扣过执行步）。一次覆盖 `exec` / `test` / `match` / `matchAll` / `replace` / `split` / `search` 与 P6 的 `JS_RegExpDelete()` 快路径（后者每个匹配本来就即时结算，现在包含回溯步数） | 延后（`JS_RegExpDelete` 里即时） |
| `JS_CallInternal()` 入口 | `argc ≥ 64` 时按 `argc × 16` 计费（参数复制，以及 `Math.max` 等原生被调用者遍历参数）：覆盖字面量多参数调用、`apply` / `Reflect.apply`、展开调用、绑定函数；P6 在 `build_arg_list()` 的计费随之删去。~~`Reflect.construct`~~：原生构造器不经过这里，P8 在构造入口补上 | 延后 |
| `JS_CallInternal()`，字节码函数 | 字节码长度 ≥ 4096 字节的函数在入口按字节码长度计费（1 字节 = memcpy 1 字节的工作，64 字节 1 个轮询点）。这是「不经过回跳能执行的字节码」的上界，覆盖巨大的函数体、对象 / 数组字面量、字面量参数；`eval` / `<script>` 的顶层代码同样经过这里。小于 4096 字节的函数（几乎所有普通函数）不受影响 | 延后 |
| `js_array_toReversed()`、`js_array_with()`、`js_array_toSpliced()` | 长度 × 64 | 延后 |
| `JS_GetOwnPropertyNamesInternal()`（P5 的计费点） | 改为「形状属性数 + 返回的键数」× 64，键数包含快数组元素与字符串对象的下标 | 延后 |
| `js_object_getOwnPropertyDescriptors()` | 每 4096 个属性计 4096 × 64（`js_charge_chunk()`） | 即时（`goto exception`） |
| `js_json_to_str()` | `JSONStringifyContext` 新增计数，所有层级合计每 4096 个值计 4096 × 64 | 即时（`goto exception`） |
| `js_typed_array_sort()` 无比较器分支 | 8 / 16 位整数数组改用计数排序（结果相同：相等的整数不可区分），按 4096 个元素分块即时结算（P8 修正：写回阶段原先按非空桶计费、且不论长度都分配并扫描 65536 个桶，见 P8）；其余类型改调 `cutils.c` 新增的 `rqsort_progress()`：每弹出一个待排区间就把「约 2 × 区间长度」次比较累计起来，满 65536 才回调一次（`js_TA_sort_progress()` 按权重 16 即时结算），回调返回非零就停止排序（数组停在部分有序状态），随后返回异常；堆排序兜底路径每步回调。`rqsort()` 本身改为调用 `rqsort_progress(…, NULL)`，其他调用者行为不变 | 即时 |
| `js_append_enumerate()` 的 `exception:` 出口 | 当前异常是不可捕获错误时不调用 `JS_IteratorClose()`，与解释器一致 | — |

**取舍**：

- 正则步数按 1 步 = 1 个轮询点折算，与 `lre_check_timeout()` 本来的节奏（每 1 万步询问一次）一致；执行步预算的消耗也与此一致。
- 字节码长度计费是上界：有分支跳过的代码也算进去，只多消耗执行步。阈值 4096 字节让普通函数不付任何代价（只多一次比较）；4096 字节以上的函数每次调用至少计 64 个轮询点。
- 参数个数计费的阈值 64：普通调用只多一次比较。
- 类型化数组排序被中断时数组处于部分排序状态；中断不可捕获、会话随即作废，不可观察。
- `[...a]` 跳过 close 的改动没有回归测试：不可捕获的中断之后会话作废，JS 堆里的副作用不可观察，原生桥在墙钟到期后也拒绝调用；它只缩短中断后多跑的那一小段用户代码（至多约 1 万个轮询点）。

**修复后实测**：本机 release（64 MiB 堆、墙钟 1.5 s 的 `for (;;)` 循环、每项 3 次）全部由引擎内中断返回，墙钟到期后的超时量：`Object.getOwnPropertyDescriptors(3e5)` ≤ 42 ms、`re.exec`（`'a'×12 + 'b'`）一次 41 ms（其余两次 ≤ 0.4 ms）、`toReversed` / `with` / `toSpliced`（2^20）≤ 17 ms、`JSON.stringify(3e6)` ≤ 7 ms、直线代码三种 / 绑定函数 3 万参数 ≤ 6 ms、`Uint8Array(4e7).sort()` / `Float64Array(4e6).sort()` ≤ 8 ms、`replace` / `match` / `split` ≤ 3.3 ms；drop 后线程 ≤ 41 ms 退出（JSON 释放大字符串最慢）。复审端到端（墙钟 1 s、默认配置）44 项全部在 1171 ms 内由引擎内中断或执行步预算耗尽返回，0 项需要宿主丢弃（修复前 11 项宿主丢弃，其中 5 项 drop 后 8 s 仍在空转）；超过 1050 ms 的只剩垫片调用前检查的字符串方法（`split` / `repeat` / `toLowerCase` 等单次 0.1～0.27 s，未列入本次范围）。

**开销**（release，相对 P6，前后交错 3 轮取中位数）：普通调用（`f(i++, 1)`、方法调用、`fib(20)`、`Math.max(5 个参数)`）、短正则 `exec` / `replace` / `match`、小对象 `JSON.stringify`、64 元素 `toReversed`、`getOwnPropertyDescriptors`、64 元素类型化数组排序、1e4 条语句的长函数、`[...[1, 2, 3, i]]` 前后差在 −10%～+4%，属于噪声；`Math.max.apply(null, 100 个参数)` 一轮 +14%、重测 5 轮 +1.4%。`Uint8Array` / `Int16Array`（1e6）排序改为计数排序后快 96%～98%。32 / 64 位类型化数组排序（1e6）：本机 CPU 频率在两档之间跳，7 轮配对中位数 `Int32Array`（已排序）+5%、`Float64Array`（随机）+10%，单轮在 −24%～+27% 之间摆动，没有测出稳定的开销（`rqsort_progress` 只在出栈时做一次加法与比较，内层分区循环与原版相同）。

## P8 `quickjs/quickjs.c`、`quickjs/libregexp.{c,h}`、`quickjs/cutils.{c,h}`：中断间隔 1 万 → 1000，构造器参数、长循环体 / 生成器恢复、原型链、正则编译、错误栈计费，修正 P7 的计数排序

**问题**（P7 复审；release、64 MiB 堆、墙钟 1 s、`for (;;) { try { 操作 } catch (e) {} }`，修复前均为 P7 状态）：

| 操作 | 修复前 | 原因 |
|---|---|---|
| `for (k < 4000) { new Int16Array(64) 倒序; sort() }`、`for (k < 1e5) Uint8Array(16).sort()` | 170 ms / 38 ms 耗尽默认 2 亿步预算（P6 30 ms 正常完成）；`Int16Array(64)` 排序慢约 30 倍 | P7 的计数排序写回阶段按「非空桶」即时计费（每桶 4096 × 16 字节 ≈ 1024 个轮询点），且不论长度都分配并扫描 256 KiB / 65536 个桶 |
| `Uint8Array(4e7).sort()` 循环 | 691 ms 耗尽预算（计费偏重） | 同上，计数阶段按比较权重 16 计 |
| `Reflect.construct(Array, {length: 65535})`、`Reflect.construct(Boolean, …)`、`new Boolean(...a)` | 单次 4.8 ms，宿主丢弃，drop 后 8 s 仍在跑（P6 1001 ms 引擎内中断） | P7 删掉 `build_arg_list()` 的计费后，原生构造器走 `JS_CallConstructorInternal()` → `call_func`，不经过 `JS_CallInternal()` 入口的参数计费 |
| `eval('for(;;){' + 'x=x+1;'×1e5 + '}')`、函数内 `for (;;) { 1e5 条 }`、async 函数体 1e5 条、生成器两次 `yield` 之间 1e5 条、`g().next()` 一次跑 1e5 条 | 每次回跳 / 恢复间约 1.8 ms，宿主丢弃，部分 drop 后 8 s 不退出（P6 同样） | P7 只在函数入口按字节码长度计一次；循环回跳只算 1 个轮询点；生成器 / async 函数的恢复走 `JS_CallInternal()` 的 `JS_CALL_FLAG_GENERATOR` 分支，绕过入口计费 |
| 1e5 层原型链上取不存在的属性（`o.zz`）、`'zz' in o`、`o instanceof Date` | 单次 3.4 ms，宿主丢弃，drop 后 8 s 仍在跑 | `JS_GetPropertyInternal()` / `JS_HasProperty()` / `JS_OrdinaryIsInstanceOf()` 沿原型链逐层查找，没有轮询点 |
| 逐个 `Object.setPrototypeOf(n, o)` / `{__proto__: o}` 建 1e5 层链 | 建链本身平方级，P6 超过 20 s 宿主丢弃 | `JS_SetPrototypeInternal()` 的环检查每次走完整条链 |
| `new RegExp('[' + 2 万个不相邻字符 + ']')`、`new RegExp('[\\p{L}]'.repeat(2e4), 'iu')` | 单次 777 ms / 1.39 s，编译期不可中断，宿主丢弃 | 字符类逐个并入区间（`libregexp.c` `re_parse_char_class()` 里的 `cr_union_interval()`，每次 O(集合大小)）是平方级；`\p{L}` 加 `i` 的大小写折叠单个字符类就要几十微秒。P5 只在编译后按模式长度计一次 |
| `Error.stackTraceLimit = 64` 时 64 层大函数里每次 `null.x` | 单次 12.5 ms，宿主丢弃 | `build_backtrace()` 对每个栈帧调用 `find_line_num()`，线性扫描该函数的行号表（`pc2line`），不计费 |

**按类缓解：中断间隔 1 万 → 1000**。上游每 `JS_INTERRUPT_COUNTER_INIT` = 10000 个轮询点才调用一次中断回调，所有「每个轮询点做 O(n) 工作而没有单独计费」的路径都被放大 1 万倍——P5～P8 逐条补的都是这一类。fl_script 的回调（`Guard::on_interrupt_poll`）只做几次 `Cell` 读写和一次读时钟，把 `JS_INTERRUPT_COUNTER_INIT` 与 libregexp 的 `INTERRUPT_COUNTER_INIT` 一起降到 1000（fl_script 的 `STEPS_PER_INTERRUPT_POLL` 同步改为 1000，「一次回调 = 间隔个执行步」的口径不变），残留路径的最坏间隔整体缩小 10 倍，与按路径计费并存。实测（P7 + 只改间隔，墙钟 1 s 的 `for (;;)`）：函数内 `for (;;) { 1e5 条 }` 从宿主丢弃、drop 后 4.7 s 才退出变为引擎内中断、超时 81 ms（间隔 100 时 11 ms）；1e5 层原型链 `o.zz` 仍要宿主丢弃（间隔 1000 时 drop 后 1.6 s 退出，100 时 0.18 s）；正则编译是单次操作，间隔改不了。间隔 100 时普通代码开销同样在噪声内，但正则回溯每 100 步回调一次会明显变慢，而两边的间隔必须一致才能让执行步预算对正则与普通代码口径相同，所以取 1000。

**改动**：

| 位置 | 计费 / 改动 | 方式 |
|---|---|---|
| `JS_INTERRUPT_COUNTER_INIT`（`quickjs.c`）、`INTERRUPT_COUNTER_INIT`（`libregexp.c`） | 10000 → 1000（见上） | — |
| `js_TA_counting_sort()`、`js_typed_array_sort()` | 计数排序只用于长度 ≥ 256（8 位）/ ≥ 16384（16 位，桶数的 1/4）的数组，更短的走 `rqsort_progress()`；8 位的 256 个计数器放在栈上。计数阶段每元素 4 字节（`JS_CHARGE_W_COUNT`）、写回阶段按**写出的元素数**每元素 1 字节（`JS_CHARGE_W_FILL`），都每 4096 个元素即时结算；桶扫描只计一次（桶数字节） | 即时 |
| `rqsort_progress()`（`cutils.c`） | 排序结束时把不足 65536 的余数也回调一次，许多小排序同样计费（每个区间按约 2 × 长度次比较计，权重 16） | 即时 |
| `JS_CallConstructorInternal()` | 非字节码构造器在调用 `call_func` 前按 `argc ≥ 64` 时 `argc × 16` 计费（字节码构造器在 `JS_CallInternal()` 入口计，不重复）。阈值改用单独的常量 `JS_CHARGE_BIG_ARGC`（原先复用 `JS_CHARGE_BYTES_PER_TICK`，两处都改） | 延后 |
| 解释器 `OP_goto` / `OP_goto16` / `OP_if_true` / `OP_if_false` | 被执行的跳转偏移 ≤ −4096 字节（`JS_CHARGE_BIG_FUNCTION`）时按偏移字节数计费：循环体的长度是两次回跳之间直线执行的上界。`OP_goto8` / `if_*8` 的偏移不可能这么大；普通循环只多一次比较 | 延后 |
| `JS_CallInternal()` 的 `JS_CALL_FLAG_GENERATOR` 分支 | 生成器 / async 函数每次恢复时，字节码 ≥ 4096 字节的按长度计费（与入口相同） | 延后 |
| `JS_GetPropertyInternal()`、`JS_HasProperty()`、`JS_SetPropertyInternal2()`、`JS_OrdinaryIsInstanceOf()`、`JS_SetPrototypeInternal()` 的环检查 | 一次查找里超过 32 层（`JS_CHARGE_PROTO_FREE`）之后每层计 1 个轮询点（宏 `js_charge_proto_hop()`：一个局部计数器自增 + 比较；计数器已到下限 `-2^30` 时不再减）。普通对象的原型链远短于 32 层，不付代价 | 延后 |
| `find_line_num()` | 按行号表长度 × 4 字节计费（上界：实际在找到 pc 处停止） | 延后 |
| `re_parse_char_class()`、`re_emit_range()`（`libregexp.c`）+ 新回调 `lre_compile_charge()`（`libregexp.h` 声明，`quickjs.c` 实现） | 每并入一个字符类原子 / 区间，按当前集合的端点数计费；大小写折叠后按端点数 × 16；输出每个字符类（含类外的 `\p{…}`）按端点数。回调即时结算（每点 4 字节，`JS_CHARGE_W_RANGE`），被中断时编译以 "interrupted" 失败，`js_compile_regexp()` 看到已有挂起的（不可捕获）异常就直接返回，不再改抛 `SyntaxError` | 即时 |

**取舍**：

- 间隔降到 1000 后，单次计费超过一个间隔的只按一个间隔（1000 步）扣预算，原先是 1 万步；执行步预算对重型原生操作的折算因此更宽松，墙钟仍是主约束。以前各节里「1 万个轮询点」的说法指上游间隔，现在都是 1000。
- 回跳计费按偏移字节数，循环体里有分支跳过的代码也算进去，只多消耗执行步。
- 原型链前 32 层不计费：1e5 层链上的一次查找仍有约 0.03 ms 的部分不计，可忽略。
- `find_line_num()` 计整张表是上界；错误栈只在抛错时构建，普通代码不受影响。
- 正则编译被中断时，`new RegExp` 抛的是不可捕获的中断（会话随即作废），不是 `SyntaxError`。
- 回归测试里排序、调用计费、构造器、长循环与原型链几类（含 P7 的 `typed_array_sort_and_json_are_interrupted_in_engine`、`straight_line_code_is_interrupted_in_engine`）只接受墙钟超时：若计费折算偏重，默认预算会先于 1 s 墙钟耗尽，测试据此失败，不再被「墙钟或预算都算通过」掩盖。

**修复后实测**：本机 release（64 MiB 堆、墙钟 1.5 s 的 `for (;;)` 循环、每项 3 次，执行步预算不限）全部由引擎内中断返回，墙钟到期后的超时量：`errT64`（64 层大函数里循环抛错）27～45 ms、1e5 层原型链 `o.zz` / `in` / `instanceof` ≤ 9 ms（drop 后释放整条链 31～47 ms 才退出）、`eval` 顶层长循环 ≤ 5.5 ms、`Reflect.construct(Array, …)` ≤ 4.6 ms、`new RegExp('[\\p{L}]'×2e4, 'iu')` ≤ 3 ms、函数内长循环 / async / 生成器两种 ≤ 2 ms、`Reflect.construct(Boolean, …)` / `new Boolean(...a)` / 字符类 2 万字符 / `Uint8Array(4e7).sort()` ≤ 0.7 ms（`Float64Array(4e6).sort()` 一次 0.2 ms）；其余 drop 后 ≤ 3.4 ms 退出。复审端到端（墙钟 1 s、默认配置）`cases.txt` / `ctor.txt` / `more.txt` / `proto.txt` 39 项（不含复审自身 setup 报错的 `protoChain` / `protoIn`）全部由墙钟在引擎内中断（1000～1075 ms，修复前 16 项宿主丢弃，其中 3 项 drop 后 8 s 仍在跑），`taSortU8` 不再先耗尽预算；`protoSet1e5` / `protoLit1e5` 的建链脚本本身是平方级，现在在 setup 阶段就被墙钟中断（P6 超过 20 s 宿主丢弃）。复审的 `once.txt`（默认预算、20 s 墙钟）7 项结果与耗时和 P6 相同（`i16small4000` 31.5 ms、`u8small1e5` 259 ms，P7 分别 170 / 38 ms 耗尽预算）。

**开销**（release，相对 P7，交错 7 轮取中位数）：`f(i++, 1)`、方法调用、`fib(25)`、`for` / `while` 1e6 次空循环、DOM 建节点 + `querySelectorAll`、`getElementById` + 类选择器、`map` / `filter`、全局正则 `match`、64 元素 `Int32Array` 排序、8 层原型链取属性、`instanceof`、短正则编译、抛错取 `stack`、生成器 `next()` 前后差在 −5%～+2.9%，属于噪声；`Int16Array(64)` 排序快 98%（P7 的 65536 个桶）、`Uint8Array(16)` 快 15%。单看间隔（P7 上只把间隔改成 1000 / 100，交错 9 轮）：同一组普通代码 −3.1%～+4.6% / −2.4%～+2.6%，同样在噪声内。

## P9 `build.rs`、`quickjs/quickjs.c`：C 源码禁止浮点收缩（FMA 合成），32 位 x86 不用 x87

**问题**：

1. 浮点收缩：GCC 默认 `-ffp-contract=fast`、Clang 默认 `-ffp-contract=on`，在有 FMA 指令的目标（aarch64：macOS、Android、Windows on ARM）上会把同一表达式里的 `a * b + c` 合成一条 FMA，只舍入一次；x86-64 基线没有 FMA，按两次舍入计算。同一份 QuickJS 源码因此在不同平台上得到不同的末位结果，词典脚本算出的尺寸会让排版跨平台不一致。MSVC 的 `/fp:precise` 在 VS 2022 之前默认也允许收缩（`fp_contract(on)`）；clang-cl 的 `/fp:precise` 映射为 `-ffp-model=precise`，即 `-ffp-contract=on`。
2. x87：cc（1.14）给 `i686-*-linux-*` 的 GCC / Clang 只传 `-m32 -march=i686`，不含 SSE2；`-m32` 下 GCC 默认 `-mfpmath=387`，Clang 在没有 SSE2 时也只能用 x87。x87 寄存器里的中间结果是 80 位扩展精度（指数范围也更宽），赋值时再舍入到 double，会出现双重舍入，次正规数附近尤其明显；`i686-unknown-linux-gnu` 因此可能与 64 位构建结果不同。上游只在 `js_math_pow`、整数除法 / 取模几处用 `JS_X87_FPCW_SAVE_AND_ADJUST` 把精度控制字临时设为 53 位（只管尾数，不管指数范围），覆盖不了解释器里的普通四则运算。

**修改**：

- `build.rs`：编译器取向改由 `builder.get_compiler()` 判断（msvc 目标也可以用 GNU 风格的 `CC=clang`，反之亦然），调用放在所有 `env::set_var`（`CFLAGS`、WASI 的 `CC` / `AR`）之后——cc 1.14 在第一次读环境变量时给整个 `Build` 拍一次环境快照（`build_env.rs` 的 `BuildEnv::inherited`，`OnceLock`），提前调用会让之后设置的 `CFLAGS` 失效。
  - 类 MSVC（cl.exe、clang-cl）：`/fp:precise`，并用 `/FI` 强制包含 `OUT_DIR` 下生成的 `fl_fp_contract_off.h`（cl.exe 走 `#pragma fp_contract(off)`，clang 走 `#pragma STDC FP_CONTRACT OFF`），对每个翻译单元其后的所有函数生效，不改 C 源码。clang-cl 另加 `/clang:-ffp-contract=off`。x86 目标对 cl.exe 显式传 `/arch:SSE2`（cc 只给 clang-cl 传了 `-arch:SSE2`）。
  - 其余（GCC / Clang）：`-ffp-contract=off`；`target_arch == "x86"` 时加 `-msse2 -mfpmath=sse`（Rust 的 i686 目标本身就假定 SSE2，对 C 代码不构成新的硬件要求）。
- `quickjs.c`（include 之后）：编译期断言——MSVC x86 要求 `_M_IX86_FP >= 2`，GCC / Clang 的 `__i386__` 要求 `__SSE2_MATH__`。外部 `CFLAGS` 把 `/arch:IA32` 或 `-mfpmath=387` 带进来时直接编译失败，而不是悄悄产出不一致的结果。

**为什么 MSVC 不用 `/fp:strict`**：MSVC 文档（`/fp` 页）写明 `/fp:strict` 不生成收缩，但它同时打开 `fenv_access`（与 `/fp:except`），浮点常量折叠被禁止；UCRT 的 `INFINITY` / `NAN` 是浮点溢出表达式，`quickjs.c` 里 `Number.POSITIVE_INFINITY` 等静态属性表因此报 `C2099: 初始值设定项不是常量`（本机 MSVC 14.44 实测）。命令行上也没有「关闭收缩」的开关（VS 2022 新增的 `/fp:contract` 只能打开），所以用 pragma。

**依据与最低版本**：

- MSVC：`/fp:precise` 自 VS 2005 起可用；`#pragma fp_contract` 在 VS 2015（msvc-140）的文档里已有；VS 2022 起 `/fp:precise` 本身就默认 `fp_contract(off)`，更早版本靠这条 pragma。x86 的 `/arch:SSE2` 自 VS 2012 起是默认值（当前文档：未指定 `/arch` 时默认 SSE2），`/arch` 选项本身更早就有。本机验证（MSVC 14.44，`/O2 /arch:AVX2 /fp:precise /fp:contract` 打开收缩，编译 `return a * b + c;`）：不加强制包含生成 `vfmadd213sd`，加 `/FI fl_fp_contract_off.h` 后为 `vmulsd` + `vaddsd`。
- clang-cl：`/clang:` 透传选项自 clang 9 起可用。本机 clang-cl 22.1.6 验证：`/O2 /arch:AVX2 /fp:precise` 生成 FMA；加强制包含头或 `/clang:-ffp-contract=off` 任一项后都不再生成（后者会报 `-Woverriding-option` 警告，无害）。
- GCC / Clang：`-ffp-contract=off` 在 GCC ≥ 4.6、Clang ≥ 3.x 可用；`-msse2 -mfpmath=sse` 两者都支持。本机 clang 22 验证 `--target=i686-unknown-linux-gnu -m32 -march=i686` 不定义 `__SSE2_MATH__`（即用 x87），加 `-msse2 -mfpmath=sse` 后定义；NDK r28 的 `i686-linux-android` 默认就有 SSE2。`CC_ENABLE_DEBUG_OUTPUT=1` 核对的实际命令行：`i686-pc-windows-msvc` 为 `cl.exe … /fp:precise /FI…\fl_fp_contract_off.h /arch:SSE2 …`，NDK `aarch64-linux-android` 为 `clang --target=aarch64-linux-android21 … -ffp-contract=off …`，NDK `i686-linux-android` 为 `… -m32 … -ffp-contract=off -msse2 -mfpmath=sse …`。

## P10 `quickjs/quickjs.c`、`src/det_math.rs`、`src/glibc_tanh.rs`、`src/lib.rs`、`Cargo.toml`：超越函数不走平台 C 库，与参考端 V8 按位相同

**问题**：`Math.sin` / `Math.pow` / `**` 等直接调用平台 C 库（glibc / MSVC CRT / Apple libm / bionic），各家的末位结果不同（例如 jQuery 的 `swing` 缓动用 `Math.cos`），同一词典脚本在不同平台上写出的内联样式会差一个 ulp，进而改变排版。只做到「各平台一致」还不够：参考答案由 Chrome 生成，脚本算出的数值也要与 Chrome 的 V8 相同，否则 L1 与参考答案不一致（`conformance/corpus/dict/mdx/script-math-sizes.html` 曾因 musl 系 `libm` crate 的 `atan2` / `pow` 与 V8 差一个 ulp 而 L1 失败）。

**参考端的实现**（CI 锁定的 Chrome 158.0.8127.88，V8 `b601a2347f005e8bfadd32f285df97ffba5cf1bd`，`src/base/ieee754.cc`、`src/numbers/ieee754.cc`、`src/builtins/math.tq`）：

- `acos` `asin` `atan` `atan2` `cos` `exp` `expm1` `log` `log1p` `log2` `log10` `cbrt` `sin` `tan` `pow` 调 LLVM libc，结果正确舍入；
- `acosh` `asinh` `atanh` `cosh` `sinh` 是 V8 自带的 fdlibm 移植，内部调用上面那些正确舍入的 `log` / `log1p` / `exp` / `expm1`；
- `tanh` 在这一版是 `std::tanh`，即生成参考答案的机器上动态链接的 glibc `tanh`（V8 随后在 `71a27db3fb` 改为 LLVM libc；CI 锁定的 Chrome 158 还没有这一改动）；
- `Math.pow` / `**` 先按 ECMAScript 处理 NaN 指数与 `(±1) ** ±Infinity`，再把 `x ** 2` 算成 `x * x`、`x ** 0.5` 算成 `sqrt(x + 0)`（`-Infinity` 得 `Infinity`），其余调 LLVM libc；
- `Math.hypot` 是 Torque 内建：三个及以下参数除以最大值后平方求和（三个参数时带一次补偿），更多参数用 Kahan 求和，最后 `sqrt(sum) * max`。

**修改**：

- `quickjs.c`：在 `js_math_pow()` 前声明 `fl_det_*` 外部函数；`js_math_acos` … `js_math_cbrt` 共 19 个单参数包装、`js_math_atan2()`、`js_math_pow()`（`Math.pow` 与 `**` 运算符共用）改调对应的 `fl_det_*`；`js_math_hypot()` 改为上面 V8 `MathHypot` 的算法（只用四则运算与 `sqrt`，参数按顺序转换，多于三个参数时临时分配数组）。`sqrt`、`floor`、`ceil`、`trunc`、`fabs`、`fround`、`round` 由 IEEE 754 规定为精确结果，保持不变。
- `src/det_math.rs`（`src/lib.rs` 里 `mod det_math;`）：用 `#[no_mangle] extern "C"` 导出 21 个函数。V8 走 LLVM libc 的 15 个转发内置的 `pxfm` crate（`third_party/pxfm`，CORE-MATH 一系的正确舍入实现，架构分支已折叠为同一条路径、FMA 用 `libm::fma`，见该目录 PATCHES.md）；`acosh` `asinh` `atanh` `cosh` `sinh` 逐行移植 V8 的 fdlibm 代码；`fl_det_pow` 带上 V8 的 JS 层捷径，以及 C 语义的 `pow(x, ±0) = 1`（pxfm 对 NaN 底数返回 NaN）。
- `Cargo.toml`：增加依赖 `pxfm = "0.1.30"`（由仓库根 `[patch.crates-io]` 指向内置副本）与 `libm = "0.2.16"`（只用 `sqrt` / `fabs` 这类精确运算）。`Cargo.toml.orig` 是发布包原样，不改。

- `src/glibc_tanh.rs`（`src/lib.rs` 里 `mod glibc_tanh;`）：`Math.tanh`，即 fdlibm `s_tanh.c` / `s_expm1.c`（glibc 2.43 版本，Sun 许可），FMA 合成位置对照参考机器二进制确定，见下。

**`Math.tanh` 与参考机器的 glibc**：

- 证据链：
  1. V8 `b601a234…` 的 `src/base/ieee754.cc` 里 `double tanh(double x) { return std::tanh(x); }`；
  2. CfT 158.0.8127.88 的 `chrome-linux64/chrome` 的 `.dynsym` 里 `tanh` 是未定义的全局符号，`DT_NEEDED` 含 `libm.so.6`（版本 `GLIBC_2.2.5`）：没有静态链接 LLVM libc 或其他实现，运行时用宿主的 glibc；
  3. 参考答案在 CI 的 `ubuntu-latest` 上生成：Ubuntu 26.04.1，`libc6` `2.43-2ubuntu2.7`，AMD EPYC 9V74（有 FMA / AVX2）；
  4. 在同一种 runner 上实测（fork 调试分支 `debug/tanh-probe`）：Chrome 158 对 28021 个输入算出的 `Math.tanh` 与同机 C 程序调用 glibc `tanh` 的结果全部逐位相同，其中 5064 个与正确舍入结果（mpmath 400 位求值后舍入）不同——所以 Chrome 158 的 `tanh` 不是正确舍入的，必须照 glibc 算。
- 算法就是 fdlibm `s_tanh.c` / `s_expm1.c`（glibc 2.43 的 `sysdeps/ieee754/dbl-64/` 版本，与 2.39 相同，只差 `SECTION` 宏）。差别只在编译：参考机器 `libm.so.6` 导出的 `tanh`（`0x6fa40`，318 字节）与 `expm1`（`0x6c240`，954 字节）是普通函数（`STT_FUNC`，不是 ifunc），代码本身用 VEX / FMA 指令，即这份 glibc 以带 FMA 的指令集为基线编译，GCC 把 `s_expm1.c` 的部分 `a * b + c` 合成了 FMA；`s_tanh.c` 没有被合成的运算（`tanh` 直接 `call` 导出的 `expm1`）。合成位置对照这份二进制的反汇编确定（runner 上 `objdump -d`，CI 的 reference job 每次都打印），关键片段：

  ```text
  # k = (int)(invln2 * x + ±0.5)：乘、加分开，没有合成，截断取整
  6c275 vmulsd    xmm2, xmm0, [invln2]
  6c289 vaddsd    xmm1, xmm1, xmm2          # xmm1 = ±0.5
  6c291 vcvttsd2si eax, xmm1
  6c299 vcvtsi2sd xmm1, xmm1, eax
  6c29d vfnmadd231sd xmm7, xmm1, [ln2_hi]   # hi = x - t*ln2_hi（合成）
  6c2a6 vmulsd    xmm1, xmm1, [ln2_lo]      # lo = t*ln2_lo
  # 负数分支 6c540 同样是 vmulsd 后跳到 6c289 的 vaddsd（-0.5）
  # 有理式 r1 = 1 + hxs*(Q1 + hxs*(Q2 + ...))：按 hxs、hxs^2、hxs^4 重排后全部合成
  6c2f8 vfmadd213sd xmm10, xmm3, [Q2]       # Q2 + hxs*Q3
  6c301 vfmadd213sd xmm8, xmm3, [Q4]        # Q4 + hxs*Q5
  6c312 vfmadd132sd xmm9, xmm2, [Q1]        # 1 + hxs*Q1
  6c31f vfmadd132sd xmm6, xmm9, xmm10       # + h2*(...)
  6c324 vfmadd132sd xmm1, xmm6, xmm8        # + h4*(...)
  6c329 vfnmadd213sd xmm4, xmm1, [3.0]      # t = 3 - r1*hfx
  6c336 vfnmadd213sd xmm4, xmm0, [6.0]      # 6 - x*t
  6c353 vfmsub132sd xmm1, xmm7, xmm0        # e = x*(e-c) - c
  6c3f0 vfmsub132sd xmm1, xmm3, xmm0        # k == 0：x*e - hxs
  6c574 vfmadd213sd xmm0, xmm5, [-0.5]      # k == -1：0.5*(x-e) - 0.5
  6c5d4 vfmadd132sd xmm0, xmm2, [2.0]       # k == 1：1 + 2*(x-e)
  ```

- `src/glibc_tanh.rs` 按源码顺序写 fdlibm 的运算，上面合成的位置写成 `libm::fma`（精确舍入，与硬件 FMA 结果相同、与平台无关），其余是普通 IEEE 754 运算，取整用截断，高低字操作照搬 `GET_HIGH_WORD` / `SET_HIGH_WORD`。只在 `tanh` 里调用这份 `expm1`；`Math.expm1` 本身在 V8 里走 LLVM libc，仍用 pxfm。
- 验证：移植结果与 Chrome 158 在上面 28021 个输入上逐位相同；词典语料 `conformance/corpus/dict/mdx/script-math-tanh.html` 用 `tanh(0.7)`、`tanh(1.29)`、`tanh(-0.51)`、`tanh(2.23)`（glibc 与正确舍入分别差 1、1、2、1 ulp）的末位决定条宽，由 CI 的 L1 对照与跨平台确定性比较覆盖。
- 持续比对（runner 的 glibc 变化哨兵）：CI 的 reference job 在参考机器上打印 `libc6` 版本、`libm.so.6` 的 SHA-256 与 `tanh` / `expm1` 的反汇编，再编译 `crates/fl_script/tests/tanh_glibc/tanh_ref.c`（调用系统 glibc `tanh`），对约 4.9 万个输入（固定种子的伪随机，加上 expm1 归约 `k = (int)(invln2 * a ± 0.5)` 每个取整边界两侧各 24 ulp、各分支阈值两侧与特殊值）输出位模式，由 `fl_script` 的 `tanh_matches_reference_glibc` 与 QuickJS 的 `Math.tanh` 逐个比较，不一致或比较个数不足即判红。
- 升级 Chrome 时：新版 V8 的 `tanh` 走 LLVM libc（正确舍入），届时改回 pxfm 的 `f_tanh`；若参考 runner 的发行版或 glibc 版本变了，按上面的方法重新核对。

回归测试 `fl_script` 的 `math_functions_use_deterministic_libm` 用 mpmath 高精度离线算出的期望位模式逐个核对（正确舍入函数取最近偶数舍入的真值，fdlibm 移植的五个函数按 V8 的算法逐步计算，`tanh` 取上面在参考机器上实测的 Chrome 输出），并覆盖 ECMAScript 与 C 语义不同的边界。

## P11 `quickjs/quickjs.c`：`JSON.parse` 的数字不走 C 库 `strtod`

**问题**：`json_parse_number()` 校验完 JSON 数字语法后调用 `strtod()` 转换。`strtod` 受 `LC_NUMERIC` 影响：宿主进程只要把区域设置改成小数点不是 `.` 的语言（如 `de_DE`），`JSON.parse('1.5')` 就在 `.` 处截断得 1；各平台 libc 的实现也不同（glibc / UCRT / bionic / Apple libc 对超长尾数的处理、历史版本的舍入缺陷）。同一份词典 JSON 在不同平台、不同宿主里可能得到不同的数。

**修改**：改调 QuickJS 自带的 `js_atod(p_start, NULL, 10, 0, &atod_mem)`——与 JS 源码里的数字字面量、`Number()`、`parseFloat` 是同一套转换（`dtoa.c`，纯整数运算，与区域设置和 C 库无关）。`radix` 固定为 10（不认 `0x` 前缀）、`flags` 为 0（不认数字分隔符与 `Infinity`），而 `[p_start, p)` 已按 JSON 语法校验过，所以 `js_atod` 消耗的字符与校验的范围完全相同；JSON 语法的严格性不变（`0x10`、`1_000`、`+1`、`.5`、`1.`、`01`、`Infinity` 仍是 `SyntaxError`）。

**行为变化**：`js_atod` 对十进制最多取 38 位有效数字、其余截断（`dtoa.c` 的 `atod_max_digits_table`），在 ECMAScript `RoundMVResult` 允许的范围内（超过 20 位有效数字时可以把第 20 位之后当作 0）。所以超长尾数恰好落在两个 double 正中间附近时，结果可能与正确舍入的 `strtod` 差一个 ulp：例如 `9007199254740993.000…0001`（小数点后 45 个 0 再接 1）补丁前在 glibc / UCRT 上得 9007199254740994，补丁后得 9007199254740992——与同一串字符作为 JS 字面量或 `Number()` 的结果一致。20 位以内有效数字的输入都是正确舍入，与补丁前相同。

**审计**（`quickjs/*.c`、`src/**`、`build.rs` 里受区域设置或平台 C 库影响的调用，能否被 rquickjs 运行时路径触达）：

| 位置 | 调用 | 结论 |
|---|---|---|
| `quickjs.c` `json_parse_number()` | `strtod` | 能触达（`JSON.parse`），本补丁改为 `js_atod` |
| `qjs.c`、`qjsc.c` | `strtod` | 命令行工具的参数解析，不参与构建（`build.rs` 只编 `libregexp.c`、`libunicode.c`、`cutils.c`、`quickjs.c`、`dtoa.c`） |
| `quickjs.c` `JS_DumpValue()`、`dump_token()`、`bc_read_trace()`、`JS_DumpMemoryUsage()`；`dtoa.c` 的统计输出 | `printf` / `fprintf` 的 `%g` / `%.14g` / `%0.1f` / `%5.2f` | 调试转储：`__maybe_unused` / `ENABLE_DUMPS` / `#if 0` / `JS_DTOA_DUMP_STATS` 下才编译或调用，写到 stdout / `FILE*`，不进 JS 值；`JS_DumpMemoryUsage` 在 bindgen 里被 blocklist |
| `dtoa.c` 的 `log2` / `ceil` / `floor` / `lrint` | libm | 全在 `#if 0` 的建表 / 自测函数里，运行时用的是写死的表 |
| `quickjs.c` 其余数字 ↔ 字符串 | `js_atof` → `js_atod`、`js_dtoa`、`u32toa` / `i64toa` | QuickJS 自带实现，不用 C 库 |
| `quickjs.c` `fmod`、`lrint`（`Uint8ClampedArray`）、`round`（只在内存统计里）、`cutils.h` 的 `frexp` / `scalbn`（`Float16Array`） | libm | IEEE 754 精确运算（结果唯一，与实现无关）；`lrint` 依赖当前舍入模式，QuickJS 与 fl_script 都不改舍入模式 |
| 超越函数 | `sin` / `pow` / … | 已由 P10 改走确定性实现（pxfm、V8 fdlibm 移植、fdlibm tanh / expm1） |
| 时区 / 本地时间 | `localtime_r` / `GetTimeZoneInformation` | 平台相关但与浮点无关；fl_script 的 `dom_shim.js` 把全局 `Date` 包成「虚拟时钟 + 固定 UTC」，脚本看不到宿主时区 |
| `setlocale` / `localeconv` / `strtold` / `atof` / `snprintf` 格式化浮点 | — | 在参与构建的 C 源码与 `src/**`、`build.rs` 里都没有 |

回归测试 `fl_script` 的 `json_parse_numbers_are_platform_independent` 逐位核对 30 余个边界输入（`0.1 + 0.2` 式相邻 double、舍入到偶数、超过 38 位的尾数、`1e400` / `-1e400`、400 位整数与小数、`-0`、最小次正规数与它一半附近的舍入、`DBL_MIN` 附近、`DBL_MAX` 与溢出阈值），并要求 `JSON.parse`、`Number()` 与数字字面量三者逐位相同。

## P12 `quickjs/quickjs.h`、`quickjs/quickjs.c`、`src/lib.rs`、`src/bindings/`：去掉按平台选择的 JSValue 表示与内存计费

`third_party/check_vendor.mjs` 的平台条件扫描查出两处按平台改变可观察行为的代码：

- **32 位 NaN-boxing**（`quickjs.h`：`#if INTPTR_MAX < INT64_MAX` 时 `JS_NAN_BOXING 1`）：32 位目标把 JSValue 压成 64 位整数，所有存进 JSValue 的 NaN 都被规范化成同一个位模式；64 位目标用结构体表示，保留 NaN 的载荷。于是从 `Float64Array` 读出一个带载荷的 NaN 再写回，i686 / armv7 与 x86_64 / aarch64 写出的字节不同（实测：补丁前 `--target i686-pc-windows-msvc` 下 `nan_payload_survives_float64array_roundtrip` 得到 `0,0,0,0,0,0,248,127`，64 位为 `1,0,0,0,0,0,248,127`）。修改：`JS_NAN_BOXING` 恒为 0（构建时从外部定义这个宏会被 `#error` 拒绝，不会悄悄退回 NaN-boxing 布局），所有指针宽度都用上游 64 位的结构体表示（`{ JSValueUnion u; int64_t tag; }`，C 代码本来就对两种表示都适用）；`src/lib.rs` 统一使用 `inlines/ptr_64.rs`（结构体版的内联辅助函数，不依赖指针宽度），删除 `inlines/ptr_32_nan_boxing.rs`。保留载荷与 64 位构建、也与参考端 V8 在这一用法上的行为一致。
- **`MALLOC_OVERHEAD`**（`quickjs.c`：Apple 上 0，其余 8）：每次分配都按它计入 `malloc_size`，它决定内存上限何时抛错、自动 GC 何时触发；fl_script 启用了 `WeakRef` / `FinalizationRegistry`，GC 时机可被脚本观察。修改：恒为 8。这只去掉了按平台选常量的分支，**并没有让计费跨平台一致**：`malloc_size` 累加的仍是每次分配的真实大小，而结构体大小随指针宽度、int64 对齐与 MSVC 位域布局变化（`JSString` 在 x86_64 为 40 字节、i686 为 28 字节，`JSObject` 在 x86_64 MSVC 实测 80、i686 MSVC 实测 48，GCC / Clang 的 LP64 按布局规则为 72），GC 时机与内存上限的触发点仍随目标不同，由 P14 处理。

绑定随之更新（B1 的生成方法，bindgen 0.72.1、libclang 22.1.6）：

- 32 位：`i686-pc-windows-msvc`、`i686-linux-android`、`armv7-linux-androideabi` 用修改后的头文件重新生成，`JSValue` 从 `u64` 变为结构体（i686 Linux / Android 16 字节、对齐 4；MSVC 与 armv7 对齐 8）。`i686-unknown-linux-gnu.rs` 在 Windows 上无法直接生成（缺 32 位 glibc 头文件），由新的 `i686-linux-android.rs` 把顶层匿名枚举编号整体加 2 得到：同一变换作用于补丁前的 `i686-linux-android.rs`，结果与上游发布包的 `i686-unknown-linux-gnu.rs` 逐字节相同（两者只差 glibc 头文件在 `quickjs.h` 之前多出的两个匿名枚举）。CI 的 linux-i686 一路编译并运行全部 `fl_script` 数学测试与确定性转储，布局断言（`size_of` / `offset_of!`）在编译期核对。
- 64 位：重新生成 `x86_64-pc-windows-msvc`、`x86_64-linux-android`，与旧文件相比只多出一行 `pub const JS_NAN_BOXING: u32 = 0;`（头文件现在无条件定义这个宏）；其余 64 位目标的文件按同样结果补上这一行。
- `wasm32-wasip1` / `wasm32-wasip2`：上游文件是 NaN-boxing 版（`JS_NAN_BOXING = 1`），与修改后的头文件不再一致；本仓库不构建 wasm，删除这两个文件，在 wasm 上构建会在 `include!` 处直接报错，而不是带着不一致的布局编译通过。需要时用 wasi-sdk 按 B1 的方法重新生成。

## P13 `quickjs/quickjs.c`、`quickjs/libregexp.c`、`quickjs/libregexp.h`：递归深度按确定性预算计

**问题**：上游在每个递归入口比较栈指针与 `stack_top - stack_size`（`js_check_stack_overflow()`），抛 `RangeError: Maximum call stack size exceeded` 的层数取决于编译器产生的栈帧大小——随指针宽度、ABI、编译器、优化级别变化。修改前 fl_script（1 MiB）下同一脚本：JS 递归 x86_64 / i686 release 为 305 / 357 层、x86_64 debug 79 层；`JSON.parse` 嵌套 4027 / 11241；数组字面量嵌套 879 / 1749；`!` 链 9291 / 28962。脚本能捕获这个异常并据此改变输出。另外 `instanceof` 沿绑定函数链（目标原型上没有 `Symbol.hasInstance` 时）递归时上游没有任何栈检查。

**修改**：`JSRuntime` 新增 `det_stack_size` / `det_stack_used`。每个会递归的入口在进入时按与平台无关的规范字节数计费、返回时退还（`js_det_stack_enter()` / `js_det_stack_pop()`；实现方式是把原函数改名为 `*_body`、同名包装函数负责计费，函数体与所有出口不动），累计将超过 `det_stack_size = stack_size / JS_DET_STACK_RATIO`（8）时抛同样的 `RangeError`（正则编译仍报 `SyntaxError: stack overflow`，与上游一致）。计费点与规范成本：

| 入口 | 成本（字节） |
|---|---|
| `JS_CallInternal()`（所有 JS 调用、原生函数调用、生成器 / async 恢复） | 4096，字节码函数另加 16 ×（参数副本 + 局部变量 + 操作数栈槽位，与函数体内 `alloca_size` 同一公式；P12 后 `sizeof(JSValue)` 在所有目标上都是 16，有编译期检查） |
| `js_call_bound_function()` | 1024 + 16 × 参数个数 |
| `JS_CallConstructorInternal()` 的原生构造器分支、`JS_OrdinaryIsInstanceOf()` 的绑定函数分支 | 1024 |
| 解析器 `js_parse_unary` / `js_parse_postfix_expr` / `js_parse_assign_expr2` / `js_parse_statement_or_decl` / `js_parse_destructuring_element` | 各 512（任何嵌套形式的每一层至少经过其中一个） |
| `json_parse_value()` | 512 |
| `js_json_to_str()`、`internalize_json_property()`（reviver） | 1024 |
| libregexp `re_parse_disjunction()`（经新增的 `lre_det_stack_push()` / `lre_det_stack_pop()` 回调） | 512 |
| Proxy 的 12 个内部方法（`js_proxy_get` 等） | 1024 |
| `JS_FlattenIntoArray()` | 512 |

原有的栈指针检查全部保留，作为兜底：只有某个构建每层的实际栈用量超过规范成本的 8 倍时才会先于确定性预算触发。成本按实测取值：在本机 x86_64 / i686 MSVC 的 release 与 debug 四种构建上，用临时插桩记录每次计费时「实际已用栈 / 已计费」的最大值，跑 33 种递归形态（JS 递归、括号 / 数组 / 对象 / 模板 / 箭头函数 / `if` / 块嵌套、`!` / `**` / `?:` / 赋值链、JSON.parse / stringify / reviver、嵌套数组转字符串、正则分组、Proxy get / 原型 / call / new 链、绑定函数 call / new / instanceof 链、`flat`、getter、`sort` 比较函数、`toString`、DOM 事件里递归派发）：x86_64 release 1.149、i686 release 0.954、x86_64 debug 3.592、i686 debug 1.839，都低于 8；33 种形态的触顶层数在四种构建上完全相同。

**宿主**：`JS_SetMaxStackSize()` 的参数仍是原生栈上限（兜底），确定性预算是它的 1/8。fl_script 的 `max_stack_size` 从 1 MiB 改为 32 MiB（预算 4 MiB：JS 递归 1015 层，与修改前 Windows x86_64 的 305 层、Linux 上更深的层数相比取了中间偏宽的值，能覆盖 `max_dom_depth` 512 层的递归遍历），工作线程栈从 16 MiB 改为 48 MiB：实测最大比值 3.59 时触顶处实际用栈约 14.4 MiB，兜底在 32 MiB，再留 16 MiB 给 JS 之外的 Rust 栈帧（HTML 解析、rquickjs 桥）。线程栈只保留地址空间、按需提交。

**仍未覆盖**：模块链接 / 求值（`js_inner_module_linking` 等）与字节码读写（`JS_ReadObjectRec` / `JS_WriteObjectRec`）只有栈指针检查——fl_script 不加载模块，P18 只读写同进程生成的固定内置程序，页面不能提交字节码；`next_token()` / `json_next_token()` / `get_proxy_method()` / `async_func_resume()` 里的检查保留为兜底。上游既没有栈检查、本补丁也没有发现的其他原生递归，仍只受线程栈约束。兜底倍数 8 是按本机 MSVC 实测定的，GCC / Clang 的 `-O0` 构建没有在本机测过（CI 跑 release）。

## P14 `quickjs/quickjs.c`、`quickjs/libregexp.c`：内存计费按规范大小

**问题**：`malloc_size` 同时决定内存上限（`JS_SetMemoryLimit`，超限抛 out of memory）与自动 GC（`malloc_gc_threshold`，GC 时机经 `WeakRef` / `FinalizationRegistry` 可被脚本观察）。上游累加每次分配的真实 usable size，而请求大小随指针宽度、int64 对齐、MSVC 位域布局变化（见 P12 末尾）；同一脚本里一个只被 `WeakRef` 引用的环在 x86_64 / i686 上分别在第 1402 / 1785 次保留分配后被回收，64 MiB 下 `push({})` 分别到 462450 / 578465 个才触顶。另外 `JS_ConcatStrings()` 用「usable size − `sizeof(JSString)`」判断能否原地追加，`sizeof(JSString)` 在 32 / 64 位模 8 不同余，连分配序列都会分叉。

**修改**：每次分配计入 `js_canon_size(u) = max(u, 128) + 8`（u 为 usable size，`JS_CANON_MIN_ALLOC` = 128），上限检查、`realloc` 差额与 `js_trigger_gc()` 都用同一函数，JSRuntime 自身按常量 512 计。小于 128 字节的定长结构体在任何目标上都按 128 计；可能超过 128 字节、且大小随目标变化的分配改为按规范大小申请（各目标中最大的 `sizeof`，即 x86_64 MSVC 的实测值；内存布局不变，只是尾部多申请几字节）：

- 字符串头 `JS_CANON_STRING` = 40（`js_alloc_string_rt`、`__JS_NewAtom` 的复制、StringBuffer 的 widen / realloc / 收尾 realloc），`JS_ConcatStrings()` 的原地追加判断也用 40——条件只会更严，实际剩余空间不会更小；
- 指针数组按每元素 8 字节：atom 数组、shape 哈希表、闭包 `var_refs`、正则 `capture` 数组；Map 哈希桶（`list_head`）按 16 字节；
- `get_shape_size()` 用 `JS_CANON_SHAPE` = 72（`js_clone_shape()` 只拷贝实际使用的部分）；`JSContext` 560、`JSFunctionDef` 488、`JSClass` 数组 40 / 个、绑定函数头 40、`JSAsyncFunctionData` 176、`JSAsyncGeneratorData` 136、`Array.prototype.sort` 的 `ValueSlot` 32 / 个；
- 函数字节码：各段偏移仍用真实大小，总申请量补到 `JSFunctionBytecode` 144 与 `JSVarDef` 20 / 个；编译期的标签、变量、参数数组经新的 `js_realloc_array_canon()` 按 24 / 20 / 20 字节一个申请（容量也按规范大小推算）；
- libregexp 回溯状态栈按 64 位的状态大小（头 32 + 每个捕获 / 栈槽 8 字节）申请。

所有规范常量在 `quickjs.c` 末尾（`JS_CANON_CHECK`）与 libregexp 里用负数组长度做编译期检查：任何目标上 `sizeof` 超过常量都会编译失败，所以规范大小不会小于真实大小，真实堆用量也不会超过上限。usable size 由分配器决定，所以分配器自己的取整也不能漏进计费：rquickjs 的 `RustAllocator` 把请求向上取到 `align_of::<u64>()` 的倍数，这个值在多数目标上是 8，在 i386 System V（`i686-unknown-linux-gnu`、`i686-linux-android`）上是 4（i386 SysV 的 `uint64_t` 只要求 4 字节对齐，Windows i686 是 8）。于是同一个 41 字节请求在 Linux i686 上 usable size 为 44，别处为 48；差异不止在计费，还经 `js_realloc2()` 报告的余量改变 StringBuffer / 数组的容量，经 `JS_ConcatStrings()` 的原地追加判断改变分配序列。CI 的 Linux i686 job 因此得到 `p14_gc` = `495,1394,2965,3263,6728`（期望 `497,1397,2970,3268,6738`）。`JS_CANON_CHECK` 只比较 `sizeof` 与规范常量，查的是「请求大小」一侧，而这次的差异在分配器返回的 usable size 一侧（Rust 代码在运行期决定），编译期检查看不到。修改：`js_malloc_rt()` / `js_calloc_rt()` / `js_realloc_rt()` 把请求先向上取到 `JS_ALLOC_GRANULE` = 8 的倍数再交给分配器（`calloc` 改为 `calloc(1, 取整后的总字节数)`，取整溢出按分配失败处理），任何取整粒度整除 8 的分配器（`RustAllocator` 的 4 或 8）返回的 usable size 都等于取整后的请求，计费总量只取决于请求序列。在 WSL Ubuntu 24.04 上把粒度临时设为 1（即修改前）跑 `i686-unknown-linux-gnu`，复现出与 CI 逐字相同的两组错误值；恢复为 8 后 `i686-unknown-linux-gnu` 与 `x86_64-unknown-linux-gnu` 的 fl_script 测试全部通过。仍然依赖的前提：分配器的取整粒度整除 8、且 usable size 只取决于请求大小；换用粒度更大或带分级桶的分配器（例如系统 `malloc_usable_size`）会重新引入差异，这一点只能由各目标上的 `p14_*` 回归测试发现。

**验证**：临时插桩在每次自动 GC 时打印 `malloc_size` 与分配次数，串行跑整套 fl_script 测试，72 个测试的 GC 序列在 x86_64 与 i686 上逐条相同（其余 6 个是墙钟 / 中断类测试与工作线程测试，迭代次数取决于机器速度）。修改后上面两个例子在两个目标上都是 498 / 225709（具体数值随 `dom_shim.js` 初始化时的分配量变化，两目标仍逐个相同；回归测试 `p14_*` 的期望值按当前 `dom_shim.js` 取；P16 之后只随垫片的代码变化，不再随其注释与排版变化）。语义变化：上限现在是规范字节，小对象按 136 字节计，64 MiB 下 `push({})` 约 22.6 万个（修改前 x86_64 约 46 万）；触顶时如果连错误对象都分配不出，QuickJS 照旧抛出 `null`。

**仍未覆盖**：模块（`js_new_module_def` 等 11 处）与字节码读写（5 处）的分配没有规范化，fl_script 走不到；宿主经 `JS_EnqueueJob` 传 5 个以上参数、`JS_NewCFunctionData` 绑定 5 个以上数据时，这两处请求会超过 128 字节且随目标变化（引擎自身不会这样调用）。审计按 x86_64 / aarch64（LP64 与 Windows LLP64）、i686 Linux、i686 MSVC、armv7 的布局规则逐个调用点核对；实测覆盖 x86_64 / i686 的 MSVC 与 Linux（WSL），其余目标由编译期检查保证「规范大小 ≥ 真实大小」，计费相等依赖「请求的就是规范大小」这一点，与目标无关。

## P15 `quickjs/quickjs.c`：`JSON.parse` 的词法单元成为轮询点，长字符串字面量与空白按块即时计费

**问题**（与 P5 / P6 同类，issue #70「线程被丢弃后的降级策略」）：P5 让 JS 源码的每个词法单元成为轮询点，但 `JSON.parse` 走的是另一套词法分析器 `json_next_token()`，整次解析只在 `JSON.parse` 的调用入口算一个轮询点（垫片的调用前检查点也只在入口询问一次）。单次解析的耗时与输入长度成正比，默认 64 MiB 堆下可以喂进几千万个词法单元：`for (;;) JSON.parse(大输入)` 每轮要做完整次解析才有下一个轮询点，墙钟到期后中断延迟就是一整次解析，超出宿主的等待宽限时工作线程被丢弃。被丢弃线程累计到 `MAX_ABANDONED_WORKERS` 后进程拒绝新建会话，所以每消灭一条「单次很长、中途不询问」的路径，丢弃上限被触发的机会就少一条。

**修改**（均在 `quickjs.c`）：

| 位置 | 计费 | 方式 |
|---|---|---|
| `json_next_token()` 入口（`free_token` 之后） | 每个 JSON 词法单元调用一次 `js_poll_interrupts()`；被中断时与函数原有的 `fail:` 出口一样把 `s->token.val` 置为 `TOK_ERROR`，否则 `JS_ParseJSON()` / `json_parse_value()` 的失败出口会把已释放的词法单元再释放一次（与 P5 的 `next_token()` 同一处理） | 轮询点 |
| `json_next_token()` 的 `redo:`（词法单元之前的空白） | 自 `s->last_ptr` 起每 4096 字节按权重 1 计费一次（`js_charge_chunk`） | 即时（被中断走 `fail:`） |
| `json_parse_string()` 的逐字符解码循环 | 每 4096 个输入字节按 `JS_CHARGE_W_CHAR` 计费一次（与 P6 的转码循环相同） | 即时（被中断走原有 `fail:`，释放 `StringBuffer`） |
| `json_parse_number()` | 消耗的字符数 × `JS_CHARGE_W_ATOF`（与 P5 的 `js_atof()` 相同） | 延后（下一个词法单元即轮询点） |

**结果**：`JSON.parse` 两次询问之间的工作量不超过「一个词法单元」加一个计费块；最长的单个词法单元是超长数字（`js_atod` 本身不可分，与 P5 的 `+s` 同一上界，受堆上限约束）。中断异常沿原有的解析错误路径传播：`JSON.parse` 返回异常，`Guard::tripped` 保持触发，脚本无法 `catch` 后继续（中断异常本身不可捕获）。

**行为不变**：计费只改变中断计数器与执行步预算的消耗速度；未被中断时的解析结果、错误消息与位置都与补丁前相同（`p15_json_parse_results_unchanged`）。普通小输入每个词法单元多一次计数器自减，与 P5 的 `next_token()` 同量级。

## P16 `quickjs/quickjs.c`：以保留文件名求值的宿主代码不保留源码与行号表

**问题**：P14 让 GC 时机只取决于分配序列，但 fl_script 垫片（`dom_shim.js` + `web_shim.js`、`anim_shim.js`）本身也在这个序列里，而 QuickJS 为每个函数保留源码文本（`Function.prototype.toString` 用，`js_parse_function_decl2` 与类构造函数处 `js_strndup`；嵌套函数逐层各存一份，外层闭包存整份 33 万字节）和 pc2line 行号表（行列号差分编码，长度随换行与缩进变化），两者都按规范大小计入 `malloc_size`。于是页面经 `WeakRef` / `FinalizationRegistry` 观察到的回收时刻取决于垫片的注释、空白与排版：5cde1bf 只把 `dom_shim.js` 开头的版权注释加长了一行，`p14_gc_timing_is_deterministic` 就从 `6783,10109,…` 变成 `6784,10110,…`。那行注释位于外层闭包之内、`installDom` 之外，外层闭包装完即释放，所以并不改变装完后的常驻堆，而是在安装期间移动了最后一次自动 GC 的时刻，进而改变留给页面的 `malloc_gc_threshold`（= 上次 GC 时堆大小 × 1.5）；注释落在被长期引用的垫片函数里时，常驻堆与内存上限的触顶点也随之移动。改垫片任何注释都要改这两个测试的期望值，等于改参考答案。

**修改**：`__JS_EvalInternal` 在非直接 `eval` 且文件名等于保留名 `JS_STRIP_FILENAME`（`"<host-native>"`）时给顶层 `JSFunctionDef` 置 `strip_debug`，`js_new_function_def` 让嵌套函数继承它。带此标志的函数：

- 解析时不复制源码（两处函数体与类构造函数的 `js_strndup` 都跳过），`toString()` 走原生函数分支，给出 `function 名() {\n    [native code]\n}`（与 QuickJS 的 C 内建同一格式；Chrome 的 DOM 方法也给 `[native code]`，此前垫片函数会把整段垫片源码交给页面）；
- `compute_pc2line_info` 不生成行号表；`js_create_function` 对空表不再做零字节分配（`pc2line_buf` 保持 `NULL`）；
- `JSFunctionBytecode` 的空闲位里新增 `strip_debug`（结构体大小不变，`JS_CANON_CHECK` 照旧通过），调用栈（`build_backtrace` 与 `Error.prepareStackTrace` 的 CallSite）把这类帧按原生函数显示为 `at 名 (native)`，不再给出随垫片排版变化的行列号。

页面脚本用 rquickjs 的默认文件名 `eval_script` 求值，页面里的 `eval` / `Function` 用 `<input>`，都不受影响；文件名只能由宿主经 `EvalOptions::filename` 指定，fl_script 只对垫片使用（`runtime.rs` 的 `SHIM_FILENAME`，两处必须一致）。不改 `quickjs.h`、不改公开结构体，预生成绑定不变。

**结果**：垫片的编译与常驻都不再有随注释 / 空白变化的分配（注释不产生词法单元；局部标识符是共享 atom，88 字节以下的名字都按 128 规范字节计）。空文档会话装完垫片后的规范堆由 2 709 416 字节降到 2 215 056 字节（`js_func_size` 少了 338 429 字节源码，行号表少 14 953 字节，其余是这 961 个函数各两次分配的规范开销）。自动 GC 阈值与内存余量随之变化，`p14_*` 的期望值相应更新（x86_64 与 `--target i686-pc-windows-msvc` 相同）。回归测试 `gc_schedule_does_not_depend_on_shim_source_text` 在 DOM 垫片三处（只属外层闭包、常驻的嵌套函数开头、`installDom` 末尾）注入 6.5 万 / 78.6 万字符的注释与换行，断言 GC 探针、16 MiB 下链表的触顶长度与调用栈文本逐字不变；去掉本补丁时 GC 探针为 `3064,6374,9733`（无填充 `6787,10112,13870`）、触顶长度为 51445（无填充 51716）。

## P17 `quickjs/quickjs.c` 主框架安装结束时隔离首个轮询区间

主框架安装内建脚本有独立的执行步上限。原先归还页面额度时只恢复 Rust 的剩余步数，QuickJS 上下文仍沿用安装阶段的 `interrupt_counter`。在同一个空文档上连续求值同一段 107 次迭代的循环，仅切换宿主选项，首笔 1000 步就可能落在第 1 次或第 4 次调用。初始化的最后一个不完整区间也可能让下一段按块计费的原生工作多算一次轮询。

主框架安装成功后，宿主在执行页面脚本前重绑同一个守卫。仅当运行时空闲、仅有一个上下文且用非空回调替换已有回调时，`JS_SetInterruptHandler` 把该上下文的轮询计数器恢复到新建时的 0。第一次可轮询操作立即检查守卫，之后仍每 1000 步检查一次。安装上限、剩余页面额度、墙钟、取消与累计计费不变。首次注册和卸载均不重置计数器。子框架复用运行时，安装开销从页面扣除，不重绑回调。

`cargo test -p fl_script --test budget_boundary` 覆盖三项宿主开关的八种组合、跨多次脚本求值的累计序列和子框架安装前后的父框架进度。原有的计数排序、脚本耗尽、超时、回收与内存上限测试继续使用原断言。

## P18 `quickjs/quickjs.c` 只复用内置程序的编译结果

Rust 端只有主框架安装 DOM 与动画垫片时给 `JS_Eval` 传入保留名 `<host-prepared>`。入口要求全局非严格模式、无执行栈。页面、子框架、直接或间接 `eval`、`Function` 和模块都不走这个入口。该入口的输入仍是源码。程序只能由同一进程内本次构建的 QuickJS 自行生成，没有从宿主请求、脚本、文件、网络或共享内存接收二进制程序的路径。

- 首次编译使用短命、独立的运行时，堆上限 16 MiB，只编译源码，不执行。用 P16 的文件名，保留文件名原子和起始位置。向内置表写入完整的源码及 `JS_WriteObject` 的结果，禁用共享缓冲区和对象引用选项。保存编译期间实际检查守卫的次数。取消后不再重入宿主，编译失败不发布条目。
- 表有 14 项，覆盖 12 种 DOM 配置与两种动画配置。每项的源码和程序各有 384 KiB 上限，静态数据区最多 10.5 MiB 加固定元数据。按长度和全部源码字节比较。并发查找及发布使用 QuickJS 原有的跨平台互斥原语，发布后缓冲区不可变。锁外编译、检查守卫、读取及执行。表已满或程序较大时按同一流程临时编译和读取，页面的分配序列不变。
- 每次安装在当前窗口读取程序、分配新函数和闭包。只在内部读入时还原 P16 标志，嵌套函数同样隐藏源码和行号。保留公开读写接口和序列化格式。P14 的函数头和局部变量规范尺寸由编译器和读取器共用。冷、热路径在安装阶段执行相同次数的守卫检查，主框架仍由 P17 隔离页面预算。子框架仍在共享运行时中按源码安装。
- 低堆额度下，`Function.prototype.bind` 可能创建了对象，但后续的绑定记录分配失败。清理、标记与内存统计均须允许这个中间状态。窗口创建失败不会让后续窗口继承未完成的安装。

`fl_script` 的 `builtin_sources_only_share_with_the_same_modules` 逐一核对组合、大小及实际二进制读取次数。`prepared_programs_replay_polls_and_keep_source_private` 检查取消、计费和普通源码的隔离。并发窗口、低堆额度、P14、P16 和 `budget_boundary` 分别约束权限、资源回收、分配序列和父子框架的执行预算。

## B1 `src/bindings/`：新增 Android 与 32 位 Windows 的预生成绑定

发布包没有 Android 四个目标（`aarch64-linux-android`、`x86_64-linux-android`、`i686-linux-android`、`armv7-linux-androideabi`）与 `i686-pc-windows-msvc` 的绑定（`build.rs` 只打印「probably doesn't ship bindings」警告，随后 `src/lib.rs` 的 `include!` 编译失败）。五个文件都用本 crate 自己的 `update-bindings` 特性生成（`build.rs` 的 `bindgen()` 原样，bindgen 0.72.1——与现有文件头一致，libclang 22.1.6），换行归一为 LF 后入库：

- 生成方法：把本目录复制到仓库外，`Cargo.toml` 里把 bindgen 固定为 `=0.72.1`，设 `LIBCLANG_PATH`，`cargo build --features update-bindings --target <目标>`，构建脚本把 `OUT_DIR/bindings.rs` 写回 `src/bindings/<目标>.rs`。用同样方法重新生成 `x86_64-pc-windows-msvc.rs`，归一换行后与入库文件逐字节相同，证明流程可复现。
- Android：`BINDGEN_EXTRA_CLANG_ARGS=--sysroot=<NDK r28.2.13676358>/toolchains/llvm/prebuilt/windows-x86_64/sysroot`（路径要用 `/`，反斜杠会被 bindgen 按 shell 规则吃掉）。两个文件彼此逐字节相同。与 `x86_64-unknown-linux-gnu.rs` 相比只有匿名枚举的编号不同（`_bindgen_ty_3` / `_bindgen_ty_4` ↔ `_bindgen_ty_1` / `_bindgen_ty_2`，因为 glibc 头文件在 `quickjs.h` 之前多出两个匿名枚举）；常量值、类型宽度、结构体布局断言完全相同，rquickjs-core 也不引用这些匿名类型名。这与「现有 `aarch64` / `x86_64` / `loongarch64` 的 `-unknown-linux-gnu` / `-musl` 六个文件逐字节相同」一致：绑定只取决于 LP64 数据模型与 C ABI（AAPCS64 / SysV x86-64），与 libc 无关。仍选择提交 bindgen 的实际输出、而不是在 `build.rs` 里映射到 linux-gnu 文件：不用在构建脚本里维护目标别名，将来重新生成时也只是多两个文件。
- `i686-pc-windows-msvc`：不能复用 `i686-unknown-linux-gnu.rs`。32 位 Windows 上 `uint64_t` / `double` 在结构体里按 8 字节对齐，i386 SysV 是 4 字节，生成结果里 `JSPropertyDescriptor` 为 32 字节（Linux 28 字节）、`value` / `getter` / `setter` 偏移为 8 / 16 / 24（Linux 4 / 12 / 20），`JSMemoryUsage` 对齐 8（Linux 4）；另外 MSVC 的枚举底层类型是 `int`（`JSTypedArrayEnum` 为 `c_int`，Linux 为 `c_uint`），`size_t` 为 `c_uint`。生成时清空了 `INCLUDE`（本机的 `INCLUDE` 只指向一个无关 SDK，会让 clang 找不到 UCRT 头）。
- 验证：`cargo build -p fl_script --target {i686-pc-windows-msvc,aarch64-linux-android,x86_64-linux-android}` 通过（Android 用 NDK r28 的 `*-linux-android21-clang.cmd` 作 `CC_<target>`、`llvm-ar` 作 `AR_<target>`；只编库，不链接）；`cargo test -p fl_script --target i686-pc-windows-msvc` 在本机（64 位 Windows 直接运行 32 位测试）通过。
- 32 位 Android（`i686-linux-android`、`armv7-linux-androideabi`）：同样方法，NDK r28.2.13676358 的 sysroot，libclang 22.1.6；同一次运行重新生成的 `x86_64-linux-android.rs` 与入库文件逐字节相同。`i686-linux-android.rs` 与 `i686-unknown-linux-gnu.rs` 只差匿名枚举编号（i386 SysV：`uint64_t` / `double` 在结构体里 4 字节对齐）；`armv7-linux-androideabi.rs` 与 i686 版只差 8 处对齐 / 偏移断言（AAPCS32 下 64 位类型 8 字节对齐：`JSPropertyDescriptor` 32 字节、`value` / `getter` / `setter` 偏移 8 / 16 / 24，`JSMemoryUsage`、`JSCFunctionListEntry` 对齐 8）。验证：本机用 NDK 的 `*-linux-android24-clang` 交叉编译并链接 `fl_engine` 通过；CI 的 `determinism-android` job 每次交叉编译四个 Android 目标的引擎（只有 x86_64 在模拟器里运行）。
- 仍没有绑定的目标：`riscv64-linux-android`、iOS（`aarch64-apple-ios` 等）、`armv7-unknown-linux-gnueabihf` 等，引擎没有在这些目标上构建或测试（见 docs/conformance.md「跨平台确定性」）。

## 未处理（上游已有，与本补丁无关）

- `BigInt.asUintN(bits, x)` 对负数 `x` 返回错误结果（例如 `BigInt.asUintN(64, -1n)` 得 `-1n`，应为 `18446744073709551615n`）：短 BigInt 的快速路径和长 BigInt 的 `bits >= len * 32` 分支都直接返回原值。补丁前后行为一致。
- `js_parse_skip_parens_token()`（向前扫描括号以区分箭头函数 / 解构赋值）在 `next_token()` 失败时直接 `break`，不传播异常（上游 `XXX: should clear the exception` 注释）。P5 让 `next_token()` 成为轮询点后，这里被中断时中断异常会暂时留在 `current_exception`，随后的解析错误可能用一个可捕获的 `SyntaxError` 覆盖它。对 fl_script 不构成泄漏：中断回调一旦触发就保持触发（`Guard::tripped`），下一次询问（至多约 1 万个轮询点之后，P5 / P6 的计费会更早）再次抛出不可捕获的中断。没有改动，以免改变上游的解析回退语义。
- P5 的 `js_strict_eq2()` / `js_relational_slow()` 字符串分支按较短一方的全长计费，是上界（实际在第一个不同字符处就停止）；只影响执行步预算的消耗速度，不影响正确性与中断延迟。
