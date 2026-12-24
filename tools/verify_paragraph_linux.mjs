// 使用同一份 Linux CFT 参考，逐项核验主线、全段断行和叠加行内分片修订后的转储。
// 可选的三份目录用于复算控制实验。工具只读，不改参考、报告或排版策略。
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readdirSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {isDeepStrictEqual} from 'node:util';
import {losses, verifyBoxes} from './verify_paragraph_boxes.mjs';

const variants = new Set([
  'w360-h640-dpr2-f16-lhnormal-hor-light-s1',
  'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1',
  'w1920-h1080-dpr1-f14-lh2.0-hor-sepia-s1.25',
]);
const groups = {smoke:36, features:146, dict:70, interaction:28, regression:297};
const read = path => JSON.parse(readFileSync(path,'utf8'));
const table = new URL('../docs/paragraph-review-linux.csv',import.meta.url);

// 对应 Chrome for Testing 158.0.8127.88 的 Linux x64 制品。
// 只计使用的 .hyb。文件名和内容都进入摘要，以免缺词典时静默切换断字策略。
const pinnedHyphens = '4eaf1acc68be5e658e1dc43c81fe0120feb15d5274656b9a788f0486c9d4ae71';

export function hyphenDigest(dir) {
  const files = readdirSync(dir).filter(name => name.endsWith('.hyb')).sort();
  const hash = createHash('sha256');
  for (const name of files) {
    const digest = createHash('sha256').update(readFileSync(join(dir,name))).digest('hex');
    hash.update(digest + '  ' + name + '\n');
  }
  return {count:files.length, digest:hash.digest('hex')};
}

export function checkHyphens(dir) {
  const result = hyphenDigest(dir);
  assert.equal(result.count,52,'Linux 参考断字词典数量不同');
  assert.equal(result.digest,pinnedHyphens,'Linux 参考断字词典文件名或内容不同');
  return result;
}

function checkPixelResult(row) {
  assert.ok(Number.isSafeInteger(row.failedPixels) && row.failedPixels >= 0,row.id);
  assert.equal(row.pass,row.failedPixels === 0,row.id);
}

function checkGroup(counts, key, count) {
  assert.equal(counts.get(key),count,key);
  counts.delete(key);
}

// 两个报告可能漏掉同一组合。各自按矩阵、层和组核数，再对照 L1 与 L2 的完整键。
function checkGroups(results) {
  const counts = new Map();
  const keys = {L1:new Set(),L2:new Set(),L3:new Set()};
  for (const row of results) {
    assert.ok(Object.hasOwn(keys,row.level),row.level);
    const variant = row.group === 'interaction' ? row.variant.replace(/-step[1-9]\d*$/,'') : row.variant;
    assert.ok(variants.has(variant),row.variant);
    const id = [row.group,row.id,row.variant].join('@');
    const seen = keys[row.level];
    assert.ok(!seen.has(id),id + ' 重复');
    seen.add(id);
    const key = [row.level,row.group,variant].join('/');
    counts.set(key,(counts.get(key) ?? 0)+1);
    if (row.level !== 'L1') checkPixelResult(row);
  }
  assert.deepEqual(keys.L1,keys.L2,'几何与像素的用例键不同');
  for (const variant of variants) {
    for (const [name,count] of Object.entries(groups)) {
      checkGroup(counts,'L1/'+name+'/'+variant,count);
      checkGroup(counts,'L2/'+name+'/'+variant,count);
    }
    checkGroup(counts,'L3/wpt/'+variant,33);
  }
  assert.equal(counts.size,0,'出现未知组');
}

export function linuxScope(report) {
  const scope = report.scope;
  assert.equal(scope.painter,'tiny-skia');
  assert.equal(scope.matrix,'core');
  assert.equal(scope.geometryOnly,false);
  assert.deepEqual(new Set(scope.variants),variants);
  assert.equal(scope.variants.length,variants.size);
  for (const id of variants) assert.equal(scope.pointers[id],'none',id);
  checkGroups(report.results);
}

