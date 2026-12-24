// 公开的 Fushi 页面生成器。只读生成的固定文件集合，包内资源不拼接到文件系统路径。
// SHA-256 绑定已复核的应用版本和输出，页面、字体和整份脚本都不写进本仓库。
import { createHash } from 'node:crypto';
import { constants, openSync, readSync, fstatSync, closeSync, lstatSync, realpathSync, readdirSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
export const repo = resolve(here, '../../..');
export const view = { width: 440, height: 620, dpr: 2 };
export const cases = [
  ['popup', ['食べる', 'たべる', 'JMdict'], ['popup.css', 'dict-media.js', 'selection.js', 'popup.js']],
  ['lyrics-horizontal', ['風が静かに吹いた。', '港へ歩いた。', '明かりが見えた。'], []],
  ['lyrics-vertical', ['風が静かに吹いた。', '港へ歩いた。', '明かりが見えた。'], ['vertical-punctuation.woff2']],
  ['manga-horizontal', ['朝の空', '船が来た'], []],
  ['manga-vertical', ['朝の空', '船が来た'], []],
  ['manga-touch-horizontal', ['朝の空', '船が来た'], []],
  ['manga-touch-vertical', ['朝の空', '船が来た'], []],
  ['srs-question', ['通う', '図書館'], ['srs-question.js', 'srs-lookup.js']],
  ['srs-answer', ['通う', '図書館', 'かよう', '五段'], ['srs-answer.js', 'srs-lookup.js']],
  ['tools', ['港', '船着き場', '灯台'], []],
].map(([name, words, resources]) => ({
  name, words, resources,
  vertical: name.endsWith('-vertical'),
  orient: name.endsWith('-vertical') || name.endsWith('-horizontal'),
  scripts: name !== 'tools',
  touch: name.startsWith('manga-touch-'),
}));
const types = {
  js: ['script', 'text/javascript; charset=utf-8'],
  css: ['stylesheet', 'text/css; charset=utf-8'],
  woff2: ['font', 'font/woff2'],
};
export const sha = data => createHash('sha256').update(data).digest('hex');
export function check(ok, reason = '公开模板输入无效') {
  if (!ok) throw new Error(reason);
}

function read(path, limit, digest) {
  const info = lstatSync(path);
  check(info.isFile() && info.nlink === 1 && info.size > 0 && info.size <= limit);
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
  try {
    const stat = fstatSync(fd);
    check(stat.isFile() && stat.dev === info.dev && stat.ino === info.ino && stat.size === info.size);
    const buf = Buffer.alloc(stat.size);
    let offset = 0;
    while (offset < buf.length) {
      const n = readSync(fd, buf, offset, buf.length - offset);
      check(n > 0);
      offset += n;
    }
    check(fstatSync(fd).size === offset);
    if (digest !== undefined) check(sha(buf) === digest, '公开模板或字体与锁定版本不符');
    return buf;
  } finally {
    closeSync(fd);
  }
}

export function fonts() {
  const dir = join(repo, 'conformance', 'fonts');
  const { files } = JSON.parse(read(join(dir, 'fonts.json'), 1024 * 1024));
  return ['NotoSansJP.ttf', 'NotoSansSC.ttf'].map(name => {
    const entries = files.filter(f => f.file === name);
    check(entries.length === 1 && /^[a-f0-9]{64}$/.test(entries[0].sha256));
    return read(join(dir, 'files', name), 40 * 1024 * 1024, entries[0].sha256);
  });
}

export function inputSet(dir) {
  const lock = JSON.parse(read(join(here, 'templates.lock.json'), 8192));
  check(/^[a-f0-9]{40}$/.test(lock.revision));
  check(lstatSync(dir).isDirectory() && /^fl-public-[A-Za-z0-9_-]+$/.test(basename(dir)));
  const root = realpathSync(dir);
  const names = [...new Set(cases.flatMap(c => [c.name + '.html', ...c.resources]))].sort();
  check(JSON.stringify(readdirSync(root).sort()) === JSON.stringify(names));
  check(JSON.stringify(Object.keys(lock.files).sort()) === JSON.stringify(names));
  const data = new Map();
  for (const name of names) {
    const digest = lock.files[name];
    check(/^[a-f0-9]{64}$/.test(digest));
    data.set(name, read(join(root, name), 1024 * 1024, digest));
  }
  const pages = cases.map(item => {
    const html = new TextDecoder('utf-8', { fatal:true }).decode(data.get(item.name + '.html'));
    const assets = new Map(item.resources.map(name => {
      const [kind, mime] = types[name.split('.').at(-1)];
      return [name, { kind, mime, data: data.get(name) }];
    }));
    return { ...item, html, assets };
  });
  return { pages, revision:lock.revision };
}

export function assetFor(page, { key, kind, limit }) {
  const item = page.assets.get(key);
  if (!item || item.kind !== kind || !Number.isSafeInteger(limit) || limit < item.data.length) return null;
  return item;
}

export function checkResources(page, loaded) {
  check(loaded.size === page.resources.length && page.resources.every(k => loaded.has(k)),
    '未使用完整离线资源包');
}

export function visible(rect) {
  if (!rect) return false;
  const { x, y, width, height } = rect;
  return [x, y, width, height].every(Number.isFinite) && width > 0 && height > 0 &&
    x + width > 0 && y + height > 0 && x < view.width && y < view.height;
}

export function checkOrientation(page, rect) {
  check(visible(rect), '首个样本文字不可见');
  if (page.orient) check(page.vertical ? rect.height > rect.width : rect.width > rect.height,
    '文本矩形与书写模式不符');
}

// 一字一个绝对定位框的 OCR，跨节点 Range 还包含整块中间元素。
// 核对每个字的实际文字矩形，防止横竖互换、重叠、反序或整行缺失。
export function checkProgression(page, word, boxes) {
  check(boxes.length === [...word].length && boxes.every(visible), '逐字矩形缺失或不可见');
  const centers = boxes.map(r => [r.x + r.width / 2, r.y + r.height / 2]);
  for (let i = 1; i < centers.length; i++) {
    const dx = centers[i][0] - centers[i - 1][0];
    const dy = centers[i][1] - centers[i - 1][1];
    check(page.vertical ? dy > Math.abs(dx) : dx > Math.abs(dy), '逐字方向或顺序错误');
  }
}
