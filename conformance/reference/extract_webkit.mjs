#!/usr/bin/env node
// 第二参考端提取器（WebKit，Issue #4）。
// 输出与 Chromium 参考端（extract.mjs）同构的 fl-tree/2 L1 JSON 与 L2 PNG，供 compare_refs.mjs
// 找出双参考引擎分歧，交 conformance/divergences.toml 按 GOVERNANCE.md 裁定。
// 命令行、矩阵注入、用例收集、case_id、fl-tree 提取脚本与输出写出都复用 common.mjs /
// matrix_inject.mjs，页面脚本跑在与 Chromium 端同一个虚拟时钟上（script_clock.mjs），交互步骤同 steps.mjs。
//
// 渲染用 macOS 系统 WebKit（与 Safari 同一引擎），经 wkwebview_host.swift 编译出的宿主驱动（只在 macOS 上跑）：
//     swiftc -O conformance/reference/wkwebview_host.swift -o <宿主路径>
// 用 --wk-host <宿主路径>（或环境变量 FL_WK_HOST）指定。DPR 取实际离屏窗口的 backingScaleFactor，与 --dpr 不符即报错。
// 不用 Playwright 自带的 WebKit 构建：它与 Apple 发布的 WebKit 不是同一版本，而且拦不住 srcdoc 子框架的导航
// （见 wkwebview_host.swift 的导航策略）。
//
// 用法：
//   node conformance/reference/extract_webkit.mjs --wk-host <路径>
//        [--out conformance/out/reference-webkit]
//        [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//        [--writing-mode horizontal-tb|vertical-rl|vertical-lr] [--theme light|dark|sepia]
//        [--ui-scale 1] [--timeout 30000]
//        <用例.html | 目录> ...
// 退出码：0 全部成功；1 有用例失败；2 用法错误或缺驱动。
//
// 判定为失败的情况（宁可红）：
// - 字体回退守卫（font_coverage.mjs 静态模型）发现任何文字会落到锁定字体之外；
// - 字体加载失败；
// - 页面尝试发起 http/https/ws 等外网请求（宿主把页面的代理指向本地拒绝代理，逐条记下被拦的目标）；
// - load 之后页面脚本发起主框架导航（宿主取消并记下）；
// - 交互步骤非法；取样时仍有动画在跑。
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, isAbsolute, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  EXTRACT_JS,
  FONT_ERRORS_JS,
  PRIMARY_FONT_ERRORS_JS,
  assertNoBlockedRequests,
  buildDump,
  collectCases,
  isEntryPoint,
  matrixCliDefaults,
  matrixSetters,
  matrixVariant,
  parseCli,
  resolveCaseId,
  usage,
  validateMatrixCli,
  writeReference,
} from './common.mjs';
import { PAGE_FONT_REPORT_JS, findFontProblems, loadLockedCoverage } from './font_coverage.mjs';
import { buildMatrixInjectScript } from './matrix_inject.mjs';
import { ANIMATIONS_JS, CLOCK_SETTLE_JS, buildScriptClockInjectScript, settleScriptClock } from './script_clock.mjs';
import { STEPS_SOURCE_JS, buildStepExecJs, parseStepBlocks, runStepsFrom, stepVariantId } from './steps.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const FONTS_CSS = resolve(here, '..', 'fonts', 'fonts.css');
const SCRIPT_CLOCK_INJECT = buildScriptClockInjectScript();

// WebKit 可能在首批字体就绪后才发现缺字并加载下一层字体。字素和伪元素的读取本身也会触发布局。
// 在同一次求值中检查整个回退链已稳定并返回报告，避免检查与取样之间又开始加载。
const STABLE_FONT_REPORT_JS = `(() => {
  const before = [...document.fonts].map((face) => face.status);
  const report = ${PAGE_FONT_REPORT_JS};
  if (document.fonts.status !== 'loaded' || report.faces.length !== before.length ||
      report.faces.some((f, i) => f.status === 'loading' || f.status !== before[i])) return false;
  return report;
})()`;

/** 仓库根目录：用例在仓库里时，页面只能读这里（用例、字体、词典资源）。 */
const REPO_ROOT = resolve(here, '..', '..');

