// 参考端虚拟时钟的真浏览器测试，两个参考端各跑一遍：
// - Chromium：CHROME=<无头 Chromium 可执行文件>，经 extract.mjs；
// - WebKit（macOS 系统 WebKit）：FL_WK_HOST=<wkwebview_host.swift 编译出的宿主>，经 extract_webkit.mjs。
//   node --test conformance/reference/script_clock.browser.test.mjs
//
// 引擎语义下的期望值（定时器、时间模型、上限、外链脚本顺序）不在这里手抄：它们是语料
// conformance/corpus/dict/mdx/script-clock-*.html，由「引擎对参考端」对照守住。这里只测参考端自己的性质：
// - 同一用例重复提取、并发提取逐字节相同；
// - 浏览器有、引擎没有的真实时间来源（CSS 动画 / 过渡 / Web Animations、子框架）取浏览器的静止状态；
// - 没有确定静止状态的页面、外网请求、load 后的主框架导航、失控的外链脚本链都判失败。
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { corpusRoot, resolveCaseId } from './common.mjs';
import { Cdp, createPageTarget, launch, navigateAndWaitLoad } from './extract.mjs';
import { wkwebviewDriver } from './extract_webkit.mjs';
import { buildScriptClockInjectScript, settleScriptClock } from './script_clock.mjs';

const here = dirname(fileURLToPath(import.meta.url));
/** 串行重复提取的次数。 */
const ROUNDS = 3;
/** 带脚本、受虚拟时钟影响的词典用例。 */
const CLOCK_CASES = [
  'script-clock-timers.html',
  'script-clock-time-model.html',
  'script-clock-cap.html',
  'script-clock-order.html',
  'jquery-entry.html',
].map((name) => join(corpusRoot, 'dict', 'mdx', name));

/** 页面全局 log（与可选的 late）拼成一行。 */
const LOG_JS = "log.join('|') + (typeof late === 'object' ? '#' + late.join(',') : '')";

const dir = mkdtempSync(join(tmpdir(), 'fl-clock-'));
after(() => rmSync(dir, { recursive: true, force: true }));

/**
 * 一个参考端：怎样跑提取器、怎样直接驱动一页。
 * @typedef {object} Backend
 * @property {string} name
 * @property {string | false} skip
 * @property {(out: string, files: string[]) => Promise<{ status: number | null, stderr: string }>} extract
 * @property {(out: string, files: string[]) => Promise<{ status: number | null, stderr: string }>} extractParallel
 *   同时提取多个文件（Chromium：同一浏览器里多页并发；WebKit：每个文件一个提取进程同时跑）
 * @property {(file: string, expr?: string) => Promise<string>} runPage 结算一次后返回 expr 的值（默认页面全局 log）
 */

/**
 * 异步跑一个 node 脚本，收集退出码与 stderr。
 * @param {string[]} args
 * @returns {Promise<{ status: number | null, stderr: string }>}
 */
