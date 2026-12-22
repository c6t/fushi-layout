// 对主线和修订版的 Exact 转储检查断行引起的盒几何变化。只读，不更新基线。
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';

function flatten(root) {
  const nodes = new Map();
  function visit(n) {
    assert.ok(!nodes.has(n.path), '重复路径 ' + n.path);
    nodes.set(n.path, n);
    for (const child of n.children ?? []) visit(child);
  }
  visit(root);
  return nodes;
}

function fragments(n) {
  const own = (n.texts ?? []).flatMap(t => (t.clusters ?? []).flatMap(c => c.rects ?? []));
  // ruby 的占用框由基文确定，注音允许向邻字探出。
  return n.tag === 'ruby' ? own : own.concat((n.children ?? []).flatMap(fragments));
}

function extent(n, axis, dimension) {
  const rects = fragments(n);
  assert.ok(rects.length, '变化盒缺少文字片段 ' + n.path);
  const min = Math.min(...rects.map(r => r[axis]));
  const max = Math.max(...rects.map(r => r[axis] + r[dimension]));
  return {min, max, size: max - min};
}

function checkImages(nodes) {
  const images = [...nodes.values()].filter(n => n.tag === 'img');
  const body = [...nodes.values()].find(n => n.tag === 'body').rect;
  let bottom = body.y;
  let previous;
  for (const {rect: r} of images) {
    assert.ok(r.x >= body.x && r.x + r.width <= body.x + body.width, '图片越出正文');
    if (!previous || r.y !== previous.y) {
      assert.equal(r.x, body.x, '新行图片未贴齐行首');
      assert.equal(r.y, bottom, '图片行没有按上一行的外边距推进');
    } else {
      assert.ok(r.x >= previous.x + previous.width + 4, '图片重叠');
    }
    bottom = Math.max(bottom, r.y + r.height + 4);
    previous = r;
  }
}

function checkFloat(nodes, n) {
  const parent = nodes.get(n.path.slice(0, n.path.lastIndexOf('/'))).rect;
  const r = n.rect;
  assert.equal(r.y, parent.y + 1);
  assert.ok(r.x >= parent.x + 1 && r.x + r.width <= parent.x + parent.width - 1);
  assert.equal((parent.x + parent.width - 1 - r.x - r.width) % 24, 0);
}

// 检查所有发生变化的轴。行内片段取并集，块盒还需考虑首末行的基线偏移。
function checkAxis(old, now, key, id) {
  const horizontal = key === 'x' || key === 'width';
  const axis = horizontal ? 'x' : 'y';
  const dimension = horizontal ? 'width' : 'height';
  const before = extent(old, axis, dimension);
  const after = extent(now, axis, dimension);
  const delta = now.rect[key] - old.rect[key];
  if (key === axis) {
    assert.equal(delta, after.min - before.min, id);
  } else if (now.tag === 'mark' && key === 'height') {
    // vertical-inline 的 slice 边框只随有对应边的片段计入外包矩形。
    for (const [n, range] of [[old, before], [now, after]]) {
      assert.equal(n.rect.y, range.min, id);
      assert.ok([0, 2].includes(n.rect.height - range.size), id);
    }
  } else if (['html', 'body', 'p', 'div'].includes(now.tag)) {
    assert.equal(delta, after.max - before.max - (now.rect[axis] - old.rect[axis]), id);
  } else {
    assert.equal(delta, after.size - before.size, id);
  }
}

export function verifyBoxes(before, after, id) {
  const a = flatten(before);
  const b = flatten(after);
  assert.deepEqual([...a.keys()], [...b.keys()], id);
  let changed = 0;
  for (const [path, n] of b) {
    const old = a.get(path);
    assert.equal(n.tag, old.tag, id);
    const keys = ['x','y','width','height'].filter(k => n.rect[k] !== old.rect[k]);
    if (!keys.length) continue;
    changed++;
    const label = [id,path,n.tag].join(' ');
    if (n.tag === 'img' || (n.tag === 'span' && !fragments(n).length)) {
      assert.equal(n.rect.width, old.rect.width, label);
      assert.equal(n.rect.height, old.rect.height, label);
      if (n.tag === 'img') checkImages(b);
      else checkFloat(b, n);
    } else {
      for (const key of keys) checkAxis(old, n, key, label + ' ' + key);
    }
  }
  return changed;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const lines = readFileSync(new URL('../docs/paragraph-review.csv', import.meta.url), 'utf8').trimEnd().split('\n');
  const checked = new Set();
  let changed = 0;
  for (const line of lines.slice(1)) {
    // 只读前三个无逗号的键字段，矩形等带引号的数据不作断言输入。
    const [name, variant, added] = line.split(',', 3);
    if (added !== '1') continue;
    const id = name + '@' + variant;
    assert.ok(!checked.has(id), id);
    checked.add(id);
    const read = dir => JSON.parse(readFileSync(join(dir, name.includes('/') ? 'engine' : 'engine-regression',
      name.slice(0, -5), variant + '.json'), 'utf8')).root;
    if (verifyBoxes(read(process.argv[2]), read(process.argv[3]), id)) changed++;
  }
  assert.equal(checked.size, 191);
  console.log('核验组合', checked.size, '其中盒矩形变化', changed);
}
