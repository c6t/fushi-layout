import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { aggregate, visibleRuns, breaks, manifestPath, publicSummary } from './report.mjs';

const ok = { q0Text: true, q1Geometry: true, q1: true, q2: true };
const group = { minimum: 1, variants: ['one', 'two'],
  documents: [{ id: 'private-id', samples: { one: ok, two: { ...ok, q1: null, q2: false } } }] };
const plan = { category: 'reader', groups: [group] };

test('每个文档只计一次，缺少断点不能通过，报告不含样本标识', () => {
  const result = aggregate(plan, sample => sample);
  assert.equal(result.documents, 1);
  assert.equal(result.q1Geometry.pass, 1);
  assert.equal(result.q1.unverified, 1);
  assert.equal(result.q2.fail, 1);
  assert.ok(!JSON.stringify(result).includes('private-id'));
});

test('缺组合、缺组样本、工具异常和重复文档不能静默通过', () => {
  const result = aggregate({ ...plan, groups: [{ ...group, variants: ['one','missing'] },
    { ...group, documents: [] }] }, () => { throw new Error('private'); });
  assert.equal(result.errors, 2);
  assert.equal(result.q0Text.unverified, 1);
  assert.equal(result.groups[1].insufficient, true);
  assert.ok(!JSON.stringify(result).includes('private'));
  assert.throws(() => aggregate({ ...plan, groups: [group, group] }, sample => sample));
  assert.throws(() => aggregate({ ...plan, groups: [] }, sample => sample));
});

test('正文保留重复和顺序，不计没有矩形的隐藏文字', () => {
  assert.deepEqual(visibleRuns({ path: '' }), []);
  const box = { path: '1', texts: [{ node_index: 2, clusters: [
    { text: 'あ', rects: [{}] }, { text: '隠', rects: [] },
    { text: 'あ', rects: [{}] }, { text: 'い', rects: [{}] },
  ] }], children: [] };
  assert.deepEqual(visibleRuns(box), [['1', 2, 'ああい']]);
  const original = visibleRuns(box);
  box.texts[0].clusters.reverse();
  assert.notDeepEqual(visibleRuns(box), original);
  box.texts[0].clusters.pop();
  assert.notDeepEqual(visibleRuns(box), original);
});

test('段数相同但断行位置不同，缺失、重复及隐藏锚点均不能放行', () => {
  const tree = { root: { path: '1', texts: [{ node_index: 0, clusters:
    [0, 1, 2, 3].map(offset => ({ offset, rects: offset === 3 ? [] : [{}] })) }] } };
  const starts = offsets => breaks(offsets.map(offset => ['1', 0, offset]), tree);
  assert.notDeepEqual(starts([0, 1]), starts([0, 2]));
  for (const bad of [[], [0, 0], [0, 3], [0, 4]]) assert.throws(() => starts(bad));
});

test('清单必须在指定根内，拒绝越界、目录和非本机清单', t => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-corpus-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const root = join(dir, 'inputs');
  mkdirSync(root);
  const good = join(root, 'ok.local.json');
  writeFileSync(good, '{}');
  assert.ok(manifestPath(good, root).endsWith('ok.local.json'));
  const subdir = join(root, 'child');
  mkdirSync(subdir);
  const nested = join(subdir, 'nested.local.json');
  writeFileSync(nested, '{}');
  assert.throws(() => manifestPath(nested, root));
  assert.ok(manifestPath(nested, subdir).endsWith('nested.local.json'));
  const other = join(dir, 'other.local.json');
  writeFileSync(other, '{}');
  const folder = join(root, 'folder.local.json');
  mkdirSync(folder);
  assert.throws(() => manifestPath(other, root));
  assert.throws(() => manifestPath(folder, root));
  assert.throws(() => manifestPath(good, '.'));
  assert.throws(() => manifestPath(join(root, 'ok.json'), root));
  const cli = fileURLToPath(new URL('report.mjs', import.meta.url));
  for (const input of [other, good]) {
    const child = spawnSync(process.execPath, [cli, input, process.execPath], {
      env: { ...process.env, FL_CORPUS_ROOT: root }, encoding: 'utf8', windowsHide: true,
    });
    assert.equal(child.status, 2);
    assert.equal(child.stdout, '');
    assert.ok(!child.stderr.includes(dir));
  }
});

test('报告只允许已知类别和整数，不输出正文、错误消息及额外字段', () => {
  const data = aggregate(plan, sample => sample);
  data.secret = 'private-body';
  data.groups[0].label = 'private-label';
  data.q1.secret = 'private-note';
  assert.ok(!JSON.stringify(publicSummary(data)).includes('private'));
  assert.throws(() => publicSummary({ ...data, category: 'private-label' }));
  assert.throws(() => publicSummary({ ...data, errors: 'private-error' }));
  assert.throws(() => publicSummary({ ...data, documents: -1 }));
});


test('只接受配置的目录写法及其真实目录，不扩大到其他别名或链接条目', t => {
  const temp = mkdtempSync(join(tmpdir(), 'fl-corpus-alias-'));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const target = join(temp, 'inputs');
  const alias = join(temp, 'configured');
  const other = join(temp, 'unrelated');
  mkdirSync(target);
  const type = process.platform === 'win32' ? 'junction' : 'dir';
  symlinkSync(target, alias, type);
  symlinkSync(target, other, type);
  const filename = 'proof.local.json';
  const good = join(target, filename);
  writeFileSync(good, '{}');
  const canonical = realpathSync(good);
  assert.equal(manifestPath(join(alias, filename), alias), canonical);
  assert.equal(manifestPath(canonical, alias), canonical);
  assert.throws(() => manifestPath(join(other, filename), alias));
  assert.throws(() => manifestPath(join(alias, filename), realpathSync(target)));
  const external = join(temp, 'external.local.json');
  writeFileSync(external, '{}');
  assert.throws(() => manifestPath(join(alias, '..', 'external.local.json'), alias));
  symlinkSync(temp, join(target, 'escape'), type);
  assert.throws(() => manifestPath(join(alias, 'escape', 'external.local.json'), alias));
  if (process.platform !== 'win32') {
    symlinkSync(external, join(target, 'outside.local.json'));
    symlinkSync(good, join(target, 'inside.local.json'));
    assert.throws(() => manifestPath(join(alias, 'outside.local.json'), alias));
    assert.throws(() => manifestPath(join(alias, 'inside.local.json'), alias));
  }
});