function runNode(args) {
  return new Promise((ok) => {
    const p = spawn(process.execPath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = '';
    p.stderr.setEncoding('utf8');
    p.stderr.on('data', (d) => (stderr += d));
    p.on('close', (status) => ok({ status, stderr }));
  });
}

const chrome = process.env.CHROME ?? '';
const wkHost = process.env.FL_WK_HOST ?? '';
// 多显示器可同时有不同倍率。测量和提取都使用实际离屏窗口，显式给定的倍率仍须匹配。
const wkSkip = wkHost === '' || !existsSync(wkHost) ? '未设置 FL_WK_HOST（请先编译 wkwebview_host.swift）' : false;
/** @returns {number} */
function measureDpr() {
  const raw = execFileSync(wkHost, ['--measure-dpr', '360', '640'], { encoding: 'utf8', timeout: 30000 });
  const dpr = Number(raw.trim());
  assert.ok(Number.isFinite(dpr) && dpr > 0, '宿主未返回有效窗口倍率');
  return dpr;
}
const wkDpr = wkSkip ? 0 : Number(process.env.FL_WK_DPR ?? measureDpr());
const webkitArgs = (out, files) => [
  join(here, 'extract_webkit.mjs'), '--wk-host', wkHost, '--dpr', String(wkDpr), '--out', out, ...files,
];

test('WebKit：离屏窗口倍率与实际页面一致，显式倍率不符时报错', { skip: wkSkip }, async () => {
  const actual = measureDpr();
  const file = join(dir, 'probe.html');
  writeFileSync(file, '<!doctype html><meta charset="utf-8">');
  assert.equal(Number(await runWebKitPage(file, 'devicePixelRatio')), actual);
  const driver = await wkwebviewDriver(wkHost, 30000);
  try {
    const page = await driver.newPage({ vw: 360, vh: 640, dpr: actual + 1, timeout: 30000, scripts: [] });
    await assert.rejects(page.goto(pathToFileURL(file).href), /与 --dpr .* 不符/);
    await page.close();
  } finally {
    await driver.close();
  }
});

test('WebKit：缺失、非正或非有限的探测尺寸被拒绝', { skip: wkSkip }, () => {
  for (const args of [[], ['360'], ['0', '640'], ['360', '-1'], ['nan', '640'], ['360', 'inf']]) {
    const r = spawnSync(wkHost, ['--measure-dpr', ...args], { encoding: 'utf8', timeout: 30000 });
    assert.equal(r.status, 2);
    assert.equal(r.stdout, '');
    assert.match(r.stderr, /需要正数宽高/);
  }
});

/** @type {Backend[]} */
const backends = [
  {
    name: 'Chromium',
    skip: chrome === '' || !existsSync(chrome) ? '未设置 CHROME（无头 Chromium 可执行文件）' : false,
    extract: (out, files) => runNode([join(here, 'extract.mjs'), '--chrome', chrome, '--out', out, ...files]),
    extractParallel: (out, files) =>
      runNode([join(here, 'extract.mjs'), '--chrome', chrome, '--out', out, '--concurrency', String(files.length), ...files]),
    runPage: (file, expr) => runChromiumPage(file, expr),
  },
  {
    name: 'WebKit',
    skip: wkSkip,
    extract: (out, files) => runNode(webkitArgs(out, files)),
    extractParallel: async (out, files) => {
      const rs = await Promise.all(files.map((f) => runNode(webkitArgs(out, [f]))));
      return rs.find((r) => r.status !== 0) ?? rs[0];
    },
    runPage: (file, expr) => runWebKitPage(file, expr),
  },
];

/**
 * 读出一个用例的全部输出（文件名 → 字节）。
 * @param {string} out
 * @param {string} file
 * @returns {Map<string, Buffer>}
 */
function outputs(out, file) {
  const caseDir = join(out, resolveCaseId(file).replace(/\.html$/, ''));
  const files = existsSync(caseDir) ? readdirSync(caseDir).sort() : [];
  return new Map(files.map((name) => [name, readFileSync(join(caseDir, name))]));
}

/** 按 path 找盒子。 */
function find(node, path) {
  if (node.path === path) return node;
  for (const c of node.children ?? []) {
    const hit = find(c, path);
    if (hit) return hit;
  }
  return undefined;
}

/**
 * @param {Map<string, Buffer>} a
 * @param {Map<string, Buffer>} b
 * @returns {string[]} 不同的文件名
 */
function diff(a, b) {
  const names = [...new Set([...a.keys(), ...b.keys()])].sort();
  return names.filter((n) => !a.has(n) || !b.has(n) || !a.get(n)?.equals(/** @type {Buffer} */ (b.get(n))));
}

/**
 * 经 CDP 跑一页：注入时钟、导航、load 后结算一次。返回 expr 的值（默认页面全局 log）。
 * @param {string} file
 * @param {string} [expr]
 * @returns {Promise<string>}
 */
async function runChromiumPage(file, expr = LOG_JS) {
  const { proc, transport, profile } = await launch(chrome, 30000);
  try {
    const cdp = await Cdp.connect(transport, 30000);
    const targetId = await createPageTarget(cdp);
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    await cdp.send('Page.enable', {}, sid);
    await cdp.send('Runtime.enable', {}, sid);
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: buildScriptClockInjectScript() }, sid);
    const evaluate = async (/** @type {string} */ expression) => {
      const r = await cdp.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }, sid);
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
      return r.result?.value;
    };
    await navigateAndWaitLoad(cdp, sid, pathToFileURL(file).href);
    await settleScriptClock(evaluate);
    const log = await evaluate(expr);
    cdp.ws.close();
    return String(log);
  } finally {
    proc.kill();
    await new Promise((ok) => (proc.exitCode !== null ? ok(undefined) : proc.once('exit', ok)));
    try {
      rmSync(profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁。
    }
  }
}

