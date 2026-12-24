// 不读取外部应用，也不启动浏览器、Flutter 或宿主。
import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, realpathSync, rmdirSync, symlinkSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, sep } from 'node:path';
import { crc32, deflateSync } from 'node:zlib';
import { assetFor, cases, checkOrientation, checkProgression, checkResources, inputSet, templateDirectory, view } from './template_inputs.mjs';
import { response } from './template_browser.mjs';
import { checkFrame, exercise } from './template_host.mjs';
import { verifyPng } from './template_png.mjs';

const base = 'https://layout.invalid/';
const data = Buffer.from('a{}');
const page = {
  ...cases.find(c => c.name === 'manga-vertical'), html:'<!doctype html>',
  resources:['a.css'], assets:new Map([['a.css',{ data, kind:'stylesheet', mime:'text/css' }]]),
};

function chunk(name, content) {
  const block = Buffer.alloc(12 + content.length);
  block.writeUInt32BE(content.length);
  block.write(name, 4);
  content.copy(block, 8);
  block.writeUInt32BE(crc32(block.subarray(4,-4)), block.length - 4);
  return block;
}
function png({ solid = false, channels = 3, badFilter = false } = {}) {
  const width = view.width * view.dpr;
  const height = view.height * view.dpr;
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = channels === 3 ? 2 : 6;
  const pixels = Buffer.alloc((width * channels + 1) * height);
  if (!solid) pixels[channels] = 255;
  if (badFilter) pixels[0] = 5;
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'), chunk('IHDR', header),
    chunk('IDAT',deflateSync(pixels)), chunk('IEND', Buffer.alloc(0))]).toString('base64');
}

test('十页覆盖五类、正反面及两个方向，应用脚本和标点字体分开授权', () => {
  assert.deepEqual(cases.map(p => p.name), [
    'popup','lyrics-horizontal','lyrics-vertical','manga-horizontal','manga-vertical',
    'manga-touch-horizontal','manga-touch-vertical','srs-question','srs-answer','tools',
  ]);
  assert.equal(cases.filter(p => !p.scripts).length, 1);
  assert.deepEqual(cases.filter(p => p.resources.some(key => key.endsWith('.woff2'))).map(p => p.name),
    ['lyrics-vertical']);
  assert.throws(() => checkOrientation(page, {x:1,y:5,width:70,height:12}));
  assert.throws(() => checkOrientation(page, {x:440,y:5,width:10,height:70}));
});

test('离线包只接受逐字匹配的名称、用途、来源与容量', () => {
  const request = { kind:'stylesheet', key:'a.css', limit:data.length };
  assert.equal(assetFor(page,request).data,data);
  for (const bad of [{key:'../a.css'}, {key:'a.css?x'}, {key:'__proto__'}, {kind:'script'},
    {limit:1}, {limit:NaN}, {limit:Infinity}]) {
    assert.equal(assetFor(page,{...request,...bad}),null);
  }
  const loaded = new Set();
  const get = (url, type, method = 'GET') => response(page,base,{url,method},type,loaded);
  assert.equal(get(base + 'a.css','Script'), null);
  assert.equal(get(base + 'a.css','Stylesheet','POST'), null);
  assert.equal(get('https://elsewhere.invalid/a.css','Stylesheet'),null);
  assert.equal(get(base + 'a.css?q','Stylesheet'),null);
  assert.throws(() => checkResources(page,loaded));
  assert.equal(get(base + 'a.css','Stylesheet').data, data);
  checkResources(page,loaded);
  loaded.add('x');
  assert.throws(() => checkResources(page,loaded));
});

test('公开模板只能选择系统临时目录的实际直接子目录，拒绝同名嵌套目录与链接', t => {
  const root = mkdtempSync(join(tmpdir(), 'fl-public-'));
  const nested = mkdtempSync(join(root, 'fl-public-'));
  const linked = root + '-alias';
  t.after(() => {
    rmdirSync(nested);
    rmdirSync(root);
  });
  const canonical = realpathSync(root);
  assert.equal(templateDirectory(root).root, canonical);
  assert.equal(templateDirectory(canonical).root, canonical);
  assert.throws(() => inputSet(root)); // 缺少锁定文件。
  for (const bad of [nested, tmpdir(), basename(root), root + sep + '..' + sep + basename(root)]) {
    assert.throws(() => templateDirectory(bad));
  }
  symlinkSync(root, linked, process.platform === 'win32' ? 'junction' : 'dir');
  try {
    assert.throws(() => templateDirectory(linked));
  } finally {
    unlinkSync(linked);
  }
});

