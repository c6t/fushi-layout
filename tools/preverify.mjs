#!/usr/bin/env node
// 推送前本地预检：一条命令按 CI 的口径跑一遍本地能跑的检查，失败即停，最后打印汇总。
//
//   node tools/preverify.mjs [--determinism auto|always|never] [--base <ref>] [--strict-baseline]
//                            [--wsl auto|always|never] [--wsl-distro <名字>（或环境变量 FL_PREVERIFY_WSL_DISTRO）]
//                            [--pixel] [--chrome <chrome 可执行文件>] [--reference <参考答案目录>] [--jobs N]
//
// 三条并行的道（同一道内按顺序，任何一步失败立刻终止所有道）：
//   cargo 道：fmt → clippy（Windows 再加 windows-skia feature）→ cargo test → 覆盖 / ratchet 守卫
//             → release 构建 → 确定性转储（改了引擎才跑）→ Windows 像素基准（--pixel）
//   node 道：内置第三方 crate 守卫、第三方许可声明、锁定字体、全部 .mjs 语法检查、仓库内 Node 单测（不含真浏览器测试）
//   （墙钟敏感的步骤——两侧的 cargo test 与确定性转储——互斥执行，编译仍并行，避免 CPU 超额订阅触发引擎脚本墙钟上限）
//   wsl 道（仅 Windows，检测到装了 cargo 与 node 的 WSL 发行版时）：同一份工作区在 Linux 下跑 cargo test 与确定性转储，
//             最后与 Windows 的转储逐文件比对 SHA-256（不一致即红，并逐字节列出首处差异）。
//
// cargo test 的两处本机约定：
// - 子进程的工作目录显式设为去掉 `\\?\` 前缀的仓库根。Git Bash 下直接跑 cargo 时，cargo 可能看到 verbatim 路径，
//   `env!("CARGO_MANIFEST_DIR")` 被烤成 `\\?\D:\...`，fl_conformance 用 `..` 拼的语料路径全部解析失败（假红）。
//   旧的测试二进制已经烤进了错误路径时，先 `cargo clean -p fl_conformance`。
// - fl_script 有墙钟上限测试（死循环中断、配额、回溯选择器等），debug 构建在本机负载下会超时抖动，
//   所以 fl_script 整个 crate 用 --release 跑，其余 crate 与 CI 一样用 debug。
//
// 确定性转储（crates/fl_engine/scripts/determinism_dump.mjs）：auto 模式下只在相对 --base（默认 origin/main）
// 的改动触及 crates/、third_party/、Cargo.*、conformance/{corpus,fonts,matrix.toml} 时运行。转储后与 main 最新一次
// CI 上传的同平台摘要（artifact determinism-hash-<平台>，经 gh 下载）比较：差异只是提示「本改动改变了哪些输出」，
// 加 --strict-baseline 才判红；与 WSL 的跨平台比对始终判红。
//
// 外部命令一律经 conformance/reference/proc.mjs 的 resolveExecutable 解析成绝对路径再启动，不交给 spawn 按 PATH 查找。
//
// 退出码：0 全部通过，1 有步骤失败，2 参数或环境错误。各步日志在 target/preverify/logs/。
import { spawn, spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, isAbsolute, join, resolve, win32 } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../conformance/reference/proc.mjs';

