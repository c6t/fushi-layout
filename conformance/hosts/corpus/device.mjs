// 与阅读器同一套真机采样。非分页内容的 turn 表示沿块轴整屏进退。
import { checkFrame, compareRuns, deviceSuite, execute, fail, viewHistory } from '../device/harness.mjs';

export const items = Object.freeze(['manga', 'tools', 'popup', 'lyrics', 'srs']);
const overlay = item => item === 'lyrics' || item === 'manga';
const interactive = item => item === 'popup' || item === 'srs';

export function schedule() {
  const steps = [['cold', 0, 0]];
  for (let i = 0; i < 30; i++) steps.push(['warm', i, 0]);
  for (let i = 0; i < 30; i++) steps.push(['action', i, (i + 1) % 2]);
  for (let i = 0; i < 30; i++) steps.push(['scroll', i, (i + 1) * 16]);
  for (let i = 0; i < 30; i++) steps.push(['turn', i, [1, 2, 1, 0][i % 4]]);
  return steps;
}

function checkTransport(row, record) {
  const { item, stage, phases: p } = row;
  const action = stage === 'action';
  const reused = record(row, action && !overlay(item));
  // 展开和翻面时再查询一次正文，核实脚本提交了目标文本。歌词与漫画只需返回标记层。
  const requests = action && interactive(item) ? 2 : 1;
  if (p.requests !== requests || p.backgroundBytes !== 0) fail('请求数或后台传输不符');
  if (action && overlay(item)) {
    if (p.bytes) fail('标记操作不应重传底图');
  } else if (!p.bytes && !reused && stage !== 'scroll' && stage !== 'turn') {
    fail('未收到对应的绘制帧');
  }
}

function frameState({ item, stage, value }) {
  if (stage === 'cold' || stage === 'warm' || (stage === 'turn' && !value)) return 'first';
  if (stage === 'action' && !overlay(item) && !value) return 'first';
  return stage + '-' + value;
}

export function checkRun(rows, job) {
  const steps = schedule();
  if (!items.includes(job.item) || rows.length !== steps.length) fail('内容类型或帧数不符');
  const seen = new Map();
  const record = viewHistory();
  let last;
  for (const [i, row] of rows.entries()) {
    checkFrame(row, job, steps[i], 60);
    if (row.item !== job.item || row.html !== rows[0].html) fail('内容与输入不符');
    if (row.backend === 'flutter') checkTransport(row, record);
    const hash = row.check.rgba;
    if (['action','scroll','turn'].includes(row.stage) && hash === last) fail('操作后画面没有变化');
    const state = frameState(row);
    if (seen.has(state) && seen.get(state) !== hash) fail('同一状态像素不稳定');
    seen.set(state, hash);
    last = hash;
  }
}

export function comparePair(flutter, webkit, item) {
  const stages = ['cold', 'warm', 'action', 'scroll', 'turn'];
  return compareRuns(flutter, webkit, stages, checkRun, item);
}

export const { main, report } = deviceSuite({ suite:'corpus', items, schedule, checkRun, comparePair });
if (import.meta.main) execute(main);
