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

function textRects(n) {
  return (n.texts ?? []).flatMap(t => (t.clusters ?? []).flatMap(c => c.rects ?? []));
}

function fragments(n) {
  const own = textRects(n);
  // ruby 的占用框由基文确定，注音允许向邻字探出。
  return n.tag === 'ruby' ? own : own.concat((n.children ?? []).flatMap(fragments));
}

// 行内盒内的另一层装饰也占用行宽。内层结束边可以独自成为外层内容的最右边。
// 只使用直接子盒的片段，不能把待检查的外层片段当作自己的预期宽度。
function contentRects(n) {
  const nested = (n.children ?? []).flatMap(c => {
    if (c.tag === 'span' && c.fragments?.length) return c.fragments.filter(nonempty);
    return fragments(c);
  });
  return textRects(n).concat(nested);
}

function nonempty(r) {
  return r.width > 0 && r.height > 0;
}

function extent(n, axis, dimension) {
  const rects = axis === 'x' && n.tag === 'span' ? contentRects(n) : fragments(n);
  assert.ok(rects.length, '变化盒缺少文字片段 ' + n.path);
  return range(rects, axis, dimension);
}

function range(rects, axis, dimension) {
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

function source(n) {
  return (n.texts ?? []).map(t => [t.node_index, t.clusters.map(c => [c.offset, c.text])]);
}

function checkRect(r, id) {
  for (const k of ['x', 'y', 'width', 'height']) assert.ok(Number.isFinite(r[k]), id + ' ' + k);
  assert.ok(r.width >= 0 && r.height >= 0, id);
}

function container(nodes, n) {
  return nodes.get(n.path.slice(0, n.path.lastIndexOf('/')));
}

// 注音可能伸出占位框。两轨都伸出时，必须能从基文和 rt 独立量出同一对称留白。
// 多行片段的盒仍然取并集，未探出的一侧必须与基文边缘重合。
function checkOverhang(n, id, correction = 0) {
  const base = extent(n, 'x', 'width');
  const left = n.rect.x - base.min;
  const right = base.max - n.rect.x - n.rect.width;
  if (left === 0 && right === 0) return;
  const readings = n.children.filter(c => c.tag === 'rt');
  assert.equal(readings.length, 1, id);
  const rt = readings[0].rect;
  assert.equal(rt.x, base.min, id);
  assert.equal(rt.width, base.size + correction, id);
  assert.ok(left >= 0 && right >= 0, id);
  assert.ok(left === right || left === 0 || right === 0, id);
  assert.ok(Math.max(left, right) <= base.size / 2, id);
}

// ::after 的计数器没有单独的 DOM 字簇。每个原文标签必须仍在 b 的片段内。
// 生成内容转行会让并集左端回到父块行首，同行相邻标签须恰好隔开作者的 6px 外边距。
function checkCounter(nodes, n, id, previous = false) {
  const p = container(nodes, n);
  const siblings = p.children;
  const next = siblings[siblings.indexOf(n) + 1];
  const {x, y, width, height} = n.rect;
  const run = fragments(n);
  const first = run[0];
  assert.equal(y, first.y, id);
  assert.equal(x, height > first.height ? p.rect.x : first.x, id);
  for (const r of run) {
    assert.ok(r.x >= x && r.x + r.width <= x + width, id);
    assert.ok(r.y >= y && r.y + r.height <= y + height, id);
  }
  const excess = x + width - p.rect.x - p.rect.width;
  if (previous && excess > 0) {
    // 主线分到两行的计数器曾多取一个布局单位。修订树必须落在父盒内。
    assert.ok(height > first.height, id);
    assert.equal(excess, 1/64, id);
  } else assert.ok(excess <= 0, id);
  assert.ok(y + height <= p.rect.y + p.rect.height, id);
  if (next && height === first.height) {
    const head = fragments(next)[0];
    if (head.y === y) assert.equal(head.x, x + width + 6, id);
  }
}

// 竖排的栏末句读可悬出固定高度。外层块按子盒计算高度，不能再把悬挂量计入。
function checkBlockEnd(old, n, id) {
  const gap = node => {
    const end = Math.max(...node.children.map(c => c.rect.y + c.rect.height));
    return node.rect.y + node.rect.height - end;
  };
  assert.equal(gap(n), gap(old), id);
}

// 竖排中央基线用同一列中较宽的一方撑开行盒。整列消失时，固定在右端的
// 行盒应恰好缩短消失的列宽。替换盒按所在段的平移量一起移动。
function checkVerticalColumn(a, b, old, n, id) {
  const right = r => r.x + r.width;
  const head = node => Math.max(...node.children.filter(c => c.tag === 'svg').map(c => c.rect.width));
  const count = node => new Set(fragments(node).map(r => r.x)).size;
  function anchor(nodes, node) {
    const siblings = container(nodes, node).children;
    const prev = siblings[siblings.indexOf(node)-1];
    return prev ? prev.rect.x - right(node.rect) : right(container(nodes,node).rect) - right(node.rect);
  }
  assert.equal(anchor(a, old), anchor(b, n), id);
  assert.equal(head(n), head(old), id);
  assert.equal(count(old), 2, id);
  assert.equal(count(n), 1, id);
  const em = fragments(container(b,n).children[0])[0].height;
  // 该变体行高为 2。保留行的文字和替换盒均在，消失的普通文字列恰占一行。
  assert.equal(old.rect.width - n.rect.width, 2 * em, id);
  const dx = right(n.rect) - right(old.rect);
  for (let i = 0; i < old.children.length; i++) {
    assert.deepEqual(n.children[i].rect, {...old.children[i].rect, x:old.children[i].rect.x + dx}, id);
  }
  const widest = n.children.find(c => c.rect.width === head(n)).rect;
  if (right(widest) === right(n.rect)) assert.equal(n.rect.width, head(n), id);
  else assert.equal(right(n.rect), right(widest) + 5, id);
  for (const node of [old, n]) {
    for (const r of [...fragments(node), ...node.children.map(c => c.rect)]) {
      assert.ok(r.x >= node.rect.x && right(r) <= right(node.rect), id);
    }
  }
}

function archiveAxis(a, b, old, n, key, id, rule) {
  if (rule === '注音探出' && n.tag === 'ruby' && ['x','width'].includes(key)) {
    // 旧分配在两端留白为奇数个布局单位时丢掉了最后一个单位。
    // 此时 rt 的实际宽度不变，修订版的基文和占位框须分别补回同一单位。
    const rt = old.children.find(c => c.tag === 'rt');
    const increase = n.rect.width - old.rect.width;
    const correction = increase === 1/64 && rt?.rect.width === n.children[0]?.rect.width
      ? increase : 0;
    checkOverhang(old, id, correction);
    checkOverhang(n, id);
  } else if (rule === '生成计数器' && n.tag === 'b') {
    checkCounter(a, old, id, true);
    checkCounter(b, n, id);
  } else if (rule === '竖排悬挂' && key === 'height' && ['body','html'].includes(n.tag)) {
    checkBlockEnd(old, n, id);
  } else if (rule === '竖排替换盒' && n.tag === 'svg') {
    assert.equal(key, 'x', id);
    const end = p => p.rect.x + p.rect.width;
    assert.equal(n.rect.x - old.rect.x, end(container(b,n)) - end(container(a,old)), id);
  } else if (rule === '竖排替换盒' && n.tag === 'p' && n.children?.some(c => c.tag === 'svg')
      && old.rect.width !== n.rect.width) {
    assert.ok(['x','width'].includes(key), id);
    checkVerticalColumn(a, b, old, n, id);
  } else {
    checkAxis(old, n, key, id);
  }
}

// CSSOM View §6。空片段保留在列表内，外包矩形只取非空片段的并集。
// 如果没有非空片段，外包矩形取第一片段。没有片段列表的普通节点沿用 rect。
function checkSpanBounds(node, label) {
  if (node.tag !== 'span' || !node.fragments?.length) return;
  const rects = node.fragments.filter(nonempty);
  if (!rects.length) rects.push(node.fragments[0]);
  for (const [axis, dimension] of [['x','width'],['y','height']]) {
    const {min,size} = range(rects,axis,dimension);
    assert.equal(node.rect[axis], min, label + ' ' + axis);
    assert.equal(node.rect[dimension], size, label + ' ' + dimension);
  }
}

function checkNodeRects(node, label) {
  checkRect(node.rect, label);
  for (const r of node.fragments ?? []) checkRect(r, label);
  checkSpanBounds(node, label);
  for (const text of node.texts ?? []) {
    for (const cluster of text.clusters) {
      for (const rect of cluster.rects ?? []) checkRect(rect, label);
    }
  }
}

function checkChangedBox(a, b, old, n, keys, label, rule) {
  if (n.tag === 'img' || (n.tag === 'span' && !fragments(n).length)) {
    assert.equal(n.rect.width, old.rect.width, label);
    assert.equal(n.rect.height, old.rect.height, label);
    if (n.tag === 'img') checkImages(b);
    else checkFloat(b, n);
  } else {
    for (const key of keys) archiveAxis(a, b, old, n, key, label + ' ' + key, rule);
  }
}

export function verifyBoxes(before, after, id, rule = '') {
  const a = flatten(before);
  const b = flatten(after);
  assert.deepEqual([...a.keys()], [...b.keys()], id);
  let changed = 0;
  for (const [path, n] of b) {
    const old = a.get(path);
    assert.equal(n.tag, old.tag, id);
    assert.deepEqual(source(n), source(old), id + ' 字簇顺序或原文变化 ' + path);
    checkNodeRects(n, id + ' ' + path);
    checkNodeRects(old, id + ' ' + path);
    const keys = ['x','y','width','height'].filter(k => n.rect[k] !== old.rect[k]);
    if (!keys.length) continue;
    changed++;
    checkChangedBox(a, b, old, n, keys, [id,path,n.tag].join(' '), rule);
  }
  return changed;
}

function geometryResults(report) {
  assert.equal(report.complete, true, '矩阵未跑完');
  assert.equal(report.scope.glyphMetrics, 'exact');
  assert.deepEqual(report.failures, [], '对照程序执行失败');
  const rows = new Map();
  for (const r of report.results.filter(r => r.level === 'L1')) {
    const key = r.id + '@' + r.variant;
    assert.equal(typeof r.pass, 'boolean', key);
    assert.ok(!rows.has(key), key + ' 重复');
    rows.set(key, r.pass);
  }
  assert.ok(rows.size > 0);
  return rows;
}

export function losses(before, after) {
  assert.deepEqual(before.scope, after.scope, '对照矩阵或环境不同');
  const a = geometryResults(before);
  const b = geometryResults(after);
  assert.deepEqual(new Set(a.keys()), new Set(b.keys()), '对照组合不同');
  return new Set([...a.keys()].filter(k => a.get(k) && !b.get(k)));
}

export function archiveRows(log) {
  const lines = log.split(/\r?\n/);
  const at = lines.findIndex(s => /^归档文字对照差异 \d+ 组/.test(s));
  assert.ok(at >= 0, '缺少忽略测试的对照记录');
  const count = Number(lines[at].split(' ')[1]);
  const rows = new Set();
  for (const line of lines.slice(at+1,at+1+count)) {
    const m = /^(\S+\.html) (\S+?)：\d+ 处不一致/.exec(line);
    assert.ok(m, line);
    rows.add(m[1] + '@' + m[2]);
  }
  assert.equal(rows.size, count, '归档组合重复或缺失');
  return rows;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [base, current, log] = process.argv.slice(2);
  const checks = dir => JSON.parse(readFileSync(join(dir, 'engine-checks.json'), 'utf8'));
  const measured = losses(checks(base), checks(current));
  const lines = readFileSync(new URL('../docs/paragraph-review.csv', import.meta.url), 'utf8').trimEnd().split('\n');
  const checked = new Set();
  const added = new Set();
  const archived = new Set();
  const history = new Set();
  const originalArchive = new Set();
  let changed = 0;
  let historicalChanges = 0;
  for (const line of lines.slice(1)) {
    // 只读不含逗号的前九列，带引号的矩形样本不参与验证。
    const [name, variant, previous, former, now, diagnostic, rule, kind, reason] = line.split(',', 9);
    const id = name + '@' + variant;
    assert.ok(!checked.has(id), id);
    checked.add(id);
    const flags = [previous,former,now,diagnostic];
    assert.ok(flags.every(f => f === '1' || f === '0') && flags.includes('1'), id);
    assert.ok(['标准','注音探出','生成计数器','竖排悬挂','竖排替换盒'].includes(rule), id);
    assert.ok(['美学选择','排版规范','其他缺陷已修复','平台度量','精确度量'].includes(kind) && reason?.trim(), id);
    if (previous === '1') {
      assert.equal(rule, '标准', id + ' 原有检查不可替换');
      history.add(id);
    }
    if (former === '1') originalArchive.add(id);
    if (now === '1') added.add(id);
    if (diagnostic === '1') archived.add(id);
    const read = dir => JSON.parse(readFileSync(join(dir, name.includes('/') ? 'engine' : 'engine-regression',
      name.slice(0, -5), variant + '.json'), 'utf8')).root;
    if (verifyBoxes(read(base), read(current), id, rule)) {
      changed++;
      if (previous === '1') historicalChanges++;
    }
  }
  assert.equal(history.size, 191);
  assert.equal(originalArchive.size, 307);
  assert.equal(new Set([...history,...originalArchive]).size, 389);
  assert.deepEqual(added, measured, '新增 L1 必须逐项入表');
  if (log) assert.deepEqual(archived, archiveRows(readFileSync(log,'utf8')), '归档组合与实测不一致');
  console.log('核验组合', checked.size, '盒矩形变化', changed, '原审查范围变化', historicalChanges,
    '新增 L1', measured.size, '归档实测', log ? archived.size : '未提供日志');
}