/**
 * 经 WKWebView 宿主跑一页：时钟随页面注册、导航、load 后结算一次。返回 expr 的值（默认页面全局 log）。
 * @param {string} file
 * @param {string} [expr]
 * @returns {Promise<string>}
 */
async function runWebKitPage(file, expr = LOG_JS) {
  const driver = await wkwebviewDriver(wkHost, 30000);
  try {
    const page = await driver.newPage({ vw: 360, vh: 640, dpr: wkDpr, timeout: 30000, scripts: [buildScriptClockInjectScript()] });
    await page.goto(pathToFileURL(file).href);
    const evaluate = (/** @type {string} */ expression) => page.evaluate(expression);
    await settleScriptClock(evaluate);
    const log = await evaluate(expr);
    await page.close();
    return String(log);
  } finally {
    await driver.close();
  }
}

// 有限动画的静止状态（Chromium / WebKit 播完后的样子，含 fill-mode）。body 的元素子节点依次是：
// - #fw：1ms、fill forwards 的关键帧动画 → 终帧宽 200px；
// - #long：10s、fill forwards → 同样是终帧 200px（不在随机时刻取样，播完）；
// - #nofill：10s、不带 fill → 播完回到基础宽 10px；
// - #api：el.animate(…, { duration: 5000, fill: 'forwards' }) → 150px；
// - #imp：作者写的 !important 过渡，load 时改宽 → 终值 300px；
// - #end：#fw2 的 animationend 监听把它设高 40px（动画结束事件照常派发、处理）；
// - #paused：从一开始就暂停的动画停在起点 → 基础宽 10px；
// - #fw2：带 animationend 监听的 30ms forwards 动画 → 200px。
const ANIMATION_CASE = `<!DOCTYPE html><html><head><style>
body { margin: 0 }
div { width: 10px; height: 4px }
@keyframes g { to { width: 200px } }
#fw { animation: g 1ms forwards }
#long { animation: g 10s forwards }
#nofill { animation: g 10s }
#imp { transition: width 5s linear !important }
#imp.on { width: 300px }
#end { height: 0 }
#paused { animation: g 1s paused }
#fw2 { animation: g 30ms forwards }
</style></head><body>
<div id="fw"></div><div id="long"></div><div id="nofill"></div><div id="api"></div><div id="imp"></div>
<div id="end"></div><div id="paused"></div><div id="fw2"></div>
<script>
document.getElementById('api').animate([{ width: '10px' }, { width: '150px' }], { duration: 5000, fill: 'forwards' });
document.getElementById('fw2').addEventListener('animationend', function () {
  document.getElementById('end').style.height = '40px';
});
addEventListener('load', function () { var el = document.getElementById('imp'); void el.offsetWidth; el.classList.add('on'); });
</script></body></html>`;

