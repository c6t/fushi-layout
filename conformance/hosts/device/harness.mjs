// 本机双端采样。构建、隔离、文件身份与峰值统计在各类内容间保持一致。
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import {
  closeSync, constants, fstatSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync,
  readSync, realpathSync, rmSync, writeFileSync,
} from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../../..');
const assets = join(root, 'conformance', 'fonts');
export const lock = JSON.parse(readFileSync(join(assets, 'fonts.json'), 'utf8')).files
  .find(x => x.file === 'NotoSansJP.ttf');
export const resolutions = new Set(['horizontal-tb', 'vertical-rl']);
export const themes = new Set(['light', 'dark', 'sepia']);
const backends = ['flutter', 'webkit'];
export const digest = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
export const positive = n => Number.isSafeInteger(n) && n > 0;
export const count = n => Number.isSafeInteger(n) && n >= 0;
export const fail = reason => { throw new Error(reason); };
const lines = text => text.trim().split(/\r?\n/).map(row => JSON.parse(row));
const font = join(assets, 'files', lock.file);

export function percentiles(values) {
  if (!values.length || !values.every(positive)) fail('缺少有效样本');
  const s = values.slice().sort((a, b) => a - b);
  const at = n => s[Math.ceil(n * s.length / 100) - 1];
  return { n: s.length, p50: at(50), p95: at(95), max: s.at(-1) };
}

export function memory(value) {
  return positive(value?.current) && positive(value?.peak) && value.current <= value.peak;
}

