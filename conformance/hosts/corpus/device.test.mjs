import assert from 'node:assert/strict';
import { exerciseHistory } from '../device/history_checks.mjs';
import { test } from 'node:test';
import { lock } from '../device/harness.mjs';
import { checkRun, comparePair, items, main, schedule } from './device.mjs';

const job = { mode:'vertical-rl', theme:'dark', backend:'flutter' };
const digest = n => n.toString(16).padStart(64,'0');
const frame = (item, backend = 'flutter') => schedule().map(([stage,index,value]) => {
  const layer = item === 'lyrics' || item === 'manga';
  const clicks = item === 'popup' || item === 'srs';
  const action = stage === 'action';
  const key = action && (value || layer) ? 2 + value : stage === 'scroll' ? 10 + value :
    stage === 'turn' && value ? 5 + value : 1;
  return {
    ...job, item, backend, stage, index, value, units:60, dpr:2, width:440, height:620,
    html:digest(1024), font:lock.sha256, us:90, host:{current:10,peak:17},
    check:{paper:700000, ink:15000, rgba:digest(key + (backend === 'webkit' ? 500 : 0))},
    ...(backend === 'webkit'
      ? { contentPid:1, content:{current:7,peak:12}, phases:{ready:60} }
      : { phases:{transport:9,decoded:22,paint:40,ready:77,bytes:action && layer ? 0 : 100,
          requests:action && clicks ? 2 : 1,backgroundBytes:0} }),
  };
});

test('五类各按操作合并重复采样，分开核算前台验证与后台传输', () => {
  assert.deepEqual([...items].sort(),['lyrics','manga','popup','srs','tools']);
  assert.equal(schedule().length,121);
  for (const item of items) {
    const flutter = frame(item), webkit = frame(item,'webkit');
    const result = comparePair([flutter,flutter],[webkit,webkit],item);
    assert.equal(result.item,item);
    assert.equal(result.webkit.metrics.cold.readyUs.n,2);
    for (const s of ['warm','action','scroll','turn']) assert.equal(result.flutter.metrics[s].rgbaUs.n,60);
    const stats = result.flutter.metrics.action.transfer;
    assert.equal(stats.withoutPng,['manga','lyrics'].includes(item) ? 60 : 0);
    assert.equal(stats.verificationRequests,['popup','srs'].includes(item) ? 60 : 0);
    assert.equal(result.webkit.footprints.sampledBytes.max,17);
    assert.ok(result.slower.includes('turn.p95'));
  }
});

test('双端分类、输入、帧数、操作次序和像素稳定性必须逐轮相符', () => {
  const item='popup';
  for (const mutation of [
    a=>a.pop(), a=>a[2].item='tools', a=>a[1].value=1, a=>a[0].theme='light',
    a=>a[0].font=digest(1), a=>a[3].check.ink=100, a=>a[1].html=digest(2),
    a=>a[31].check.rgba=a[30].check.rgba, a=>a[32].check.rgba=digest(999),
    a=>a[93].check.rgba=digest(987), a=>a[94].check.rgba=digest(998),
  ]) {
    const rows=frame(item);
    mutation(rows);
    assert.throws(()=>checkRun(rows,{...job,item}));
  }
  assert.throws(()=>comparePair([frame(item)],[frame('srs','webkit')],item));
  const web=frame(item,'webkit');
  for (const r of web) r.html=digest(1023);
  assert.throws(()=>comparePair([frame(item)],[web],item),/正文不一致/);
  const other = frame(item);
  for (const r of other) if (r.stage==='action' && r.value) r.check.rgba=digest(760);
  assert.throws(()=>comparePair([frame(item),other],[frame(item,'webkit'),frame(item,'webkit')],item),/跨进程/);
});

test('漏验脚本正文、标记层重传底图或非整数时间都拒绝', () => {
  for (const [item, key, invalid] of [
    ['srs','requests',1],['popup','bytes',0],['manga','bytes',1],
    ['lyrics','backgroundBytes',1],['tools','requests',2],['tools','bytes',0],
    ['tools','decoded','30'], ['manga','paint',39.5], ['lyrics','requests',0],
  ]) {
    const rows=frame(item);
    rows[31].phases[key]=invalid;
    assert.throws(()=>checkRun(rows,{...job,item}));
  }
});

test('内容内存只来自 WebKit，命令行不得混用阅读器的槽位', () => {
  const item='srs';
  for (const row of [{content:{current:1,peak:2}},{contentPid:3}]) {
    const rows=frame(item);
    Object.assign(rows[3],row);
    assert.throws(()=>checkRun(rows,{...job,item}));
  }
  const web = frame(item,'webkit');
  web[0].content.peak=6;
  assert.throws(()=>checkRun(web,{...job,item,backend:'webkit'}));
  for (const label of ['reader-mac-01','host-mac-1','host-mac-00','../host-mac-01']) {
    assert.throws(()=>main(['report','conformance/out/'+label]),/编号|入口/);
  }
});

function withScrollPreview() {
  const rows = frame('popup');
  for (const [i, row] of rows.entries()) {
    const done = Number(i >= 62) + Number(i >= 91);
    Object.assign(row.phases, {previewResponses:done, previewTransportUs:done*5, backgroundBytes:done*84});
  }
  // 第一次补片在下一帧返回。竖排右起，480 回到 440 时需要沿反方向准备。
  Object.assign(rows[61].phases, {previewX:-224,previewY:0,requests:2});
  Object.assign(rows[91].phases, {previewX:-240,previewY:0,requests:2});
  return rows;
}

test('逐帧复核半屏内预取与延迟回执，分开统计预取和内容核验', () => {
  const item = 'popup';
  const rows = withScrollPreview();
  const web = frame(item, 'webkit');
  const pair = comparePair([rows,rows],[web,web],item);
  assert.equal(pair.flutter.previewTransportUs,20);
  assert.equal(pair.flutter.backgroundBytes,336);
  assert.equal(pair.flutter.metrics.action.transfer.verificationRequests,60);
  for (const stage of ['scroll','turn']) {
    assert.equal(pair.flutter.metrics[stage].transfer.verificationRequests,0);
    assert.equal(pair.flutter.metrics[stage].transfer.backgroundRequests,2);
  }
  const old = frame(item);
  assert.throws(()=>comparePair([old,rows],[web,web],item),/预取记录/);
  for (const [i, change] of [
    [61,{previewY:1}],[61,{previewX:-233}],[61,{previewX:-256}],
    [61,{requests:1}],[62,{previewResponses:0}],[62,{backgroundBytes:0}],
    [62,{previewTransportUs:0}],[62,{previewResponses:2}],
    [63,{backgroundBytes:85}],[63,{previewTransportUs:8}],
    [91,{previewX:-480}],[91,{previewX:-239}],[91,{previewX:-440}],
    [12,{previewX:0,previewY:0,requests:2}],[33,{previewX:-64,previewY:0}],
    [34,{previewResponses:null}],[120,{previewResponses:1}],
  ]) {
    const broken = withScrollPreview();
    Object.assign(broken[i].phases,change);
    assert.throws(()=>checkRun(broken,{...job,item}),/预取|请求数/);
  }
  const missing=withScrollPreview();
  delete missing[61].phases.previewX;
  assert.throws(()=>checkRun(missing,{...job,item}),/预取/);
});

test('整图复用必须逐帧证明同文档、旧版交付、本轮申报和真实像素', () => {
  for (const item of ['popup', 'srs', 'tools']) {
    exerciseHistory(frame(item), rows => checkRun(rows, { ...job, item }));
  }
});