function checkFields(fields, id) {
  const [name,variant,direction,rule,kind,reason,after,...values] = fields;
  assert.equal(fields.length,19,id);
  assert.match(name,/^(?:[\w-]+\/)*[\w-]+\.html$/);
  assert.ok(variants.has(variant),id);
  assert.ok(['新增','消除'].includes(direction),id);
  assert.ok(['标准','竖排替换盒'].includes(rule),id);
  if (direction === '消除') assert.equal(kind,'差异消除',id);
  else assert.ok(['美学选择','排版规范'].includes(kind),id);
  assert.ok(reason.trim() && after.trim(),id);
  for (const count of values.slice(0,2)) assert.match(count,/^(?:0|[1-9]\d*)$/,id);
  for (const flag of values.slice(2)) assert.match(flag,/^[01]$/,id);
}

// 表格各字段不含双引号和半角逗号，字段数和每组键都要严格相符。
export function parseTable(csv) {
  const [header,...lines] = csv.trimEnd().split(/\r?\n/);
  const inputs = ['稳定还原主线','稳定且关闭默认悬挂还原主线','仅关闭默认悬挂还原主线','FreeType等于参考','DirectWrite等于参考'];
  const columns = ['用例','矩阵组合','L1差异','盒核验','断行定性','断行依据','叠加分片修订后的依据','断行变化盒数','叠加分片变化盒数'];
  for (const stage of ['断行','叠加分片']) columns.push(...inputs.map(name => stage+name));
  assert.deepEqual(header.split(','),columns);
  const rows = new Map();
  for (const line of lines) {
    const fields = line.split(',');
    const id = fields[0] + '@' + fields[1];
    checkFields(fields,id);
    assert.ok(!rows.has(id),id + ' 重复');
    rows.set(id,fields);
  }
  return rows;
}

function compareControls(inputs, path, original, revised, flags, id) {
  const [reference,diag] = inputs;
  const expected = read(reference).root;
  const tree = mode => read(join(diag,mode,path)).root;
  assert.deepEqual(tree('original'),revised,id + ' 对照程序与发布程序不符');
  const values = ['stable','stableplus','nohang'].map(mode => isDeepStrictEqual(tree(mode),original));
  for (const mode of ['freetype','directwrite']) values.push(isDeepStrictEqual(tree(mode),expected));
  assert.deepEqual(values.map(Number),flags.map(Number),id + ' 控制实验');
}

function verifyRow(id, fields, base, current, controls, stage) {
  const [name,variant,,rule] = fields;
  const stem = join(name.slice(0,-5),variant+'.json');
  const regression = !name.includes('/');
  const path = join(regression?'engine-regression':'engine',stem);
  const before = read(join(base,path)).root;
  const after = read(join(current,path)).root;
  const boxes = verifyBoxes(before,after,id,rule);
  assert.equal(boxes,Number(fields[7+stage]),id + ' 变化盒数');
  if (controls.length) {
    const reference = join(controls[0],regression?'fl_engine-regression':'',stem);
    const offset = 9 + 5*stage;
    compareControls([reference,controls[stage+1]],path,before,after,fields.slice(offset,offset+5),id);
  }
  return boxes;
}

export function verifyMatrix([base,...revisions], controls) {
  assert.equal(revisions.length,2,'依次提供主线、断行、叠加分片三份转储');
  assert.ok(controls.length === 0 || controls.length === 3,'控制实验需要参考、断行、叠加分片三个目录');
  const rows = parseTable(readFileSync(table,'utf8'));
  const keys = action => new Set([...rows].filter(([,fields]) => fields[2] === action).map(([id]) => id));
  const lost = keys('新增');
  const gained = keys('消除');
  const checks = dir => read(join(dir,'engine-checks.json'));
  const original = checks(base);
  linuxScope(original);
  return revisions.map((dir,stage) => {
    const report = checks(dir);
    linuxScope(report);
    assert.deepEqual(losses(original,report),lost,'新增差异必须逐项相符');
    assert.deepEqual(losses(report,original),gained,'消除差异必须逐项相符');
    const counts = {新增:lost.size,消除:gained.size,新增中有盒变化:0,新增中变化盒数:0};
    for (const [id,fields] of rows) {
      const count = verifyRow(id,fields,base,dir,controls,stage);
      if (lost.has(id) && count) {
        counts.新增中有盒变化++;
        counts.新增中变化盒数 += count;
      }
    }
    return counts;
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  if (args[0] === '--check-hyphen-data') {
    assert.equal(args.length,2,'请给出 Linux Chrome 包内的 hyphen-data 目录');
    console.log(checkHyphens(args[1]));
  } else {
    console.table(verifyMatrix(args.slice(0,3),args.slice(3)));
  }
}
