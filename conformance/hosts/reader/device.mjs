// 在同一台 Apple Silicon Mac 上，交替用真实 Flutter 与 WKWebView 运行同一份锁定章节。
// 只汇总原创样本的计数、时间和内存。单次诊断不能改变正式切换状态。
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../../..');
const assets = join(root, 'conformance', 'fonts');
const lock = JSON.parse(readFileSync(join(assets, 'fonts.json'), 'utf8')).files
  .find(x => x.file === 'NotoSansJP.ttf');
const resolutions = ['horizontal-tb', 'vertical-rl'];
const themes = ['light', 'dark', 'sepia'];
const backends = ['flutter', 'webkit'];
const hex = /^[a-f0-9]{64}$/;
const positive = n => Number.isSafeInteger(n) && n > 0;
const count = n => Number.isSafeInteger(n) && n >= 0;
const fail = reason => { throw new Error(reason); };
const io = file => JSON.parse(readFileSync(file, 'utf8'));
const save = (file, data) => writeFileSync(file, JSON.stringify(data, null, 2) + '\n', { flag: 'wx' });
const lines = text => text.trim().split(/\r?\n/).map(row => JSON.parse(row));
const font = join(assets, 'files', lock.file);

export function schedule() {
  const steps = [['cold', 0, 0]];
  for (const stage of ['warm', 'reflow', 'scroll']) {
    for (let i = 0; i < 30; i++) {
      steps.push([stage, i, stage === 'warm' ? 0 : stage === 'scroll' ? 24 * (i + 1) : [20, 16][i % 2]]);
    }
  }
  steps.push(['paginate', 0, 0]);
  for (let i = 0; i < 30; i++) steps.push(['turn', i, [1, 2, 1, 0][i % 4]]);
  return steps;
}

export function percentiles(values) {
  if (!values.length || !values.every(positive)) fail('缺少有效样本');
  const s = values.slice().sort((a, b) => a - b);
  const at = n => s[Math.ceil(n * s.length / 100) - 1];
  return { n: s.length, p50: at(50), p95: at(95), max: s.at(-1) };
}

function memory(value) {
  return positive(value?.current) && positive(value?.peak) && value.current <= value.peak;
}

function checkFrame(row, job, step) {
  const [stage, index, expected] = step;
  if (row.stage !== stage || row.index !== index || row.value !== expected ||
      row.mode !== job.mode || row.theme !== job.theme || row.backend !== job.backend) {
    fail('操作顺序、目标或平台不符');
  }
  if (row.font !== lock.sha256 || !hex.test(row.html) || row.dpr !== 2 ||
      row.width !== 440 || row.height !== 620 || row.units !== 1488) fail('输入或视口不符');
  const pixels = row.width * row.height * row.dpr ** 2;
  const check = row.check;
  if (!hex.test(check?.rgba) || !positive(check.paper) || !positive(check.ink) ||
      check.paper <= pixels / 3 || check.ink <= pixels / 100 || check.paper + check.ink > pixels) {
    fail('缺少可核验的正文帧');
  }
  const p = row.phases;
  if (!positive(row.us) || !positive(p?.ready) || p.ready > row.us || !memory(row.host)) {
    fail('含无效的时间或宿主内存数据');
  }
  if (job.backend === 'webkit') {
    if (!positive(row.contentPid) || !memory(row.content)) fail('WebKit 内容进程或内存数值无效');
  } else if (!positive(p.transport) || !(p.transport <= p.decoded && p.decoded <= p.paint &&
      p.paint <= p.ready) || !count(p.bytes) || !count(p.backgroundBytes) || ![1, 2].includes(p.requests)) {
    fail('Flutter 分段计时不完整');
  }
}