// 子框架照常加载、渲染并执行脚本，同源子框架（srcdoc、脚本动态插入的）与主框架共用同一个虚拟时钟：
// 定时器按虚拟时刻与主框架的交错触发，Date / performance 读同一个时钟；iframe 照常触发 load。
// 文件 URL 的子框架在 WebKit 里是另一个源（宿主不开文件互访），这里只断言它加载完成。
const CHILD_CASE = '<!DOCTYPE html><p>child</p>';
const FRAMES_CASE = `<!DOCTYPE html><html><body><script>var log = []; var loads = [];</script>
<iframe id="a" src="child.html" onload="loads.push('a')"></iframe>
<iframe id="b" onload="loads.push('b')" srcdoc="<script>parent.log.push('b-src:' + performance.now() + ':' + (Date.now() === parent.Date.now())); setTimeout(function () { parent.log.push('b-timer:' + (Date.now() - 1700000000000)); }, 10); setTimeout(function () { parent.log.push('b-late:' + (Date.now() - 1700000000000)); }, 30)</script>"></iframe>
<script>
var dyn = document.createElement('iframe');
dyn.srcdoc = "<script>setTimeout(function () { parent.log.push('dynamic-timer:' + performance.now()); }, 25)<\\/script>";
document.body.appendChild(dyn);
setTimeout(function () { log.push('main-timer:' + (Date.now() - 1700000000000)); }, 20);
addEventListener('load', function () {
  log.push('load:' + loads.sort().join(','));
  // load 之后插入的子框架：结算要等它加载完（其脚本照常执行），取样时已渲染。
  var late = document.createElement('iframe');
  late.srcdoc = "<p>late</p><script>parent.late.push('late-src')<\\/script>";
  late.onload = function () { window.late.push('late-load'); };
  document.body.appendChild(late);
});
var late = [];
</script></body></html>`;

// postMessage 的来源与排队位置：浏览器按调用时的 incumbent realm 定 event.source，参考端不包装 postMessage，
// 来源不会变成目标窗口自己（子框架回信 e.source.postMessage 须回到主框架）。没有投递的发送（targetOrigin
// 不匹配被丢弃、序列化抛 DataCloneError）不占排队位置、不拖住结算：主框架的两个 0 ms 定时器夹着这些发送，
// 投递的那条排在 t1、t2 之间，子框架的回信排在它发送之前最近注册的定时器（t2）之后。
const MESSAGE_CASE = `<!DOCTYPE html><html><body><script>var log = [];
addEventListener('message', function (e) { log.push('main:' + e.data + ':' + (e.source === frames[0])); });</script>
<iframe srcdoc="<script>addEventListener('message', function (e) { parent.log.push('child:' + e.data + ':' + (e.source === parent)); e.source.postMessage('re-' + e.data, '*'); })</script>"></iframe>
<script>
addEventListener('load', function () {
  setTimeout(function () { log.push('t1'); }, 0);
  frames[0].postMessage('drop', 'https://example.invalid');
  try { frames[0].postMessage(function () {}, '*'); } catch (e) { log.push('throw:' + e.name); }
  frames[0].postMessage('m', '*');
  setTimeout(function () { log.push('t2'); }, 0);
});
</script></body></html>`;

/** postMessage 排队语料与结算后 #order 的内容。 */
const POST_MESSAGE_CASES = [
  ['script-clock-post-message-held.html', 't1 m1 t2 m2 t3 t4 m3 t5'],
  ['script-clock-post-message-argument-timer.html', 'arg1 m1#1 after1#2 arg2 s#3 after2'],
  ['script-clock-post-message-read-only.html', 'load:7:1,2 a#1:7 b#2 c#3'],
  ['iframe-post-message-removed.html', 't1 kept-re:first t2:none t3'],
];

