// extract.mjs 中不依赖 Chromium 的确定性保护逻辑的单测（node --test，只用内置模块）。
// 用法：node --test conformance/reference/
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { PassThrough } from 'node:stream';
import { lockedFontHints } from './preload_fonts.mjs';

import {
  PipeTransport,
  waitEmulatedMetrics,
  assertNoBlockedRequests,
  caseIdFor,
  createPageTarget,
  repaintWholeView,
  evaluateString,
  launch,
  navigateAndWaitLoad,
  resolveCaseId,
  unlockedFonts,
} from './extract.mjs';

/** 只含一个元素节点的 DOM.getDocument 结果。 */
const DOC = {
  root: {
    nodeType: 9,
    nodeId: 1,
    children: [{ nodeType: 1, nodeId: 2, localName: 'html', children: [] }],
  },
};

/** @param {number} ms @returns {Promise<void>} */
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

/** @param {number} ms @returns {Promise<never>} 模拟 load 事件迟迟不来、按超时 reject。 */
const loadTimeout = (ms) => new Promise((_, fail) => setTimeout(() => fail(new Error('load 超时')), ms));

test('unlockedFonts：字体查询出错判失败而不是当作无字体', async () => {
  const cdp = {
    send: async (method) => {
      if (method === 'DOM.getDocument') return DOC;
      throw new Error('No node with given id found');
    },
  };
  await assert.rejects(unlockedFonts(cdp, 's'), /字体检查失败：节点 2/);
});

test('unlockedFonts：报告非锁定字体', async () => {
  const cdp = {
    send: async (method) => {
      if (method === 'DOM.getDocument') return DOC;
      return { fonts: [{ familyName: 'Arial', isCustomFont: false, glyphCount: 3 }] };
    },
  };
  assert.deepEqual(await unlockedFonts(cdp, 's'), ['Arial']);
});

test('assertNoBlockedRequests：有拦截记录即抛错并去重', () => {
  assert.doesNotThrow(() => assertNoBlockedRequests([], 'load 后'));
  assert.throws(
    () => assertNoBlockedRequests(['https://a/x', 'https://a/x'], 'load 后'),
    /禁止外网请求（load 后）：\[https:\/\/a\/x\]$/,
  );
});

test('navigateAndWaitLoad：导航失败时 load 等待的超时 reject 不会成为未处理 rejection', async () => {
  /** @type {unknown[]} */
  const unhandled = [];
  const onUnhandled = (e) => unhandled.push(e);
  process.on('unhandledRejection', onUnhandled);
  try {
    const cdp = {
      send: async () => {
        throw new Error('navigate boom');
      },
      once: () => loadTimeout(20),
    };
    await assert.rejects(navigateAndWaitLoad(cdp, 's', 'file:///x.html'), /navigate boom/);
    // 等 load 等待超时 reject 之后再检查。
    await sleep(60);
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }
});

test('navigateAndWaitLoad：Page.navigate 返回 errorText 判失败', async () => {
  const cdp = {
    send: async () => ({ errorText: 'net::ERR_FILE_NOT_FOUND' }),
    once: () => loadTimeout(20),
  };
  await assert.rejects(navigateAndWaitLoad(cdp, 's', 'file:///x.html'), /ERR_FILE_NOT_FOUND/);
  await sleep(40);
});

test('resolveCaseId：语料内用相对路径，外部用例只依赖文件内容', () => {
  const a = mkdtempSync(join(tmpdir(), 'fl-case-a-'));
  const b = mkdtempSync(join(tmpdir(), 'fl-case-b-'));
  try {
    const root = join(a, 'corpus');
    assert.equal(resolveCaseId(join(root, 'smoke', 'latin', 'basic.html'), root), 'smoke/latin/basic.html');

    // 同名同内容、不同绝对路径 → 同一个 case_id；内容变了 → case_id 变。
    writeFileSync(join(a, 'x.html'), '<p>same</p>');
    writeFileSync(join(b, 'x.html'), '<p>same</p>');
    const idA = resolveCaseId(join(a, 'x.html'), root);
    assert.match(idA, /^external\/x-[0-9a-f]{8}\.html$/);
    assert.equal(resolveCaseId(join(b, 'x.html'), root), idA);
    writeFileSync(join(b, 'x.html'), '<p>other</p>');
    assert.notEqual(resolveCaseId(join(b, 'x.html'), root), idA);
  } finally {
    rmSync(a, { recursive: true, force: true });
    rmSync(b, { recursive: true, force: true });
  }
});

test('caseIdFor：显式 --case-root 时取相对路径，根外用例判失败；未显式给时沿用默认规则', () => {
  const a = mkdtempSync(join(tmpdir(), 'fl-case-root-'));
  try {
    const root = join(a, 'work');
    const explicit = { caseRoot: root, caseRootExplicit: true };
    assert.equal(caseIdFor(join(root, 'latin', 'fuzz-1.html'), explicit), 'latin/fuzz-1.html');
    assert.throws(() => caseIdFor(join(a, 'x.html'), explicit), /不在 --case-root 之下/);
    assert.throws(() => caseIdFor(root, explicit), /不在 --case-root 之下/);

    writeFileSync(join(a, 'x.html'), '<p>same</p>');
    const implicit = { caseRoot: root, caseRootExplicit: false };
    assert.match(caseIdFor(join(a, 'x.html'), implicit), /^external\/x-[0-9a-f]{8}\.html$/);
    assert.equal(caseIdFor(join(root, 'smoke', 'a.html'), implicit), 'smoke/a.html');
  } finally {
    rmSync(a, { recursive: true, force: true });
  }
});