export function checkRun(rows, job) {
  const plan = schedule();
  if (rows.length !== plan.length) fail('采样不完整');
  const seen = new Map();
  let last;
  let background = 0;
  for (const [i, row] of rows.entries()) {
    checkFrame(row, job, plan[i]);
    if (row.backend === 'flutter') {
      if (row.phases.backgroundBytes < background) fail('后台传输量倒退');
      if ((row.stage === 'cold' || row.stage === 'warm' || row.stage === 'reflow') &&
          (!row.phases.bytes || row.phases.requests !== 1 || row.phases.backgroundBytes)) {
        fail('冷启动、重载或重排漏帧，或发生意外预取');
      }
      background = row.phases.backgroundBytes;
    }
    if (row.html !== rows[0].html) fail('同一进程中输入改变');
    const hash = row.check.rgba;
    if (['scroll', 'turn', 'reflow'].includes(row.stage) && hash === last) {
      fail('操作后画面没有变化');
    }
    const state = ['cold', 'warm', 'reflow'].includes(row.stage)
      ? 'font-' + (row.value || 16)
      : (row.stage === 'scroll' ? 'scroll-' : 'page-') + row.value;
    if (seen.has(state) && seen.get(state) !== hash) fail('同一状态像素不稳定');
    seen.set(state, hash);
    last = hash;
  }
}

function summary(runs) {
  const all = runs.flat();
  const metrics = {};
  for (const stage of ['cold', 'warm', 'reflow', 'scroll', 'paginate', 'turn', 'forward', 'return']) {
    const selected = all.filter(r => {
      if (stage === 'forward') return r.stage === 'turn' && r.index < 2;
      if (stage === 'return') return r.stage === 'turn' && r.index >= 2;
      return r.stage === stage;
    });
    metrics[stage] = {
      readyUs: percentiles(selected.map(r => r.phases.ready)),
      rgbaUs: percentiles(selected.map(r => r.us)),
    };
    if (selected[0].backend === 'flutter') {
      metrics[stage].transfer = {
        foregroundBytes: selected.reduce((s, r) => s + r.phases.bytes, 0),
        withoutPng: selected.filter(r => !r.phases.bytes).length,
        backgroundRequests: selected.reduce((s, r) => s + r.phases.requests - 1, 0),
      };
    }
  }
  // 不把两个进程各自的历史最高值相加。第二项取每次读回附近的同时采样和，再取峰值。
  const peak = f => percentiles(runs.map(rows => Math.max(...rows.map(f))));
  const footprints = {
    hostBytes: peak(r => r.host.peak),
    sampledBytes: peak(r => r.host.current + (r.content?.current ?? 0)),
  };
  if (all[0].backend === 'webkit') footprints.webBytes = peak(r => r.content.peak);
  const result = { metrics, footprints };
  if (all[0].backend === 'flutter') {
    result.backgroundBytes = runs.reduce((s, rows) => s + rows.at(-1).phases.backgroundBytes, 0);
  }
  return result;
}

export function comparePair(flutter, webkit) {
  if (flutter.length === 0 || flutter.length !== webkit.length) fail('两侧轮数不同');
  const ref = flutter[0][0];
  if (!resolutions.includes(ref?.mode) || !themes.includes(ref.theme)) fail('配置不在矩阵内');
  for (const [backend, runs] of [['flutter', flutter], ['webkit', webkit]]) {
    for (const rows of runs) {
      checkRun(rows, { backend, theme: ref.theme, mode: ref.mode });
      if (rows[0].html !== ref.html) fail('两侧正文不一致');
      if (rows.some((r, i) => r.check.rgba !== runs[0][i].check.rgba)) fail('跨进程像素不稳定');
    }
  }
  const a = summary(flutter), b = summary(webkit);
  const slower = [];
  for (const [stage, results] of Object.entries(a.metrics)) {
    for (const q of ['p50','p95']) {
      if (results.readyUs[q] > b.metrics[stage].readyUs[q]) slower.push(stage + '.' + q);
    }
  }
  if (a.footprints.sampledBytes.max > b.footprints.sampledBytes.max) slower.push('sampledBytes.max');
  return { input: ref.html, theme: ref.theme, mode: ref.mode, flutter:a, webkit:b, slower };
}

