import assert from 'node:assert/strict';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { test } from 'node:test';
import { checkRun, comparePair, percentiles, report, schedule } from './device.mjs';

const lock = JSON.parse(readFileSync(new URL('../../fonts/fonts.json', import.meta.url), 'utf8'));
const font = lock.files.find(font => font.file === 'NotoSansJP.ttf').sha256;
const job = { theme:'light', mode:'horizontal-tb', backend:'flutter' };
const memory = { current:12, peak:17 };

function sample(backend = job.backend) {
  const web = backend === 'webkit';
  return schedule().map(([stage, index, value]) => {
    const state = ['paginate', 'turn'].includes(stage) ? value + 10
      : stage === 'scroll' ? value + 100 : value === 20 ? 2 : 1;
    return {
      ...job, backend, stage, index, value, us:web ? 90 : 100, units:1488, font,
      html:'a'.repeat(64), dpr:2, width:440, height:620, host:{ ...memory },
      check:{ paper:800000, ink:15000, rgba:state.toString(16).padStart(64,'0') },
      ...(web
        ? { phases:{ready:70}, contentPid:1, content:{ ...memory } }
        : { phases:{ transport:10, decoded:35, paint:40, ready:80, bytes:100, requests:1, backgroundBytes:0 } }),
    };
  });
}

test('按最近秩计算百分位数，分别列出初次翻到新页与重复往返', () => {
  assert.deepEqual(percentiles(Array.from({length:30}, (_,i) => 30-i)),{n:30,p50:15,p95:29,max:30});
  assert.throws(() => percentiles([]));
  const result = comparePair([sample(),sample()], [sample('webkit'),sample('webkit')]);
  assert.equal(result.flutter.metrics.cold.readyUs.n,2);
  assert.equal(result.flutter.metrics.scroll.readyUs.n,60);
  assert.equal(result.webkit.metrics.forward.readyUs.n,4);
  assert.equal(result.webkit.metrics.return.readyUs.n,56);
  assert.equal(result.webkit.footprints.sampledBytes.p50,24);
  assert.equal(result.webkit.footprints.webBytes.p95,17);
  assert.equal(result.flutter.metrics.turn.rgbaUs.p50,100);
  assert.ok(result.slower.includes('turn.p95'));
});

test('缺帧、重复序号、误采相同画面或回到同页后文字变化都拒绝', () => {
  const rows = sample();
  assert.equal(rows.length,122);
  assert.throws(() => checkRun(rows.slice(1),job));
  rows[50] = rows[49];
  assert.throws(() => checkRun(rows,job));
  for (const stage of ['scroll','turn','reflow']) {
    const bad = sample();
    const n = bad.findIndex(r => r.stage === stage);
    bad[n].check.rgba = bad[n-1].check.rgba;
    assert.throws(() => checkRun(bad,job),/画面没有变化/);
  }
  const shifted = sample();
  shifted.at(-1).check.rgba = 'b'.repeat(64);
  assert.throws(() => checkRun(shifted,job),/像素不稳定/);
});

test('正文、缩放、主题、方向、时序和内存来源逐帧核验', () => {
  for (const patch of [
    { html:'c'.repeat(64) }, { font:'d'.repeat(64) }, { units:1 }, { dpr:1 },
    { height:330 }, { theme:'dark' }, { mode:'vertical-rl' }, { us:75 },
    { host:{current:9,peak:4} }, { check:{paper:1000000,ink:3,rgba:'c'.repeat(64)} },
  ]) {
    const rows = sample();
    Object.assign(rows[5],patch);
    assert.throws(() => checkRun(rows,job));
  }
  const web = sample('webkit');
  delete web[3].content;
  assert.throws(() => comparePair([sample()],[web]),/内容进程/);
});

test('双端输入和轮次必须一致，允许不同排版，单端跨轮像素可复现', () => {
  const web = sample('webkit');
  for (const r of web) r.check.rgba = 'b' + r.check.rgba.slice(1);
  comparePair([sample()],[web]);
  assert.throws(() => comparePair([sample(),sample()],[web]),/轮数/);
  assert.throws(() => comparePair([sample(),sample()],[web,sample('webkit')]),/跨进程像素/);
  for (const r of web) r.html = 'e'.repeat(64);
  assert.throws(() => comparePair([sample()],[web]),/正文不一致/);
});

test('有中止标记的目录不得重新生成通过报告，历史峰值必须覆盖读数', t => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-trace-'));
  t.after(() => rmSync(dir, { recursive:true, force:true }));
  writeFileSync(join(dir, 'device.json'), '{}');
  assert.throws(() => report(dir), /版本记录/);
  writeFileSync(join(dir, 'failed.json'), '{}');
  assert.throws(() => report(dir), /采样中止/);
  const web = sample('webkit');
  web[4].content.current = web[4].content.peak + 1;
  assert.throws(() => checkRun(web, { ...job, backend:'webkit' }), /内存数值/);
  const high = sample();
  high[3].host = { current:40, peak:41 };
  assert.ok(comparePair([high],[sample('webkit')]).slower.includes('sampledBytes.max'));
});

test('预取不会充当操作本身的传输，空包重载和不连续的累计量均拒绝', () => {
  const rows = sample();
  for (const r of rows.slice(-30)) {
    Object.assign(r.phases, { backgroundBytes:234, bytes:0, requests: r.index === 0 ? 2 : 1 });
  }
  const pair = comparePair([rows], [sample('webkit')]);
  assert.equal(pair.flutter.backgroundBytes, 234);
  assert.deepEqual(pair.flutter.metrics.turn.transfer, {
    foregroundBytes:0, withoutPng:30, backgroundRequests:1,
  });
  rows.at(-5).phases.backgroundBytes = 0;
  assert.throws(() => checkRun(rows, job), /传输量倒退/);
  rows[3].phases.bytes = 0;
  assert.throws(() => checkRun(rows, job), /重载/);
});