/**
 * WKWebView 的文件读取范围：仓库里的用例给仓库根，仓库外的（测试临时目录）只给用例所在目录。
 * @param {string} file
 * @returns {string}
 */
export function readAccessFor(file) {
  const rel = relative(REPO_ROOT, file);
  return rel.startsWith('..') || isAbsolute(rel) ? dirname(file) : REPO_ROOT;
}

/**
 * @typedef {import('./common.mjs').MatrixCliOptions & { timeout: number, wkHost: string }} WebKitOptions
 */

/**
 * 驱动无关的页面接口。
 * @typedef {object} WebKitPage
 * @property {(url: string) => Promise<void>} goto 导航并等 load
 * @property {(expression: string) => Promise<unknown>} evaluate 求值（等 Promise），异常即抛错
 * @property {() => Promise<Buffer>} screenshot 视口 PNG
 * @property {() => Promise<string[]>} blocked 被拦下的外网请求与 load 后的主框架导航（导航记作「导航到 <地址>」）
 * @property {() => Promise<void>} close
 */

/**
 * @typedef {object} WebKitDriver
 * @property {string} engine 写进 meta.engine
 * @property {(opt: { vw: number, vh: number, dpr: number, timeout: number, scripts: string[] }) => Promise<WebKitPage>} newPage
 * @property {() => Promise<void>} close
 */

/**
 * @param {string[]} argv
 * @returns {WebKitOptions}
 */
function parseArgs(argv) {
  /** @type {WebKitOptions} */
  const opt = {
    ...matrixCliDefaults(resolve(here, '..', 'out', 'reference-webkit')),
    timeout: 30000,
    wkHost: process.env.FL_WK_HOST ?? '',
  };
  const setters = {
    ...matrixSetters(opt),
    '--timeout': (v) => {
      opt.timeout = Number(v);
    },
    '--wk-host': (v) => {
      opt.wkHost = v;
    },
  };
  try {
    parseCli(argv, opt, setters);
    validateMatrixCli(opt);
    if (!Number.isInteger(opt.timeout) || opt.timeout < 1000) {
      throw new Error('--timeout 必须是不少于 1000 的整数（毫秒）');
    }
    if (!opt.wkHost || !existsSync(opt.wkHost)) {
      throw new Error(`找不到 WKWebView 宿主：${opt.wkHost}（用 --wk-host 或 FL_WK_HOST 指定，先用 swiftc 编译 wkwebview_host.swift）`);
    }
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  return opt;
}

/**
 * macOS 系统 WebKit 驱动：经标准输入输出驱动 wkwebview_host.swift 编译出的宿主。
 * @param {string} hostPath
 * @param {number} timeout
 * @returns {Promise<WebKitDriver>}
 */
export async function wkwebviewDriver(hostPath, timeout) {
  const proc = spawn(hostPath, [], { stdio: ['pipe', 'pipe', 'inherit'] });
  /** @type {Map<number, { ok: Function, fail: Function, timer: ReturnType<typeof setTimeout> }>} */
  const pending = new Map();
  let nextId = 1;
  createInterface({ input: /** @type {import('node:stream').Readable} */ (proc.stdout) }).on('line', (line) => {
    const msg = JSON.parse(line);
    if (msg.id === 0) {
      // 宿主没能解析的请求：不知道是哪一条，全部判失败。
      for (const p of pending.values()) {
        clearTimeout(p.timer);
        p.fail(new Error(`WKWebView 宿主拒绝了请求：${msg.error}`));
      }
      pending.clear();
      return;
    }
    const p = pending.get(msg.id);
    if (!p) return;
    pending.delete(msg.id);
    clearTimeout(p.timer);
    if (msg.ok) p.ok(msg.value);
    else p.fail(new Error(String(msg.error)));
  });
  proc.on('exit', (code) => {
    for (const p of pending.values()) {
      clearTimeout(p.timer);
      p.fail(new Error(`WKWebView 宿主已退出（${code}）`));
    }
    pending.clear();
  });
  /** @param {object} req @returns {Promise<any>} */
  const call = (req) =>
    new Promise((ok, fail) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        fail(new Error(`WKWebView 宿主命令超时（${timeout}ms）：${JSON.stringify(req).slice(0, 80)}`));
      }, timeout);
      pending.set(id, { ok, fail, timer });
      proc.stdin?.write(`${JSON.stringify({ id, ...req })}\n`);
    });
  const hello = await call({ cmd: 'hello' });
  return {
    engine: `webkit/${hello.webkit}`,
    async newPage({ vw, vh, dpr, scripts }) {
      return {
        goto: async (url) => {
          const readAccess = readAccessFor(fileURLToPath(url));
          const opened = await call({ cmd: 'open', url, readAccess, width: vw, height: vh, scripts });
          if (opened.dpr !== dpr) throw new Error(`离屏窗口 DPR 为 ${opened.dpr}，与 --dpr ${dpr} 不符（WKWebView 不能模拟 DPR）`);
        },
        evaluate: (js) => call({ cmd: 'eval', js }),
        screenshot: async () => Buffer.from(await call({ cmd: 'screenshot' }), 'base64'),
        blocked: async () => {
          const r = /** @type {{ requests: string[], navigations: string[] }} */ (await call({ cmd: 'blocked' }));
          return [...r.requests, ...r.navigations.map((u) => `导航到 ${u}`)];
        },
        close: async () => {
          await call({ cmd: 'close' });
        },
      };
    },
    close: async () => {
      proc.stdin?.end();
      await new Promise((ok) => (proc.exitCode !== null ? ok(undefined) : proc.once('exit', ok)));
    },
  };
}