test('PipeTransport：按 NUL 切分消息，跨 chunk 拼接，多条消息同 chunk 也能拆开', async () => {
  const toChrome = new PassThrough();
  const fromChrome = new PassThrough();
  const t = new PipeTransport(toChrome, fromChrome);
  /** @type {string[]} */
  const got = [];
  t.addEventListener('message', (ev) => got.push(String(/** @type {MessageEvent} */ (ev).data)));
  const big = 'x'.repeat(5 << 20); // 超过 WebSocket 路径 4 MiB 的上限
  fromChrome.write(Buffer.from(`{"id":1,"r":"${big.slice(0, 3)}`));
  fromChrome.write(Buffer.from(`${big.slice(3)}"}\0{"id":2}\0{"id":`));
  fromChrome.write(Buffer.from('3}\0'));
  await new Promise((ok) => setImmediate(ok));
  assert.equal(got.length, 3);
  assert.equal(JSON.parse(got[0]).r.length, big.length);
  assert.deepEqual(got.slice(1).map((m) => JSON.parse(m).id), [2, 3]);
  /** @type {Buffer[]} */
  const sent = [];
  toChrome.on('data', (d) => sent.push(d));
  t.send('{"id":9}');
  await new Promise((ok) => setImmediate(ok));
  assert.equal(Buffer.concat(sent).toString(), '{"id":9}\0');
});

test('PipeTransport：UTF-8 多字节字符被 chunk 截断时不乱码', async () => {
  const fromChrome = new PassThrough();
  const t = new PipeTransport(new PassThrough(), fromChrome);
  /** @type {string[]} */
  const got = [];
  t.addEventListener('message', (ev) => got.push(String(/** @type {MessageEvent} */ (ev).data)));
  const bytes = Buffer.from('"漢字"\0');
  fromChrome.write(bytes.subarray(0, 2));
  fromChrome.write(bytes.subarray(2));
  await new Promise((ok) => setImmediate(ok));
  assert.deepEqual(got, ['"漢字"']);
});

/**
 * 记录调用的假 CDP：Runtime.evaluate 在一个假的页面全局对象上执行表达式。
 * @param {(expr: string) => any} evaluate
 */
function fakeCdp(evaluate) {
  /** @type {any[]} */
  const calls = [];
  return {
    calls,
    send: async (/** @type {string} */ method, /** @type {any} */ params) => {
      calls.push({ method, params });
      return evaluate(params.expression);
    },
  };
}

test('evaluateString：默认一次取回，非字符串结果与页面异常都抛错，contextId 透传', async () => {
  const cdp = fakeCdp(() => ({ result: { value: 'abc' } }));
  assert.equal(await evaluateString(cdp, 's', '"abc"', { contextId: 7 }), 'abc');
  assert.equal(cdp.calls[0].params.contextId, 7);
  await assert.rejects(evaluateString(fakeCdp(() => ({ result: { value: 1 } })), 's', '1'), /不是字符串/);
  await assert.rejects(
    evaluateString(fakeCdp(() => ({ exceptionDetails: { text: 'boom' } })), 's', 'x'),
    /页面脚本异常：boom/,
  );
});

