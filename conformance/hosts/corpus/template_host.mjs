// 通过 fl_view_host 的标准输入输出协议验证真实脚本会话。输入限于已锁定的内存包，
// 页面请求不能决定磁盘文件名，出错时也不打印子进程或文档的原始内容。
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { lstatSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { assetFor, check, checkOrientation, checkProgression, checkResources, repo, view, visible } from './template_inputs.mjs';
import { verifyPng } from './template_png.mjs';

function u32(n) {
  const data = Buffer.alloc(4);
  data.writeUInt32LE(n);
  return data;
}

async function* messages(stream) {
  const parts = [];
  let length = 0;
  for await (const chunk of stream) {
    let from = 0;
    while (from < chunk.length) {
      const end = chunk.indexOf(10, from);
      const part = chunk.subarray(from, end < 0 ? chunk.length : end);
      length += part.length;
      check(length <= 16 * 1024 * 1024);
      parts.push(part);
      if (end < 0) break;
      const row = JSON.parse(Buffer.concat(parts, length));
      check(row.protocol === 1 && !Object.hasOwn(row, 'error'), '宿主拒绝页面或请求');
      yield row;
      parts.length = 0;
      length = 0;
      from = end + 1;
    }
  }
  check(length === 0);
}

function pipe(child, page, loaded) {
  const replies = messages(child.stdout);
  let failed = false;
  child.stdin.on('error', () => { failed = true; });
  function send(data) {
    check(!failed && child.stdin.writable, '宿主无法接收数据');
    child.stdin.write(data);
  }
  async function read() {
    const { done, value } = await replies.next();
    check(!failed && !done, '宿主未返回完整帧');
    return value;
  }
  return {
    async init(fonts) {
      send(u32(fonts.length));
      for (const font of fonts) {
        send(u32(0));
        send(u32(font.length));
        send(font);
      }
      check((await read()).fonts === fonts.length);
    },
    async call(request) {
      const line = Buffer.from(JSON.stringify({protocol:1, request}) + '\n');
      check(line.length <= 1048576);
      send(line);
      for (let count = 0; count < 256; count++) {
        const reply = await read();
        if (!Object.hasOwn(reply, 'resource')) return reply;
        const asset = assetFor(page, reply.resource);
        check(asset, '页面申请了包外资源或资源用途不符');
        loaded.add(reply.resource.key);
        send(u32(asset.data.length));
        send(asset.data);
      }
      throw new Error('资源请求过多');
    },
  };
}

const isCount = n => Number.isSafeInteger(n) && n >= 0;
const versionOf = ({document, revision}) => ({document, revision});
function checkVersion(frame, version) {
  check(frame.document === version.document && frame.revision === version.revision, '版本不一致');
}

export function checkFrame(frame, page) {
  check(frame.schema === 'fl-display/2' && frame.dpr === view.dpr &&
    frame.viewport?.length === 2 && frame.viewport[0] === view.width && frame.viewport[1] === view.height &&
    isCount(frame.document) && frame.document > 0 && isCount(frame.revision), '宿主帧元数据不完整');
  verifyPng(frame.png, view);
  const d = frame.diagnostics;
  check(d?.static_fallback === false && d.script_errors === (page.scripts ? 0 : null), '脚本失败或静态回退');
  check(page.scripts ? d.console_errors === 0 : !Object.hasOwn(d,'console_errors'), '控制台报错或断言失败');
  check(d.permission_denied === 0 && d.resource_errors === 0, '资源异常或缺少授权');
  const css = [d.unknown_properties, d.unknown_at_rules, d.rejected_selectors, d.unsupported_values];
  check(css.every(isCount));
  const entries = frame.semantics;
  check(Array.isArray(entries) && entries.length > 0 && entries.every(e => typeof e.label === 'string'));
  const labels = entries.map(e => e.label).join('');
  check(page.words.every(word => labels.includes(word)), '语义树缺少正文');
  const first = entries.find(e => e.label.includes(page.words[0]) && visible(e.rect));
  checkOrientation(page, first?.rect);
  return { count:entries.length, rect:first.rect, css };
}

export async function exercise(host, page) {
  const frame = await host.call({
    op:'load_resilient', html:page.html, scripts:page.scripts,
    ...(page.scripts ? { report_console:true } : {}),
    view:{ ...view, font_size:16, theme:'light', pointers:page.touch ? ['coarse'] : ['fine_hover'], writing_mode:page.vertical ? 'vertical-rl' : 'horizontal-tb' },
  });
  const { count, rect, css } = checkFrame(frame, page);
  const version = versionOf(frame);
  for (const query of page.words) {
    const result = await host.call({op:'search', version, query});
    checkVersion(result, version);
    check(isCount(result.matches) && result.matches > 0 &&
      Array.isArray(result.overlay) && result.overlay.length, '搜索缺失或没有选区几何');
    if (page.name.startsWith('manga-')) {
      checkProgression(page, query, result.overlay.filter(op => op.op === 'box').map(op => op.rect));
    }
  }
  const x = (Math.max(0,rect.x) + Math.min(view.width,rect.x + rect.width)) / 2;
  const y = (Math.max(0,rect.y) + Math.min(view.height,rect.y + rect.height)) / 2;
  const hit = await host.call({ op:'hit', version, x, y });
  checkVersion(hit, version);
  check(typeof hit.path === 'string' && hit.path.length > 0, '正文没有命中对象');
  if (page.name.startsWith('manga-')) {
    // 鼠标模式可拖选，触摸模式将拖动留给翻页。两个模式均须命中且搜索可高亮。
    check(hit.matches === (page.touch ? 0 : 1) && Array.isArray(hit.overlay) &&
      (page.touch ? hit.overlay.length === 0 : hit.overlay.length > 0), '拖选与翻页模式不符');
  }
  const next = await host.call({ op:'frame', version });
  checkVersion(next, version);
  check(next.png === frame.png, '查询改变了原始画面');
  check((await host.call({op:'close'})).closed === true);
  return { semantics:count, searches:page.words.length, selected:hit.matches === 1, css };
}

export async function runHost(page, fonts) {
  const target = resolve(repo, process.env.CARGO_TARGET_DIR ?? 'target');
  const exe = join(target, 'release', 'examples', process.platform === 'win32' ? 'fl_view_host.exe' : 'fl_view_host');
  check(lstatSync(exe).isFile());
  const child = spawn(exe, ['--interactive', '--device-fonts'], {
    cwd:repo, stdio:['pipe','pipe','ignore'], windowsHide:true, timeout:60000, killSignal:'SIGKILL',
    env:process.platform === 'win32' ? { SystemRoot:process.env.SystemRoot } : {},
  });
  const done = once(child, 'close').catch(() => [null]);
  const loaded = new Set();
  try {
    const host = pipe(child, page, loaded);
    await host.init(fonts);
    const result = await exercise(host, page);
    child.stdin.end();
    check((await done)[0] === 0);
    checkResources(page, loaded);
    return result;
  } finally {
    if (child.exitCode === null && child.signalCode === null && child.pid) child.kill('SIGKILL');
    await done;
  }
}