const isWin = process.platform === 'win32';
/** 去掉 Windows verbatim 前缀，避免 cargo 把 `\\?\` 路径烤进 CARGO_MANIFEST_DIR。 @param {string} p @returns {string} */
const plainPath = (p) => (isWin ? p.replace(/^\\\\\?\\(UNC\\)?/, (_m, unc) => (unc ? '\\\\' : '')) : p);
const repo = plainPath(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const outRoot = join(repo, 'target', 'preverify');
const logDir = join(outRoot, 'logs');
const dumpScript = join(repo, 'crates/fl_engine/scripts/determinism_dump.mjs');
const ENGINE_PATHS = /^(crates\/|third_party\/|Cargo\.(toml|lock)$|conformance\/(corpus\/|fonts\/|matrix\.toml$))/;
const NETWORK_ERROR = /(tls|ssl|handshake|timed? ?out|connection (reset|refused|closed)|could not resolve|network|ECONNRESET|ETIMEDOUT|EAI_AGAIN|failed to download|spurious)/i;
const MODES = new Set(['auto', 'always', 'never']);

/**
 * @typedef {{ determinism: 'auto'|'always'|'never', base: string, strictBaseline: boolean, wsl: 'auto'|'always'|'never',
 *   wslDistro: string|null, pixel: boolean, chrome: string|null, reference: string|null, jobs: number }} Options
 * @typedef {{ name: string, lane: string, result: 'ok'|'FAIL'|'skip'|'aborted', seconds: number, note?: string }} StepRecord
 * @typedef {(cmd: string, args: string[], o?: { cwd?: string, env?: NodeJS.ProcessEnv }) => Promise<number>} Runner
 * @typedef {{ log: import('node:fs').WriteStream, logFile: string, run: Runner }} StepContext
 * @typedef {number | { code: number, note?: string }} StepResult
 * @typedef {{ promise: Promise<void>, settle: (ok: boolean) => void }} Gate
 */

/** @type {Map<string, string>} */
const resolved = new Map();
/** 命令名解析为绝对路径（结果缓存）；已是绝对路径的原样返回。 @param {string} cmd @returns {string} */
function bin(cmd) {
  if (isAbsolute(cmd)) return cmd;
  let p = resolved.get(cmd);
  if (!p) {
    p = resolveExecutable(cmd);
    resolved.set(cmd, p);
  }
  return p;
}

/** @param {string} msg @returns {never} */
function usageError(msg) {
  console.error(msg);
  console.error('用法见 tools/preverify.mjs 文件头注释');
  process.exit(2);
}

/** 带值的参数：取下一个值写进选项。 @type {Record<string, (opt: Options, value: string) => void>} */
const VALUE_FLAGS = {
  '--determinism': (opt, v) => { opt.determinism = /** @type {Options['determinism']} */ (v); },
  '--base': (opt, v) => { opt.base = v; },
  '--wsl': (opt, v) => { opt.wsl = /** @type {Options['wsl']} */ (v); },
  '--wsl-distro': (opt, v) => { opt.wslDistro = v; },
  '--chrome': (opt, v) => { opt.chrome = resolve(v); },
  '--reference': (opt, v) => { opt.reference = resolve(v); },
  '--jobs': (opt, v) => { opt.jobs = Number(v); },
};
/** 开关参数。 @type {Record<string, (opt: Options) => void>} */
const SWITCH_FLAGS = {
  '--strict-baseline': (opt) => { opt.strictBaseline = true; },
  '--pixel': (opt) => { opt.pixel = true; },
};

/** @param {string[]} argv @returns {Options} */
function parseArgs(argv) {
  /** @type {Options} */
  const opt = { determinism: 'auto', base: 'origin/main', strictBaseline: false, wsl: 'auto', wslDistro: process.env.FL_PREVERIFY_WSL_DISTRO || null,
    pixel: false, chrome: process.env.CHROME || null, reference: null, jobs: availableParallelism() };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '-h' || a === '--help') usageError('');
    if (SWITCH_FLAGS[a]) SWITCH_FLAGS[a](opt);
    else if (VALUE_FLAGS[a]) VALUE_FLAGS[a](opt, argv[++i] ?? usageError(`${a} 缺参数`));
    else usageError(`未知参数 ${a}`);
  }
  if (!MODES.has(opt.determinism) || !MODES.has(opt.wsl)) usageError('--determinism / --wsl 只能是 auto|always|never');
  if (!Number.isSafeInteger(opt.jobs) || opt.jobs < 1) usageError('--jobs 必须是正整数');
  if (opt.pixel && !isWin) usageError('--pixel 只在 Windows 上可用（windows-skia 绘制端）');
  return opt;
}

/** CI 用的平台名（与 ci.yml determinism 矩阵的 name 一致）。 @returns {string} */
function platformName() {
  const os = { win32: 'windows', linux: 'linux', darwin: 'macos' }[/** @type {string} */ (process.platform)] ?? process.platform;
  const arch = { x64: 'x86_64', ia32: 'i686', arm64: os === 'macos' ? 'arm64' : 'aarch64' }[/** @type {string} */ (process.arch)] ?? process.arch;
  return `${os}-${arch}`;
}

// ---------------------------------------------------------------- 步骤执行与失败即停

/** @type {StepRecord[]} */
const records = [];
/** @type {Set<import('node:child_process').ChildProcess>} */
const running = new Set();
/** @type {string[]} */
const notes = [];
let aborted = false;
let stepSeq = 0;

class StepFailed extends Error {}

/**
 * 墙钟敏感的阶段串行执行：引擎词典脚本有墙钟上限（fl_engine 的 scripted 测试、确定性转储里的 script-clock 用例），
 * fl_script 有墙钟测试；与另一道的重负载同时跑时会被 CPU 超额订阅拖过上限。编译（--no-run）不持锁，仍并行。
 */
let timingLock = Promise.resolve();
/**
 * @template T @param {() => Promise<T>} fn @returns {Promise<T>}
 */
function withTimingLock(fn) {
  const result = timingLock.then(fn);
  timingLock = result.then(() => {}, () => {});
  return result;
}

/** 一次性的放行信号：settle(true) 放行，settle(false) 以 StepFailed 拒绝；重复调用无效果。 @param {string} name @returns {Gate} */
function gate(name) {
  /** @type {(ok: boolean) => void} */
  let settle = () => {};
  const promise = new Promise((ok, no) => { settle = (good) => (good ? ok() : no(new StepFailed(name))); });
  promise.catch(() => {});
  return { promise, settle: (good) => settle(good) };
}

