// 在同一台 Apple Silicon Mac 上用锁定章节交替运行 Flutter 和 WKWebView。
import {
  checkFrame, compareRuns, deviceSuite, execute, fail, viewHistory,
} from '../device/harness.mjs';

export { buildEnvironment, percentiles } from '../device/harness.mjs';

function valueFor(stage, i) {
  if (stage === 'warm') return 0;
  if (stage === 'scroll') return 24 * (i + 1);
  return [20, 16][i % 2];
}

export function schedule() {
  const steps = [['cold', 0, 0]];
  for (const stage of ['warm', 'reflow', 'scroll']) {
    for (let i = 0; i < 30; i++) {
      steps.push([stage, i, valueFor(stage, i)]);
    }
  }
  steps.push(['paginate', 0, 0]);
  for (let i = 0; i < 30; i++) steps.push(['turn', i, [1, 2, 1, 0][i % 4]]);
  return steps;
}

function checkTransfer(row, previous, record) {
  const { stage, phases } = row;
  const reused = record(row, stage === 'reflow');
  if (phases.backgroundBytes < previous) fail('后台传输量倒退');
  if (['cold', 'warm', 'reflow'].includes(stage) &&
      ((!phases.bytes && !reused) || phases.requests !== 1 || phases.backgroundBytes)) {
    fail('冷启动、重载或重排漏帧，或发生意外预取');
  }
  return phases.backgroundBytes;
}

function frameState({ stage, value }) {
  if (['cold', 'warm', 'reflow'].includes(stage)) return 'font-' + (value || 16);
  return (stage === 'scroll' ? 'scroll-' : 'page-') + value;
}

export function checkRun(rows, job) {
  const plan = schedule();
  if (rows.length !== plan.length) fail('采样不完整');
  const seen = new Map();
  const record = viewHistory();
  let last;
  let background = 0;
  for (const [i, row] of rows.entries()) {
    checkFrame(row, job, plan[i], 1488);
    if (row.backend === 'flutter') background = checkTransfer(row, background, record);
    if (row.html !== rows[0].html) fail('同一进程中输入改变');
    const hash = row.check.rgba;
    if (['scroll', 'turn', 'reflow'].includes(row.stage) && hash === last) {
      fail('操作后画面没有变化');
    }
    const state = frameState(row);
    if (seen.has(state) && seen.get(state) !== hash) fail('同一状态像素不稳定');
    seen.set(state, hash);
    last = hash;
  }
}

export function comparePair(flutter, webkit) {
  const stages = ['cold', 'warm', 'reflow', 'scroll', 'paginate', 'turn', 'forward', 'return'];
  return compareRuns(flutter, webkit, stages, checkRun);
}

export const { main, report } = deviceSuite({
  suite:'reader', items:[''], schedule, checkRun, comparePair,
});
if (import.meta.main) execute(main);
