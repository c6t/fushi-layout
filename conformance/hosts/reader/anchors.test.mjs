// 位置对照按 DOM 路径、文本节点和 UTF-16 字素起点判断，不能搜索同字代替。
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { anchorExpression, compareStudy, validImageChapter, validBookmarks, validWindows, resumeBoot, restoredFromDisk } from './anchors.mjs';

test('冷启动只接受有效正文偏移，保留原脚本的章节设置', () => {
  const config = { viewMode: 'continuous', initialCharOffset: -1, initialCharOffsetEnd: -1,
    initialProgress: 0, initialFragment: null, textMap: { count: 80 } };
  const make = (overrides = {}) => 'window.__fushiReaderConfig = ' + JSON.stringify({ ...config, ...overrides }) +
    ';window.__fushiEngine.install(window.__fushiReaderConfig);';
  assert.equal(resumeBoot(make(), 60, 80), make({ initialCharOffset: 60 }));
  for (const v of [-1, 0, 80, 1.5, '1', null]) assert.throws(() => resumeBoot(make(), v, 80));
  for (const change of [{ initialCharOffset: 10 }, { viewMode: 'paged' }, { initialFragment: 'x' }]) {
    assert.throws(() => resumeBoot(make(change), 60, 80));
  }
});

test('旧阅读器须在首次恢复时命中原节点和可见字素', () => {
  const record = { unit: 8, node: 3, path: '1/2', offset: 4 };
  const point = { ...record, index: 8, drawn: true, visible: true };
  const live = { total: 20, points: [point], mismatch: false };
  assert.ok(restoredFromDisk(record, live, 20));
  for (const change of [{ index: 0 }, { path: '2/1' }, { node: 2 }, { offset: 3 }, { visible: false }, { drawn: false }]) {
    assert.ok(!restoredFromDisk(record, { ...live, points: [{ ...point, ...change }] }, 20));
  }
  assert.ok(!restoredFromDisk(record, { ...live, mismatch: true }, 20));
  assert.ok(!restoredFromDisk(record, live, 21));
});

test('连续视口区间与持久化进度分开核验', () => {
  const w = { x: -10, y: 0, start: 3, read: 2, end: 12 };
  const cases = Array(9).fill(w);
  assert.ok(validWindows(cases, 12, true));
  assert.ok(validWindows([], 12, false));
  assert.ok(!validWindows(cases.slice(1), 12, true));
  assert.ok(!validWindows(cases, 12, false));
  for (const invalid of [{ read: -1 }, { end: 13 }, { start: 0.5 }, { end: 2 }, { x: Infinity }]) {
    assert.ok(!validWindows([...cases.slice(1), { ...w, ...invalid }], 12, true));
  }
});

function fixture() {
  const anchors = [[0, 0x20000], [1, 0x6c34], [2, 0x6c34]];
  const offsets = [0, 3, 4];
  const clusters = anchors.map(([, cp], i) => ({
    text: String.fromCodePoint(cp), offset: offsets[i], rects: [{ width: 12, height: 20 }],
  }));
  const root = { tag: 'p', path: '1/0', texts: [{ node_index: 0, clusters }] };
  const live = {
    total: 3, mismatch: false, bounds: true, visits: [true, true, true, true],
    points: anchors.map(([index, cp], i) => ({ index, cp, offset: offsets[i], path: '1/0', node: 0, drawn: true })),
  };
  return { study: { total: 3, anchors }, root, live };
}

test('原生、阅读器与绘制三端均命中才通过，结果不携带原文', () => {
  const { study, live, root } = fixture();
  assert.deepEqual(compareStudy(study, live, root), {
    valid: true, samples: 3, js: 3, engine: 3, visits: 4, pass: true,
  });
  live.points[2].offset = 3;
  assert.equal(compareStudy(study, live, root).pass, false);
  live.points[2].offset = 4;
  live.points[0].offset = 1;
  assert.equal(compareStudy(study, live, root).engine, 2);
});

test('注音、无可见几何、错节点及越界不能伪造正文命中', () => {
  for (const tag of ['rt', 'rp', 'rtc', 'style', 'script']) {
    const { study, live, root } = fixture();
    assert.equal(compareStudy(study, live, { tag, children: [root] }).engine, 0);
  }
  const { study, live, root } = fixture();
  live.points[0].node++;
  live.points[1].drawn = false;
  root.texts[0].clusters[2].rects[0].width = 0;
  assert.equal(compareStudy(study, live, root).engine, 0);
});

test('不完整样本、总数漂移、错误恢复或空章不得算通过', () => {
  for (const override of [{ mismatch: true }, { bounds: false }, { total: 2 }, { visits: [] },
    { visits: [true, false, true, true] }, { points: [] }]) {
    const { study, live, root } = fixture();
    assert.equal(compareStudy(study, { ...live, ...override }, root).pass, false);
  }
  const { study, live, root } = fixture();
  assert.equal(compareStudy({ total: 0, anchors: [] }, { ...live, total: 0, points: [] }, root).pass, false);
  assert.throws(() => compareStudy({ ...study, anchors: study.anchors.slice(1) }, live, root));
  assert.throws(() => compareStudy(study, live, root, 0));
  assert.throws(() => compareStudy(study, live, root, 65));
});

test('旧进度参考要求四个有序样本，无目标必须原位，分页组不得混入', () => {
  const marks = [2500, 5000, 7500, 9899].map(norm => ({
    norm, before: [0, 0], after: [-45, 0], unit: 0, path: '1/0', node: 1,
  }));
  assert.ok(validBookmarks(marks, 3, true));
  assert.ok(validBookmarks([], 3, false));
  assert.ok(!validBookmarks(marks, 3, false));
  assert.ok(!validBookmarks(marks.slice(1), 3, true));
  const missing = { ...marks[3], unit: null, path: null, node: null };
  const first = marks.slice(0, 3);
  assert.ok(!validBookmarks([...first, missing], 3, true));
  assert.ok(validBookmarks([...first, { ...missing, after: [0, 0] }], 3, true));
  for (const change of [{ unit: 3 }, { norm: 7500 }, { node: -1 }, { after: [Infinity, 0] }, { path: 'x' }]) {
    assert.ok(!validBookmarks([...first, { ...marks[3], ...change }], 3, true));
  }
});

test('注入只接受单调递增的非负整数学习位置', () => {
  for (const input of [[-1], [1, 1], [3, 1], [1.2], ['0'], Array.from({ length: 65 }, (_, i) => i)]) {
    assert.throws(() => anchorExpression(input));
  }
  assert.match(anchorExpression([0, 2]), /restoreToCharOffset/);
});

test('插图独立验收，拒绝未解码、空白、重复图片盒和冒充插图的章节', () => {
  const chapter = { imageOnly: true, study: { total: 0, anchors: [] } };
  const img = { tag: 'img', path: '1/0', rect: { width: 48, height: 32 } };
  assert.equal(validImageChapter(chapter, 1, { children: [img] }), true);
  assert.equal(validImageChapter(chapter, 2, { children: [img, { ...img, path: '1/1' }] }), true);
  assert.equal(validImageChapter(chapter, 2, { children: [img, img] }), false);
  assert.equal(validImageChapter(chapter, 1, { children: [] }), false);
  assert.equal(validImageChapter(chapter, 0, img), false);
  assert.equal(validImageChapter(chapter, 1, { ...img, rect: { width: 0, height: 10 } }), false);
  assert.equal(validImageChapter({ ...chapter, imageOnly: false }, 1, img), false);
  assert.equal(validImageChapter({ ...chapter, study: { total: 1, anchors: [] } }, 1, img), false);
});
