#!/usr/bin/env node
// Fushi EPUB 阅读器宿主还原 + 参考端提取 + 引擎基线（L1 对照）。
//
// 只处理用户本机的 EPUB：书的内容（解包、章节、L1 转储、diff）只落在 --out 目录（默认
// conformance/out/reader，已 gitignore；拒绝写进仓库里被跟踪的路径）。仓库只收本工具代码；
// summary.json 只含通过数与脱敏后的失败结构（无正文、书名、文件名；书与章节用本次运行内的匿名编号，
// 计数分桶）。
//
// 正确性以规范 > Chromium 为准；Fushi 只提供真实输入（设置、原生 sanitize、注入样式）。
// 主对照（primary）是连续模式静态页：不跑阅读器脚本；只做不改结构的输入整理（static_page.mjs：
// 标准模式、复现视口外边距）。分页参考组（paged-reference）按阅读器装配顺序注入脚本后定格，不计入通过率。
//
// 用法（仓库根目录）：
//   node conformance/hosts/reader/host.mjs prepare --codehibiki <codehibiki 检出> [--out <目录>]
//        [--fushi-compute-lib <fushi_compute 动态库>] [--samples 5] [--study-samples 64] [--profiles id,id] <a.epub | 目录> ...
//   node conformance/hosts/reader/host.mjs render  [--out <目录>] --chrome <chrome-headless-shell>
//        [--concurrency 4] [--timeout 30000] [--only <caseId 子串>]
//   node conformance/hosts/reader/host.mjs baseline [--out <目录>] --engine <fl-engine> --differ <fl-conformance>
//        [--hyphen-data <chrome 目录>/hyphen-data] [--glyph-metrics directwrite|freetype（默认按本机即参考端平台）]
//   node conformance/hosts/reader/host.mjs classify [--out <目录>]   # 不重跑引擎，按已存 diff 重新归类
//   node conformance/hosts/reader/host.mjs summary [--out <目录>]
//   node conformance/hosts/reader/host.mjs anchors [--out <目录>] --chrome <chrome-headless-shell>
//   node conformance/hosts/reader/host.mjs roundtrip --codehibiki <Fushi 检出> --out <原创书目录> --chrome <chrome-headless-shell>
//   node conformance/hosts/reader/host.mjs verify [--out <目录>]  # 六种主对照组合均须实测通过
//
// prepare 的前置条件：
// - codehibiki 检出已 `flutter pub get`（含 ci/apply-patches.sh、gen_i18n）；
// - 优先由 Fushi 的 heavy.dart 选择与源码匹配的 fushi_compute，也可指定已确认 ABI 匹配的动态库；
// - 锁定字体已下载（node conformance/fonts/fetch_fonts.mjs）。
// prepare 以 <codehibiki>/fushi 为工作目录，用 flutter test --no-pub 运行本仓库的 Dart 文件
// （调用 Fushi 自己的 EPUB 解析、原生 sanitize、ReaderContentStyles.css、引擎源码与 boot），
// 再做字体锁定（fontlock.mjs）与静态页整理（static_page.mjs）。记录 codehibiki 提交号。
// render：参考端渲染。字体不确定（回退到锁定字体之外、加载失败）或有外网请求的用例记为
//         「参考端无法判定」，不计入通过率。
// baseline：fl-engine 渲染同一输入 → 与参考端 L1 比对 → 按机制归类。
// summary：汇总成 summary.json（脱敏）。
//
// 退出码：0 成功；1 有用例渲染失败；2 用法错误或工具错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  ALLOWED_LOCAL_SCHEMES,
  FONT_ERRORS_JS,
  assertNoBlockedRequests,
  buildDump,
  isEntryPoint,
  parseCli,
  usage,
} from '../../reference/common.mjs';
import { waitEmulatedMetrics, Cdp, createPageTarget, EXTRACT_JS, evaluateString, launch, navigateAndWaitLoad, unlockedFonts } from '../../reference/extract.mjs';
import {
  collectEmbedded,
  completeLockStack,
  lockCssFiles,
  lockHtml,
  languageRules,
  lockedFontFaces,
  stripEngineUnloadableFontFaces,
} from './fontlock.mjs';
import { commandLine, resolveExecutable } from '../../reference/proc.mjs';
import { anchorExpression, compareStudy, validImageChapter, validBookmarks, validWindows, resumeBoot, restoredFromDisk } from './anchors.mjs';
import { expandProfiles, variantId } from './profiles.mjs';
import { htmlDocumentMode, toStandardsMode } from './static_page.mjs';
import { resolveGlyphMetrics } from '../../../crates/fl_engine/scripts/glyph_metrics.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const fontsDir = join(repo, 'conformance', 'fonts', 'files');
/** 默认输出目录（/conformance/out/ 已 gitignore）。 */
export const DEFAULT_OUT = join(repo, 'conformance', 'out', 'reader');

// ───────────────────────────── 通用 ─────────────────────────────

/** Ctrl-C 时要做的清理（Chromium profile 目录等）。 @type {Set<() => void>} */
const cleanups = new Set();
let sigintHooked = false;

/**
 * 登记一个中断清理动作，返回注销函数。
 * @param {() => void} fn
 * @returns {() => void}
 */
function onInterrupt(fn) {
  if (!sigintHooked) {
    sigintHooked = true;
    process.on('SIGINT', () => {
      for (const f of cleanups) {
        try {
          f();
        } catch {
          // 尽力清理
        }
      }
      process.exit(130);
    });
  }
  cleanups.add(fn);
  return () => cleanups.delete(fn);
}

/**
 * 解析子命令参数：`setters` 之外的 `--x` 报用法错误，其余进 inputs。
 * @template {{ inputs: string[] }} T
 * @param {string[]} argv
 * @param {T} opt
 * @param {Record<string, (v: string) => void>} setters
 * @returns {T}
 */