/** 杀掉所有在跑的子进程（Windows 上连同子进程树）。 @returns {void} */
function abortAll() {
  aborted = true;
  for (const child of running) {
    if (child.pid === undefined) continue;
    if (isWin) spawnSync(bin('taskkill'), ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    else child.kill('SIGTERM');
  }
}

/** @param {string} s @returns {string} */
const slug = (s) => s.replace(/[^\w.-]+/g, '_').slice(0, 60);

/**
 * 跟踪一个子进程到结束，stderr（及可选的 stdout）写进日志；返回退出码。
 * @param {import('node:child_process').ChildProcess} p @param {import('node:fs').WriteStream} log @param {boolean} stdoutToLog
 * @returns {Promise<number>}
 */
function track(p, log, stdoutToLog) {
  return new Promise((ok) => {
    running.add(p);
    p.stderr?.pipe(log, { end: false });
    if (stdoutToLog) p.stdout?.pipe(log, { end: false });
    p.on('error', (e) => log.write(`启动失败：${e.message}\n`));
    p.on('close', (code) => { running.delete(p); ok(code ?? 1); });
  });
}

/**
 * 启动一个子进程，输出写进日志文件；返回退出码。
 * @param {string} cmd @param {string[]} args
 * @param {{ cwd?: string, env?: NodeJS.ProcessEnv, log: import('node:fs').WriteStream }} o
 * @returns {Promise<number>}
 */
function exec(cmd, args, o) {
  const exe = bin(cmd);
  o.log.write(`$ ${exe} ${args.join(' ')}\n`);
  return track(spawn(exe, args, { cwd: o.cwd ?? repo, env: o.env ?? process.env, windowsHide: true }), o.log, true);
}

/**
 * 把第一个进程的 stdout 接到第二个进程的 stdin；两者的 stderr 写进日志。返回第一个非零退出码。
 * @param {import('node:fs').WriteStream} log @param {[string, string[]]} from @param {[string, string[]]} to
 * @returns {Promise<number>}
 */
function pipeInto(log, [c1, a1], [c2, a2]) {
  const [e1, e2] = [bin(c1), bin(c2)];
  log.write(`$ ${e1} ${a1.join(' ')} | ${e2} ${a2.join(' ')}\n`);
  const p1 = spawn(e1, a1, { cwd: repo, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  const p2 = spawn(e2, a2, { cwd: repo, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
  p1.stdout.pipe(/** @type {import('node:stream').Writable} */ (p2.stdin));
  return Promise.all([track(p1, log, false), track(p2, log, true)]).then(([a, b]) => a || b);
}

/** 终端显示宽度：CJK 与全角字符占两列。 @param {string} s @returns {number} */
const displayWidth = (s) => [...s].reduce((n, c) => n + (/[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/.test(c) ? 2 : 1), 0);

/** @param {string} file @param {number} n @returns {string} */
function tail(file, n) {
  try { return readFileSync(file, 'utf8').split(/\r?\n/).slice(-n).join('\n'); } catch { return ''; }
}

/**
 * 跑一次步骤主体，返回退出码与备注；主体抛错按失败处理。
 * @param {(ctx: StepContext) => Promise<StepResult>} body @param {string} logFile @param {boolean} append
 * @returns {Promise<{ code: number, note?: string }>}
 */
async function attempt(body, logFile, append) {
  const log = createWriteStream(logFile, { flags: append ? 'a' : 'w' });
  /** @type {{ code: number, note?: string }} */
  let result;
  try {
    const r = await body({ log, logFile, run: (cmd, args, ro = {}) => exec(cmd, args, { ...ro, log }) });
    result = typeof r === 'number' ? { code: r } : r;
  } catch (e) {
    log.write(`\n${e instanceof Error ? e.stack : String(e)}\n`);
    result = { code: 1 };
  }
  await new Promise((r) => log.end(r));
  return result;
}

/**
 * 按重试次数反复执行；只有日志里像网络抖动（TLS、超时、下载失败）的失败才重试。
 * @param {string} lane @param {string} name @param {(ctx: StepContext) => Promise<StepResult>} body @param {string} logFile @param {number} retries
 * @returns {Promise<{ code: number, note?: string }>}
 */
async function attemptWithRetries(lane, name, body, logFile, retries) {
  // 重试必须等上一次结束、看过它的日志才决定，天然串行，所以写成递归而不是并行：
  // 第 n 次失败且像网络抖动、还有重试次数时才进行第 n + 1 次。
  /** @param {number} n 已重试次数 @param {boolean} append @returns {Promise<{ code: number, note?: string }>} */
  const run = async (n, append) => {
    const result = await attempt(body, logFile, append);
    if (result.code === 0 || aborted || n >= retries || !NETWORK_ERROR.test(tail(logFile, 80))) return result;
    console.log(`[${lane}] ↻ ${name}：疑似网络抖动，第 ${n + 1} 次重试`);
    return run(n + 1, true);
  };
  return run(0, false);
}

/**
 * 记录步骤结论；失败时打印日志末尾并终止所有道。
 * @param {StepRecord} rec @param {string} logFile @returns {void}
 */
function conclude(rec, logFile) {
  records.push(rec);
  const { lane, name, seconds, note } = rec;
  if (rec.result === 'aborted') throw new StepFailed(name);
  if (rec.result === 'FAIL') {
    console.log(`[${lane}] ✗ ${name}（${seconds.toFixed(1)} s，日志 ${logFile}）\n----- 日志末尾 -----\n${tail(logFile, 60)}\n--------------------`);
    abortAll();
    throw new StepFailed(name);
  }
  console.log(`[${lane}] ✓ ${name}（${seconds.toFixed(1)} s）${note ? ' — ' + note : ''}`);
}

/**
 * 运行一个步骤。body 返回 0 视为通过；返回非 0 或抛错视为失败，终止所有道。
 * @param {string} lane @param {string} name @param {(ctx: StepContext) => Promise<StepResult>} body
 * @param {{ retries?: number }} [o]
 * @returns {Promise<void>}
 */
async function step(lane, name, body, o = {}) {
  if (aborted) return conclude({ name, lane, result: 'aborted', seconds: 0 }, '');
  const logFile = join(logDir, `${String(++stepSeq).padStart(2, '0')}-${slug(name)}.log`);
  const started = Date.now();
  console.log(`[${lane}] ▶ ${name}`);
  const { code, note } = await attemptWithRetries(lane, name, body, logFile, o.retries ?? 0);
  const seconds = (Date.now() - started) / 1000;
  /** @type {StepRecord['result']} */
  let result = 'ok';
  if (code !== 0) result = aborted ? 'aborted' : 'FAIL';
  return conclude({ name, lane, result, seconds, note }, logFile);
}

/** @param {string} lane @param {string} name @param {string} why @returns {void} */
function skip(lane, name, why) {
  records.push({ name, lane, result: 'skip', seconds: 0, note: why });
  console.log(`[${lane}] – ${name}：跳过（${why}）`);
}

/** @param {string[]} args @returns {string} */
function git(args) {
  const r = spawnSync(bin('git'), args, { cwd: repo, encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')} 失败：${r.stderr}`);
  return r.stdout;
}

/** 以 NUL 分隔读取 git 输出的路径（不受 core.quotepath 对非 ASCII 路径加引号转义的影响）。 @param {string[]} args @returns {string[]} */
function gitList(args) {
  return git([...args, '-z']).split('\0').filter(Boolean);
}

/** @param {string} base @returns {string} 分叉点；取不到时为空串 */
function mergeBaseOf(base) {
  try { return git(['merge-base', base, 'HEAD']).trim(); } catch { return ''; }
}

/** 不带 FL_GLYPH_METRICS 的环境（determinism_dump 要求清除，否则改变默认后端组的含义）。 @returns {NodeJS.ProcessEnv} */
function cleanEnv() {
  const env = { ...process.env };
  delete env.FL_GLYPH_METRICS;
  return env;
}

// ---------------------------------------------------------------- 改动判定与 main 基线

/** @param {Options} opt @returns {{ run: boolean, why: string }} */
function engineChanged(opt) {
  if (opt.determinism === 'always') return { run: true, why: '--determinism always' };
  if (opt.determinism === 'never') return { run: false, why: '--determinism never' };
  const base = mergeBaseOf(opt.base);
  if (!base) return { run: true, why: `找不到 ${opt.base}，按改了引擎处理` };
  const files = [...gitList(['diff', '--name-only', base]), ...gitList(['ls-files', '-o', '--exclude-standard'])];
  const hit = files.filter((f) => ENGINE_PATHS.test(f));
  return hit.length
    ? { run: true, why: `相对 ${opt.base} 改了 ${hit.length} 个引擎相关文件（如 ${hit[0]}）` }
    : { run: false, why: `相对 ${opt.base} 没有改引擎相关文件` };
}

/** 从 git remote 推出可能存放 main CI 产物的 GitHub 仓库（FL_PREVERIFY_BASELINE_REPOS 可覆盖，逗号分隔）。 @returns {string[]} */
function baselineRepos() {
  if (process.env.FL_PREVERIFY_BASELINE_REPOS) return process.env.FL_PREVERIFY_BASELINE_REPOS.split(',').map((s) => s.trim()).filter(Boolean);
  const repos = new Set();
  for (const line of git(['remote', '-v']).split('\n')) {
    const m = /github\.com[:/]([\w.-]+\/[\w.-]+?)(\.git)?\s/.exec(line);
    if (m) repos.add(m[1]);
  }
  return [...repos];
}

/**
 * @typedef {{ repo: string, runId: number, sha: string, created: string }} Candidate
 * 候选 a 是否优于 b：正好是分叉点的优先，同类里取最新的。
 * @param {Candidate} a @param {Candidate | null} b @param {string} mergeBase @returns {boolean}
 */
function betterBaseline(a, b, mergeBase) {
  if (!b) return true;
  const aExact = Boolean(mergeBase) && a.sha === mergeBase;
  const bExact = Boolean(mergeBase) && b.sha === mergeBase;
  if (aExact !== bExact) return aExact;
  return a.created > b.created;
}

/**
 * 在各仓库的 main 上找 determinism-hash-<平台> 产物，返回最合适的一个。
 * @param {string} name @param {string} mergeBase @param {import('node:fs').WriteStream} log @returns {Candidate | null}
 */
function findBaseline(name, mergeBase, log) {
  /** @type {Candidate | null} */
  let best = null;
  for (const r of baselineRepos()) {
    const q = spawnSync(bin('gh'), ['api', `repos/${r}/actions/artifacts?name=${name}&per_page=50`], { cwd: repo, encoding: 'utf8' });
    if (q.status !== 0) { log.write(`${r}: ${q.error?.message ?? q.stderr}\n`); continue; }
    const artifacts = (JSON.parse(q.stdout).artifacts ?? []).filter((/** @type {any} */ a) => !a.expired && a.workflow_run?.head_branch === 'main');
    for (const a of artifacts) {
      const c = { repo: r, runId: a.workflow_run.id, sha: a.workflow_run.head_sha, created: a.created_at };
      if (betterBaseline(c, best, mergeBase)) best = c;
    }
  }
  return best;
}

/**
 * 下载选中的基线摘要，返回摘要文件路径。
 * @param {string} platform @param {Runner} run @param {import('node:fs').WriteStream} log @param {string} mergeBase
 * @returns {Promise<{ file: string, repo: string, sha: string } | null>}
 */
async function fetchBaseline(platform, run, log, mergeBase) {
  const name = `determinism-hash-${platform}`;
  const best = findBaseline(name, mergeBase, log);
  if (!best) return null;
  const dir = join(outRoot, 'baseline', platform);
  rmSync(dir, { recursive: true, force: true });
  if (await run('gh', ['run', 'download', String(best.runId), '-R', best.repo, '-n', name, '-D', dir]) !== 0) return null;
  const file = join(dir, `${platform}.json`);
  return existsSync(file) ? { file, repo: best.repo, sha: best.sha } : null;
}

/**
 * 与 main CI 摘要比对的步骤主体。
 * @param {Options} opt @param {string} platform @param {StepContext} ctx @returns {Promise<StepResult>}
 */
async function compareWithBaseline(opt, platform, { run, log }) {
  const gh = spawnSync(bin('gh'), ['auth', 'status'], { encoding: 'utf8' });
  if (gh.status !== 0) return { code: 0, note: '未登录 gh，跳过基线比对' };
  const mergeBase = mergeBaseOf(opt.base);
  const base = await fetchBaseline(platform, run, log, mergeBase);
  if (!base) return { code: 0, note: `没找到 main 上的 determinism-hash-${platform} 产物（仓库：${baselineRepos().join(', ')}）` };
  const differing = join(outRoot, 'baseline', `${platform}.differing.txt`);
  const code = await run(process.execPath, [dumpScript, 'compare-manifests', base.file, join(outRoot, 'determinism', `${platform}.json`)],
    { env: { ...cleanEnv(), FL_DIFFERING: differing } });
  const drift = mergeBase && mergeBase !== base.sha ? `（你的分叉点是 ${mergeBase.slice(0, 8)}，差异可能来自 main 的后续提交）` : '';
  const where = `${base.repo}@${base.sha.slice(0, 8)}${drift}`;
  if (code === 0) return { code: 0, note: `与 ${where} 逐文件一致` };
  const msg = `与 ${where} 有输出不同（清单 ${differing}）`;
  if (opt.strictBaseline) return { code: 1, note: msg };
  notes.push(`确定性：本改动改变了引擎输出——${msg}。若是有意为之可以忽略；--strict-baseline 会把它判红。`);
  return { code: 0, note: '有差异（提示，见汇总）' };
}

/**
 * 像素基准的步骤主体：退出码 1 是「有用例未过对照」，仓库目前并非全绿，只作报告；2 是工具或前置条件错误。
 * @param {Options} opt @param {StepContext} ctx @returns {Promise<StepResult>}
 */
async function pixelBench(opt, { run, logFile }) {
  const args = [join(repo, 'crates/fl_engine/scripts/conformance.mjs'), '--painter', 'windows-skia', '--glyph-metrics', 'directwrite',
    '--output-dir', join(outRoot, 'pixel'), '--jobs', String(Math.max(1, Math.floor(opt.jobs / 4)))];
  if (opt.reference) args.push('--skip-extract', '--reference', opt.reference);
  // 复用参考时仍要让引擎读取相同 Chrome 的 hyphen-data（例如俄语断字）。
  if (opt.chrome) args.push('--chrome', opt.chrome);
  const code = await run(process.execPath, args, { env: { ...process.env, FL_GLYPH_METRICS: 'directwrite' } });
  if (code === 0) return { code: 0, note: '全部通过' };
  if (code !== 1) return code;
  const summary = tail(logFile, 6).split('\n').findLast(Boolean) ?? '';
  notes.push(`像素基准：有对照未过，报告在 ${join(outRoot, 'pixel')}。${summary}`);
  return { code: 0, note: '有对照未过（见汇总）' };
}

// ---------------------------------------------------------------- 各道

/** @param {Options} opt @param {Gate} debugDone debug 构建与测试结束（之后 cargo 道只写 release 目录） */
async function cargoChecks(opt, debugDone) {
  const L = 'cargo';
  await step(L, 'cargo fmt --check', ({ run }) => run('cargo', ['fmt', '--check']));
  await step(L, 'clippy --all-targets -D warnings', ({ run }) => run('cargo', ['clippy', '--locked', '--all-targets', '--', '-D', 'warnings']), { retries: 2 });
  if (isWin) {
    await step(L, 'clippy（windows-skia）', ({ run }) =>
      run('cargo', ['clippy', '--locked', '--all-targets', '--features', 'fl_engine/windows-skia', '--', '-D', 'warnings']), { retries: 2 });
  } else skip(L, 'clippy（windows-skia）', '仅 Windows');
  await step(L, 'cargo test --locked（除 fl_script，debug）', async ({ run }) =>
    (await run('cargo', ['test', '--locked', '--workspace', '--exclude', 'fl_script', '--no-run'])) ||
    withTimingLock(() => run('cargo', ['test', '--locked', '--workspace', '--exclude', 'fl_script'])));
  await step(L, 'cargo test --locked --release -p fl_script（墙钟测试）', async ({ run }) =>
    (await run('cargo', ['test', '--locked', '--release', '-p', 'fl_script', '--no-run'])) ||
    withTimingLock(() => run('cargo', ['test', '--locked', '--release', '-p', 'fl_script'])));
  await step(L, '覆盖守卫、ratchet 自检与 G7 清单校验', async ({ run }) =>
    (await run('cargo', ['run', '-q', '--locked', '-p', 'fl_conformance', '--', 'coverage', 'conformance'])) ||
    (await run('cargo', ['run', '-q', '--locked', '-p', 'fl_conformance', '--', 'ratchet', 'check', 'conformance/ratchet.json', 'conformance/ratchet.json'])) ||
    run('cargo', ['run', '-q', '--locked', '-p', 'fl_conformance', '--', 'critical', 'validate', 'conformance/critical_regressions.toml', '--conformance', 'conformance', '--repo', '.']))
    .finally(() => debugDone.settle(!aborted));
}

/** @param {Options} opt @param {Promise<void>} fontsReady */
async function determinismSteps(opt, fontsReady) {
  const L = 'cargo';
  const platform = platformName();
  await step(L, 'release 构建 fl_engine + fl_conformance', ({ run }) =>
    run('cargo', ['build', '--locked', '--release', '-p', 'fl_engine', '-p', 'fl_conformance']));
  await fontsReady;
  const out = join(outRoot, 'determinism', platform);
  await step(L, `确定性转储（${platform}）`, ({ run }) => withTimingLock(async () => {
    const env = cleanEnv();
    return (await run(process.execPath, [dumpScript, 'dump', '--out', out, '--jobs', String(opt.jobs)], { env })) ||
      run(process.execPath, [dumpScript, 'manifest', out, join(outRoot, 'determinism', `${platform}.json`)], { env });
  }));
  await step(L, `与 main 最新 CI 摘要比对（${platform}）`, (ctx) => compareWithBaseline(opt, platform, ctx), { retries: 2 });
}

/** @param {Options} opt @param {Promise<void>} fontsReady */
async function pixelSteps(opt, fontsReady) {
  const L = 'cargo';
  await fontsReady;
  await step(L, 'Windows 原生绘制与字体轴测试（windows-skia）', ({ run }) =>
    run('cargo', ['test', '--locked', '--release', '-p', 'fl_engine', '--features', 'windows-skia', '--lib', '--bin', 'fl-engine']), { retries: 2 });
  await step(L, 'Windows 原生绘制锁定字体测试', ({ run }) =>
    run('cargo', ['test', '--locked', '--release', '-p', 'fl_engine', '--features', 'windows-skia', '--lib', 'skia_painter::tests::', '--', '--ignored']), { retries: 2 });
  if (opt.chrome || opt.reference) await step(L, '像素基准（windows-skia，FL_GLYPH_METRICS=directwrite）', (ctx) => pixelBench(opt, ctx));
  else skip(L, '像素基准', '未给 --chrome / --reference（或 CHROME 环境变量），只跑了绘制端测试');
}

/** @param {Options} opt @param {{ run: boolean, why: string }} det @param {Promise<void>} fontsReady @param {Gate} debugDone */
async function cargoLane(opt, det, fontsReady, debugDone) {
  await cargoChecks(opt, debugDone);
  if (det.run) await determinismSteps(opt, fontsReady);
  else skip('cargo', '确定性转储', det.why);
  if (opt.pixel) await pixelSteps(opt, fontsReady);
}

/**
 * 以有限并发对每个文件跑 node --check，返回失败个数。
 * @param {string[]} files @param {number} width @param {Runner} run @returns {Promise<number>}
 */
async function checkSyntax(files, width, run) {
  const queue = [...files];
  let failed = 0;
  /** @returns {Promise<void>} */
  const worker = async () => {
    const f = queue.shift();
    if (f === undefined || aborted) return;
    if (await run(process.execPath, ['--check', f])) failed++;
    return worker();
  };
  await Promise.all(Array.from({ length: width }, worker));
  return failed;
}

/** @param {Options} opt @param {Gate} fonts @param {Promise<void>} debugDone */
async function nodeLane(opt, fonts, debugDone) {
  const L = 'node';
  try {
    await step(L, '锁定字体（fetch_fonts）', ({ run }) => run(process.execPath, [join(repo, 'conformance/fonts/fetch_fonts.mjs')]), { retries: 2 });
    fonts.settle(true);
  } catch (e) { fonts.settle(false); throw e; }
  await step(L, '内置第三方 crate 守卫（check_vendor）', async ({ run }) =>
    (await run('cargo', ['fetch', '--locked'])) ||
    (await run(process.execPath, ['--test', join(repo, 'third_party/check_vendor.test.mjs')])) ||
    run(process.execPath, [join(repo, 'third_party/check_vendor.mjs')]), { retries: 2 });
  await step(L, '第三方许可声明（third_party_notices --check）', ({ run }) =>
    run(process.execPath, [join(repo, 'tools/third_party_notices.mjs'), '--check']));
  const mjs = gitList(['ls-files', '*.mjs']);
  await step(L, `.mjs 语法检查（${mjs.length} 个）`, async ({ run }) => ((await checkSyntax(mjs, Math.min(8, opt.jobs), run)) ? 1 : 0));
  // 真浏览器测试（*.browser.test.mjs）需要锁定版本的 Chrome / WebKit 宿主，留给 CI 的 reference / webkit-host job。
  const tests = gitList(['ls-files', '*.test.mjs']).filter((f) => !f.endsWith('.browser.test.mjs'));
  // 有的单测会自己 cargo build 出 debug 版 fl-conformance（compare_refs）；与 cargo 道的 debug 测试共用 target 时，
  // Windows 上正在运行的 exe 无法被覆盖。等 cargo 道的 debug 阶段结束再跑。
  await debugDone;
  await step(L, `Node 单测（${tests.length} 个文件，不含真浏览器测试）`, ({ run }) =>
    run(process.execPath, ['--test', `--test-concurrency=${Math.max(1, Math.floor(opt.jobs / 2))}`, ...tests], { env: cleanEnv() }));
}

/** @param {string[]} args @returns {import('node:child_process').SpawnSyncReturns<string>} */
const wslSync = (args) => spawnSync(bin('wsl'), args, { encoding: 'utf8', env: { ...process.env, WSL_UTF8: '1' }, windowsHide: true });

/** 选一个装了 cargo 与 node 的 WSL 发行版。 @param {Options} opt @returns {string|null} */
function pickWslDistro(opt) {
  if (!isWin || opt.wsl === 'never') return null;
  const listed = wslSync(['-l', '-q']);
  if (listed.status !== 0) return null;
  const names = opt.wslDistro ? [opt.wslDistro]
    : listed.stdout.replaceAll('\0', '').split(/\r?\n/).map((s) => s.trim()).filter((s) => s && !s.startsWith('docker-desktop'));
  return names.find((d) => {
    const r = wslSync(['-d', d, '--exec', 'bash', '-lc', 'command -v cargo >/dev/null && command -v node >/dev/null && echo fl-ok']);
    return r.status === 0 && r.stdout.includes('fl-ok');
  }) ?? null;
}

/**
 * 同步工作区到 WSL：已跟踪 + 未忽略的未跟踪文件（工作区里已删除的除外），再加不入库的锁定字体。
 * 在 Windows 侧用系统 bsdtar 打包、经管道在 WSL 里解包，比在 WSL 里经 9p 逐个读 /mnt 下的文件快得多；
 * tar 保留 mtime，cargo 不会因同步而整体重编。
 * @param {string} distro @param {string} work @param {import('node:fs').WriteStream} log @returns {Promise<number>}
 */
function syncToWsl(distro, work, log) {
  const listFile = join(outRoot, 'wsl-files.txt');
  const files = gitList(['ls-files', '-co', '--exclude-standard']).filter((f) => existsSync(join(repo, f)));
  const fontDir = join(repo, 'conformance/fonts/files');
  if (existsSync(fontDir)) for (const f of readdirSync(fontDir)) files.push(`conformance/fonts/files/${f}`);
  writeFileSync(listFile, files.join('\0') + '\0');
  const tar = join(process.env.SystemRoot ?? String.raw`C:\Windows`, 'System32', 'tar.exe');
  return pipeInto(log, [tar, ['--null', '-cf', '-', '-T', listFile]],
    ['wsl', ['-d', distro, '--exec', 'bash', '-c', 'set -euo pipefail; mkdir -p "$1"; rm -rf "$1/src"; mkdir -p "$1/src"; tar -C "$1/src" -xf -', 'sync', work]]);
}

/** @param {Options} opt @param {{ run: boolean, why: string }} det @param {string} distro @param {Promise<void>} fontsReady */
async function wslLane(opt, det, distro, fontsReady) {
  const L = 'wsl';
  const home = wslSync(['-d', distro, '--exec', 'bash', '-lc', 'printf %s "$HOME"']).stdout.trim();
  const work = `${home}/.cache/fl-preverify`;
  /** 在 WSL 里跑一段 bash；$1 起是参数。 @param {Runner} run @param {string} script @param {string[]} [args] */
  const sh = (run, script, args = []) => run('wsl', ['-d', distro, '--cd', home, '--exec', 'bash', '-lc',
    `set -euo pipefail; export CARGO_TARGET_DIR="${work}/target"; cd "${work}/src"; ${script}`, 'fl-preverify', ...args],
  { env: { ...process.env, WSL_UTF8: '1' } });

  await fontsReady;
  await step(L, `同步工作区到 WSL（${distro}:${work}/src）`, ({ log }) => syncToWsl(distro, work, log));
  await step(L, 'Linux cargo test --locked（除 fl_script，debug）', async ({ run }) =>
    (await sh(run, 'cargo test --locked --workspace --exclude fl_script --no-run')) ||
    withTimingLock(() => sh(run, 'cargo test --locked --workspace --exclude fl_script')));
  await step(L, 'Linux cargo test --locked --release -p fl_script', async ({ run }) =>
    (await sh(run, 'cargo test --locked --release -p fl_script --no-run')) ||
    withTimingLock(() => sh(run, 'cargo test --locked --release -p fl_script')));
  if (!det.run) return skip(L, 'Linux 确定性转储', det.why);
  await step(L, 'Linux release 构建 fl_engine + fl_conformance', ({ run }) => sh(run, 'cargo build --locked --release -p fl_engine -p fl_conformance'));
  const manifestWsl = wslSync(['-d', distro, '--exec', 'wslpath', '-a', join(outRoot, 'determinism')]).stdout.trim() + '/linux-x86_64.json';
  await step(L, '确定性转储（linux-x86_64，WSL）', ({ run }) => withTimingLock(() => sh(run,
    'unset FL_GLYPH_METRICS; node crates/fl_engine/scripts/determinism_dump.mjs dump --out "$1" --jobs "$(nproc)" && node crates/fl_engine/scripts/determinism_dump.mjs manifest "$1" "$2"',
    [`${work}/determinism`, manifestWsl])));
  return {
    manifest: join(outRoot, 'determinism', 'linux-x86_64.json'),
    // \\wsl.localhost\<发行版>\home\...\determinism
    fullDir: [String.raw`\\wsl.localhost`, distro + work.replaceAll('/', win32.sep), 'determinism'].join(win32.sep),
  };
}

// ---------------------------------------------------------------- 主流程

/** @param {string | null} distro @returns {string} */
function wslLabel(distro) {
  if (distro) return `使用 ${distro}`;
  return isWin ? '未检测到可用发行版，跳过' : '非 Windows，跳过';
}

/** @param {string} platform @param {{ run: boolean, why: string }} det @param {string | null} distro @returns {void} */
function printHeader(platform, det, distro) {
  console.log(`preverify：${repo}（${platform}）`);
  console.log(`  确定性转储：${det.run ? '运行' : '跳过'}（${det.why}）`);
  console.log(`  WSL：${wslLabel(distro)}`);
  console.log(`  日志：${logDir}\n`);
}

/**
 * 两侧转储都完成后做跨平台比对：先比摘要，不一致时逐字节比较全量产物，列出首处差异（WSL 侧经 \\wsl.localhost 读取）。
 * @param {string} platform @param {{ manifest: string, fullDir: string }} wsl @returns {Promise<void>}
 */
async function crossCompare(platform, wsl) {
  await step('compare', `跨平台逐字节比对（${platform} vs linux-x86_64）`, async ({ run }) => {
    const code = await run(process.execPath, [dumpScript, 'compare-manifests', join(outRoot, 'determinism', `${platform}.json`), wsl.manifest]);
    if (code !== 0) await run(process.execPath, [dumpScript, 'compare', join(outRoot, 'determinism', platform), wsl.fullDir]);
    return code;
  }).catch(() => {});
}

/** @param {number} total 秒 @returns {boolean} 是否失败 */
function printSummary(total) {
  const failed = aborted || records.some((r) => r.result === 'FAIL');
  console.log('\n======== preverify 汇总 ========');
  const w = Math.max(...records.map((r) => displayWidth(r.name)), 10);
  for (const r of records) {
    const secs = r.seconds ? r.seconds.toFixed(1).padStart(7) + ' s' : ' '.repeat(9);
    console.log(`${r.result.padEnd(7)} ${r.lane.padEnd(7)} ${r.name + ' '.repeat(w - displayWidth(r.name))} ${secs}${r.note ? '  ' + r.note : ''}`);
  }
  for (const n of notes) console.log(`注意：${n}`);
  if (failed && isWin && records.some((r) => r.result === 'FAIL' && r.name.startsWith('cargo test'))) {
    console.log(String.raw`提示：若失败是 fl_conformance 报「系统找不到指定的路径」，旧测试二进制烤进了 \\?\ 路径，先 cargo clean -p fl_conformance 再跑。`);
  }
  console.log(`${failed ? '✗ 失败' : '✓ 全部通过'}，总用时 ${(total / 60).toFixed(1)} 分钟`);
  return failed;
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  rmSync(logDir, { recursive: true, force: true });
  mkdirSync(logDir, { recursive: true });
  const started = Date.now();
  const platform = platformName();
  const det = engineChanged(opt);
  const distro = pickWslDistro(opt);
  if (opt.wsl === 'always' && !distro) usageError('--wsl always：没有找到装了 cargo 与 node 的 WSL 发行版');
  printHeader(platform, det, distro);
  for (const sig of /** @type {const} */ (['SIGINT', 'SIGTERM'])) process.on(sig, () => { abortAll(); process.exit(130); });

  const fonts = gate('fonts');
  const debugDone = gate('cargo debug');
  // cargo 道无论在哪一步结束都要放行 debugDone（已 settle 的 Promise 再调用无效果），否则 node 道会一直等。
  const cargo = cargoLane(opt, det, fonts.promise, debugDone).finally(() => debugDone.settle(false));
  const wsl = distro ? wslLane(opt, det, distro, fonts.promise) : Promise.resolve();
  const settled = await Promise.allSettled([cargo, nodeLane(opt, fonts, debugDone.promise), wsl]);
  for (const s of settled) if (s.status === 'rejected' && !(s.reason instanceof StepFailed)) { console.error(s.reason); abortAll(); }

  const wslResult = settled[2].status === 'fulfilled' ? settled[2].value : undefined;
  if (!aborted && det.run && wslResult) await crossCompare(platform, wslResult);
  process.exitCode = printSummary((Date.now() - started) / 1000) ? 1 : 0;
}

await main();
