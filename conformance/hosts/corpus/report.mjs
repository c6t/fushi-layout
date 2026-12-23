// 按文档汇总静态快照。真实正文、文件名和属性名只在本机使用。
// 复用与 hosts/reader、hosts/fushi 相同的 fl-tree/2 与 Rust 比对器。
import { spawnSync } from 'node:child_process';
import { readFileSync, readdirSync, realpathSync, statSync } from 'node:fs';
import { dirname, isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const repo = fileURLToPath(new URL('../../../', import.meta.url));
const categories = ['popup', 'reader', 'srs', 'lyrics', 'manga', 'tools'];
const stages = ['q0Text', 'q1Geometry', 'q1', 'q2'];
function requireValid(ok) {
  if (!ok) throw new Error('输入或证据无效');
}

function read(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

// 不跨节点拼接或去重。只比较有矩形的字素，重复片段和节点内次序均保留。
// fl-tree/2 不含最终遮挡或颜色，文本完整仍须 Q3 复核。
export function visibleRuns(root) {
  const runs = [];
  function visit(box) {
    for (const run of box.texts ?? []) {
      const text = run.clusters.filter(c => c.rects.length > 0).map(c => c.text).join('');
      if (text.length) runs.push([box.path, run.node_index, text]);
    }
    for (const child of box.children ?? []) visit(child);
  }
  visit(root);
  return runs;
}

function inside(root, path) {
  const local = relative(root, path);
  return local !== '' && !isAbsolute(local) && local.split(sep)[0] !== '..';
}

function file(root, name) {
  requireValid(typeof name === 'string' && name.endsWith('.json') &&
    !isAbsolute(name) && !name.includes(':') && !name.split(/[\\/]/).includes('..'));
  // 逐层从目录条目中选取确实存在的普通文件，不把调用者提供的字符串拼入读取路径。
  // 排除符号链接和 Windows 目录联接，不能通过目录别名离开授权根。
  const parts = name.split(/[\\/]/);
  let path = root;
  for (const [i, part] of parts.entries()) {
    const last = i === parts.length - 1;
    const entry = readdirSync(path, { withFileTypes: true }).find(item =>
      item.name === part && (last ? item.isFile() : item.isDirectory()));
    requireValid(entry);
    path = realpathSync(resolve(path, entry.name));
    requireValid(inside(root, path));
  }
  requireValid(path.endsWith('.json') && statSync(path).isFile());
  return path;
}

// 根目录由操作者事先指定，不能把清单参数的父目录直接当作授权范围。
export function manifestPath(name, configured = process.env.FL_CORPUS_ROOT) {
  const dir = configured ?? resolve(repo, 'conformance/local-dict');
  requireValid(isAbsolute(dir) && typeof name === 'string' && name.endsWith('.local.json'));
  // macOS 等系统的临时目录可能经由 /var → /private/var。只接受宿主指定的
  // 根及其规范路径，不跟随清单参数里的任意别名，也不接受嵌套目录或文件链接。
  const configuredRoot = resolve(dir);
  const root = realpathSync(configuredRoot);
  const resolved = resolve(name);
  const parent = dirname(resolved);
  requireValid(parent === configuredRoot || parent === root);
  const entry = readdirSync(root, { withFileTypes: true }).find(item =>
    item.isFile() && item.name.endsWith('.local.json') && resolve(parent, item.name) === resolved);
  requireValid(entry);
  const path = resolve(root, entry.name);
  requireValid(inside(root, path) && realpathSync(path) === path);
  return path;
}

function executable(requested) {
  const target = resolve(process.env.CARGO_TARGET_DIR || resolve(repo, 'target'));
  const name = process.platform === 'win32' ? 'fl-conformance.exe' : 'fl-conformance';
  const allowed = ['release', 'debug'].map(profile => resolve(target, profile, name));
  const selected = requested == null ? allowed[0] : resolve(requested);
  const tool = allowed.find(path => path === selected);
  requireValid(tool && inside(realpathSync(target), realpathSync(tool)) && statSync(tool).isFile());
  return tool;
}

// 独立证据以每行/栏起始字素的三元组表示。未取到时不能把几何候选算成通过。
export function breaks(value, tree) {
  requireValid(Array.isArray(value) && value.length > 0);
  const keys = new Set();
  function visit(box) {
    for (const run of box.texts ?? []) {
      for (const c of run.clusters) {
        if (c.rects.length) keys.add(JSON.stringify([box.path, run.node_index, c.offset]));
      }
    }
    for (const child of box.children ?? []) visit(child);
  }
  visit(tree.root);
  const result = value.map(row => JSON.stringify(row));
  requireValid(result.every(k => keys.has(k)) && new Set(result).size === result.length);
  return result;
}

export function measure(binary, root, sample, expectedVariant) {
  const ref = file(root, sample.reference);
  const actual = file(root, sample.actual);
  requireValid(ref !== actual);
  const r = read(ref), a = read(actual);
  requireValid(r.meta.variant === expectedVariant && a.meta.variant === expectedVariant &&
    r.meta.case_id === a.meta.case_id && r.meta.engine.startsWith('chromium/') &&
    a.meta.engine.startsWith('fushi-layout/'));
  const child = spawnSync(binary, ['diff', ref, actual, '--quality'], {
    encoding: 'utf8', timeout: 60000, windowsHide: true,
  });
  requireValid(!child.error && [0, 1].includes(child.status));
  const quality = JSON.parse(child.stdout);
  requireValid(typeof quality.q1_geometry === 'boolean' && quality.q2 === (child.status === 0));
  const expected = visibleRuns(r.root);
  requireValid(expected.length > 0);
  const q0Text = JSON.stringify(expected) === JSON.stringify(visibleRuns(a.root));
  const q1Geometry = quality.q1_geometry;
  let q1 = q1Geometry ? null : false;
  if (sample.breaks != null) {
    const b = read(file(root, sample.breaks));
    requireValid(b.case_id === r.meta.case_id && b.variant === expectedVariant);
    const same = ['lines', 'columns'].map(key =>
      JSON.stringify(breaks(b.reference[key], r)) === JSON.stringify(breaks(b.actual[key], a)));
    q1 = q1Geometry && same.every(Boolean);
  }
  return { q0Text, q1Geometry, q1, q2: quality.q2 };
}

function tally(rows) {
  const counts = { documents: rows.length };
  for (const stage of stages) {
    const pass = rows.filter(row => row[stage] === true).length;
    const fail = rows.filter(row => row[stage] === false).length;
    counts[stage] = { pass, fail, unverified: rows.length - pass - fail };
  }
  return counts;
}

export function aggregate(plan, run) {
  requireValid(categories.includes(plan.category) && Array.isArray(plan.groups) && plan.groups.length);
  const all = [], seen = new Set();
  let errors = 0;
  const groups = plan.groups.map((group, index) => {
    const { variants, minimum, documents } = group;
    requireValid(Number.isSafeInteger(minimum) && minimum > 0 && Array.isArray(documents) &&
      Array.isArray(variants) && variants.length && variants.every(v => typeof v === 'string' && v) &&
      new Set(variants).size === variants.length);
    const rows = documents.map(doc => {
      requireValid(typeof doc.id === 'string' && doc.id && !seen.has(doc.id));
      seen.add(doc.id);
      const results = variants.map(variant => {
        try {
          requireValid(Object.hasOwn(doc.samples, variant));
          return run(doc.samples[variant], variant);
        } catch {
          errors++;
          return {};
        }
      });
      const row = {};
      for (const key of stages) {
        row[key] = results.some(r => r[key] === false) ? false :
          results.every(r => r[key] === true) ? true : null;
      }
      return row;
    });
    all.push(...rows);
    return { index, minimum, insufficient: rows.length < minimum, ...tally(rows) };
  });
  return { category: plan.category, errors, ...tally(all), groups,
    q0Runtime: null, q3: null, interaction: null, performance: null };
}

// 输出边界重新构造固定字段，只允许枚举值、计数及布尔状态，不序列化输入对象。
export function publicSummary(report) {
  function number(n) {
    requireValid(Number.isSafeInteger(n) && n >= 0);
    return Number(n);
  }
  function scores(row) {
    const clean = { documents: number(row.documents) };
    for (const key of stages) {
      const { pass, fail, unverified } = row[key];
      clean[key] = { pass: number(pass), fail: number(fail), unverified: number(unverified) };
      requireValid(pass + fail + unverified === clean.documents);
    }
    return clean;
  }
  const category = categories.find(name => name === report.category);
  requireValid(category);
  const groups = report.groups.map((row, index) => ({
    index, minimum: number(row.minimum), insufficient: row.documents < row.minimum, ...scores(row),
  }));
  return { category, errors: number(report.errors), ...scores(report), groups,
    q0Runtime: null, q3: null, interaction: null, performance: null };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const manifest = manifestPath(process.argv[2]);
    const tool = executable(process.argv[3]);
    const report = publicSummary(aggregate(read(manifest), (sample, variant) =>
      measure(tool, dirname(manifest), sample, variant)));
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    if (report.errors || report.groups.some(g => g.insufficient)) process.exitCode = 2;
    else if (stages.some(k => report[k].fail || report[k].unverified)) process.exitCode = 1;
  } catch {
    console.error('语料清单错误，未生成可用报告。');
    process.exitCode = 2;
  }
}