/**
 * 轮询求值直到返回真值（WebKit 字体回退链稳定），超时即抛错。
 * @param {WebKitPage} page
 * @param {string} expression
 * @param {number} timeout
 * @returns {Promise<unknown>}
 */
async function waitForTruthy(page, expression, timeout) {
  const end = Date.now() + timeout;
  /** @returns {Promise<unknown>} */
  const poll = async () => {
    const v = await page.evaluate(expression);
    if (v) return v;
    if (Date.now() > end) throw new Error(`等待超时（${timeout}ms）：字体回退链未稳定`);
    await new Promise((r) => setTimeout(r, 50));
    return poll();
  };
  return poll();
}

/**
 * 字体守卫：加载失败或静态模型判定会回退到系统字体即抛错。
 * @param {WebKitPage} page
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @param {number} timeout
 * @returns {Promise<void>}
 */
export async function assertLockedFonts(page, coverage, timeout) {
  const report = /** @type {import('./font_coverage.mjs').PageFontReport} */ (
    await waitForTruthy(page, STABLE_FONT_REPORT_JS, timeout)
  );
  const fontErrors = /** @type {string[]} */ (await page.evaluate(FONT_ERRORS_JS));
  const problems = findFontProblems(report, coverage);
  for (const p of /** @type {string[]} */ (await page.evaluate(PRIMARY_FONT_ERRORS_JS))) {
    problems.push(`行盒主字体不是锁定字体 ${p}`);
  }
  if (fontErrors.length || problems.length) {
    const shown = problems.slice(0, 10).join('；');
    const more = problems.length > 10 ? `……共 ${problems.length} 处` : '';
    throw new Error(
      `字体不确定：加载失败 [${fontErrors.join(', ')}]；回退到系统字体 [${shown}${more}]。先跑 node conformance/fonts/fetch_fonts.mjs，并检查用例的 font-family。`,
    );
  }
}

/**
 * 导出当前状态：等字体与两个真实帧，确认没有动画在跑，过字体守卫，取 L1 与截图。
 * @param {WebKitPage} page
 * @param {string} caseId
 * @param {string} variant
 * @param {{ engine: string, out: string, vw: number, vh: number, dpr: number, timeout: number }} ctx
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @returns {Promise<{ dump: object, png: Buffer }>}
 */
async function snapshot(page, caseId, variant, ctx, coverage) {
  await page.evaluate(CLOCK_SETTLE_JS);
  const running = /** @type {string[]} */ (await page.evaluate(ANIMATIONS_JS));
  if (running.length > 0) {
    throw new Error(`取样时仍有动画在跑（引擎不实现动画，不在随机时刻取样）：[${running.join(', ')}]`);
  }
  await assertLockedFonts(page, coverage, ctx.timeout);
  const root = JSON.parse(/** @type {string} */ (await page.evaluate(EXTRACT_JS)));
  const dump = buildDump({ ...ctx, caseId, variant }, root);
  return { dump, png: await page.screenshot() };
}