for (const b of backends) {
  // 每个参考端各用一个目录，同一台机器上两个都跑时互不覆盖。
  const bdir = join(dir, b.name);
  mkdirSync(bdir);

  test(`${b.name}：带脚本的词典用例重复提取与并发提取逐字节相同`, { skip: b.skip }, async () => {
    const first = join(bdir, 'clock-0');
    const r = await b.extract(first, CLOCK_CASES);
    assert.equal(r.status, 0, r.stderr);
    const base = CLOCK_CASES.map((f) => outputs(first, f));
    for (const m of base) assert.ok(m.size > 0);
    for (let i = 1; i < ROUNDS; i++) {
      const out = join(bdir, `clock-${i}`);
      const again = await b.extract(out, CLOCK_CASES);
      assert.equal(again.status, 0, again.stderr);
      CLOCK_CASES.forEach((f, j) => assert.deepEqual(diff(base[j], outputs(out, f)), [], `第 ${i + 1} 次串行提取 ${f}`));
    }
    const parallel = join(bdir, 'clock-parallel');
    const p = await b.extractParallel(parallel, CLOCK_CASES);
    assert.equal(p.status, 0, p.stderr);
    CLOCK_CASES.forEach((f, j) => assert.deepEqual(diff(base[j], outputs(parallel, f)), [], `并发提取 ${f}`));
  });

  test(`${b.name}：有限的 CSS 动画、过渡与 Web Animations 取播完后的静止状态（含 fill-mode）`, { skip: b.skip }, async () => {
    const file = join(bdir, 'animations.html');
    writeFileSync(file, ANIMATION_CASE);
    const out = join(bdir, 'out-animations');
    const r = await b.extract(out, [file]);
    assert.equal(r.status, 0, r.stderr);
    const dumps = [...outputs(out, file)].filter(([name]) => name.endsWith('.json'));
    assert.equal(dumps.length, 1);
    const root = JSON.parse(dumps[0][1].toString('utf8')).root;
    const rect = (/** @type {number} */ i) => find(root, `1/${i}`).rect;
    assert.equal(rect(0).width, 200, '#fw');
    assert.equal(rect(1).width, 200, '#long');
    assert.equal(rect(2).width, 10, '#nofill');
    assert.equal(rect(3).width, 150, '#api');
    assert.equal(rect(4).width, 300, '#imp');
    assert.equal(rect(5).height, 40, '#end');
    assert.equal(rect(6).width, 10, '#paused');
    assert.equal(rect(7).width, 200, '#fw2');
  });

  for (const [name, html] of [
    ['css-infinite', '<div style="width:10px;height:4px;animation:g 1s linear infinite"></div>'],
    ['css-infinite-important', '<div style="width:10px;height:4px;animation:g 1s linear infinite !important"></div>'],
    [
      'api-infinite',
      '<div id="x" style="width:10px;height:4px"></div><script>document.getElementById("x").animate([{ width: "10px" }, { width: "50px" }], { duration: 100, iterations: Infinity });</script>',
    ],
  ]) {
    test(`${b.name}：无限动画没有静止状态，判失败（${name}）`, { skip: b.skip }, async () => {
      const file = join(bdir, `${name}.html`);
      writeFileSync(
        file,
        `<!DOCTYPE html><html><head><style>@keyframes g { to { width: 200px } }</style></head><body>${html}</body></html>`,
      );
      const out = join(bdir, `out-${name}`);
      const r = await b.extract(out, [file]);
      assert.equal(r.status, 1);
      assert.match(r.stderr, /无限动画/);
      assert.equal(outputs(out, file).size, 0);
    });
  }

  test(`${b.name}：子框架加载、渲染并执行脚本，与主框架共用同一个虚拟时钟`, { skip: b.skip }, async () => {
    const sub = join(bdir, 'frames');
    mkdirSync(sub);
    writeFileSync(join(sub, 'child.html'), CHILD_CASE);
    const file = join(sub, 'frames.html');
    writeFileSync(file, FRAMES_CASE);
    const expected = 'b-src:0:true|load:a,b|b-timer:10|main-timer:20|dynamic-timer:25|b-late:30#late-src,late-load';
    for (let i = 0; i < 3; i++) assert.equal(await b.runPage(file), expected, `第 ${i + 1} 次`);
  });

  test(`${b.name}：postMessage 的来源是调用方窗口，没有投递的发送不占排队位置`, { skip: b.skip }, async () => {
    const file = join(bdir, 'messages.html');
    writeFileSync(file, MESSAGE_CASE);
    const expected = 'throw:DataCloneError|t1|child:m:true|t2|main:re-m:true';
    for (let i = 0; i < 3; i++) assert.equal(await b.runPage(file), expected, `第 ${i + 1} 次`);
  });

  // 先取出后调用、实参里注册定时器、只读不调、发给随即移除的子框架：与引擎同一排队顺序与定时器 id
  // （期望值即语料的引擎语义；这里在两个参考端上各跑一遍，WebKit 没有「引擎对参考端」对照）。
  for (const [name, expected] of POST_MESSAGE_CASES) {
    test(`${b.name}：postMessage 排队顺序（${name}）`, { skip: b.skip }, async () => {
      const file = join(corpusRoot, 'dict', 'mdx', name);
      for (let i = 0; i < 2; i++) assert.equal(await b.runPage(file, "order.join(' ')"), expected, `第 ${i + 1} 次`);
    });
  }

  test(`${b.name}：一次结算里动态外链脚本超过上限判失败（不靠墙钟兜底）`, { skip: b.skip }, async () => {
    const sub = join(bdir, 'chain');
    mkdirSync(sub);
    writeFileSync(
      join(sub, 'chain.js'),
      "var s = document.createElement('script'); s.src = 'chain.js'; document.body.appendChild(s);",
    );
    const file = join(sub, 'chain.html');
    writeFileSync(
      file,
      `<!DOCTYPE html><html><body><script>addEventListener('load', function () {
  var s = document.createElement('script'); s.src = 'chain.js'; document.body.appendChild(s);
});</script></body></html>`,
    );
    const out = join(bdir, 'out-chain');
    const r = await b.extract(out, [file]);
    assert.equal(r.status, 1);
    assert.match(r.stderr, /动态外链脚本超过上限 256/);
  });

  for (const [name, html] of [
    ['net-img', '<img src="http://example.com/a.png">'],
    ['net-script', '<script src="https://example.org/x.js"></script>'],
    ['net-fetch', "<script>addEventListener('load', function () { setTimeout(function () { fetch('https://example.net/api').catch(function () {}); }, 10); });</script>"],
  ]) {
    test(`${b.name}：页面请求外网资源判失败（${name}）`, { skip: b.skip }, async () => {
      const file = join(bdir, `${name}.html`);
      writeFileSync(file, `<!DOCTYPE html><html><body>${html}</body></html>`);
      const out = join(bdir, `out-${name}`);
      const r = await b.extract(out, [file]);
      assert.equal(r.status, 1, r.stderr);
      assert.match(r.stderr, /禁止外网请求/);
      assert.equal(outputs(out, file).size, 0);
    });
  }

  test(`${b.name}：load 后脚本发起主框架导航判失败`, { skip: b.skip }, async () => {
    const file = join(bdir, 'navigate.html');
    writeFileSync(
      file,
      `<!DOCTYPE html><html><body><script>addEventListener('load', function () {
  location.hash = 'same-document';
  setTimeout(function () { location.href = 'animations.html'; }, 50);
});</script></body></html>`,
    );
    const out = join(bdir, 'out-navigate');
    const r = await b.extract(out, [file]);
    assert.equal(r.status, 1, r.stderr);
    assert.match(r.stderr, /导航到 .*animations\.html/);
  });

  if (b.name === 'Chromium') {
    test('Chromium：带脚本页面预热锁定字体，解析期同步布局读到锁定字体度量（#138）', { skip: b.skip }, async () => {
      const files = [
        join(corpusRoot, 'dict', 'mdx', 'dom-api-layout-batch.html'),
        join(corpusRoot, 'dict', 'mdx', 'dom-api-scroll-origin.html'),
      ];
      const out = join(bdir, 'out-preload-script');
      const r = await b.extract(out, files);
      assert.equal(r.status, 0, r.stderr);
      const readStep0 = (/** @type {string} */ file) => {
        const entry = [...outputs(out, file)].find(([name]) => name.endsWith('.json') && !name.includes('-step'));
        assert.ok(entry, `缺少初始态 JSON：${file}`);
        return JSON.parse(entry[1].toString('utf8')).root;
      };
      const textOf = (/** @type {any} */ node) =>
        (node.texts ?? []).flatMap((/** @type {any} */ t) => t.clusters.map((/** @type {any} */ c) => c.text)).join('');
      const batchRoot = readStep0(files[0]);
      assert.equal(find(batchRoot, '1/0/0').rect.height, 84, '锁定字体下三列对齐为 84px（回退字体会误读为 64px）');
      const scrollRoot = readStep0(files[1]);
      assert.equal(
        textOf(find(scrollRoot, '1/3')),
        'forms 0 / -68 of 160; ex -64 of 70; up -90 of 90, 0',
        '锁定日语字体下竖排溢出应为 90px（回退字体会误读为 105px）',
      );
    });
  }
}
