#!/usr/bin/env node
// 隔离诊断专用。使用全部原始组合，各自仅固定主题和行高。输出绝不写入官方对照或 ratchet。
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { orderedJobs, parseBatch } from '../../../crates/fl_engine/scripts/ordered_jobs.mjs';
import { resolveGlyphMetrics } from '../../../crates/fl_engine/scripts/glyph_metrics.mjs';
import { painterFeatures } from '../../../crates/fl_engine/scripts/painter.mjs';
import { formatVariantId } from '../../reference/matrix_inject.mjs';
import { matrixArgs, selectCases, validateLayout } from './collect_evidence.mjs';
import { defaultManifest, loadCases, wptDir } from './wpt_manifest.mjs';

const repo = resolve(wptDir, '../../..');
const matrix = join(repo, 'conformance/matrix.toml');
const controls = Object.freeze({ theme: 'light', line_height: 'normal' });
const suffix = process.platform === 'win32' ? '.exe' : '';

function check(ok, message) {
  if (!ok) throw new Error(message);
}

function parseArgs(argv) {
  const flags = new Set(['--painter', '--out', '--bin-dir', '--engine-sha256', '--differ-sha256', '--jobs', '--hyphen-data', '--glyph-metrics']);
  const args = new Map();
  for (let i = 0; i < argv.length; i += 2) {
    const k = argv[i], v = argv[i + 1];
    check(flags.has(k) && !args.has(k) && v && !v.startsWith('--'), '未知、重复或缺值的参数 ' + k);
    args.set(k, v);
  }
  const painter = args.get('--painter');
  check(painter && args.has('--out'), '必须指定 --painter 和 --out');
  painterFeatures(painter);
  const jobs = Number(args.get('--jobs') ?? 1);
  check(Number.isSafeInteger(jobs) && jobs >= 1, '--jobs 必须是正整数');
  const hyphens = args.get('--hyphen-data');
  const { glyphMetrics, glyphMetricsSource } = isolateGlyphMetrics(args.get('--glyph-metrics'), process.env.FL_GLYPH_METRICS);
  return {
    painter, jobs, glyphMetrics, glyphMetricsSource, out: resolve(args.get('--out')),
    bin: resolve(args.get('--bin-dir') ?? resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release')),
    hyphens: hyphens && resolve(hyphens),
    pinned: { engine: args.get('--engine-sha256'), differ: args.get('--differ-sha256') },
  };
}

/**
 * 本工具不和参考端比：WPT 的测试页与参考页都由同一个引擎、同一组参数渲染，再在引擎内部做 `pixel-diff --exact`，
 * 不调用 Chrome、不读官方参考画面，所以没有「参考端平台」需要对齐，也就不像其他工具那样在未指定时报错。
 * 两侧必须用同一个字形度量后端（否则比的是两种字宽），因此后端只解析一次，原样传给每一页的渲染请求：
 * 显式参数 > `FL_GLYPH_METRICS` > 引擎的默认后端 `exact`（`GlyphMetricsBackend::DEFAULT`）。
 * 用的是哪个、来自哪里都写进 inputs.json / report.json 并打印出来，不同后端的成绩不能混在一起比较。
 * @param {string | undefined} flag `--glyph-metrics` 的值
 * @param {string | undefined} env `FL_GLYPH_METRICS`
 * @returns {{ glyphMetrics: string, glyphMetricsSource: string }}
 */
export function isolateGlyphMetrics(flag, env) {
  if (flag != null) return { glyphMetrics: resolveGlyphMetrics({ explicit: flag }), glyphMetricsSource: '--glyph-metrics' };
  if (env != null && env !== '') return { glyphMetrics: resolveGlyphMetrics({ env }), glyphMetricsSource: 'FL_GLYPH_METRICS' };
  return { glyphMetrics: resolveGlyphMetrics({ explicit: 'exact' }), glyphMetricsSource: 'engine-default' };
}

const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const sha = file => hash(readFileSync(file));
const write = (file, data) => writeFileSync(file, JSON.stringify(data, null, 2) + '\n', { flag: 'wx' });

export function verifyHash(file, expected) {
  const digest = sha(file);
  check(typeof expected === 'string' && digest === expected.toLowerCase(), 'SHA-256 不符 ' + file);
  return digest;
}

function snapshot(dir, out, name, expected) {
  const source = join(dir, name + suffix), file = join(out, name + suffix);
  const digest = expected ? verifyHash(source, expected) : sha(source);
  copyFileSync(source, file);
  verifyHash(file, digest);
  return { name, file, digest };
}

export function isolate(v) {
  matrixArgs(v);
  const effective = { ...v, ...controls };
  // 从实际参数生成编号，原始的 extract_id 和 core 标记只属于原始矩阵。
  delete effective.extract_id;
  delete effective.core;
  effective.id = formatVariantId({
    vw: v.viewport_width, vh: v.viewport_height, dpr: v.device_pixel_ratio, fontSize: v.font_size_px,
    lineHeight: effective.line_height, writingMode: v.writing_mode, theme: effective.theme, uiScale: v.ui_scale,
  });
  matrixArgs(effective);
  return { original: v, effective };
}

export function planCases(manifest) {
  const ids = manifest.map(c => c.id);
  check(ids.every(id => typeof id === 'string' && id.length > 0), '缺少用例编号');
  // 早期清单省略 match_type 时与 verify_reftests.mjs 采用相同的 match 语义。
  const cases = selectCases(manifest.map(c => ({ match_type: 'match', ...c })), ids);
  const pages = [...new Set(cases.flatMap(c => [c.test, c.reference]))];
  return { cases, pages };
}

function batch(program, requests, render) {
  return new Promise((accept, reject) => {
    const proc = spawn(program, ['--batch-jsonl'], { cwd: repo, windowsHide: true, stdio: 'pipe' });
    let stdout = '', stderr = '';
    proc.stdout.setEncoding('utf8').on('data', s => { stdout += s; });
    proc.stderr.setEncoding('utf8').on('data', s => { stderr += s; });
    proc.on('error', reject);
    proc.stdin.on('error', reject);
    proc.on('close', code => {
      try {
        check(code === 0 || (!render && code === 1), '批处理退出码 ' + code + '\n' + stderr + '\n' + stdout.slice(-2048));
        accept(parseBatch(stdout, requests.length, code, render));
      } catch (error) { reject(error); }
    });
    proc.stdin.end(requests.map(args => JSON.stringify(args)).join('\n') + '\n');
  });
}

export function validateImage(bytes, v) {
  check(bytes.subarray(0, 8).toString('hex') === '89504e470d0a1a0a'
    && bytes.toString('ascii', 12, 16) === 'IHDR'
    && bytes.readUInt32BE(16) === Math.round(v.viewport_width * v.device_pixel_ratio)
    && bytes.readUInt32BE(20) === Math.round(v.viewport_height * v.device_pixel_ratio),
    '输出不是预期组合的 PNG ' + v.id);
}

async function checkOne(plan, { engine, differ, out, painter, glyphMetrics, hyphens, cases, pages }) {
  const { original, effective } = plan;
  const flags = matrixArgs(effective);
  const paths = new Map();
  const requests = pages.map((page, i) => {
    const dir = join(out, 'frames', original.id, 'p' + i);
    mkdirSync(dir, { recursive: true });
    const stem = join(dir, effective.id);
    paths.set(page, stem);
    const args = [join(wptDir, page), '--case-id', 'wpt/' + page, ...flags, '--matrix-injection', 'layer', '--glyph-metrics', glyphMetrics,
      '--painter', painter, '--out', stem + '.json', '--png-out', stem + '.png'];
    if (hyphens) args.push('--hyphen-data', hyphens);
    return args;
  });
  await batch(engine.file, requests, true);
  const artifacts = pages.map(page => {
    const stem = paths.get(page);
    const layout = readFileSync(stem + '.json');
    validateLayout(JSON.parse(layout).meta, 'wpt/' + page, effective);
    const png = readFileSync(stem + '.png');
    validateImage(png, effective);
    return { layout: hash(layout), png: hash(png) };
  });
  const pairs = cases.map(c => ['pixel-diff', paths.get(c.reference) + '.png', paths.get(c.test) + '.png', '--exact']);
  const rows = await batch(differ.file, pairs, false);
  const results = rows.map((r, i) => {
    check(Number.isSafeInteger(r.failedPixels) && r.failedPixels >= 0 && (r.failedPixels === 0) === (r.status === 0),
      '像素数或比对状态异常 ' + cases[i].id);
    return { id: cases[i].id, failedPixels: r.failedPixels, pass: r.status === 0 };
  });
  return { originalId: original.id, effectiveId: effective.id, artifacts, results };
}

export function summarize(plans, cases, pageCount, groups) {
  check(plans.length && cases.length && pageCount && groups.length === plans.length, '矩阵或结果不完整');
  const effective = new Map(), originals = new Set();
  for (const [i, group] of groups.entries()) {
    check(group.originalId === plans[i].original.id && group.effectiveId === plans[i].effective.id &&
      !originals.has(group.originalId), '原始矩阵编号重复、错位或有效编号不符');
    originals.add(group.originalId);
    check(group.results.length === cases.length && group.artifacts.length === pageCount,
      '缺少比对结果或帧 ' + group.originalId);
    for (const [j, row] of group.results.entries()) {
      check(row.id === cases[j].id && Number.isSafeInteger(row.failedPixels) && row.failedPixels >= 0 &&
        row.pass === (row.failedPixels === 0), '用例编号、失败像素数或状态异常 ' + row.id);
    }
    const previous = effective.get(group.effectiveId);
    if (previous) {
      check(JSON.stringify(previous.artifacts) === JSON.stringify(group.artifacts) &&
        JSON.stringify(previous.results) === JSON.stringify(group.results),
        '相同有效参数下帧或结果不一致 ' + group.effectiveId);
    } else {
      effective.set(group.effectiveId, group);
    }
  }
  const count = entries => {
    const rows = entries.flatMap(g => g.results);
    return { variants: entries.length, total: rows.length, pass: rows.filter(r => r.pass).length };
  };
  return { scheduled: count(groups), unique: count([...effective.values()]) };
}

function reportText(painter, summary, groups) {
  const lines = ['# WPT 隔离复核', '', '绘制端为 ' + painter + '。仅固定浅色与 normal 行高，结果不计入官方矩阵。', '',
    '| 统计口径 | 组合数 | 通过 | 总数 |', '|---|---:|---:|---:|'];
  for (const [name, row] of [['逐原始组合执行', summary.scheduled], ['按实际参数去重', summary.unique]]) {
    lines.push('| ' + [name, row.variants, row.pass, row.total].join(' | ') + ' |');
  }
  lines.push('', '| 原始编号 | 实际编号 | 用例 | 失败像素 |', '|---|---|---|---:|');
  for (const group of groups) {
    for (const row of group.results) {
      if (!row.pass) lines.push('| ' + [group.originalId, group.effectiveId, row.id, row.failedPixels].join(' | ') + ' |');
    }
  }
  return lines.join('\n') + '\n';
}

async function main(argv) {
  const opt = parseArgs(argv);
  const { out, painter, glyphMetrics, glyphMetricsSource, hyphens } = opt;
  console.log('字形度量后端', glyphMetrics, '（来源', glyphMetricsSource + '），测试页与参考页同用');
  check(!hyphens || existsSync(hyphens), '缺少断字目录');
  // 必须创建全新目录。程序快照与帧只在该目录内使用，不复用官方对照缓存。
  mkdirSync(dirname(out), { recursive: true });
  mkdirSync(out);
  const engine = snapshot(opt.bin, out, 'fl-engine', opt.pinned.engine);
  const differ = snapshot(opt.bin, out, 'fl-conformance', opt.pinned.differ);
  const matrixHash = sha(matrix), manifestHash = sha(defaultManifest);
  const r = spawnSync(differ.file, ['matrix', matrix, '--json'], { cwd: repo, encoding: 'utf8', windowsHide: true });
  check(r.status === 0, '展开矩阵失败 ' + (r.error || r.stderr));
  const plans = JSON.parse(r.stdout).map(isolate);
  check(plans.length && new Set(plans.map(p => p.original.id)).size === plans.length, '空矩阵或重复组合');
  const { cases, pages } = planCases(loadCases());
  const pageHashes = pages.map(p => sha(join(wptDir, p)));
  const inputs = {
    diagnosticOnly: true, controls, painter, glyphMetrics, glyphMetricsSource, platform: process.platform, node: process.version, plans,
    cases: cases.map(c => ({ id: c.id, test: pages.indexOf(c.test), reference: pages.indexOf(c.reference) })),
    pages: pages.map((path, i) => ({ path, sha256: pageHashes[i] })),
    sha256: { engine: engine.digest, differ: differ.digest, matrix: matrixHash, manifest: manifestHash },
  };
  write(join(out, 'inputs.json'), inputs);
  const groups = [];
  const ctx = { engine, differ, painter, glyphMetrics, out, hyphens, cases, pages };
  await orderedJobs(plans, opt.jobs, p => checkOne(p, ctx), group => {
    groups.push(group);
    console.log(painter, groups.length + '/' + plans.length, group.originalId, '→', group.effectiveId,
      '差异', group.results.filter(row => !row.pass).length);
  });

  const summary = summarize(plans, cases, pages.length, groups);
  // 结束时再次读取全部文件，防止并行构建或另一次运行改写先前已验证的输入或结果。
  verifyHash(engine.file, engine.digest);
  verifyHash(differ.file, differ.digest);
  verifyHash(matrix, matrixHash);
  verifyHash(defaultManifest, manifestHash);
  pages.forEach((page, i) => verifyHash(join(wptDir, page), pageHashes[i]));
  for (const group of groups) {
    for (const [i, record] of group.artifacts.entries()) {
      const stem = join(out, 'frames', group.originalId, 'p' + i, group.effectiveId);
      verifyHash(stem + '.json', record.layout);
      verifyHash(stem + '.png', record.png);
    }
  }
  const table = reportText(painter, summary, groups);
  writeFileSync(join(out, 'report.md'), table, { flag: 'wx' });
  write(join(out, 'report.json'), {
    diagnosticOnly: true, complete: true, painter, glyphMetrics, glyphMetricsSource, controls, sha256: inputs.sha256, summary, groups,
  });
  console.log(table);
  return summary.scheduled.pass === summary.scheduled.total ? 0 : 1;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then(code => { process.exitCode = code; }).catch(e => {
    console.error(e instanceof Error ? e.message : String(e));
    process.exitCode = 2;
  });
}
