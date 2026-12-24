// 提取器并发页面的真浏览器测试：多个用例页面同时存在时每个都必须可见、能出帧。
// 需要无头 Chromium：CHROME=<可执行文件> node --test conformance/reference/extract.browser.test.mjs
// 未设置 CHROME 时跳过（纯函数部分见 extract.test.mjs）。
import assert from 'node:assert/strict';
import { existsSync, readFileSync, rmSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { setTimeout as wait } from 'node:timers/promises';

import { Cdp, EXTRACT_JS, createPageTarget, evaluateString, launchReference, navigateAndWaitLoad } from './extract.mjs';
import { SETTLE_JS } from './steps.mjs';

const chrome = process.env.CHROME ?? '';
const skip = chrome === '' || !existsSync(chrome) ? '未设置 CHROME（无头 Chromium 可执行文件）' : false;

/** 与 extract.mjs 默认 --concurrency 上限一致。 */
const PAGES = 4;
/** 两帧在可见页面里是毫秒级；给足余量，但远小于提取器的 30 秒 CDP 超时。 */
const SETTLE_TIMEOUT_MS = 10000;

/** @type {{ proc: import('node:child_process').ChildProcess, profile: string } | undefined} */
let browser;
/** @type {Cdp | undefined} */
let cdp;

before(async () => {
  if (skip) return;
  const launched = await launchReference(chrome, 30000);
  browser = launched;
  cdp = await Cdp.connect(launched.transport, 30000);
});

after(async () => {
  cdp?.ws.close();
  if (browser) {
    browser.proc.kill();
    await new Promise((ok) => (browser?.proc.exitCode !== null ? ok(undefined) : browser.proc.once('exit', ok)));
    try {
      rmSync(browser.profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁；临时目录留给系统清理，不影响结果。
    }
  }
});

test('并发创建的用例页面都可见，SETTLE_JS（等两帧）都能完成', { skip }, async () => {
  const c = /** @type {Cdp} */ (cdp);
  // 与提取器的 worker 池一样，同时创建多个页面并全部保持打开。
  const targetIds = await Promise.all(Array.from({ length: PAGES }, () => createPageTarget(c)));
  try {
    const sids = await Promise.all(
      targetIds.map(async (targetId) => {
        const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
        return /** @type {string} */ (sessionId);
      }),
    );
    const states = await Promise.all(
      sids.map(async (sid) => {
        const r = await c.send(
          'Runtime.evaluate',
          { expression: 'document.visibilityState', returnByValue: true },
          sid,
        );
        return r.result?.value;
      }),
    );
    assert.deepEqual(states, Array(PAGES).fill('visible'));
    const settled = await Promise.all(
      sids.map(async (sid) => {
        const r = await c.send(
          'Runtime.evaluate',
          { expression: SETTLE_JS, awaitPromise: true, returnByValue: true },
          sid,
          SETTLE_TIMEOUT_MS,
        );
        return r.result?.value;
      }),
    );
    assert.deepEqual(settled, Array(PAGES).fill(true));
  } finally {
    await Promise.all(targetIds.map((targetId) => c.send('Target.closeTarget', { targetId }).catch(() => {})));
  }
});

test('EXTRACT_JS 输出 fl-tree/2 逐段矩形：跨栏的块与跨行的行内盒有 fragments，未分段的省略', { skip }, async () => {
  const c = /** @type {Cdp} */ (cdp);
  const html =
    '<body style="margin:0">' +
    '<div style="columns:2;column-gap:0;column-fill:auto;width:200px;height:40px"><p style="margin:0;height:80px"></p></div>' +
    '<div style="width:60px;font:20px monospace"><span>aaa bbb ccc</span></div>' +
    '</body>';
  const targetId = await createPageTarget(c);
  try {
    const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
    const sid = /** @type {string} */ (sessionId);
    await c.send('Page.enable', {}, sid);
    await navigateAndWaitLoad(c, sid, `data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
    const root = JSON.parse(await evaluateString(c, sid, EXTRACT_JS));
    const body = root.children[1];
    const [cols, wrap] = body.children;
    // 跨两栏的块：两段等高，第二段在第二栏。
    const p = cols.children[0];
    assert.equal(p.fragments.length, 2);
    assert.equal(p.fragments[0].height, 40);
    assert.equal(p.fragments[1].x - p.fragments[0].x, 100);
    // 多栏容器本身与普通块不分段，fragments 省略。
    assert.equal(cols.fragments, undefined);
    assert.equal(wrap.fragments, undefined);
    // 跨三行的行内盒：按行序逐段，并集即 rect。
    const span = wrap.children[0];
    assert.equal(span.fragments.length, 3);
    assert.ok(span.fragments[0].y < span.fragments[1].y && span.fragments[1].y < span.fragments[2].y);
    assert.deepEqual(Object.keys(span), ['path', 'tag', 'rect', 'fragments', 'texts']);
  } finally {
    await c.send('Target.closeTarget', { targetId }).catch(() => {});
  }
});

// Canvas 的 drawImage 对动画图像取默认静帧，本例 WebP 的默认静帧是首帧。
// 左右两块使用同一张非零偏移的图，不依赖引擎产物、浏览器启动时间或机器速度。
test('动画 WebP 在加载后与多轮截图中都停在首帧', { skip }, async () => {
  const c = /** @type {Cdp} */ (cdp);
  const input = new URL('../../crates/fl_engine/tests/corpus/images-webp.html', import.meta.url);
  const urls = readFileSync(input, 'utf8').match(/data:image\/webp;base64,[A-Za-z0-9+/=]+/g) ?? [];
  const src = urls.find((s) => Buffer.from(s.split(',')[1], 'base64').includes('ANIM'));
  assert.ok(src, '缺少动画 WebP 样本');
  const html = '<!doctype html><style>body{margin:0;display:flex}img,canvas{width:60px;height:50px;image-rendering:pixelated}</style>' +
    `<img src="${src}" alt=""><canvas width="6" height="5"></canvas>`;
  const targetId = await createPageTarget(c);
  try {
    const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
    const sid = /** @type {string} */ (sessionId);
    await c.send('Page.enable', {}, sid);
    await navigateAndWaitLoad(c, sid, `data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
    const ready = await evaluateString(c, sid, `(async () => {
      const img = document.images[0];
      await img.decode();
      const ctx = document.querySelector('canvas').getContext('2d');
      ctx.drawImage(img, 0, 0);
      const bytes = ctx.getImageData(0, 0, 6, 5).data;
      return [img.naturalWidth, img.naturalHeight, bytes.some(v => v !== 0)].join(',');
    })()`, { awaitPromise: true });
    assert.equal(ready, '6,5,true');
    const tile = async (/** @type {number} */ x) => {
      const clip = { x, y: 0, width: 60, height: 50, scale: 1 };
      return (await c.send('Page.captureScreenshot', { format: 'png', clip }, sid)).data;
    };
    const expected = await tile(60);
    assert.ok(expected?.length);
    // 两帧各持续 100ms。交替使用不同间隔，覆盖多次循环。
    for (const ms of [0, 53, 81, 37, 111, 63, 42, 89]) {
      await wait(ms);
      assert.ok((await tile(0)) === expected, '动画图像与首帧不同');
    }
  } finally {
    await c.send('Target.closeTarget', { targetId }).catch(() => {});
  }
});