/**
 * 提取单个用例（初始态 + 交互步骤），全部状态成功才写出。
 * @param {WebKitDriver} driver
 * @param {string} file
 * @param {{ engine: string, variant: string, injectScript: string, out: string, vw: number, vh: number, dpr: number, timeout: number }} ctx
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @returns {Promise<string>}
 */
export async function extractCase(driver, file, ctx, coverage) {
  const caseId = resolveCaseId(file);
  // 虚拟时钟先于矩阵注入与任何页面脚本安装。
  const page = await driver.newPage({ ...ctx, scripts: [SCRIPT_CLOCK_INJECT, ctx.injectScript] });
  try {
    await page.goto(pathToFileURL(file).href);
    assertNoBlockedRequests(await page.blocked(), 'load 前');
    await settleScriptClock((expression) => page.evaluate(expression));
    const steps = parseStepBlocks(/** @type {string[]} */ (await page.evaluate(STEPS_SOURCE_JS)));
    const shots = [await snapshot(page, caseId, stepVariantId(ctx.variant, 0), ctx, coverage)];
    await runStepsFrom(1, steps, shots, (step, k) => runStep(page, step, k, caseId, ctx, coverage));
    assertNoBlockedRequests(await page.blocked(), 'load 后');
    const outBases = shots.map(({ dump, png }) => writeReference(ctx.out, dump, png));
    const stepNote = steps.length > 0 ? `（初始态 + ${steps.length} 步交互）` : '';
    return `✓ ${caseId} → ${relative(process.cwd(), outBases[0])}.json${stepNote}`;
  } finally {
    await page.close();
  }
}

/**
 * 执行第 k 步、结算虚拟时钟，再导出一次。
 * @param {WebKitPage} page
 * @param {import('./steps.mjs').Step} step
 * @param {number} k
 * @param {string} caseId
 * @param {{ engine: string, variant: string, out: string, vw: number, vh: number, dpr: number, timeout: number }} ctx
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @returns {Promise<{ dump: object, png: Buffer }>}
 */
async function runStep(page, step, k, caseId, ctx, coverage) {
  try {
    await page.evaluate(buildStepExecJs(step));
  } catch (e) {
    throw new Error(`交互步骤 ${k}（${step.action}）失败：${e instanceof Error ? e.message : String(e)}`);
  }
  await settleScriptClock((expression) => page.evaluate(expression));
  assertNoBlockedRequests(await page.blocked(), `交互步骤 ${k} 后`);
  return snapshot(page, caseId, stepVariantId(ctx.variant, k), ctx, coverage);
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  /** @type {string[]} */
  let cases = [];
  try {
    cases = collectCases(opt.inputs);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  if (cases.length === 0) usage('没有找到任何 .html 用例');
  const coverage = loadLockedCoverage(FONTS_CSS);
  const driver = await wkwebviewDriver(opt.wkHost, opt.timeout);
  const { vw, vh, variant } = matrixVariant(opt);
  const injectScript = buildMatrixInjectScript(opt);
  const ctx = { engine: driver.engine, variant, injectScript, out: opt.out, vw, vh, dpr: opt.dpr, timeout: opt.timeout };
  let failures = 0;
  // 同一个宿主一次只开一页，用例逐个提取。
  /** @param {number} i @returns {Promise<void>} */
  const extractFrom = async (i) => {
    if (i >= cases.length) return;
    try {
      console.log(await extractCase(driver, cases[i], ctx, coverage));
    } catch (e) {
      failures++;
      console.error(`✗ ${resolveCaseId(cases[i])}：${e instanceof Error ? e.message : String(e)}`);
    }
    return extractFrom(i + 1);
  };
  try {
    await extractFrom(0);
  } finally {
    await driver.close();
  }

  console.log(`${cases.length - failures}/${cases.length} 个用例成功（${driver.engine}，variant ${variant}）`);
  process.exit(failures ? 1 : 0);
}

if (isEntryPoint(import.meta.url)) {
  await main();
}
