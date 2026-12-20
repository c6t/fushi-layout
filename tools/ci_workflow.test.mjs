import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ALLOWED_AUTHORS } from './gate_policy.mjs';
import { PR_UNITS, UNIT_SCHEME } from './unit_status.mjs';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const CI_YML = readFileSync(resolve(REPO_ROOT, '.github/workflows/ci.yml'), 'utf8');
const CODEOWNERS = readFileSync(resolve(REPO_ROOT, '.github/CODEOWNERS'), 'utf8');

test('ci.yml 彻底不派发到 self-hosted runner', () => {
  const runsOnLines = CI_YML.split(/\r?\n/).filter((l) => /^\s+runs-on:/.test(l));
  assert.ok(runsOnLines.length >= 12, `预期至少 12 个 runs-on，实际 ${runsOnLines.length}`);
  for (const line of runsOnLines) {
    assert.ok(!line.includes('self-hosted'), `发现禁止的 self-hosted 派发：${line.trim()}`);
    assert.ok(!line.includes('FL_SELF_HOSTED'), `发现残留 FL_SELF_HOSTED：${line.trim()}`);
  }
});

test('ci.yml 覆盖全部 7 个 PR_UNITS 且摘要方案版本与 unit_status.mjs 一致', () => {
  assert.ok(CI_YML.includes(`${UNIT_SCHEME}\\n`), `ci.yml 缺少一致的摘要方案 ${UNIT_SCHEME}`);
  for (const unit of PR_UNITS) {
    if (unit.startsWith('reference-extract/')) {
      const part = unit.slice('reference-extract/'.length);
      assert.ok(CI_YML.includes(part), `ci.yml 缺少 reference-extract 分片 ${part}`);
      assert.ok(CI_YML.includes('UNIT: reference-extract/${{ matrix.part }}'), 'ci.yml 缺少 reference-extract 单元声明');
    } else {
      assert.ok(CI_YML.includes(`UNIT: ${unit}`), `ci.yml 缺少工作单元 ${unit}`);
    }
    assert.ok(CI_YML.includes(`"${unit}"`), `gate-status 缺少工作单元 ${unit}`);
  }
});

test('ci.yml 的 gate-status 绝不检出 PR 代码且维护者白名单与 gate_policy.mjs 一致', () => {
  const gateIdx = CI_YML.indexOf('\n  gate-status:\n');
  assert.ok(gateIdx > 0, '缺少 gate-status job');
  const nextJobIdx = CI_YML.indexOf('\n  l1-issues-dry-run:\n', gateIdx);
  assert.ok(nextJobIdx > gateIdx, 'gate-status 位置异常');
  const gateBlock = CI_YML.slice(gateIdx, nextJobIdx);
  assert.ok(!gateBlock.includes('actions/checkout'), '安全边界违规：gate-status 不得检出 PR 代码');
  const m = gateBlock.match(/const allowed = \[([^\]]+)\];/);
  assert.ok(m, 'gate-status 缺少 allowed 维护者名单');
  const parsed = [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
  assert.deepEqual(
    parsed,
    ALLOWED_AUTHORS.map((a) => a.toLowerCase()),
  );
});

test('ci.yml 中所有内联 Node 脚本（回退 check/post 与 gate-status）均可无语法错误解析', () => {
  const checkMatch = CI_YML.match(/FL_UNIT_CHECK_FALLBACK: \|\r?\n([\s\S]*?)\r?\n  FL_UNIT_POST_FALLBACK:/);
  assert.ok(checkMatch, '找不到 FL_UNIT_CHECK_FALLBACK');
  assert.doesNotThrow(() => new Function(checkMatch[1]));

  const postMatch = CI_YML.match(/FL_UNIT_POST_FALLBACK: \|\r?\n([\s\S]*?)\r?\n\r?\n# 同一个 PR/);
  assert.ok(postMatch, '找不到 FL_UNIT_POST_FALLBACK');
  assert.doesNotThrow(() => new Function(postMatch[1]));

  const gateIdx = CI_YML.indexOf('\n  gate-status:\n');
  const nextJobIdx = CI_YML.indexOf('\n  l1-issues-dry-run:\n', gateIdx);
  const gateBlock = CI_YML.slice(gateIdx, nextJobIdx);
  const nodeMatch = gateBlock.match(/node -e '([\s\S]*?)\r?\n          '/);
  assert.ok(nodeMatch, '找不到 gate-status 的 node -e 脚本');
  assert.ok(!nodeMatch[1].includes("'"), 'gate-status 的单引号 node -e 脚本内不能包含单引号');
  assert.doesNotThrow(() => new Function(nodeMatch[1]));
});

test('ci.yml 的 READ_ONLY 表达式不得使用会落入空串假值的 `&& \'\' ||` 写法', () => {
  assert.ok(!CI_YML.includes("&& '' ||"), "发现会恒取右值的三元表达式 `&& '' ||`");
  const readOnlyLines = CI_YML.split(/\r?\n/).filter((l) => /^\s+READ_ONLY:/.test(l));
  assert.equal(readOnlyLines.length, 8, `预期 8 处 READ_ONLY，实际 ${readOnlyLines.length}`);
  for (const line of readOnlyLines) {
    assert.ok(line.includes("&& '--read-only' || ''"), `READ_ONLY 写法须为 !<cond> && '--read-only' || ''：${line.trim()}`);
  }
});

test('主仓库跨平台检查仅由同仓指定分支主动启用，四个作业检出同一提交', () => {
  assert.match(CI_YML, /FULL_PR: .*github\.event_name == 'pull_request' && github\.event\.pull_request\.head\.repo\.full_name == github\.repository && startsWith\(github\.head_ref, 'codex\/full-ci-'\)/);
  assert.match(CI_YML, /if \[ "\$FULL_PR" = true \]; then\s+echo "full=true"/);
  for (const name of ['webkit-host', 'determinism', 'determinism-android', 'determinism-compare']) {
    const job = CI_YML.split('\n  ' + name + ':')[1].split(/\n  [\w-]+:/)[0];
    assert.match(job, /ref: \$\{\{ github\.event\.pull_request\.head\.sha \|\| github\.sha \}\}/);
  }
});

test('G7：CODEOWNERS 保护关键回归清单，ci.yml 接入清单校验与阻断守卫', () => {
  assert.match(CODEOWNERS, /^\/conformance\/critical_regressions\.toml\s+@\S+/m, 'CODEOWNERS 缺少 critical_regressions.toml 评审保护');
  assert.ok(CI_YML.includes('critical validate conformance/critical_regressions.toml'), 'ci.yml rust job 缺少 critical validate');
  assert.ok(CI_YML.includes('critical check'), 'ci.yml reference job 缺少 critical check 阻断守卫');
  assert.ok(CI_YML.includes('conformance/critical_regressions.toml'), 'ci.yml 缺少关键清单路径');
});