test('evaluateString：chunkChars（选项或兼容的数字参数）分块取回并清理页面暂存', async () => {
  const value = 'abcdefghij';
  for (const opt of [{ chunkChars: 4 }, 4]) {
    const cdp = fakeCdp((expr) => {
      const m = /\.slice\((\d+), (\d+)\)/.exec(expr);
      if (m) return { result: { value: value.slice(Number(m[1]), Number(m[2])) } };
      if (expr.startsWith('delete')) return { result: { value: true } };
      return { result: { value: value.length } };
    });
    assert.equal(await evaluateString(cdp, 's', 'x', opt), value);
    assert.equal(cdp.calls.filter((c) => /\.slice\(/.test(c.params.expression)).length, 3);
    assert.match(cdp.calls.at(-1).params.expression, /^delete /);
  }
});

test('launch：可执行文件不存在时按 spawn 的 error 事件报错，不挂起', async () => {
  await assert.rejects(launch(join(tmpdir(), 'fl-no-such-chrome', 'chrome.exe'), 5000), /启动 Chromium 失败/);
});

test('launch：子进程提前退出时报错并清理，不挂起', async () => {
  // 用 node 冒充浏览器：它不认识 Chromium 的参数，会立即退出。
  await assert.rejects(launch(process.execPath, 10000), /提前退出/);
});

test('createPageTarget：每个用例单独开窗口（newWindow），避免并发时后台标签页 hidden 不出帧', async () => {
  /** @type {Array<{ method: string, params: any }>} */
  const calls = [];
  const cdp = {
    send: async (/** @type {string} */ method, /** @type {any} */ params) => {
      calls.push({ method, params });
      return { targetId: `t${calls.length}` };
    },
  };
  assert.equal(await createPageTarget(cdp), 't1');
  assert.deepEqual(calls, [{ method: 'Target.createTarget', params: { url: 'about:blank', newWindow: true } }]);
});

test('waitEmulatedMetrics：设备模拟未落地时判失败，落地时放行（#41）', async () => {
  const cdpWith = (/** @type {number[]} */ value) => ({ send: async () => ({ result: { value } }) });
  const want = { vw: 390, vh: 844, dpr: 3 };
  await waitEmulatedMetrics(cdpWith([3, 390, 844]), 's', want);
  await assert.rejects(waitEmulatedMetrics(cdpWith([1, 390, 844]), 's', want), /设备模拟未在导航前生效/);
  await assert.rejects(waitEmulatedMetrics(cdpWith([3, 800, 600]), 's', want), /设备模拟未在导航前生效/);
});

test('waitEmulatedMetrics：在页面里逐帧等设备像素比与视口都送达再比较，等待有上限（#41）', async () => {
  /** @type {any[]} */
  const calls = [];
  const cdp = {
    send: async (/** @type {string} */ method, /** @type {any} */ params, /** @type {string} */ sid) => {
      calls.push({ method, params, sid });
      return { result: { value: [2, 360, 640] } };
    },
  };
  await waitEmulatedMetrics(cdp, 's1', { vw: 360, vh: 640, dpr: 2 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'Runtime.evaluate');
  assert.equal(calls[0].sid, 's1');
  assert.equal(calls[0].params.awaitPromise, true);
  assert.match(calls[0].params.expression, /devicePixelRatio === 2 && innerWidth === 360 && innerHeight === 640/);
  assert.match(calls[0].params.expression, /requestAnimationFrame\(check\)/);
  assert.match(calls[0].params.expression, /performance\.now\(\) \+ \d+/);
});

test('repaintWholeView：先让视图背景整体失效再恢复默认，然后在隔离世界里等帧', async () => {
  /** @type {any[]} */
  const calls = [];
  const cdp = {
    send: async (/** @type {string} */ method, /** @type {any} */ params, /** @type {string} */ sid) => {
      calls.push({ method, params, sid });
      return { result: { value: true } };
    },
  };
  await repaintWholeView(cdp, 's1', 9);
  assert.deepEqual(calls.map((c) => [c.method, c.sid]), [
    ['Emulation.setDefaultBackgroundColorOverride', 's1'],
    ['Emulation.setDefaultBackgroundColorOverride', 's1'],
    ['Runtime.evaluate', 's1'],
  ]);
  // 第一次改成与默认不同的颜色才会失效；第二次不带 color，撤销覆盖、回到默认背景。
  assert.deepEqual(calls[0].params, { color: { r: 0, g: 0, b: 0, a: 0 } });
  assert.deepEqual(calls[1].params, {});
  assert.equal(calls[2].params.contextId, 9);
  assert.equal(calls[2].params.awaitPromise, true);
  const failing = { send: async (/** @type {string} */ m) => (m === 'Runtime.evaluate' ? { exceptionDetails: { text: 'x' } } : {}) };
  await assert.rejects(repaintWholeView(failing, 's1', 9), /等待整页重绘失败/);
});

test('字体预热覆盖栈中后备族、合并重复引用，仅从锁定清单构造本地 URL', () => {
  const hints = lockedFontHints(`
    <style>
      body { font-family: var( --fl-font-hangul, "Other") }
      span { font-family: var(--fl-font-japanese) }
      i { font-family: "FL Noto Sans Thai" }
      @font-face { font-family: "Other"; src: url("https://invalid.test/font.ttf"); }
    </style>`);
  const urls = ['NotoSansKR.ttf', 'NotoSansJP.ttf', 'NotoSerif.ttf', 'NotoSansThai.ttf']
    .map((file) => new URL('../fonts/files/' + file, import.meta.url).href);
  assert.deepEqual(hints.sort(), urls.sort());
  assert.deepEqual(lockedFontHints('var(--fl-font-unknown)'), []);
  assert.deepEqual(lockedFontHints('font-family: "FL Plangothic P1"'), []);
});

test('带脚本的页面同样预热锁定字体，嵌入文档不提前请求字体（#138）', () => {
  const latin = [new URL('../fonts/files/NotoSerif.ttf', import.meta.url).href];
  assert.deepEqual(
    lockedFontHints('<style>p{font:var(--fl-font-latin)}</style><script>void 0</script>'),
    latin,
  );
  assert.deepEqual(
    lockedFontHints('<style>p{font:var(--fl-font-latin)}</style><SCRIPT type="application/fl-steps">[]</SCRIPT>'),
    latin,
  );
  for (const tag of ['iframe', 'object']) {
    assert.deepEqual(lockedFontHints('<style>p{font:var(--fl-font-latin)}</style><' + tag + '>'), []);
  }
});
