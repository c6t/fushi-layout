#!/usr/bin/env node
// #41：用真实提取器比较串行、并发与字体请求延迟时的 L1 JSON、PNG 编码字节。
// CHROME=<路径> node conformance/reference/extract.stress.mjs [--rounds 8] [--concurrency 4]
//     [--font-delay-ms 250] [--case-root <目录>] [提取器的矩阵参数] [用例路径 ...]
// 退出码：0 本轮一致，1 发现差异（保留每份原始输出），2 前置条件或提取出错。
// 默认只重跑报告中的两份语料。每次都在 target 下建空目录，不覆盖或挑选参考答案。
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import {
  caseIdFor, collectCases, corpusRoot, isEntryPoint, matrixCliDefaults, matrixSetters,
  matrixVariant, outputBase, parseCli, validateMatrixCli,
} from './common.mjs';
import { Cdp, extractCase, launchReference } from './extract.mjs';
import { buildMatrixInjectScript } from './matrix_inject.mjs';

/** @param {string[]} argv */
export function parseStressArgs(argv) {
  const opt = {
    ...matrixCliDefaults(resolve(corpusRoot, '../../target')),
    viewport: '390x844', dpr: 3, fontSize: 20, lineHeight: '1.5',
    caseRoot: corpusRoot, caseRootExplicit: true,
    chrome: process.env.CHROME, rounds: 8, concurrency: 4, delay: 250,
  };
  const setters = matrixSetters(opt);
  delete setters['--out'];
  parseCli(argv, opt, {
    ...setters,
    '--chrome': (v) => { opt.chrome = v; },
    '--case-root': (v) => { opt.caseRoot = resolve(v); },
    '--rounds': (v) => { opt.rounds = Number(v); },
    '--concurrency': (v) => { opt.concurrency = Number(v); },
    '--font-delay-ms': (v) => { opt.delay = Number(v); },
  });
  if (!opt.inputs.length) {
    if (opt.caseRoot !== corpusRoot) throw new Error('自定 --case-root 时必须提供用例');
    opt.inputs.push(join(corpusRoot, 'smoke/japanese/vertical.html'), join(corpusRoot, 'features/hangul/vertical.html'));
  }
  validateMatrixCli(opt);
  if (!opt.chrome) throw new Error('需要 --chrome 或 CHROME');
  if (!Number.isSafeInteger(opt.rounds) || opt.rounds < 1) throw new Error('--rounds 必须是正整数');
  if (!Number.isSafeInteger(opt.concurrency) || opt.concurrency < 1) throw new Error('--concurrency 必须是正整数');
  if (!Number.isSafeInteger(opt.delay) || opt.delay < 0 || opt.delay >= 30000) {
    throw new Error('--font-delay-ms 必须为 0 到 29999 之间的整数');
  }
  return opt;
}

/** 只延后本地字体的放行时刻。原来的请求限制、字体守卫、样式与提取顺序全部照常执行。 */
class StressCdp extends Cdp {
  delay = 0;
  delayed = 0;

  /** @param {string} method @param {string | undefined} sid @param {Function} handler */
  on(method, sid, handler) {
    if (method !== 'Fetch.requestPaused' || !this.delay) return super.on(method, sid, handler);
    return super.on(method, sid, (params) => {
      if (params.resourceType !== 'Font' || !params.request.url.startsWith('file:')) return handler(params);
      this.delayed++;
      setTimeout(handler, this.delay, params);
    });
  }
}

/** 连同交互步骤比较整个输出集合，少一步或多一步都算差异。
 * @param {string} baseline @param {string} current
 * @returns {string[]}
 */
export function differentFiles(baseline, current) {
  const oldNames = new Set(readdirSync(baseline));
  const newNames = new Set(readdirSync(current));
  return [...new Set([...oldNames, ...newNames])].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)).filter((f) =>
    !oldNames.has(f) || !newNames.has(f) ||
    !readFileSync(join(baseline, f)).equals(readFileSync(join(current, f))),
  );
}

/** @param {string[]} argv @returns {Promise<number>} */
async function main(argv) {
  const opt = parseStressArgs(argv);
  const files = [...new Set(collectCases(opt.inputs))];
  if (!files.length) throw new Error('无 HTML 用例');
  const cases = files.map((file) => ({ file, caseId: caseIdFor(file, opt) }));
  mkdirSync(opt.out, { recursive: true });
  const root = mkdtempSync(join(opt.out, 'extract-stress-'));
  console.log('原始输出目录', root);
  const { proc, transport, profile } = await launchReference(opt.chrome, 30000);
  const cdp = new StressCdp(transport, 30000);
  try {
    const { product } = await cdp.send('Browser.getVersion');
    const ctx = {
      engine: 'chromium/' + (product.split('/')[1] ?? product), ...matrixVariant(opt),
      injectScript: buildMatrixInjectScript(opt), dpr: opt.dpr,
    };
    console.log(product, ctx.variant, cases.length + ' 个用例');
    const baseline = join(root, 'serial');
    for (const { file, caseId } of cases) {
      await extractCase(cdp, file, caseId, { ...ctx, out: baseline });
    }
    let failures = 0;
    for (const delay of new Set([0, opt.delay])) {
      cdp.delay = delay;
      const count = cases.length * opt.rounds;
      let bad = 0;
      const dir = join(root, 'delay-' + delay);
      // 同一用例的不同轮次可以同时在途，使用各自独立的输出目录。
      for (let i = 0; i < count; i += opt.concurrency) {
        const jobs = Array.from({ length: Math.min(count - i, opt.concurrency) }, async (_, offset) => {
          const index = i + offset;
          const { file, caseId } = cases[index % cases.length];
          const round = 1 + Math.floor(index / cases.length);
          const out = join(dir, String(round));
          await extractCase(cdp, file, caseId, { ...ctx, out });
          const folder = (base) => dirname(outputBase(base, caseId, ctx.variant));
          const diffs = differentFiles(folder(baseline), folder(out));
          if (diffs.length) {
            bad++;
            console.error('差异', delay + 'ms', '第' + round + '轮', caseId, diffs.join(', '));
          }
        });
        await Promise.all(jobs);
      }
      console.log(delay + 'ms，' + opt.concurrency + ' 路并发：' + bad + '/' + count + ' 份与串行不一致');
      failures += bad;
    }
    if (opt.delay && !cdp.delayed) throw new Error('未观察到本地字体请求，不能验证延迟情形');
    return failures ? 1 : 0;
  } finally {
    // 先请浏览器关闭渲染进程并释放用户目录，只有超时才终止主进程。
    const forceExit = setTimeout(() => proc.kill(), 5000);
    try {
      await cdp.send('Browser.close', {}, undefined, 5000).catch(() => {});
      cdp.ws.close();
      if (proc.exitCode === null && proc.signalCode === null) await new Promise((ok) => proc.once('exit', ok));
    } finally {
      clearTimeout(forceExit);
    }
    try {
      rmSync(profile, { recursive: true, force: true, maxRetries: 3 });
    } catch (error) {
      // Windows 的 Chromium 子进程可能尚未释放文件锁，清理失败不能覆盖原始判定。
      console.warn('临时浏览器配置未能清理', error instanceof Error ? error.message : String(error));
    }
  }
}

if (isEntryPoint(import.meta.url)) {
  try {
    process.exitCode = await main(process.argv.slice(2));
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
