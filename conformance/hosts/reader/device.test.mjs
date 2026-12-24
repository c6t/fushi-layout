import assert from 'node:assert/strict';
import { exerciseHistory } from '../device/history_checks.mjs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { linkSync, mkdtempSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { test } from 'node:test';
import { buildEnvironment, checkRun, comparePair, main, percentiles, report, schedule } from './device.mjs';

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

test('命令行不能用相对跳转、绝对路径、另类编号或额外参数选择文件', () => {
  const label = 'conformance/out/reader-mac-01';
  for (const path of ['../outside', '/tmp/private', 'C:\\private', 'file:///outside',
    './' + label, label + '/../secret', label + '/x', label + '\0', label + '\n',
    label.replace('01','1'), label.replace('01','00'), label + '1',
    label.replace('01','1e3'),label.replace('01','9999999999999999999999')]) {
    for (const action of ['report','run']) assert.throws(() => main([action,path]), /编号/);
  }
  assert.throws(() => main(['report',label,'../other']), /无效参数/);
  assert.throws(() => main(['run',label,'../other']), /无效参数/);
  assert.throws(() => main(['run',label,'101']), /轮次/);
});

test('采样目录、元数据和原始样本不跟随链接', { skip: process.platform === 'win32' }, t => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-trace-'));
  t.after(() => rmSync(dir, { recursive:true, force:true }));
  const name = join(dir,'device.json');
  const other = join(dir,'other');
  const alias = join(dir,'alias');
  symlinkSync(dir,alias);
  assert.throws(() => report(alias),/普通目录/);
  writeFileSync(other,'{}');
  symlinkSync(other,name);
  assert.throws(() => report(dir), /类型或大小/);
  unlinkSync(name);
  linkSync(other,name);
  assert.throws(() => report(dir), /类型或大小/);
  unlinkSync(name);
  writeFileSync(name,JSON.stringify({
    rounds:1, macOS:'26.3', chip:'Apple M4', flutter:'3.50.3', dart:'3.14.3',
    rust:'rustc 1.95.0', arch:'arm64', source:'a'.repeat(40), dirty:false, font,
  }));
  symlinkSync(other,join(dir,'1-flutter-light-horizontal-tb.jsonl'));
  assert.throws(() => report(dir), /类型或大小/);
  symlinkSync(join(dir,'missing'),join(dir,'failed.json'));
  assert.throws(() => report(dir), /采样中止/);
});

test('命令行错误不回显私密参数、文件内容、异常或本机路径', () => {
  const secret = 'test_private_string_870';
  const { status, stdout, stderr } = spawnSync(process.execPath,
    [fileURLToPath(new URL('./device.mjs',import.meta.url)),'report',secret],
    { encoding:'utf8',env:{ ...process.env, FL_TEST_SECRET:secret } });
  assert.equal(status,2);
  assert.equal(stdout,'');
  assert.ok(stderr.includes('执行失败'));
  for (const word of [secret,process.cwd(),'Error:','stack']) assert.ok(!stderr.includes(word));
});

test('构建命令只用绝对工具链和系统搜索路径，不继承凭据及脚本注入变量', () => {
  const options = {
    PATH:'./bin:/tmp', BASH_ENV:'x', DYLD_INSERT_LIBRARIES:'y', NODE_OPTIONS:'z',
    FLUTTER_ROOT:tmpdir(), CARGO_HOME:tmpdir(), GITHUB_TOKEN:'test_private_string_970',
  };
  const result = buildEnvironment(options);
  assert.equal(result.PATH, '/usr/bin:/bin:/usr/sbin:/sbin');
  assert.equal(result.FL_COMPARE_NODE,process.execPath);
  assert.equal(result.RUSTC,join(tmpdir(),'bin','rustc'));
  for (const name of ['BASH_ENV','DYLD_INSERT_LIBRARIES','NODE_OPTIONS','GITHUB_TOKEN']) {
    assert.ok(!Object.hasOwn(result,name));
  }
  for (const name of ['FLUTTER_ROOT','CARGO_HOME']) {
    assert.throws(() => buildEnvironment({ ...options, [name]:'../local' }), /绝对/);
  }
});

test('元数据拒绝附加字段、伪造的摘要和超大样本', t => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-trace-'));
  t.after(() => rmSync(dir, { recursive:true, force:true }));
  const input = {
    rounds:1, macOS:'26.3', chip:'Apple M4', flutter:'3.50.3', dart:'3.14.3',
    rust:'rustc 1.95.0', arch:'arm64', source:'a'.repeat(40), dirty:false, font,
  };
  for (const extra of [{ data:'private' },{source:[input.source]},{ chip:'value\n/path' }]) {
    writeFileSync(join(dir,'device.json'), JSON.stringify({ ...input,...extra }));
    assert.throws(() => report(dir), /版本记录/);
  }
  writeFileSync(join(dir,'device.json'), Buffer.alloc((2 ** 20) + 1));
  assert.throws(() => report(dir), /类型或大小/);
  for (const key of ['html','rgba']) {
    const rows = sample();
    const item = key === 'rgba' ? rows[0].check : rows[0];
    item[key] = [item[key]];
    assert.throws(() => checkRun(rows,job), /输入或视口|正文帧/);
  }
});

test('整图复用必须逐帧证明同文档、旧版交付、本轮申报和真实像素', () => {
  exerciseHistory(sample(), rows => checkRun(rows, job));
});