function jobs(rounds) {
  if (!positive(rounds) || rounds > 100) fail('轮次应在 1 至 100 之间');
  const plan = [];
  for (let round = 1; round <= rounds; ++round) {
    for (const mode of resolutions) {
      for (const theme of themes) {
        for (const backend of (round % 2 ? backends : backends.slice().reverse())) {
          const file = [round, backend, theme, mode].join('-') + '.jsonl';
          plan.push({ round, backend, mode, theme, file });
        }
      }
    }
  }
  return plan;
}

export function report(dir) {
  if (existsSync(join(dir,'failed.json'))) fail('采样中止，禁止使用不完整结果');
  const run = io(join(dir,'device.json'));
  if (run.arch !== 'arm64' || run.font !== lock.sha256 || !/^[a-f0-9]{40}$/.test(run.source) ||
      typeof run.dirty !== 'boolean' || ![run.macOS, run.chip, run.flutter, run.dart, run.rust]
        .every(v => typeof v === 'string' && v.trim())) fail('设备、字体或版本记录不完整');
  const plan = jobs(run.rounds);
  const groups = [];
  for (const mode of resolutions) {
    for (const theme of themes) {
      const files = backend => plan.filter(j => j.backend === backend && j.mode === mode && j.theme === theme)
        .map(j => {
          const rows = lines(readFileSync(join(dir,j.file),'utf8'));
          checkRun(rows,j);
          return rows;
        });
      groups.push(comparePair(files('flutter'), files('webkit')));
    }
  }
  if (new Set(groups.map(g => g.input)).size !== groups.length) fail('重复使用了其他主题或书写方向的正文');
  return { device:run, frames:plan.length * schedule().length, groups, failures:0, production:null };
}

function measure(dir, rounds) {
  const plan = jobs(rounds);
  if (process.platform !== 'darwin' || process.arch !== 'arm64') fail('采样要求 Apple Silicon Mac');
  if (createHash('sha256').update(readFileSync(font)).digest('hex') !== lock.sha256) fail('请先下载锁定字体');
  mkdirSync(dir);
  const env = { ...process.env, FLUTTER_SUPPRESS_ANALYTICS:'true', CI:'true', OS_ACTIVITY_MODE:'disable' };
  const read = (file, args) => execFileSync(file, args, { cwd:root, env, encoding:'utf8' }).trim();
  const flutter = JSON.parse(read('flutter', ['--version','--machine']));
  const info = {
    rounds, macOS: read('sw_vers',['-productVersion']), chip:read('sysctl',['-n','machdep.cpu.brand_string']),
    flutter:flutter.frameworkVersion, dart:flutter.dartSdkVersion, rust:read('rustc',['--version']),
    arch:process.arch, source:read('git',['rev-parse','HEAD']), dirty:Boolean(read('git',['status','--porcelain'])),
    font:lock.sha256,
  };
  save(join(dir,'device.json'), info);
  const tmp = mkdtempSync(join(tmpdir(), 'fl-reader-'));
  try {
    execFileSync('bash',[join(here, 'device/build.sh'), tmp], { cwd:root, env, stdio:'inherit' });
    const exe = join(tmp,'FlCompare.app/Contents/MacOS/FlCompare');
    for (const job of plan) {
      console.error('采样',job.file);
      const raw = execFileSync(exe,[job.backend, font, job.theme, job.mode, '30'], {
        env, cwd:tmp, encoding:'utf8', timeout:210000, maxBuffer:2 ** 20,
      });
      writeFileSync(join(dir,job.file), raw, { flag:'wx' });
      checkRun(lines(raw),job);
    }
    save(join(dir,'report.json'), report(dir));
  } catch (e) {
    save(join(dir,'failed.json'), { failed:true, reason:'采样中止，禁止使用不完整结果' });
    throw e;
  } finally {
    rmSync(tmp,{ force:true, recursive:true });
  }
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  try {
    const [, , command, dir, rounds] = process.argv;
    if (command === 'run' && dir) measure(resolve(dir), Number(rounds ?? 4));
    else if (command === 'report' && dir) console.log(JSON.stringify(report(resolve(dir)), null, 2));
    else fail('用法 node device.mjs run 新目录 [轮次] 或 node device.mjs report 已有目录');
  } catch (e) {
    console.error(e.message);
    process.exitCode = 2;
  }
}
