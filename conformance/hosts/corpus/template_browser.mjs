// 隔离的本机 Chrome 运行同一份页面。保留页面自己的 CSS、脚本和字体链。
// 此处只比较内容、方向、脚本和可操作性，不把系统回退字体下的像素计入规范基线。
import { once } from 'node:events';
import { rmSync } from 'node:fs';
import {
  Cdp, createPageTarget, evaluateString, launch, navigateAndWaitLoad, waitEmulatedMetrics,
} from '../../reference/extract.mjs';
import { check, checkOrientation, checkProgression, checkResources, view } from './template_inputs.mjs';
import { verifyPng } from './template_png.mjs';

const policy = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; " +
  "object-src 'none'; connect-src 'none'; worker-src 'none'; media-src 'none'; " +
  "img-src data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; " +
  "script-src 'self' 'unsafe-inline'";

export function response(page, base, request, type, loaded) {
  if (request.method !== 'GET') return null;
  if (type === 'Document' && request.url === base + 'index.html') {
    return { mime:'text/html; charset=utf-8', data:Buffer.from(page.html) };
  }
  if (type === 'Other' && request.url === base + 'favicon.ico') {
    return { mime:'image/x-icon', data:Buffer.alloc(0) };
  }
  for (const [key, asset] of page.assets) {
    if (request.url === base + key && type.toLowerCase() === asset.kind) {
      loaded.add(key);
      return asset;
    }
  }
  return null;
}

// 浏览器侧只返回布尔值、数量以及第一个样本的矩形。跨标签拆成多个字素的 OCR
// 仍按实际文本节点创建 Range，不依赖内联标签数或应用私有选择器。
async function inspect(words, select) {
  await document.fonts.ready;
  await new Promise(ok => requestAnimationFrame(() => requestAnimationFrame(ok)));
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const runs = [];
  const range = new Range();
  let text = '';
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node.parentElement.closest('style,script,noscript,template')) continue;
    if (getComputedStyle(node.parentElement).visibility !== 'visible') continue;
    range.selectNodeContents(node);
    if (![...range.getClientRects()].some(r => r.width > 0 && r.height > 0)) continue;
    runs.push({ node, start:text.length });
    text += node.data;
  }
  function point(at) {
    const run = runs.findLast(item => item.start <= at);
    return [run.node, at - run.start];
  }
  const samples = words.map(word => text.indexOf(word));
  if (samples.some(i => i < 0)) return JSON.stringify({ present:false });
  const start = samples[0];
  const [first, a] = point(start);
  const [last, b] = point(start + words[0].length - 1);
  range.setStart(first, a);
  range.setEnd(last, b + 1);
  function sampleBoxes(word, index) {
    let offset = samples[index];
    return [...word].map(char => {
      const r = new Range();
      r.setStart(...point(offset));
      offset += char.length;
      const [node, end] = point(offset - 1);
      r.setEnd(node, end + 1);
      return r.getBoundingClientRect().toJSON();
    });
  }
  const boxes = select ? words.map(sampleBoxes) : [];
  const rect = select ? DOMRect.fromRect(boxes[0][Math.floor(boxes[0].length / 2)]) :
    range.getBoundingClientRect();
  const hit = document.elementFromPoint(
    (Math.max(0, rect.x) + Math.min(innerWidth, rect.right)) / 2,
    (Math.max(0, rect.y) + Math.min(innerHeight, rect.bottom)) / 2,
  );
  let selected = false;
  if (select) {
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    selected = selection.toString().replace(/\s/g, '') === words[0];
    selection.removeAllRanges();
  }
  return JSON.stringify({
    rect:rect.toJSON(), boxes, selected, hit:Boolean(hit), present:true, nodes:runs.length,
    fine:matchMedia('(any-pointer:fine)').matches, coarse:matchMedia('(pointer:coarse)').matches,
    fonts:[...document.fonts].filter(f => f.status === 'error').length,
  });
}