const sample = png();
test('PNG 拒绝全空帧、错误尺寸、非法滤波、截断和校验错误', () => {
  verifyPng(sample, view);
  verifyPng(png({channels:4}), view);
  assert.throws(() => verifyPng(png({solid:true}), view));
  assert.throws(() => verifyPng(png({badFilter:true}), view));
  assert.throws(() => verifyPng(sample,{...view,dpr:1}));
  assert.throws(() => verifyPng(sample.slice(0,-4),view));
  const corrupt = Buffer.from(sample,'base64');
  corrupt[40] ^= 1;
  assert.throws(() => verifyPng(corrupt.toString('base64'),view));
});

const version = { document:1, revision:0 };
const frame = {
  ...version, schema:'fl-display/2', viewport:[view.width,view.height], dpr:view.dpr, png:sample,
  diagnostics:{ static_fallback:false, script_errors:0, console_errors:0, permission_denied:0, resource_errors:0,
    unknown_properties:0, unknown_at_rules:0, rejected_selectors:0, unsupported_values:0 },
  semantics:page.words.map(label => ({ label, rect:{x:14,y:25,width:22,height:72} })),
};
test('能出帧仍要检查脚本、资源和语义，透明文字必须能形成选区', async () => {
  for (const bad of [{static_fallback:true},{script_errors:1},{console_errors:1},{resource_errors:1},{permission_denied:1}]) {
    assert.throws(() => checkFrame({...frame,diagnostics:{...frame.diagnostics,...bad}},page));
  }
  assert.throws(() => checkFrame({...frame,semantics:frame.semantics.slice(0,1)},page));
  function host(changes) {
    return { call({op, query}) {
      if (Object.hasOwn(changes,op)) return changes[op];
      if (op === 'close') return { closed:true };
      if (op === 'search') return { ...version, matches:1, overlay:tiles(query) };
      if (op === 'load_resilient' || op === 'frame') return frame;
      return {...version, path:'1/2', matches:1, overlay:[{}]};
    }};
  }
  assert.equal((await exercise(host({}),page)).selected,true);
  const touch = {...page, name:'manga-touch-vertical', touch:true};
  await assert.rejects(exercise(host({}),touch));
  const noDrag = { ...version, path:'1/2', matches:0, overlay:[] };
  assert.equal((await exercise(host({hit:noDrag}),touch)).selected,false);
  for (const bad of [{hit:{...version,path:'1/2',matches:0,overlay:[]}},
    {search:{...version,matches:1,overlay:[]}}, {frame:{...version,png:'different'}},
    {hit:{...version,path:'1/2',matches:1,overlay:[{}],revision:2}}]) {
    await assert.rejects(exercise(host(bad),page));
  }
});

function tiles(word) {
  return [...word].map((_, i) => ({ op:'box', rect:{ x:14, y:25+i*20, width:14, height:16 } }));
}
test('首字、末字、顺序和每一字的可见性都参与判断', () => {
  const word = page.words[0];
  const boxes = tiles(word).map(t => t.rect);
  checkProgression(page,word,boxes);
  assert.throws(() => checkProgression({...page,vertical:false},word,boxes));
  for (const bad of [boxes.slice(1),boxes.slice(0,-1),[...boxes].reverse(),
    [boxes[0],boxes[0],boxes[2]], [boxes[0],{...boxes[1],width:0},boxes[2]]]) {
    assert.throws(() => checkProgression(page,word,bad));
  }
});
test('关闭脚本必须报告未测，不能用零错误替代', () => {
  const inert = {...page,scripts:false};
  const d = {...frame.diagnostics,script_errors:null};
  assert.throws(() => checkFrame({...frame,diagnostics:d},inert));
  delete d.console_errors;
  assert.throws(() => checkFrame(frame,inert));
  assert.throws(() => checkFrame({...frame,diagnostics:d},page));
  checkFrame({...frame,diagnostics:d},inert);
});