function parseArgs(argv, opt, setters) {
  try {
    parseCli(argv, opt, setters);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  return opt;
}

/**
 * 输出目录必须在仓库之外，或在仓库已 gitignore 的 conformance/out/ 之下（不调用 git，
 * 只认这一处固定的忽略目录）；仓库里其余位置（含语料目录）一律拒绝。
 * @param {string} out 绝对路径
 * @param {string} [root] 仓库根（测试用）
 * @returns {void}
 */
export function assertSafeOut(out, root = repo) {
  let parent = out;
  while (!existsSync(parent) && dirname(parent) !== parent) parent = dirname(parent);
  const physical = resolve(realpathSync(parent), relative(parent, out));
  const rel = relative(realpathSync(root), physical);
  if (rel === '..' || rel.startsWith('..' + sep) || isAbsolute(rel)) return;
  const relPosix = rel.split(sep).join('/');
  if (!relPosix.startsWith('conformance/out/')) {
    throw new Error(`--out 在仓库里时只能放在已 gitignore 的 conformance/out/ 之下：${relPosix || '.'}`);
  }
}

/**
 * --out 取值并做安全检查。
 * @param {string | undefined} v
 * @returns {string}
 */
function outDir(v) {
  const out = resolve(v ?? DEFAULT_OUT);
  try {
    assertSafeOut(out);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  return out;
}

/** @param {string} p @returns {any} */
function readJson(p) {
  return JSON.parse(readFileSync(p, 'utf8'));
}

/** @param {string} out @returns {any} */
function loadPrepared(out) {
  const manifest = readJson(join(out, 'manifest.json'));
  const job = readJson(join(out, 'job.json'));
  if (!/^run-[a-z0-9]{6}$/i.test(manifest.run) || join(out, manifest.run, 'host') !== job.out) {
    throw new Error('当前批次导出不完整，请重新执行 prepare');
  }
  return manifest;
}

/** @param {string} p @param {unknown} v @returns {void} */
function writeJson(p, v) {
  mkdirSync(dirname(p), { recursive: true });
  writeFileSync(p, JSON.stringify(v, null, 2) + '\n');
}

/**
 * 原子写：先写同目录临时文件再改名（并发 worker 写同一路径时不会读到半截内容）。
 * @param {string} p
 * @param {string} text
 * @returns {void}
 */
function writeAtomic(p, text) {
  const tmp = `${p}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
  writeFileSync(tmp, text);
  renameSync(tmp, p);
}

/**
 * 递归列出 EPUB 文件（按路径排序，结果确定）。
 * @param {string[]} inputs
 * @returns {string[]}
 */
function collectEpubs(inputs) {
  /** @type {string[]} */
  const out = [];
  const walk = (p) => {
    if (statSync(p).isDirectory()) {
      for (const n of readdirSync(p).sort()) walk(join(p, n));
    } else if (p.toLowerCase().endsWith('.epub')) {
      out.push(resolve(p));
    }
  };
  inputs.forEach(walk);
  return out;
}

/**
 * 递归列出目录下某扩展名的文件。
 * @param {string} dir
 * @param {RegExp} re
 * @returns {string[]}
 */
function listFiles(dir, re) {
  /** @type {string[]} */
  const out = [];
  const walk = (p) => {
    for (const n of readdirSync(p).sort()) {
      const q = join(p, n);
      if (statSync(q).isDirectory()) walk(q);
      else if (re.test(n)) out.push(q);
    }
  };
  walk(dir);
  return out;
}

/**
 * 子进程（同步）。
 * @param {string} cmd
 * @param {string[]} args
 * @param {object} [opts]
 * @returns {import('node:child_process').SpawnSyncReturns<string>}
 */
function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1 << 30, ...opts });
  if (r.error) throw new Error(`${cmd} 启动失败：${r.error.message}`);
  return r;
}

/** @param {number} n @returns {string} */
function chapterDir(n) {
  return `ch${String(n).padStart(4, '0')}`;
}

/**
 * 用例目录。
 * @param {string} out
 * @param {string} book
 * @param {number} chapter
 * @param {string} profile
 * @returns {string}
 */
function caseDir(out, book, chapter, profile) {
  return join(out, 'cases', book, chapterDir(chapter), profile);
}

// ───────────────────────────── 脱敏 ─────────────────────────────

/**
 * 计数分桶：精确计数（如字素簇数）能反推出是哪一章，summary 只给量级。
 * @param {number | undefined} n
 * @returns {string | undefined}
 */
export function bucket(n) {
  if (n === undefined || n === null) return undefined;
  if (n === 0) return '0';
  if (n < 10) return '1-9';
  if (n < 100) return '10-99';
  if (n < 1000) return '100-999';
  return '1000+';
}

/**
 * 计数表逐项分桶。
 * @param {Record<string, number> | undefined} o
 * @returns {Record<string, string> | undefined}
 */
export function bucketKinds(o) {
  if (!o) return undefined;
  return Object.fromEntries(Object.entries(o).map(([k, v]) => [k, /** @type {string} */ (bucket(v))]));
}

/**
 * 渲染失败的类别：Node 错误码（ENOENT 等）、超时，或错误类型名。不含错误原文，可放进 summary。
 * @param {unknown} e
 * @returns {string}
 */
export function errorKind(e) {
  if (e && typeof e === 'object') {
    const code = /** @type {{ code?: unknown }} */ (e).code;
    if (typeof code === 'string' && /^[A-Z][A-Z0-9_]*$/.test(code)) return code;
  }
  const msg = e instanceof Error ? e.message : String(e);
  if (/timed? ?out|timeout|超时/i.test(msg)) return 'timeout';
  return e instanceof Error && /^[A-Za-z]+$/.test(e.name) ? e.name : 'error';
}

/**
 * 去掉错误信息里的路径与文件名：Windows 路径、POSIX 绝对路径、file:// 等 URL。
 * @param {string} s
 * @returns {string}
 */
export function redact(s) {
  return s
    .replace(/\b[a-z][a-z0-9+.-]*:\/\/[^\s'"`<>）)\]]+/gi, '<url>')
    .replace(/\b[A-Za-z]:[\\/][^\s'"`<>）)\]]*/g, '<path>')
    .replace(/(^|[\s'"`(（=:])\/[^\s'"`<>）)\]]+/g, '$1<path>')
    .slice(0, 200);
}

/**
 * 嵌入字体族数量的量级（只给个数级别，不给族名）。
 * @param {number | undefined} n
 * @returns {string | undefined}
 */
function fontCountBucket(n) {
  if (n === undefined) return undefined;
  if (n === 0) return '0';
  return n <= 3 ? '1-3' : '4+';
}

// ───────────────────────────── prepare ─────────────────────────────

/** @param {string[]} argv @returns {void} */
function prepare(argv) {
  const o = {
    codehibiki: '',
    out: /** @type {string | undefined} */ (undefined),
    lib: process.env.FUSHI_COMPUTE_LIB ?? '',
    samples: 5,
    studySamples: 0,
    profiles: '',
    inputs: /** @type {string[]} */ ([]),
  };
  parseArgs(argv, o, {
    '--codehibiki': (v) => {
      o.codehibiki = resolve(v);
    },
    '--out': (v) => {
      o.out = v;
    },
    '--fushi-compute-lib': (v) => {
      o.lib = resolve(v);
    },
    '--samples': (v) => {
      o.samples = Number(v);
    },
    '--study-samples': (v) => {
      o.studySamples = Number(v);
      if (!Number.isInteger(o.studySamples) || o.studySamples < 1 || o.studySamples > 64) usage('--study-samples 需要 1 至 64 的整数');
    },
    '--profiles': (v) => {
      o.profiles = v;
    },
  });
  if (!o.codehibiki) usage('需要 --codehibiki <codehibiki 检出目录>');
  const out = outDir(o.out);
  if (!Number.isInteger(o.samples) || o.samples < 1) usage('--samples 必须是正整数');
  const requested = o.profiles ? o.profiles.split(',') : [];
  const profiles = expandProfiles(requested);
  if (requested.some((id) => !profiles.some((p) => p.id === id))) usage('--profiles 含未知组合');
  if (profiles.length === 0) usage('--profiles 没有匹配任何组合');
  if (o.inputs.length === 0) usage('需要至少一个 EPUB 或目录');
  if (!existsSync(join(fontsDir, 'NotoSansJP.ttf'))) usage('缺锁定字体：先跑 node conformance/fonts/fetch_fonts.mjs');
  const fushiDir = join(o.codehibiki, 'fushi');
  if (!existsSync(join(fushiDir, 'pubspec.yaml'))) usage(`不是 codehibiki 检出：${o.codehibiki}`);
  if (o.lib && !existsSync(o.lib)) usage(`找不到 fushi_compute 动态库：${o.lib}`);
  if (!o.lib) console.warn('未指定 --fushi-compute-lib / FUSHI_COMPUTE_LIB：Fushi 将按自身规则查找原生库（找不到或 ABI 不匹配时 flutter test 会失败）');

  // 书的匿名编号：本次运行内按输入路径排序编号（不用内容哈希，避免跨运行 / 跨机器关联到具体文件）。
  const files = collectEpubs(o.inputs);
  if (files.length === 0) usage('没有匹配的 EPUB');
  mkdirSync(out, { recursive: true });
  // 每次独立解包，不删除用户已有目录；跨批次也不会复用旧的章节和差异。
  const runRoot = mkdtempSync(join(out, 'run-'));
  const books = files.map((f, i) => {
    const id = `b${String(i + 1).padStart(2, '0')}`;
    return { id, epub: f, extractDir: join(runRoot, 'books', id) };
  });
  const job = {
    samples: o.samples,
    studySamples: o.studySamples,
    out: join(runRoot, 'host'),
    profiles: profiles.map((p) => ({
      id: p.id,
      platform: p.platform,
      width: p.width,
      height: p.height,
      theme: p.theme,
      writingMode: p.writingMode,
      followBookLayout: p.followBookLayout,
      viewMode: p.viewMode,
      staticPage: p.staticPage,
      topInset: p.topInset,
      bottomInset: p.bottomInset,
    })),
    books,
  };
  const jobPath = join(out, 'job.json');
  writeJson(jobPath, job);

  const git = resolveExecutable('git');
  const revision = run(git, ['-C', o.codehibiki, 'rev-parse', 'HEAD']);
  const status = run(git, ['-C', o.codehibiki, 'status', '--porcelain', '--', 'fushi/lib', 'fushi/assets/reader_engine', 'packages', 'native']);
  if (revision.status !== 0 || status.status !== 0) throw new Error('无法确认 Fushi 源码版本');
  const commit = revision.stdout.trim();
  const dirty = status.stdout.trim();
  // 让 Flutter 使用现有工作区包配置；不复制、删除 Fushi 仓库中的任何测试源码。
  const testFile = join(here, 'dart', 'fushi_reader_host_dump_test.dart');
  const env = { ...process.env, FL_READER_JOB: jobPath };
  if (o.lib) env.FUSHI_COMPUTE_LIB = o.lib;
  // 章节与动态库均留在本机。导出会产生新文件，批次号区分不同作业的缓存键。
  const scheduler = join(fushiDir, 'tool', 'heavy.dart');
  const test = ['test', '--no-pub', `--dart-define=FL_READER_BATCH=${basename(runRoot)}`, testFile];
  const runner = existsSync(scheduler)
    ? commandLine('dart', [scheduler, '--here', '--', resolveExecutable('flutter'), ...test])
    : commandLine('flutter', test);
  const r = run(runner.cmd, runner.args, { cwd: fushiDir, env, ...runner.options });
  writeFileSync(join(out, 'flutter-test.log'), `${r.stdout}\n${r.stderr}`);
  if (r.status !== 0) {
    console.error(`flutter test 失败（退出码 ${r.status}），见 ${join(out, 'flutter-test.log')}`);
    process.exit(2);
  }

  const manifest = readJson(join(job.out, 'manifest.json'));
  if (manifest.books.length !== books.length) throw new Error('EPUB 导出数量不符');
  const staticIds = new Set(profiles.filter((p) => p.staticPage).map((p) => p.id));
  for (const book of manifest.books) {
    const extractDir = bookDirectory(out, basename(runRoot), book.id);
    const stack = completeLockStack(book.language);
    const cssFiles = listFiles(extractDir, /\.css$/i);
    const servedFiles = book.chapters.flatMap((c) => Object.values(c.served).map((s) => s.file));
    // 字体锁定：书样式表就地改写；每份 served 章节改写 <style> / style 属性并追加锁定 @font-face。
    const embedded = collectEmbedded(cssFiles, servedFiles);
    lockCssFiles(cssFiles, stack, embedded);
    for (const c of book.chapters) {
      const chapterStack = completeLockStack(c.rootLang ?? book.language);
      const overrides = languageRules(c.contentLangs);
      for (const [pid, sv] of Object.entries(c.served)) {
        const faces = lockedFontFaces(fontsDir, extractDir, dirname(sv.file));
        let html = lockHtml(readFileSync(sv.file, 'utf8'), embedded, chapterStack, faces + '\n' + overrides);
        // 原始文档模式（Fushi 以 text/html 下发时 WebView 实际进入的模式），各组合同一份源，记一次即可。
        c.sourceMode ??= htmlDocumentMode(html);
        if (staticIds.has(pid)) {
          // 主对照静态页只统一为标准模式；大图 `block-img` 属于运行时 DOM 改写，不进主对照。
          html = toStandardsMode(html);
        }
        writeFileSync(sv.file, html);
      }
    }
    book.embeddedFontFamilies = embedded.size;
    book.lockStack = stack;
  }
  manifest.codehibiki = { commit, dirty: dirty.length > 0 };
  manifest.samples = o.samples;
  manifest.studySamples = o.studySamples;
  manifest.run = relative(out, runRoot);
  manifest.profiles = profiles;
  writeJson(join(out, 'manifest.json'), manifest);
  const nChapters = manifest.books.reduce((n, b) => n + b.chapters.length, 0);
  console.log(
    `✓ ${manifest.books.length} 本书、${nChapters} 个章节 × ${profiles.length} 个组合（codehibiki ${commit.slice(0, 11)}${dirty ? '，工作区有改动' : ''}）`,
  );
}

// ───────────────────────────── render ─────────────────────────────

// document-start：阅读器 WebView 的两段 initialUserScripts 之一（onerror 日志），以及
// flutter_inappwebview 桥的桩（真实 WebView 由插件在 document-start 提供 callHandler）。
const BRIDGE_STUB = `(() => {
  window.onerror = function(m, s, l, c) { (window.__flErrors = window.__flErrors || []).push(String(m)); return false; };
  window.__flCalls = [];
  window.flutter_inappwebview = {
    callHandler: function(name) {
      window.__flCalls.push(String(name));
      return Promise.resolve(null);
    }
  };
})();`;

// 每个元素的机制特征（与 EXTRACT_JS 同一套路径规则），用于把 diff 归到机制。
const FEATURES_JS = String.raw`(() => {
  const out = {};
  const vert = (cs) => cs.writingMode.startsWith('vertical') || cs.writingMode.startsWith('sideways');
  const walk = (el, path, inMulticol) => {
    const cs = getComputedStyle(el);
    const tag = el.tagName.toLowerCase();
    const f = [];
    const multicol = cs.columnCount !== 'auto' || cs.columnWidth !== 'auto';
    if (multicol || inMulticol) f.push('multicol');
    if (tag === 'ruby' || tag === 'rt' || tag === 'rp' || tag === 'rb' || tag === 'rtc') f.push('ruby');
    if (vert(cs)) f.push('vertical');
    if (cs.textCombineUpright && cs.textCombineUpright !== 'none') f.push('tcy');
    if (tag === 'img' || tag === 'svg' || tag === 'image' || tag === 'video' || tag === 'object' || tag === 'picture') f.push('image');
    if (cs.float !== 'none') f.push('float');
    if (cs.display.startsWith('table') || cs.display === 'inline-table') f.push('table');
    if (cs.position === 'absolute' || cs.position === 'fixed' || cs.position === 'sticky') f.push('position');
    if (/flex|grid/.test(cs.display)) f.push('flex-grid');
    if (cs.display === 'inline-block') f.push('inline-block');
    const replaced = ['img', 'svg', 'video', 'canvas', 'iframe', 'object', 'embed', 'input', 'textarea', 'select', 'button'].includes(tag);
    if (cs.display === 'inline' && !replaced) f.push('inline');
    for (const pe of ['::before', '::after']) {
      const c = getComputedStyle(el, pe).content;
      if (c && c !== 'none' && c !== 'normal') { f.push('generated-content'); break; }
    }
    const first = cs.fontFamily.split(',')[0].replace(/["']/g, '').trim();
    if (!first.startsWith('FL Noto')) f.push('book-font');
    out[path] = f;
    let i = 0;
    for (const c of el.children) {
      walk(c, path === '' ? String(i) : path + '/' + i, multicol || inMulticol);
      i++;
    }
  };
  walk(document.documentElement, '', false);
  return JSON.stringify(out);
})()`;

// 定格：把阅读器脚本跑完后的 DOM 写成无脚本静态页。保持元素树与路径不变：
// 书自带 <script> 改 type 使其不执行；CSSOM 动态改动（insertRule / adoptedStyleSheets）回写进
// 最后一个 <style>；滚动偏移与无法回写的状态记进 notes。
const FREEZE_JS = String.raw`(() => {
  const notes = [];
  const sheets = [...document.styleSheets];
  for (const s of sheets) {
    const owner = s.ownerNode;
    if (!owner || owner.tagName !== 'STYLE') continue;
    let rulesText = '';
    try { rulesText = [...s.cssRules].map((r) => r.cssText).join('\n'); } catch (_) { continue; }
    owner.setAttribute('data-fl-rules', String(s.cssRules.length));
    owner.__flRules = rulesText;
  }
  const clone = document.documentElement.cloneNode(true);
  const origStyles = [...document.querySelectorAll('style')];
  const cloneStyles = [...clone.querySelectorAll('style')];
  origStyles.forEach((o, i) => {
    const c = cloneStyles[i];
    c.removeAttribute('data-fl-rules');
    o.removeAttribute('data-fl-rules');
    const probe = new CSSStyleSheet();
    try { probe.replaceSync(o.textContent); } catch (_) { return; }
    if (o.sheet && probe.cssRules.length !== o.sheet.cssRules.length) {
      c.textContent = o.__flRules;
      notes.push('cssom-rewritten');
    }
  });
  if (document.adoptedStyleSheets.length) {
    const text = document.adoptedStyleSheets.map((s) => [...s.cssRules].map((r) => r.cssText).join('\n')).join('\n');
    const last = cloneStyles[cloneStyles.length - 1];
    if (last) { last.textContent += '\n' + text; notes.push('adopted-merged'); } else notes.push('adopted-lost');
  }
  for (const s of clone.querySelectorAll('script')) { s.setAttribute('type', 'text/x-fl-frozen'); }
  const se = document.scrollingElement;
  if (se && (se.scrollLeft !== 0 || se.scrollTop !== 0)) notes.push('scrolled:' + se.scrollLeft + ',' + se.scrollTop);
  for (const el of document.querySelectorAll('*')) {
    if (el !== se && (el.scrollLeft !== 0 || el.scrollTop !== 0)) { notes.push('element-scrolled'); break; }
  }
  // quirks 页（含 force-quirks 的 doctype，如带内部子集）按 document.doctype 重建会变成 no-quirks，
  // 不写 doctype 才能保持 quirks。
  const dt = document.compatMode === 'BackCompat' ? null : document.doctype;
  const doctype = dt ? '<!DOCTYPE ' + dt.name + (dt.publicId ? ' PUBLIC "' + dt.publicId + '"' : '') +
    (dt.systemId ? (dt.publicId ? '' : ' SYSTEM') + ' "' + dt.systemId + '"' : '') + '>\n' : '';
  return JSON.stringify({ html: doctype + clone.outerHTML, notes, compatMode: document.compatMode });
})()`;

/**
 * 参考端确定性守卫（与 extract.mjs 同口径）：字体回退到锁定字体之外、字体加载失败、外网请求，
 * 任一出现即返回原因（该用例记为参考端无法判定）。
 * @param {{ unlocked: string[], fontErrors: string[], blocked: string[] }} s
 * @returns {string[]}
 */
export function referenceProblems(s) {
  /** @type {string[]} */
  const out = [];
  if (s.unlocked.length) out.push('unlocked-font');
  if (s.fontErrors.length) out.push('font-load-error');
  try {
    assertNoBlockedRequests(s.blocked, 'render');
  } catch {
    out.push('external-request');
  }
  return out;
}

/**
 * 打开一个页面并完成一次渲染；返回 L1 根节点与附加信息。
 * @param {any} cdp
 * @param {{ url: string, profile: import('./profiles.mjs').Profile, inject: { engine: string, boot: string } | null, timeout: number, freeze: boolean, features: boolean, imageOnly?: boolean, offsets?: number[], initialOnly?: boolean }} job
 * @returns {Promise<{ root: object, features: Record<string, string[]> | null, frozen: { html: string, notes: string[], compatMode: string } | null, problems: string[], restored: boolean, compatMode: string, errors: string[], decoded: number, study?: any }>}
 */
async function renderPage(cdp, job) {
  const p = job.profile;
  const targetId = await createPageTarget(cdp);
  /** @type {() => void} */
  let offFetch = () => {};
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      cdp.send('DOM.enable', {}, sid),
      cdp.send('CSS.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*://*' }] }, sid),
      // #41：并发时别的页面开关窗口会改变本窗口的激活 / 焦点状态；焦点模拟让每个页面始终聚焦且激活。
      cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sid),
      cdp.send(
        'Emulation.setDeviceMetricsOverride',
        { width: p.width, height: p.height, deviceScaleFactor: p.dpr, mobile: p.mobile },
        sid,
      ),
      cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: BRIDGE_STUB }, sid),
    ]);
    // #41：模拟必须先于导航后文档的首次布局落地（见 extract.mjs 的 waitEmulatedMetrics）。
    await waitEmulatedMetrics(cdp, sid, { vw: p.width, vh: p.height, dpr: p.dpr, mobile: p.mobile });
    // 外网拦截与 extract.mjs 同一口径（ALLOWED_LOCAL_SCHEMES 之外一律拦截、记下）。
    /** @type {string[]} */
    const blocked = [];
    offFetch = cdp.on('Fetch.requestPaused', sid, (params) => {
      const url = params.request?.url ?? '';
      if (ALLOWED_LOCAL_SCHEMES.test(url)) {
        cdp.send('Fetch.continueRequest', { requestId: params.requestId }, sid).catch(() => {});
        return;
      }
      blocked.push(url);
      cdp.send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sid).catch(() => {});
    });
    await navigateAndWaitLoad(cdp, sid, job.url);
    let restored = false;
    if (job.inject) {
      // 与 webview.part.dart onLoadStop 相同：引擎源码 + boot 一次 evaluateJavascript。
      const src = `${readFileSync(job.inject.engine, 'utf8')}\n${job.inject.boot}`;
      const r = await cdp.send('Runtime.evaluate', { expression: src, returnByValue: true }, sid);
      if (r.exceptionDetails) throw new Error(`引擎注入异常：${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
      const waited = await cdp.send(
        'Runtime.evaluate',
        {
          expression: `new Promise((ok) => { const t0 = Date.now(); const tick = () => {
            if (window.__flCalls.includes('onRestoreComplete')) ok(true);
            else if (Date.now() - t0 > ${Math.max(2000, job.timeout - 5000)}) ok(false);
            else setTimeout(tick, 50); }; tick(); })`,
          awaitPromise: true,
          returnByValue: true,
        },
        sid,
        job.timeout,
      );
      restored = waited.result?.value === true;
    }
    // 字体与图片加载完、再过两帧，布局才稳定。
    const settled = await cdp.send(
      'Runtime.evaluate',
      {
        expression: `document.fonts.ready.then(() => Promise.all([...document.images].map((i) => i.complete ? 0 : new Promise((ok) => { i.onload = i.onerror = ok; }))))
          .then(() => new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok))))`,
        awaitPromise: true,
      },
      sid,
      job.timeout,
    );
    if (settled.exceptionDetails) throw new Error('等待稳定失败');
    const fontErrors = await cdp.send('Runtime.evaluate', { expression: FONT_ERRORS_JS, awaitPromise: true, returnByValue: true }, sid);
    if (fontErrors.exceptionDetails || !Array.isArray(fontErrors.result?.value)) throw new Error('无法确认字体状态');
    const unlocked = await unlockedFonts(cdp, sid);
    let decoded = 0;
    if (job.imageOnly) {
      const imgs = await cdp.send('Runtime.evaluate', {
        expression: `[...document.images].every(i => i.complete && i.naturalWidth > 0 && i.naturalHeight > 0 &&
          i.getBoundingClientRect().width > 0 && i.getBoundingClientRect().height > 0) ? document.images.length : 0`,
        returnByValue: true,
      }, sid);
      if (imgs.exceptionDetails) throw new Error('无法确认章节图片解码状态');
      decoded = imgs.result?.value ?? 0;
    }
    let study;
    if (job.offsets) {
      const reply = await cdp.send('Runtime.evaluate', {
        expression: anchorExpression(job.offsets, job.profile.staticPage, job.initialOnly), returnByValue: true, awaitPromise: true,
      }, sid, job.timeout);
      if (reply.exceptionDetails || !reply.result?.value) throw new Error('无法读取阅读器学习单位');
      study = reply.result.value;
    }
    const tree = job.offsets ? '{}' : await evaluateString(cdp, sid, EXTRACT_JS);
    const compat = await cdp.send('Runtime.evaluate', { expression: 'document.compatMode', returnByValue: true }, sid);
    const features = job.features ? JSON.parse(await evaluateString(cdp, sid, FEATURES_JS)) : null;
    const frozen = job.freeze ? JSON.parse(await evaluateString(cdp, sid, FREEZE_JS)) : null;
    const errs = await cdp.send('Runtime.evaluate', { expression: 'window.__flErrors || []', returnByValue: true }, sid);
    return {
      root: JSON.parse(tree),
      decoded,
      study,
      features,
      frozen,
      problems: referenceProblems({ unlocked, fontErrors: fontErrors.result?.value ?? [], blocked }),
      restored,
      compatMode: String(compat.result?.value),
      errors: errs.result?.value ?? [],
    };
  } finally {
    offFetch();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

/**
 * 写一份 fl-tree/2 转储（复用 common.buildDump）。
 * @param {string} path
 * @param {string} engine
 * @param {string} caseId
 * @param {import('./profiles.mjs').Profile} p
 * @param {object} root
 * @returns {void}
 */
function writeDump(path, engine, caseId, p, root) {
  writeJson(path, buildDump({ engine, caseId, variant: variantId(p), vw: p.width, vh: p.height, dpr: p.dpr }, root));
}

/**
 * 生成诊断变体：页面里（含它链接的样式表）fl-engine 加载不了的 @font-face 去掉，链接改指向去掉后的
 * 样式表副本（只改 <head> 里不可见的 href）。副本按 [tag] 区分（每个组合一份、原子写），并发 worker 互不覆盖。
 * 无需改动时返回 null。
 * @param {string} pageFile
 * @param {string} tag 组合 id
 * @returns {{ file: string, problems: Record<string, number> } | null}
 */
export function buildDiag(pageFile, tag, bookRoot = dirname(pageFile)) {
  const dir = dirname(pageFile);
  if (!/^[a-z0-9-]+$/i.test(tag)) throw new Error('诊断组合名非法');
  /** @type {Record<string, number>} */
  const problems = {};
  /** @param {Record<string, number>} p @returns {void} */
  const add = (p) => {
    for (const [k, v] of Object.entries(p)) problems[k] = (problems[k] ?? 0) + v;
  };
  let html = readFileSync(pageFile, 'utf8');
  html = html.replace(/(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi, (_m, open, body, close) => {
    const r = stripEngineUnloadableFontFaces(body, dir, bookRoot);
    add(r.problems);
    return `${open}${r.css}${close}`;
  });
  html = html.replace(/<link\b[^>]*>/gi, (link) => {
    if (!/rel\s*=\s*["']?stylesheet/i.test(link)) return link;
    const h = link.match(/href\s*=\s*(["'])([^"']*)\1/i);
    if (!h) return link;
    const cssPath = join(dir, h[2]);
    const rel = relative(bookRoot, cssPath);
    if (isAbsolute(rel) || rel === '..' || rel.startsWith('..' + sep)) return link;
    if (!existsSync(cssPath) || !/\.css$/i.test(cssPath)) return link;
    const r = stripEngineUnloadableFontFaces(readFileSync(cssPath, 'utf8'), dirname(cssPath), bookRoot);
    if (Object.keys(r.problems).length === 0) return link;
    add(r.problems);
    const suffix = `.fl-diag.${tag}.css`;
    writeAtomic(cssPath.replace(/\.css$/i, suffix), r.css);
    return link.replace(h[0], `href=${h[1]}${h[2].replace(/\.css$/i, suffix)}${h[1]}`);
  });
  if (Object.keys(problems).length === 0) return null;
  const file = pageFile.replace(/(\.frozen)?\.html$/, '.diag.html');
  writeFileSync(file, html);
  return { file, problems };
}

/** @param {string[]} argv @returns {Promise<void>} */
async function render(argv) {
  const o = {
    out: /** @type {string | undefined} */ (undefined),
    chrome: process.env.CHROME ?? '',
    concurrency: Math.min(4, availableParallelism()),
    timeout: 30000,
    only: '',
    inputs: /** @type {string[]} */ ([]),
  };
  parseArgs(argv, o, {
    '--out': (v) => {
      o.out = v;
    },
    '--chrome': (v) => {
      o.chrome = v;
    },
    '--concurrency': (v) => {
      o.concurrency = Number(v);
    },
    '--timeout': (v) => {
      o.timeout = Number(v);
    },
    '--only': (v) => {
      o.only = v;
    },
  });
  const out = outDir(o.out);
  if (!o.chrome || !existsSync(o.chrome)) usage('需要 --chrome <chrome-headless-shell>（或环境变量 CHROME）');
  if (!Number.isInteger(o.concurrency) || o.concurrency < 1) usage('--concurrency 必须是正整数');
  if (!Number.isInteger(o.timeout) || o.timeout < 1000) usage('--timeout 必须是不少于 1000 的整数（毫秒）');
  const manifest = loadPrepared(out);
  /** @type {Map<string, import('./profiles.mjs').Profile>} */
  const profiles = new Map(manifest.profiles.map((p) => [p.id, p]));
  /** @type {Array<{ book: string, index: number, profile: string, served: any }>} */
  const jobs = [];
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const [pid, s] of Object.entries(c.served)) {
        const caseId = `${b.id}/${chapterDir(c.index)}/${pid}`;
        if (!caseId.includes(o.only)) continue;
        jobs.push({ book: b.id, index: c.index, profile: pid, served: s });
      }
    }
  }
  if (jobs.length === 0) usage('没有匹配的用例');
  // 按档位 DPR 分组，每组单独启动一个浏览器。设备像素比由逐页的设备模拟给出（见 renderPage），
  // 分组只决定浏览器进程怎样复用，不影响渲染结果。
  /** @type {Map<number, typeof jobs>} */
  const byDpr = new Map();
  for (const j of jobs) {
    const dpr = /** @type {import('./profiles.mjs').Profile} */ (profiles.get(j.profile)).dpr;
    const group = byDpr.get(dpr);
    if (group) group.push(j);
    else byDpr.set(dpr, [j]);
  }
  let failures = 0;
  let done = 0;
  for (const [dpr, group] of byDpr) {
    // 参考端走 --remote-debugging-pipe：单条 CDP 消息没有上限，大章节的 L1 一次取回。
    const { proc, transport, profile: userDir } = await launch(o.chrome, o.timeout);
    const off = onInterrupt(() => {
      proc.kill();
      rmSync(userDir, { recursive: true, force: true });
    });
    try {
      const cdp = await Cdp.connect(transport, o.timeout);
      const { product } = await cdp.send('Browser.getVersion');
      const engine = `chromium/${product.split('/')[1] ?? product}`;
      manifest.chromium = engine;
      let next = 0;
      const worker = async () => {
        while (next < group.length) {
          const j = group[next++];
          const p = /** @type {import('./profiles.mjs').Profile} */ (profiles.get(j.profile));
          const caseId = `${j.book}/${chapterDir(j.index)}/${j.profile}`;
          const dir = caseDir(join(out, manifest.run), j.book, j.index, j.profile);
          // 渲染未完成时不能继续消费旧的通过记录。
          writeJson(join(dir, 'render.json'), { ok: false, caseId });
          /** @type {Record<string, unknown>} */
          const info = { caseId, version: crypto.randomUUID(), book: j.book, chapter: j.index, profile: j.profile, group: p.group };
          try {
            /** @type {Awaited<ReturnType<typeof renderPage>> | null} */
            let live = null;
            let pageFile = j.served.file;
            if (!p.staticPage) {
              // 分页参考组：按阅读器装配顺序注入脚本，再定格成无脚本静态页。
              live = await renderPage(cdp, {
                url: pathToFileURL(j.served.file).href,
                profile: p,
                inject: { engine: j.served.engine, boot: j.served.boot },
                timeout: o.timeout,
                freeze: true,
                features: false,
              });
              writeDump(join(dir, 'live.json'), engine, caseId, p, live.root);
              pageFile = j.served.file.replace(/\.html$/, '.frozen.html');
              writeFileSync(pageFile, live.frozen?.html ?? '');
            }
            // 主对照组直接渲染静态页；参考组渲染定格页。
            const ref = await renderPage(cdp, {
              url: pathToFileURL(pageFile).href,
              profile: p,
              inject: null,
              timeout: o.timeout,
              freeze: false,
              features: true,
            });
            writeDump(join(dir, 'frozen.json'), engine, caseId, p, ref.root);
            writeJson(join(dir, 'features.json'), ref.features);
            const problems = [...new Set([...(live?.problems ?? []), ...ref.problems])];
            // 诊断变体：去掉引擎加载不了的 @font-face 后同样交给 Chromium 渲染一遍（参考端同输入）。
            if (p.staticPage && ref.compatMode !== 'CSS1Compat') problems.push('non-standard-mode');
            if (live && !live.restored) problems.push('restore-incomplete');
            if (live?.errors.length || ref.errors.length) problems.push('page-error');
            const diag = buildDiag(pageFile, j.profile, bookDirectory(out, manifest.run, j.book));
            if (diag) {
              const d = await renderPage(cdp, {
                url: pathToFileURL(diag.file).href,
                profile: p,
                inject: null,
                timeout: o.timeout,
                freeze: false,
                features: true,
              });
              writeDump(join(dir, 'diag.json'), engine, caseId, p, d.root);
              writeJson(join(dir, 'diag.features.json'), d.features);
              info.diagFile = diag.file;
              info.diagProblems = diag.problems;
              info.diagReferenceProblems = d.problems;
            }
            Object.assign(info, {
              ok: true,
              pageFile,
              reference: problems.length ? 'undetermined' : 'ok',
              referenceProblems: problems,
              restored: live?.restored,
              jsErrors: live?.errors.length,
              freezeNotes: live?.frozen?.notes,
              liveCompatMode: live?.compatMode,
              compatMode: ref.compatMode,
            });
          } catch (e) {
            failures++;
            // error 原文只留在本机 render.json；summary.json 只用 errorKind（不含路径 / 文件名）。
            Object.assign(info, { ok: false, error: e instanceof Error ? e.message : String(e), errorKind: errorKind(e) });
          }
          writeJson(join(dir, 'render.json'), info);
          done++;
          if (done % 10 === 0 || done === jobs.length) console.log(`render ${done}/${jobs.length}`);
        }
      };
      await Promise.all(Array.from({ length: Math.max(1, Math.min(o.concurrency, group.length)) }, worker));
      cdp.ws.close();
    } finally {
      off();
      proc.kill();
      await new Promise((ok) => (proc.exitCode !== null ? ok(undefined) : proc.once('exit', ok)));
      try {
        rmSync(userDir, { recursive: true, force: true });
      } catch {
        // Windows 上 Chromium 子进程偶尔晚释放文件锁，临时目录留给系统清理。
      }
    }
  }
  writeJson(join(out, 'manifest.json'), manifest);
  console.log(`render 完成：${jobs.length - failures}/${jobs.length} 成功`);
  if (failures) process.exitCode = 1;
}

// ───────────────────────────── baseline ─────────────────────────────

/**
 * 跑 fl-conformance diff，返回不一致列表。
 * @param {string} differ
 * @param {string} ref
 * @param {string} act
 * @returns {any[]}
 */
function diffDumps(differ, ref, act) {
  const r = run(differ, ['diff', ref, act]);
  if (r.status !== 0 && r.status !== 1) throw new Error(`fl-conformance diff 异常退出 ${r.status}：${redact(r.stderr)}`);
  return JSON.parse(r.stdout);
}

// 归类优先级：越靠前越「根源」（同一章节命中多个机制时取最靠前者作主因）。
export const MECHANISM_ORDER = [
  'engine-error:font-face',
  'engine-error:panic',
  'engine-error:other',
  'dom-structure',
  'multicol',
  'vertical',
  'ruby',
  'tcy',
  'image',
  'book-font',
  'float',
  'table',
  'position',
  'flex-grid',
  'inline-block',
  'generated-content',
  'inline',
  'block',
];

const STRUCTURE_KINDS = new Set(['meta', 'path', 'tag', 'missing_child', 'extra_child', 'text_nodes', 'clusters', 'cluster_offset']);

/**
 * 一处不一致所在元素的机制集合。'book-font' 只对有直接文本的元素有意义（容器的 font-family 不影响它自己的盒）。
 * @param {any} m
 * @param {Record<string, string[]>} features
 * @param {Set<string>} textPaths 参考端 L1 里带直接文本的元素路径
 * @returns {string[]}
 */
function mechanismsOf(m, features, textPaths) {
  if (STRUCTURE_KINDS.has(m.kind)) return ['dom-structure'];
  const f = (features[m.path] ?? []).filter((k) => k !== 'book-font' || textPaths.has(m.path));
  return f.length ? f : ['block'];
}

/**
 * 主因：按 MECHANISM_ORDER 取最靠前的机制。竖排根下每个元素都带 'vertical'，单独一个 'vertical'
 * 区分不出问题，所以竖排时细分为 `vertical/<其次的机制>`（如 vertical/inline、vertical/image）。
 * @param {string[]} mechs
 * @returns {string | null}
 */
export function primaryOf(mechs) {
  const ranked = MECHANISM_ORDER.filter((k) => mechs.includes(k));
  if (ranked[0] !== 'vertical') return ranked[0] ?? null;
  return `vertical/${ranked[1] ?? 'block'}`;
}

/** @param {string[]} xs @returns {Record<string, number>} */
function countBy(xs) {
  /** @type {Record<string, number>} */
  const out = {};
  for (const x of xs) out[x] = (out[x] ?? 0) + 1;
  return out;
}

/**
 * 按机制归类一份 diff。
 * 「源头」取文档顺序上第一个不一致的叶子：祖先盒的尺寸 / 位置差异多半是后代差异的后果，
 * 所以先排除「自己有不一致的后代」的元素，再取文档顺序最靠前者；它的机制作为主因。
 * mechanisms 是全部叶子不一致的机制并集。
 * @param {any[]} mism
 * @param {Record<string, string[]>} features
 * @param {any} refRoot 参考端 L1 根节点
 * @returns {{ pass: boolean, mismatches: number, primary: string | null, mechanisms: string[], kinds: Record<string, number> }}
 */
export function classifyDiff(mism, features, refRoot) {
  /** @type {Map<string, number>} */
  const order = new Map();
  /** @type {Set<string>} */
  const textPaths = new Set();
  const walk = (n) => {
    order.set(n.path, order.size);
    if (n.texts?.length) textPaths.add(n.path);
    for (const c of n.children ?? []) walk(c);
  };
  walk(refRoot);
  // meta 是两端渲染环境不同，没有元素路径，不参与叶子与主因判定。
  const real = mism.filter((m) => m.kind !== 'meta');
  const containers = new Set();
  for (const { path } of real) {
    let p = path;
    while (p) {
      p = p.slice(0, Math.max(0, p.lastIndexOf('/')));
      if (containers.has(p)) break;
      containers.add(p);
    }
  }
  const leaves = real.filter((m) => STRUCTURE_KINDS.has(m.kind) || !containers.has(m.path));
  const mech = new Set();
  for (const m of leaves) for (const k of mechanismsOf(m, features, textPaths)) mech.add(k);
  const first = [...leaves].sort((x, y) => (order.get(x.path) ?? 1e9) - (order.get(y.path) ?? 1e9))[0];
  const firstMech = first ? mechanismsOf(first, features, textPaths) : [];
  return {
    pass: mism.length === 0,
    mismatches: mism.length,
    primary: primaryOf(firstMech),
    mechanisms: MECHANISM_ORDER.filter((k) => mech.has(k)),
    kinds: countBy(mism.map((m) => m.kind)),
  };
}

/**
 * 引擎失败归类。fl-engine 没有结构化错误码（失败一律退出 2、stderr 是自由文本），所以不匹配报错文字：
 * 退出码 101（Rust panic）记 panic；去掉引擎加载不了的 @font-face 后的诊断变体能让引擎跑通，才确认
 * 是字体所致、记 font-face（只看页面里有这类 @font-face 不够：别的原因的失败也会被算进去）；其余记 other。
 * @param {number | null} status
 * @param {boolean} fontFaceConfirmed 诊断变体（同页去掉这类 @font-face）引擎没有报错
 * @returns {string}
 */
export function classifyEngineError(status, fontFaceConfirmed) {
  if (status === 101) return 'engine-error:panic';
  if (fontFaceConfirmed) return 'engine-error:font-face';
  return 'engine-error:other';
}

/**
 * 一次比对结果是不是引擎本身报错（而不是跑通后与参考答案不一致）。
 * @param {{ primary?: string } | undefined} r
 * @returns {boolean}
 */
export function isEngineError(r) {
  return String(r?.primary ?? '').startsWith('engine-error:');
}

/**
 * 只授予引擎当前批次单本书的解包目录，不让路径穿越或目录链接把根指向别处。
 * @param {string} out
 * @param {string} runId
 * @param {string} bookId
 * @returns {string}
 */
export function bookDirectory(out, runId, bookId) {
  if (!/^run-[a-z0-9]{6}$/i.test(runId) || !/^b[0-9]{2,}$/.test(bookId)) {
    throw new Error('书籍批次或编号无效');
  }
  const expected = join(realpathSync(out), runId, 'books', bookId);
  const actual = realpathSync(expected);
  if (relative(expected, actual) !== '' || !statSync(actual).isDirectory()) throw new Error('书籍资源目录无效');
  return actual;
}

/**
 * 引擎渲染 [input]，与参考端 L1（[refName].json）比对并按机制归类。
 * @param {{ engineBin: string, differ: string, hyphen: string | undefined, glyphMetrics: string }} tools
 * @param {import('./profiles.mjs').Profile} p
 * @param {{ caseId: string, input: string, bookRoot: string, dir: string, refName: string, featuresName: string, fontFaceConfirmed: boolean }} c
 * @returns {Record<string, unknown>}
 */
function engineVsReference(tools, p, c) {
  const actual = join(c.dir, `engine.${c.refName}.json`);
  const args = [
    c.input, '--resource-root', c.bookRoot, '--local-images', '--case-id', c.caseId, '--viewport', `${p.width}x${p.height}`, '--dpr', String(p.dpr),
    '--font-size', '16', '--line-height', 'normal', '--matrix-injection', 'none',
    '--glyph-metrics', tools.glyphMetrics, '--out', actual,
  ];
  if (tools.hyphen) args.push('--hyphen-data', tools.hyphen);
  const e = run(tools.engineBin, args);
  if (e.status !== 0) {
    const kind = classifyEngineError(e.status, c.fontFaceConfirmed);
    return { pass: false, primary: kind, mechanisms: [kind] };
  }
  const mism = diffDumps(tools.differ, join(c.dir, `${c.refName}.json`), actual);
  writeJson(join(c.dir, `engine.${c.refName}.diff.json`), mism);
  return classifyDiff(mism, readJson(join(c.dir, `${c.featuresName}.json`)), readJson(join(c.dir, `${c.refName}.json`)).root);
}

/** @param {string[]} argv @returns {void} */
function baseline(argv) {
  const o = {
    out: /** @type {string | undefined} */ (undefined),
    engine: '',
    differ: '',
    hyphen: /** @type {string | undefined} */ (undefined),
    glyphMetrics: /** @type {string | null} */ (null),
    inputs: /** @type {string[]} */ ([]),
  };
  parseArgs(argv, o, {
    '--out': (v) => {
      o.out = v;
    },
    '--engine': (v) => {
      o.engine = v;
    },
    '--differ': (v) => {
      o.differ = v;
    },
    '--hyphen-data': (v) => {
      o.hyphen = v;
    },
    '--glyph-metrics': (v) => {
      o.glyphMetrics = v;
    },
  });
  const out = outDir(o.out);
  if (!o.engine) usage('需要 --engine <fl-engine>');
  if (!o.differ) usage('需要 --differ <fl-conformance>');
  // render 步骤在本机用 Chrome 生成参考答案，默认按本机平台的字体后端对齐；在别处生成的参考须显式指定。
  const glyphMetrics = resolveGlyphMetrics({ explicit: o.glyphMetrics, env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });
  const tools = { engineBin: o.engine, differ: o.differ, hyphen: o.hyphen, glyphMetrics };
  const manifest = loadPrepared(out);
  const profiles = new Map(manifest.profiles.map((p) => [p.id, p]));
  let n = 0;
  for (const b of manifest.books) {
    const bookRoot = bookDirectory(out, manifest.run, b.id);
    for (const c of b.chapters) {
      for (const pid of Object.keys(c.served)) {
        const p = profiles.get(pid);
        const dir = caseDir(join(out, manifest.run), b.id, c.index, pid);
        const info = readJson(join(dir, 'render.json'));
        if (!info.version) throw new Error('上次渲染未完成，请重新执行 render');
        writeJson(join(dir, 'baseline.json'), { caseId: info.caseId });
        /** @type {Record<string, unknown>} */
        const res = { caseId: info.caseId, version: info.version };
        if (!info.ok) res.skipped = 'render-failed';
        else if (info.reference !== 'ok') res.skipped = 'reference-undetermined';
        if (res.skipped) {
          writeJson(join(dir, 'baseline.json'), res);
          continue;
        }
        // 保真（只有分页参考组有）：定格页 vs 原注入页（Chromium 对两者的 L1 应一致）。
        if (existsSync(join(dir, 'live.json'))) {
          const fidelity = diffDumps(o.differ, join(dir, 'live.json'), join(dir, 'frozen.json'));
          res.fidelityMismatches = fidelity.length;
          res.fidelityKinds = countBy(fidelity.map((m) => m.kind));
        }
        // 诊断：去掉引擎加载不了的 @font-face 后的同一页（参考端同样重渲染）。先跑它：严格结果整页报错时，
        // 要靠它跑通与否确认是不是字体所致。
        const diag =
          info.diagFile && (info.diagReferenceProblems ?? []).length === 0
            ? engineVsReference(tools, p, {
                caseId: info.caseId,
                input: info.diagFile,
                bookRoot,
                dir,
                refName: 'diag',
                featuresName: 'diag.features',
                fontFaceConfirmed: false,
              })
            : undefined;
        res.strict = engineVsReference(tools, p, {
          caseId: info.caseId,
          input: info.pageFile,
          bookRoot,
          dir,
          refName: 'frozen',
          featuresName: 'features',
          fontFaceConfirmed: diag !== undefined && !isEngineError(diag),
        });
        if (diag) res.diag = diag;
        writeJson(join(dir, 'baseline.json'), res);
        n++;
      }
    }
  }
  console.log(`baseline 完成：${n} 个用例`);
}

/**
 * 不重跑引擎，按已保存的 diff 重新归类（改了归类规则时用）。
 * @param {string[]} argv
 * @returns {void}
 */
function classify(argv) {
  const o = { out: /** @type {string | undefined} */ (undefined), inputs: /** @type {string[]} */ ([]) };
  parseArgs(argv, o, {
    '--out': (v) => {
      o.out = v;
    },
  });
  const out = outDir(o.out);
  const manifest = loadPrepared(out);
  let n = 0;
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const pid of Object.keys(c.served)) {
        const dir = caseDir(join(out, manifest.run), b.id, c.index, pid);
        const bp = join(dir, 'baseline.json');
        if (!existsSync(bp)) continue;
        const res = readJson(bp);
        if (res.version !== readJson(join(dir, 'render.json')).version) continue;
        for (const [key, ref, feat] of [['strict', 'frozen', 'features'], ['diag', 'diag', 'diag.features']]) {
          const df = join(dir, `engine.${ref}.diff.json`);
          if (!res[key] || isEngineError(res[key]) || !existsSync(df)) continue;
          res[key] = classifyDiff(readJson(df), readJson(join(dir, `${feat}.json`)), readJson(join(dir, `${ref}.json`)).root);
        }
        writeJson(bp, res);
        n++;
      }
    }
  }
  console.log(`classify 完成：${n} 个用例`);
}

// ───────────────────────────── summary ─────────────────────────────

/**
 * 一份比对结果的脱敏形式：计数分桶。
 * @param {any} r
 * @returns {any}
 */
function redactResult(r) {
  if (!r) return undefined;
  return { pass: r.pass, primary: r.primary, mechanisms: r.mechanisms, mismatches: bucket(r.mismatches), kinds: bucketKinds(r.kinds) };
}

/**
 * 「有效」结果：严格结果因 @font-face 加载失败而整页报错时，取诊断变体的结果。
 * @param {any} r 汇总行
 * @returns {any}
 */
function effectiveOf(r) {
  return r.diag && r.strict?.primary === 'engine-error:font-face' ? r.diag : r.strict;
}

/**
 * 由本地 manifest 与各用例的 render.json / baseline.json 生成脱敏汇总（纯函数，便于测试）。
 * 书与章节用本次运行内的匿名编号（bNN / cN，cN 是抽样顺序而不是章节下标）；计数分桶；
 * 错误信息去掉路径与 URL；嵌入字体只给数量级。
 * @param {any} manifest
 * @param {(book: string, chapter: number, profile: string) => { info: any, base: any }} load
 * @returns {any}
 */
export function buildSummary(manifest, load) {
  const languageOf = (b) => {
    const language = String(b.language ?? '').split('-')[0].toLowerCase();
    return /^[a-z]{2,3}$/.test(language) ? language : 'und';
  };
  const modeOf = (mode) => ['horizontal-tb', 'vertical-rl', 'vertical-lr'].includes(mode) ? mode : undefined;
  const groupOf = new Map(manifest.profiles.map((/** @type {any} */ p) => [p.id, p.group]));
  /** @type {any[]} */
  const rows = [];
  for (const b of manifest.books) {
    if (!b.chapters.length) throw new Error('清单没有章节');
    b.chapters.forEach((/** @type {any} */ c, /** @type {number} */ ci) => {
      for (const pid of groupOf.keys()) {
        if (!Object.hasOwn(c.served, pid)) throw new Error('清单缺少已选组合');
        const { info, base } = load(b.id, c.index, pid);
        const group = groupOf.get(pid);
        rows.push({
          group,
          book: b.id,
          chapter: `c${ci + 1}`,
          profile: pid,
          language: languageOf(b),
          writingMode: modeOf(c.served[pid].writingMode),
          viewMode: c.served[pid].viewMode,
          render: info.ok ? 'ok' : 'failed',
          renderError: info.ok ? undefined : (info.errorKind ?? 'render-failed'),
          reference: info.ok ? info.reference : undefined,
          referenceProblems: info.referenceProblems,
          sourceMode: c.sourceMode,
          compatMode: info.compatMode,
          liveCompatMode: info.liveCompatMode,
          restored: info.restored,
          jsErrors: bucket(info.jsErrors),
          freezeNotes: info.freezeNotes && [...new Set(info.freezeNotes.map((note) => note.split(':')[0]))],
          fidelity:
            group === 'paged-reference' && base.fidelityMismatches !== undefined
              ? { ok: base.fidelityMismatches === 0, mismatches: bucket(base.fidelityMismatches), kinds: bucketKinds(base.fidelityKinds) }
              : null,
          diagProblems: bucketKinds(info.diagProblems),
          strict: redactResult(base.strict),
          diag: redactResult(base.diag),
        });
      }
    });
  }
  /** @param {Record<string, number>} o @param {string} k @returns {void} */
  const inc = (o, k) => {
    o[k] = (o[k] ?? 0) + 1;
  };
  /** @type {Record<string, any>} */
  const byProfile = {};
  for (const r of rows) {
    const s = (byProfile[r.profile] ??= {
      group: r.group,
      cases: 0,
      rendered: 0,
      referenceUndetermined: 0,
      fidelityOk: r.group === 'paged-reference' ? 0 : null,
      strictPass: 0,
      strictPrimary: {},
      effectivePass: 0,
      effectivePrimary: {},
      effectiveAny: {},
    });
    s.cases++;
    if (r.render !== 'ok') continue;
    s.rendered++;
    if (r.reference !== 'ok') {
      s.referenceUndetermined++;
      continue;
    }
    if (s.fidelityOk !== null && r.fidelity?.ok) s.fidelityOk++;
    if (r.strict?.pass) s.strictPass++;
    if (r.strict?.primary) inc(s.strictPrimary, r.strict.primary);
    const eff = effectiveOf(r);
    if (eff?.pass) s.effectivePass++;
    if (eff?.primary) inc(s.effectivePrimary, eff.primary);
    for (const m of eff?.mechanisms ?? []) inc(s.effectiveAny, m);
  }
  return {
    codehibiki: manifest.codehibiki,
    chromium: manifest.chromium,
    samplesPerBook: manifest.samples,
    books: manifest.books.map((/** @type {any} */ b) => ({
      id: b.id,
      language: languageOf(b),
      originalWritingMode: modeOf(b.originalWritingMode),
      embeddedFontFamilies: fontCountBucket(b.embeddedFontFamilies),
    })),
    byProfile,
    byGroup: groupChapters(rows),
    rows,
  };
}

/**
 * 按组汇总「受影响章节数」：一章在该组任一组合下命中即计（主因与出现过两种口径）。
 * 参考端无法判定的用例不计入。
 * @param {any[]} rows
 * @returns {Record<string, any>}
 */
export function groupChapters(rows) {
  /** @type {Record<string, any>} */
  const out = {};
  for (const r of rows) {
    const g = (out[r.group] ??= { cases: 0, judged: 0, pass: 0, chapters: new Set(), passAll: new Map(), primary: {}, any: {} });
    const key = `${r.book}/${r.chapter}`;
    g.cases++;
    if (r.render !== 'ok' || r.reference !== 'ok') {
      g.passAll.set(key, false);
      continue;
    }
    g.judged++;
    g.chapters.add(key);
    const eff = effectiveOf(r);
    if (r.strict?.pass) g.pass++;
    g.passAll.set(key, (g.passAll.get(key) ?? true) && Boolean(r.strict?.pass));
    if (eff?.primary) (g.primary[eff.primary] ??= new Set()).add(key);
    for (const m of eff?.mechanisms ?? []) (g.any[m] ??= new Set()).add(key);
  }
  /** @param {Record<string, Set<string>>} o @returns {Record<string, number>} */
  const sizes = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, v.size]).sort((a, b) => b[1] - a[1]));
  return Object.fromEntries(
    Object.entries(out).map(([k, g]) => [
      k,
      {
        cases: g.cases,
        judged: g.judged,
        strictPass: g.pass,
        chapters: g.chapters.size,
        chaptersPassingAllProfiles: [...g.passAll.values()].filter(Boolean).length,
        primaryChapters: sizes(g.primary),
        anyChapters: sizes(g.any),
      },
    ]),
  );
}

/** @param {{version?:string}} info @param {{version?:string}} base @returns {void} */
export function assertSameRender(info, base) {
  if (!info.version || info.version !== base.version) throw new Error('缺当前渲染的对照结果，请执行 baseline');
}

/** 六种主对照配置必须覆盖每本书的每个抽样章节。分页与诊断变体不计入。
 * @param {ReturnType<typeof buildSummary>} result @returns {boolean}
 */
export function allPrimaryPassed(result) {
  const group = result.byGroup.primary;
  if (!group?.cases || group.judged !== group.cases || group.strictPass !== group.cases) return false;
  return expandProfiles([]).filter((p) => p.group === 'primary').every(({ id }) =>
    result.byProfile[id]?.strictPass === group.chapters);
}

/** @param {string[]} argv @param {boolean} check @returns {void} */
function summary(argv, check) {
  const o = { out: /** @type {string | undefined} */ (undefined), inputs: /** @type {string[]} */ ([]) };
  parseArgs(argv, o, {
    '--out': (v) => {
      o.out = v;
    },
  });
  const out = outDir(o.out);
  const manifest = loadPrepared(out);
  const result = buildSummary(manifest, (book, chapter, profile) => {
    const dir = caseDir(join(out, manifest.run), book, chapter, profile);
    const info = readJson(join(dir, 'render.json'));
    const base = existsSync(join(dir, 'baseline.json')) ? readJson(join(dir, 'baseline.json')) : {};
    assertSameRender(info, base);
    return { info, base };
  });
  writeJson(join(out, 'summary.json'), result);
  if (check && !allPrimaryPassed(result)) {
    console.error('阅读器主对照未全过或组合不完整');
    process.exitCode = 1;
  }
  console.log(`summary → ${join(out, 'summary.json')}`);
}

/** @param {string[]} argv */
async function roundtrip(argv) {
  const o = { out: /** @type {string|undefined} */ (undefined), chrome: process.env.CHROME ?? '', codehibiki: '', inputs: [] };
  parseArgs(argv, o, {
    '--out': v => { o.out = v; }, '--chrome': v => { o.chrome = v; }, '--codehibiki': v => { o.codehibiki = v; },
  });
  if (!o.codehibiki || !o.chrome || !existsSync(o.chrome)) usage('需要 --codehibiki 和 --chrome');
  const out = outDir(o.out);
  const manifest = loadPrepared(out);
  const reference = readJson(join(out, 'anchors.json'));
  if (reference.run !== manifest.run || !reference.complete || !reference.pass)
    throw new Error('请先完成同一批次的 anchors 回归');
  const fushi = resolve(o.codehibiki, 'fushi');
  const scheduler = join(fushi, 'tool', 'heavy.dart');
  const exe = join(repo, 'target', 'release', 'examples', process.platform === 'win32' ? 'fl_view_host.exe' : 'fl_view_host');
  if (!existsSync(scheduler) || !existsSync(exe)) throw new Error('需要 Fushi 调度器与 release 宿主');
  const receipt = crypto.randomUUID().replaceAll('-', '');
  const file = join(out, `reopen-${receipt}.json`);
  const env = { ...process.env, FL_READER_ROOT: repo, FL_READER_CASES: out, FL_READER_RESULT: file };
  const test = join(here, 'dart', 'reader_roundtrip_test.dart');
  const runner = commandLine('dart', [scheduler, '--here', '--', resolveExecutable('flutter'),
    'test', '--no-pub', '-r', 'expanded', `--dart-define=FL_READER_BATCH=${receipt}`, test]);
  const result = run(runner.cmd, runner.args, { cwd: fushi, env, ...runner.options });
  const log = `reopen-${receipt}.log`;
  writeFileSync(join(out, log), result.stdout + '\n' + result.stderr);
  if (result.status !== 0 || !existsSync(file)) throw new Error(`数据库与宿主往返失败，见 ${log}`);
  await anchors(['--out', out, '--chrome', o.chrome, '--reopen', receipt]);
}

/** @param {any} cdp @param {string} out @param {any} manifest @param {string} receipt */
async function reopen(cdp, out, manifest, receipt) {
  if (!/^[a-f0-9]{32}$/.test(receipt)) throw new Error('重开批次号无效');
  const source = readJson(join(out, `reopen-${receipt}.json`));
  if (source.run !== manifest.run || !Array.isArray(source.records) || source.records.length !== 8)
    throw new Error('重开批次不完整');
  const file = join(out, `reopen-${receipt}-check.json`);
  const report = { run: manifest.run, complete: false, passed: 0 };
  writeJson(file, report);
  const book = manifest.books.find(/** @param {any} b */ b => b.id === 'b02');
  for (const section of [0, 1]) for (const id of ['desktop-horizontal', 'desktop-vertical', 'phone-horizontal', 'phone-vertical']) {
    const chapter = book.chapters[section];
    const profile = manifest.profiles.find(/** @param {any} p */ p => p.id === id);
    const caseId = `b02/${chapterDir(section)}/${id}`;
    const record = source.records.find(/** @param {any} r */ r => r.caseId === caseId);
    const dir = caseDir(join(out, manifest.run), 'b02', section, id);
    const render = readJson(join(dir, 'render.json'));
    const base = readJson(join(dir, 'baseline.json'));
    assertSameRender(render, base);
    if (!record || !profile?.staticPage || chapter.index !== section || !render.ok ||
        render.caseId !== caseId || base.caseId !== caseId || record.version !== render.version)
      throw new Error('重开记录与参考版本不一致');
    const served = chapter.served[id];
    const boot = resumeBoot(served.boot, record.unit, chapter.study.total);
    const live = await renderPage(cdp, {
      url: pathToFileURL(served.file).href, profile, inject: { engine: served.engine, boot },
      timeout: 30000, freeze: false, features: false, offsets: [record.unit], initialOnly: true,
    });
    if (!live.restored || live.errors.length || live.problems.length ||
        !restoredFromDisk(record, live.study, chapter.study.total)) throw new Error(`旧阅读器重开未命中 ${caseId}`);
    report.passed++;
  }
  report.complete = true;
  writeJson(file, report);
  console.log(`旧阅读器冷启动命中 ${report.passed}/8`);
}

// 与静态参考分开启动真实阅读器。只输出聚合计数，拒绝跨渲染批次拼接。
/** @param {string[]} argv */
async function anchors(argv) {
  const o = { receipt: /** @type {string|undefined} */ (undefined), out: /** @type {string|undefined} */ (undefined), chrome: process.env.CHROME ?? '', inputs: [] };
  parseArgs(argv, o, { '--out': v => { o.out = v; }, '--chrome': v => { o.chrome = v; }, '--reopen': v => { o.receipt = v; } });
  if (!o.chrome || !existsSync(o.chrome)) usage('需要 --chrome');
  const out = outDir(o.out);
  const manifest = loadPrepared(out);
  const report = { version: 1, complete: false, pass: false, run: manifest.run,
    byProfile: /** @type {Record<string,unknown>} */ ({}) };
  const file = join(out, 'anchors.json');
  if (o.receipt === undefined) writeJson(file, report);
  const { proc, transport, profile } = await launch(o.chrome, 30000);
  const off = onInterrupt(() => proc.kill());
  let ok = true;
  try {
    const cdp = await Cdp.connect(transport, 30000);
    const { product } = await cdp.send('Browser.getVersion');
    if (manifest.chromium !== 'chromium/' + product.split('/')[1]) throw new Error('参考端版本与渲染批次不同');
    if (o.receipt !== undefined) {
      try { await reopen(cdp, out, manifest, o.receipt); } finally { cdp.ws.close(); }
      return;
    }
    for (const p of manifest.profiles) {
      const row = { imageCases: 0, imagePassed: 0, cases: 0, restored: 0, valid: 0, samples: 0, js: 0, engine: 0, visits: 0, passed: 0 };
      report.byProfile[p.id] = row;
      for (const book of manifest.books) for (const chapter of book.chapters) {
        const served = chapter.served[p.id];
        const dir = caseDir(join(out, manifest.run), book.id, chapter.index, p.id);
        const info = readJson(join(dir, 'render.json'));
        const base = readJson(join(dir, 'baseline.json'));
        assertSameRender(info, base);
        const id = `${book.id}/${chapterDir(chapter.index)}/${p.id}`;
        if (!chapter.study || !info.ok || info.reference !== 'ok' || !base.strict ||
            isEngineError(base.strict) || info.caseId !== id || base.caseId !== id) {
          throw new Error('缺少学习单位或可信参考，请重跑 prepare、render、baseline');
        }
        const dump = readJson(join(dir, 'engine.frozen.json'));
        if (dump.meta.case_id !== id || dump.meta.variant !== variantId(p)) throw new Error('引擎转储与组合不对应');
        const imageOnly = chapter.imageOnly === true && chapter.study.total === 0;
        const live = await renderPage(cdp, {
          url: pathToFileURL(served.file).href, profile: p,
          inject: { engine: served.engine, boot: served.boot }, timeout: 30000,
          freeze: false, features: false, imageOnly,
          offsets: imageOnly ? undefined : chapter.study.anchors.map(/** @param {number[]} pair */ pair => pair[0]),
        });
        if (imageOnly) {
          // 不制造文本命中。这里要求同一批次的严格几何对照，以及实际阅读器的恢复、解码和非空图片盒。
          row.imageCases++;
          const pass = live.restored && !live.problems.length && !live.errors.length &&
            base.strict.pass === true && validImageChapter(chapter, live.decoded, dump.root);
          writeJson(join(dir, 'image-map.json'), { caseId: id, version: info.version, pass, decoded: live.decoded });
          if (pass) row.imagePassed++;
          else ok = false;
          continue;
        }
        const result = compareStudy(chapter.study, live.study, dump.root, manifest.studySamples);
        row.cases++;
        row.samples += result.samples;
        row.js += result.js;
        row.engine += result.engine;
        row.visits += result.visits;
        if (live.restored) row.restored++;
        if (result.valid) row.valid++;
        const pass = live.restored && !live.problems.length && !live.errors.length && result.pass &&
          validBookmarks(live.study.bookmarks, chapter.study.total, p.staticPage) &&
          validWindows(live.study.windows, chapter.study.total, p.staticPage);
        // 为静态章节宿主保留同批次的 DOM 坐标，不保存脚本原文、字符值或截图。
        writeJson(join(dir, 'anchor-map.json'), {
          caseId: id, version: info.version, pass,
          bookmarks: pass ? live.study.bookmarks : [],
          windows: pass ? live.study.windows : [],
          positions: pass ? live.study.points.map(/** @param {any} p */ p => [p.index, p.path, p.node, p.offset]) : [],
        });
        if (pass) row.passed++;
        else ok = false;
      }
      if (!row.cases) ok = false;
    }
    cdp.ws.close();
    report.complete = true;
    const required = expandProfiles([]);
    report.pass = ok && required.length === manifest.profiles.length &&
      required.every(p => Object.hasOwn(report.byProfile, p.id));
    writeJson(file, report);
    console.log(JSON.stringify(report.byProfile));
    if (!report.pass) process.exitCode = 1;
  } finally {
    off();
    proc.kill();
    await new Promise(resolve => proc.exitCode !== null ? resolve() : proc.once('exit', resolve));
    try { rmSync(profile, { recursive: true, force: true }); } catch { /* Windows 可能仍持有浏览器缓存。 */ }
  }
}

/**
 * 子命令分发。
 * @param {string[]} args
 * @returns {Promise<void>}
 */
async function main(args) {
  const [cmd, ...rest] = args;
  if (cmd === 'prepare') prepare(rest);
  else if (cmd === 'render') await render(rest);
  else if (cmd === 'baseline') baseline(rest);
  else if (cmd === 'anchors') await anchors(rest);
  else if (cmd === 'roundtrip') await roundtrip(rest);
  else if (cmd === 'classify') classify(rest);
  else if (cmd === 'summary' || cmd === 'verify') summary(rest, cmd === 'verify');
  else usage('用法：host.mjs prepare|render|baseline|anchors|roundtrip|classify|summary|verify …（见文件头）');
}

if (isEntryPoint(import.meta.url)) {
  try {
    await main(process.argv.slice(2));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exit(2);
  }
}