function intercept(cdp, sid, page, base, loaded) {
  const pending = new Set();
  let failed = false;
  async function reply(event) {
    const { requestId, request, resourceType } = event;
    const resource = response(page, base, request, resourceType, loaded);
    if (!resource) {
      failed = true;
      await cdp.send('Fetch.failRequest', { requestId, errorReason:'BlockedByClient' }, sid);
      return;
    }
    await cdp.send('Fetch.fulfillRequest', {
      requestId, responseCode:200, body:resource.data.toString('base64'),
      responseHeaders:[
        { name:'Content-Type', value:resource.mime },
        { name:'Content-Security-Policy', value:policy },
        { name:'X-Content-Type-Options', value:'nosniff' },
        { name:'Cache-Control', value:'no-store' },
      ],
    }, sid);
  }
  const off = cdp.on('Fetch.requestPaused', sid, event => {
    const job = reply(event).catch(() => { failed = true; }).finally(() => pending.delete(job));
    pending.add(job);
  });
  return { off, async verify() {
    await Promise.all(pending);
    check(!failed, '浏览器请求未获离线包授权');
    checkResources(page, loaded);
  } };
}

async function pageResult(cdp, page) {
  const targetId = await createPageTarget(cdp);
  const base = 'https://' + page.name + '.invalid/';
  const stop = [];
  try {
    const { sessionId:sid } = await cdp.send('Target.attachToTarget', { targetId, flatten:true });
    const resources = intercept(cdp, sid, page, base, new Set());
    let exceptions = 0;
    let logs = 0;
    stop.push(resources.off,
      cdp.on('Runtime.exceptionThrown', sid, () => { exceptions++; }),
      cdp.on('Runtime.consoleAPICalled', sid, event => {
        if (event.type === 'error' || event.type === 'assert') logs++;
      }));
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      cdp.send('Runtime.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns:[{urlPattern:'*://*'}] }, sid),
      cdp.send('Emulation.setDeviceMetricsOverride', {
        width:view.width, height:view.height, deviceScaleFactor:view.dpr, mobile:false,
      }, sid),
      cdp.send('Emulation.setTouchEmulationEnabled', {enabled:page.touch}, sid),
      cdp.send('Emulation.setTimezoneOverride', {timezoneId:'UTC'}, sid),
    ]);
    await waitEmulatedMetrics(cdp, sid, { vw:view.width, vh:view.height, dpr:view.dpr });
    await navigateAndWaitLoad(cdp, sid, base + 'index.html');
    const select = page.name.startsWith('manga-');
    const js = '(' + inspect.toString() + ')(' + JSON.stringify(page.words) + ',' + select + ')';
    const result = JSON.parse(await evaluateString(cdp, sid, js, {awaitPromise:true}));
    check(result.present && result.hit && result.nodes > 0, '浏览器缺少样本或命中目标');
    check(result.fonts === 0, '浏览器字体异常');
    check(page.touch ? result.coarse : result.fine, '浏览器未提供对应指针');
    if (select) check(result.selected === !page.touch, '浏览器拖选与翻页模式不符');
    if (select) {
      check(result.boxes.length === page.words.length);
      page.words.forEach((word, i) => checkProgression(page, word, result.boxes[i]));
    } else {
      checkOrientation(page, result.rect);
    }
    const png = await cdp.send('Page.captureScreenshot', { format:'png', fromSurface:true }, sid);
    verifyPng(png.data, view);
    await resources.verify();
    check(exceptions === 0 && logs === 0, '浏览器页面脚本或日志报错');
    return { nodes:result.nodes, selected:result.selected, exceptions, logs };
  } finally {
    for (const off of stop) off();
    await cdp.send('Target.closeTarget', {targetId}).catch(() => {});
  }
}

export async function withBrowser(chrome, visit) {
  const timeout = 30000;
  const {proc, transport, profile} = await launch(chrome, timeout);
  try {
    const cdp = await Cdp.connect(transport, timeout);
    try {
      const { product } = await cdp.send('Browser.getVersion');
      check(/^(Headless)?Chrome\/[0-9.]+$/.test(product));
      return await visit(page => pageResult(cdp, page), product);
    } finally {
      cdp.ws.close();
    }
  } finally {
    if (proc.exitCode === null && proc.signalCode === null) {
      const close = once(proc, 'exit');
      proc.kill();
      await close;
    }
    rmSync(profile, { recursive:true, force:true, maxRetries:3, retryDelay:100 });
  }
}
