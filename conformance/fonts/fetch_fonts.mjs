#!/usr/bin/env node
// 下载 fonts.json 里锁定的字体到 files/，逐个校验 sha256；已存在且哈希对的跳过。
// 支持并发下载、停滞超时重试、跨检出缓存（FL_FONT_CACHE）与原子落盘，避免中断留下损坏文件。
// 用法：node conformance/fonts/fetch_fonts.mjs
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(join(here, 'fonts.json'), 'utf8'));
const outDir = join(here, 'files');
mkdirSync(outDir, { recursive: true });

const CONCURRENCY = 4;
const MAX_RETRIES = 3;
// 按「停滞」而非整次请求计时：CJK 字体 10–20 MB，慢链路（实测约 3 MB/分钟）整次下载会超过任何固定总时限，
// 但只要字节在持续到达就不该中止。连续 STALL_MS 没有新字节才中止；单次请求另设 MAX_MS 兜底。
const STALL_MS = 60_000;
const MAX_MS = 20 * 60_000;
const cacheDir = process.env.FL_FONT_CACHE;

/** @param {Uint8Array} bytes @returns {string} */
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** @param {number} ms @returns {Promise<void>} */
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

/** 本次请求的中止控制：总时限 MAX_MS，另由 `touch()` 重置的停滞计时器在 STALL_MS 无进展时中止。 */
function stallGuard() {
  const ctrl = new AbortController();
  const total = setTimeout(() => ctrl.abort(new Error(`超过 ${MAX_MS / 60_000} 分钟`)), MAX_MS);
  let stall;
  const touch = () => {
    clearTimeout(stall);
    stall = setTimeout(() => ctrl.abort(new Error(`${STALL_MS / 1000} 秒没有收到数据`)), STALL_MS);
  };
  const done = () => {
    clearTimeout(total);
    clearTimeout(stall);
  };
  touch();
  return { signal: ctrl.signal, touch, done };
}

/** @type {WeakMap<Response, ReturnType<typeof stallGuard>>} */
const guards = new WeakMap();

/** @param {string} url @returns {Promise<Response>} */
async function fetchStalling(url) {
  const guard = stallGuard();
  try {
    const res = await fetch(url, { signal: guard.signal });
    guard.touch();
    guards.set(res, guard);
    if (!res.ok) guard.done();
    return res;
  } catch (e) {
    guard.done();
    throw e;
  }
}

/** 逐块读取响应体，每收到一块重置停滞计时。 @param {Response} res @returns {Promise<Uint8Array>} */
async function readStalling(res) {
  const guard = /** @type {ReturnType<typeof stallGuard>} */ (guards.get(res));
  try {
    if (!res.body) throw new Error('响应没有正文');
    /** @type {Uint8Array[]} */
    const chunks = [];
    let length = 0;
    for await (const chunk of res.body) {
      guard.touch();
      chunks.push(chunk);
      length += chunk.length;
    }
    const out = new Uint8Array(length);
    let at = 0;
    for (const c of chunks) {
      out.set(c, at);
      at += c.length;
    }
    return out;
  } finally {
    guard.done();
  }
}

/**
 * 带停滞超时与指数退避重试拉取字节流。
 * @param {string} url
 * @returns {Promise<Uint8Array>}
 */
async function fetchWithRetry(url) {
  let lastError = new Error('下载失败');
  for (let attempt = 1; attempt <= MAX_RETRIES; attempt++) {
    try {
      const res = await fetchStalling(url);
      if (res.ok) {
        return await readStalling(res);
      }
      const err = new Error(`HTTP ${res.status}`);
      // 4xx（除 429 限流）属于确定性失败，不重试。
      if (res.status >= 400 && res.status < 500 && res.status !== 429) {
        throw err;
      }
      lastError = err;
    } catch (e) {
      const err = e instanceof Error ? e : new Error('网络请求异常');
      lastError = err;
      if (/^HTTP 4\d\d$/.test(err.message) && err.message !== 'HTTP 429') {
        throw err;
      }
    }
    if (attempt < MAX_RETRIES) {
      await sleep(500 * 2 ** (attempt - 1));
    }
  }
  throw lastError;
}

/**
 * @param {string} path
 * @param {string} hash
 * @returns {Buffer | undefined}
 */
function verified(path, hash) {
  try {
    const bytes = readFileSync(path);
    if (sha256(bytes) === hash) return bytes;
  } catch (e) {
    if (e.code !== 'ENOENT') console.warn('字体读取失败', path, e.message);
  }
}

/** @param {string} path @param {Uint8Array} bytes @returns {void} */
function publish(path, bytes) {
  const tmp = `${path}.${process.pid}.tmp`;
  try {
    writeFileSync(tmp, bytes);
    renameSync(tmp, path);
  } finally {
    rmSync(tmp, { force: true });
  }
}

/**
 * @param {{ file: string, path: string, sha256: string, source?: string }} f
 * @returns {Promise<{ok: boolean, message: string}>}
 */
async function ensureFont(f) {
  const dest = join(outDir, f.file);
  // 跨 checkout 只复用通过本次清单校验的内容，不信任缓存文件名或上一次运行。
  const cached = cacheDir && /^[0-9a-f]{64}$/.test(f.sha256) ? join(cacheDir, f.sha256) : null;
  try {
    const local = verified(dest, f.sha256);
    const hit = cached ? verified(cached, f.sha256) : undefined;
    const bytes = local ?? hit ?? await fetchWithRetry((f.source ?? manifest.source) + f.path);
    if (!local && !hit) {
      const got = sha256(bytes);
      if (got !== f.sha256) {
        return { ok: false, message: `✗ ${f.file}：sha256 ${got} ≠ ${f.sha256}` };
      }
    }
    if (!local) publish(dest, bytes);
    if (cached && !hit) {
      try {
        mkdirSync(dirname(cached), { recursive: true });
        publish(cached, bytes);
      } catch (e) {
        console.warn('无法写入字体缓存', cached, e.message);
      }
    }
    const source = local ? '已存在' : hit ? '本机缓存' : `${bytes.length} 字节`;
    return { ok: true, message: `✓ ${f.file}（${source}）` };
  } catch (e) {
    return { ok: false, message: `✗ ${f.file}：${e instanceof Error ? e.message : String(e)}` };
  }
}

const files = manifest.files ?? [];
/** @type {Array<{ ok: boolean, message: string }>} */
const results = new Array(files.length);
let nextIndex = 0;

const worker = async () => {
  while (true) {
    const index = nextIndex++;
    if (index >= files.length) return;
    results[index] = await ensureFont(files[index]);
  }
};

await Promise.all(Array.from({ length: Math.min(CONCURRENCY, files.length) }, worker));

let failed = false;
for (const r of results) {
  if (r.ok) console.log(r.message);
  else {
    failed = true;
    console.error(r.message);
  }
}
// 用 exitCode 让事件循环自然结束：Node 24.24.0 在参考端主机（WSL，glibc 2.43）上调用 process.exit()
// 约三分之一概率卡死在退出路径（主线程 futex 等待，无网络连接），CI 步骤因此挂满 job 超时。
process.exitCode = failed ? 1 : 0;