export function summary(runs, stages) {
  const all = runs.flat();
  const metrics = {};
  for (const stage of stages) {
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
        [selected[0].item ? 'verificationRequests' : 'backgroundRequests']: selected.reduce((s, r) => s + r.phases.requests - 1, 0),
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

export function checkFrame(row, job, step, expectedUnits, maxRequests = 2) {
  const [stage, index, expected] = step;
  if (row.stage !== stage || row.index !== index || row.value !== expected ||
      row.mode !== job.mode || row.theme !== job.theme || row.backend !== job.backend) {
    fail('操作顺序、目标或平台不符');
  }
  if (row.font !== lock.sha256 || !digest(row.html) || row.dpr !== 2 ||
      row.width !== 440 || row.height !== 620 || row.units !== expectedUnits) fail('输入或视口不符');
  const pixels = row.width * row.height * row.dpr ** 2;
  const check = row.check;
  if (!digest(check?.rgba) || !positive(check.paper) || !positive(check.ink) ||
      check.paper <= pixels / 3 || check.ink <= pixels / 100 || check.paper + check.ink > pixels) {
    fail('缺少可核验的正文帧');
  }
  const p = row.phases;
  if (!positive(row.us) || !positive(p?.ready) || p.ready > row.us || !memory(row.host)) {
    fail('含无效的时间或宿主内存数据');
  }
  if (job.backend === 'webkit') {
    if (!positive(row.contentPid) || !memory(row.content)) fail('WebKit 内容进程或内存数值无效');
  } else if (row.content !== undefined || row.contentPid !== undefined || !positive(p.transport) ||
      !positive(p.decoded) || !positive(p.paint) || !(p.transport <= p.decoded && p.decoded <= p.paint &&
      p.paint <= p.ready) || !count(p.bytes) || !count(p.backgroundBytes) || !positive(p.requests) || p.requests > maxRequests) {
    fail('Flutter 分段计时不完整');
  }
}

// 一条采样序列只使用一个会话。只追溯前台真实送达、并经读回的两幅不同画面。
function checkSource(row, latest, earlier) {
  const p = row.phases;
  if (!latest || p.bytes !== 0 || !count(p.sourceView) ||
      p.offeredDocument !== p.viewDocument || latest.document !== p.viewDocument ||
      latest.revision !== p.offeredLatest ||
      (p.offeredEarlier !== undefined && p.offeredEarlier !== earlier?.revision)) {
    fail('整图复用的申报与已交付的文档或版本不符');
  }
  const source = p.sourceView === p.offeredLatest ? latest : earlier;
  if (!source || (source === earlier && p.sourceView !== p.offeredEarlier) ||
      source.revision !== p.sourceView || source.rgba !== row.check.rgba) {
    fail('整图复用的来源版本或回读像素不符');
  }
}

function delivery(row, allowed, latest, earlier) {
  const p = row.phases;
  const initial = row.stage === 'cold' || row.stage === 'warm';
  const reused = p.sourceView !== undefined;
  if (reused) {
    if (!allowed || initial) fail('该操作不得复用整图');
    checkSource(row, latest, earlier);
  } else if ([p.offeredDocument, p.offeredLatest, p.offeredEarlier].some(x => x !== undefined)) {
    fail('整图复用缺少来源版本');
  }
  if (p.viewDocument === undefined && p.viewRevision === undefined) return null;
  if (!positive(p.viewDocument) || !count(p.viewRevision) || (!reused && !p.bytes)) {
    fail('整图交付缺少文档、版本或图像');
  }
  if (initial) {
    // 文档号从 1 开始，修订号从 0 开始。重载需要新的文档号。
    if (p.viewRevision !== 0 || (latest && p.viewDocument <= latest.document)) fail('重载错误地沿用旧版');
  } else if (!allowed || (latest && (p.viewDocument !== latest.document ||
      p.viewRevision !== latest.revision + 1))) {
    fail('整图交付与操作序列不符');
  }
  return { document:p.viewDocument, revision:p.viewRevision, rgba:row.check.rgba };
}

/** 每次采样从空历史开始。旧格式全量传图仍可核验，缺少交付记录后不能跨过空档追溯。 */
export function viewHistory() {
  let latest, earlier;
  return (row, allowed) => {
    const next = delivery(row, allowed, latest, earlier);
    if (!next || next.document !== latest?.document) earlier = undefined;
    else if (latest.rgba !== next.rgba) earlier = latest;
    latest = next;
    return row.phases.sourceView !== undefined;
  };
}

function regressions(a, b) {
  const slower = [];
  for (const [stage, results] of Object.entries(a.metrics)) {
    for (const q of ['p50','p95']) {
      if (results.readyUs[q] > b.metrics[stage].readyUs[q]) slower.push(stage + '.' + q);
    }
  }
  if (a.footprints.sampledBytes.max > b.footprints.sampledBytes.max) slower.push('sampledBytes.max');
  return slower;
}

export function compareRuns(flutter, webkit, stages, checkRun, item = '') {
  if (flutter.length === 0 || flutter.length !== webkit.length) fail('两侧轮数不同');
  const ref = flutter[0][0];
  if (!resolutions.has(ref?.mode) || !themes.has(ref.theme)) fail('配置不在矩阵内');
  for (const [backend, runs] of [['flutter', flutter], ['webkit', webkit]]) {
    for (const rows of runs) {
      checkRun(rows, { backend, item, theme: ref.theme, mode: ref.mode });
      if (rows[0].html !== ref.html) fail('两侧正文不一致');
      if (rows.some((r, i) => r.check.rgba !== runs[0][i].check.rgba)) fail('跨进程像素不稳定');
    }
  }
  const a = summary(flutter, stages), b = summary(webkit, stages);
  const slower = regressions(a, b);
  return { ...(item ? { item } : {}), input: ref.html, theme: ref.theme, mode: ref.mode, flutter:a, webkit:b, slower };
}

// 工具安装位置由本机配置，不能从命令行参数、样本或当前工作目录推导。
// 不继承调用进程的搜索路径、动态库注入、Shell 启动脚本和凭据变量。
export function buildEnvironment(options = process.env) {
  const sdk = options.FLUTTER_ROOT;
  const cargo = options.CARGO_HOME || join(homedir(), '.cargo');
  if (!sdk || !isAbsolute(sdk) || !isAbsolute(cargo)) fail('需要 Flutter 和 Rust 工具链的绝对安装路径');
  const env = {
    PATH:'/usr/bin:/bin:/usr/sbin:/sbin', HOME:homedir(), LANG:'en_US.UTF-8',
    FLUTTER_SUPPRESS_ANALYTICS:'true', CI:'true', OS_ACTIVITY_MODE:'disable',
    FL_COMPARE_NODE:process.execPath, FLUTTER_ROOT:sdk,
    CARGO_HOME:cargo, RUSTC:join(cargo,'bin','rustc'),
  };
  for (const key of ['RUSTUP_HOME','RUSTUP_TOOLCHAIN','PUB_CACHE','DEVELOPER_DIR']) {
    if (options[key]) env[key] = options[key];
  }
  return env;
}

function versionInfo(rounds,env) {
  const read = (file, args) => execFileSync(file, args, {
    cwd:root, env, encoding:'utf8', stdio:'pipe', timeout:60000,
  }).trim();
  const flutter = JSON.parse(read(join(env.FLUTTER_ROOT,'bin','flutter'), ['--version','--machine']));
  return {
    rounds, macOS:read('/usr/bin/sw_vers',['-productVersion']),
    chip:read('/usr/sbin/sysctl',['-n','machdep.cpu.brand_string']),
    flutter:flutter.frameworkVersion, dart:flutter.dartSdkVersion, rust:read(env.RUSTC,['--version']),
    arch:process.arch, source:read('/usr/bin/git',['rev-parse','HEAD']),
    dirty:Boolean(read('/usr/bin/git',['status','--porcelain'])), font:lock.sha256,
  };
}

function addJobs(plan, item, round, order) {
  for (const mode of resolutions) {
    for (const theme of themes) {
      for (const backend of order) {
        const file = [round, item, backend, theme, mode].filter(Boolean).join('-') + '.jsonl';
        plan.push({ round, item, backend, mode, theme, file });
      }
    }
  }
}

// 命令行仅选择预定编号与轮数。编译目录、文件名和进程参数来自已登记方案。
export function deviceSuite({ suite, items, schedule, checkRun, comparePair }) {
  const reader = suite === 'reader';
  if (!reader && suite !== 'corpus') fail('无效的采样入口');
  if (reader ? items.length !== 1 || items[0] !== '' :
    !items.length || new Set(items).size !== items.length ||
    items.some(item => typeof item !== 'string' || !/^[a-z]{1,16}$/.test(item))) {
    fail('无效的样式或内容类型');
  }
  function jobs(rounds) {
    if (!positive(rounds) || rounds > 100) fail('轮次应在 1 至 100 之间');
    const plan = [];
    for (let round = 1; round <= rounds; ++round) {
      const order = round % 2 ? backends : backends.slice().reverse();
      for (const item of items) addJobs(plan, item, round, order);
    }
    return plan;
  }

  // 采样入口只接受仓库内的编号槽位。文件名来自固定计划，命令行不能指定父目录或文件。
  // 先检查每层目录，再独占创建。已经存在的目录（包括符号链接）不能用于新采样。
  const base = join(root, 'conformance', 'out');
  const meta = 'device.json';
  const aborted = 'failed.json';
  const result = 'report.json';
  const files = new Set([meta, aborted, result, ...jobs(100).map(j => j.file)]);
  const field = /^[a-zA-Z0-9 ._()+-]{1,100}$/;
  const limit = 2 ** 20;

  function slot(label) {
    const id = /^conformance\/out\/(?:reader|host)-mac-(\d+)$/.exec(label)?.[1];
    const number = Number(id);
    if (!positive(number) || id !== String(number).padStart(2, '0')) fail('采样编号无效');
    const name = (suite === 'reader' ? 'reader-mac-' : 'host-mac-') + String(number).padStart(2, '0');
    if (label !== 'conformance/out/' + name) fail('不属于此入口的采样编号');
    return name;
  }

  function directory(path) {
    if (!lstatSync(path).isDirectory()) fail('采样位置必须是普通目录');
    return realpathSync(path);
  }

  function output(label, create) {
    const name = slot(label);
    if (create) mkdirSync(base, { recursive:true, mode:0o700 });
    if (directory(base) !== base) fail('输出根目录不能经过符号链接');
    const target = join(base, name);
    if (create) mkdirSync(target, { mode:0o700 });
    if (directory(target) !== target) fail('采样路径无效');
    return target;
  }

  function entry(dir, name) {
    if (!files.has(name) || directory(dir) !== dir) fail('采样文件名或目录无效');
    return join(dir,name);
  }

  function present(dir, name) {
    return lstatSync(entry(dir,name), { throwIfNoEntry:false }) !== undefined;
  }

  function readSample(dir, name) {
    const file = entry(dir,name);
    const before = lstatSync(file);
    if (!before.isFile() || before.nlink !== 1 || before.size > limit) fail('采样文件类型或大小无效');
    const fd = openSync(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
    try {
      const stat = fstatSync(fd);
      if (!stat.isFile() || stat.dev !== before.dev || stat.ino !== before.ino ||
          stat.nlink !== 1 || stat.size !== before.size) fail('采样文件被替换');
      const bytes = Buffer.alloc(stat.size + 1);
      let size = 0;
      while (size < bytes.length) {
        const n = readSync(fd, bytes, size, bytes.length - size, null);
        if (!n) break;
        size += n;
      }
      if (size !== stat.size) fail('采样文件长度改变');
      return bytes.toString('utf8', 0, size);
    } finally {
      closeSync(fd);
    }
  }

  const jsonText = data => JSON.stringify(data,null,2) + '\n';
  function save(dir, name, text) {
    writeFileSync(entry(dir,name), text, { flag:'wx', mode:0o600 });
  }

  // 只让既有的设备字段进入汇总文件。拒绝类型转换和额外内容。
  function metadata(dir) {
    const data = JSON.parse(readSample(dir,meta));
    const fields = ['rounds','macOS','chip','flutter','dart','rust','arch','source','dirty','font'];
    if (Object.keys(data).length !== fields.length || !fields.every(k => Object.hasOwn(data,k)) ||
        data.arch !== 'arm64' || data.font !== lock.sha256 ||
        typeof data.source !== 'string' || !/^[a-f0-9]{40}$/.test(data.source) ||
        typeof data.dirty !== 'boolean' || ![data.macOS,data.chip,data.flutter,data.dart,data.rust]
          .every(v => typeof v === 'string' && v.trim() && field.test(v))) fail('设备、字体或版本记录不完整');
    return Object.fromEntries(fields.map(k => [k,data[k]]));
  }

  function report(path) {
    const dir = directory(path);
    if (present(dir,aborted)) fail('采样中止，禁止使用不完整结果');
    const run = metadata(dir);
    const plan = jobs(run.rounds);
    const groups = [];
    for (const item of items) {
      for (const mode of resolutions) {
        for (const theme of themes) {
          const files = backend => plan.filter(j => j.item === item && j.backend === backend && j.mode === mode && j.theme === theme)
            .map(j => {
              const rows = lines(readSample(dir,j.file));
              checkRun(rows,j);
              return rows;
            });
          groups.push(comparePair(files('flutter'), files('webkit'), item));
        }
      }
    }
    if (new Set(groups.map(g => g.input)).size !== groups.length) fail('重复使用了其他主题或书写方向的正文');
    return { device:run, frames:plan.length * schedule().length, groups, failures:0, production:null };
  }

  function measure(label, rounds) {
    const plan = jobs(rounds);
    if (process.platform !== 'darwin' || process.arch !== 'arm64') fail('采样要求 Apple Silicon Mac');
    if (createHash('sha256').update(readFileSync(font)).digest('hex') !== lock.sha256) fail('请先下载锁定字体');
    const env = buildEnvironment();
    const dir = output(label,true);
    const tmp = mkdtempSync(join(tmpdir(), 'fl-' + suite + '-'));
    try {
      save(dir,meta,jsonText(versionInfo(rounds,env)));
      execFileSync('/bin/bash',[join(here, 'build.sh'), tmp, suite], {
        cwd:root, env, stdio:'pipe', maxBuffer:8 * limit, timeout:900000,
      });
      const exe = join(tmp,'FlCompare.app/Contents/MacOS/FlCompare');
      for (const job of plan) {
        console.error('采样',job.file);
        const raw = execFileSync(exe,[job.backend, font, job.theme, job.mode, '30', ...(job.item ? [job.item] : [])], {
          env, cwd:tmp, stdio:'pipe', encoding:'utf8', timeout:210000, maxBuffer:limit,
        });
        checkRun(lines(raw),job);
        save(dir,job.file,raw);
      }
      save(dir,result,jsonText(report(dir)));
    } catch (error) {
      save(dir,aborted,jsonText({ failed:true, reason:'采样中止，禁止使用不完整结果' }));
      throw error;
    } finally {
      rmSync(tmp,{ force:true, recursive:true });
    }
  }

  // 不在终端输出设备、环境、文件内容和异常对象。复测结果写回受限目录，已有结果须逐字节一致。
  function verify(label) {
    const dir = output(label,false);
    const text = jsonText(report(dir));
    if (!present(dir,result)) save(dir,result,text);
    else if (readSample(dir,result) !== text) fail('复算结果不一致');
  }

  function main(args) {
    const [command,label,rounds] = args;
    if (typeof label !== 'string') fail('未指定采样编号');
    slot(label);
    if (command === 'run' && (args.length === 2 || args.length === 3 && /^[1-9]\d*$/.test(rounds))) {
      measure(label,Number(rounds ?? 4));
    } else if (command === 'report' && args.length === 2) {
      verify(label);
    } else {
      fail('无效参数');
    }
  }
  return { report, main };
}

export function execute(main) {
  try {
    main(process.argv.slice(2));
    console.log('报告核验通过，汇总保存在采样目录的 report.json。');
  } catch {
    console.error('执行失败。请检查采样编号、工具链和输入记录，禁止使用未通过核验的结果。');
    process.exitCode = 2;
  }
}
