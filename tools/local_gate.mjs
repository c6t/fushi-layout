#!/usr/bin/env node
// fushi-layout 本机门（对应 Fushi 的 fushi/tool/local_gate.dart）。
//
// 与 GitHub Actions 托管 CI（.github/workflows/ci.yml）并行竞跑、按工作单元动态分摊：
// - 两边共用 7 个工作单元状态（fl-unit/<unit>，见 tools/unit_status.mjs），摘要基于 HEAD^{tree}；
// - 本机门先读 GitHub statuses 与当前托管 run 的 job 状态：
//   - 已绿的单元直接跳过；
//   - 优先执行托管侧还在 queued / 尚未开始的单元，把托管正在 in_progress 的单元放到队列末尾；
//   - 在 Windows 宿主上，Windows 车道（windows-painter）与 WSL 参考发行版车道（fl-local-ref：rust /
//     script-engine-bench / reference 组）并行跑，各自使用独立工作区与持久 CARGO_TARGET_DIR；
//   - 每跑绿一个单元立刻写 `fl-unit/<unit> = success`（只写 success，永不写 pending / failure 盖掉另一边）；
//   - 开跑下一单元前重查 GitHub statuses，托管刚跑绿的立刻跳过；
// - 全部 7 个单元在 HEAD^{tree} 上均通过后（不论哪一侧完成），写入统一门禁 `gate = success` 并回读核对；
// - 若仓库 ruleset 已切为单状态 `gate`（或显式传 `--cancel-hosted`），顺手取消该分支上仍在排队/运行的托管 run 腾队列；
//   当前 ruleset 仍要求 Actions check `rust` / `reference` 时默认不取消，托管读到 `fl-unit/*` 后数秒即可秒绿。
//
// 用法：
//   node tools/local_gate.mjs (--pr=<N> | --ref=<ref>) [--base=<ref>] [--repo=owner/name]
//     [--only=rust,script-engine-bench,windows-painter,reference-tests,reference-extract/horizontal-wpt,reference-extract/vertical-dark,reference]
//     [--workdir=DIR] [--keep] [--dry-run] [--no-status] [--cancel-hosted | --keep-hosted]
//     [--wsl-distro=fl-local-ref] [--wsl-user=<user>] [--jobs=4]
//
// 退出码：
//   0 全部通过   1 有项失败   64 参数错误   70 环境/工作区准备失败
//   74 本地全绿但状态回读不一致   75 同提交已有另一实例在跑   77 作者未获许可

import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../conformance/reference/proc.mjs';
import { ALLOWED_AUTHORS, GATE_POLICY_PATH, mergeNotPermittedReason, parseAllowlistFromSource } from './gate_policy.mjs';
import {
  allUnitsGreen,
  clipDescription,
  DEFAULT_REPO,
  fetchCommitStatuses,
  findGreenUnit,
  GATE_CONTEXT,
  GateStatusBook,
  githubApi,
  isValidSha,
  isValidUnit,
  LOCAL_GATE_PREFIX,
  PR_UNITS,
  resolveGitHubToken,
  unitContext,
  unitDescription,
  unitDigest,
  validateRepo,
} from './unit_status.mjs';
import {
  acquireGateRunLock,
  EXIT_ALREADY_RUNNING,
  EXIT_NOT_PERMITTED,
  EXIT_SETUP,
  EXIT_STATUS_NOT_WRITTEN,
  gateCodeHash,
  gateLocksDir,
  gateRecordsDir,
  gateStateDir,
  plainPath,
  reapDeadGateRuns,
  removeOwnedWorktree,
  resolveGitCommonDir,
  writeGateRecord,
} from './local_gate_lock.mjs';

const REPO_ROOT = plainPath(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const WORKFLOW_PATH = '.github/workflows/ci.yml';

/** 默认互补认领优先级（与托管启动顺序错峰，优先吃掉托管最耗时/最易排队的重活）。 */
export const COMPLEMENTARY_LINUX_ORDER = Object.freeze([
  'reference',
  'rust',
  'script-engine-bench',
  'reference-extract/vertical-dark',
  'reference-extract/horizontal-wpt',
  'reference-tests',
]);

/** 托管 job 名称到工作单元名的映射。 */
export const HOSTED_JOB_TO_UNIT = Object.freeze({
  rust: 'rust',
  'script-engine-bench': 'script-engine-bench',
  'windows-painter': 'windows-painter',
  'reference-tests': 'reference-tests',
  'reference-extract (horizontal-wpt)': 'reference-extract/horizontal-wpt',
  'reference-extract (vertical-dark)': 'reference-extract/vertical-dark',
  reference: 'reference',
  'engine-build': 'reference',
  'engine-extract (0)': 'reference',
  'engine-extract (1)': 'reference',
  'engine-extract (2)': 'reference',
});

/**
 * 解析命令行参数；非法时抛出 Error。
 * @param {string[]} argv
 */
export function parseLocalGateArgs(argv) {
  /** @type {{
   *   pr: number | null,
   *   ref: string | null,
   *   base: string,
   *   repo: string,
   *   units: string[],
   *   onlyUsed: boolean,
   *   workdir: string | null,
   *   keep: boolean,
   *   dryRun: boolean,
   *   postStatus: boolean,
   *   cancelHosted: boolean | null,
   *   wslDistro: string,
   *   wslUser: string,
   *   jobs: number,
   * }} */
  const opt = {
    pr: null,
    ref: null,
    base: 'main',
    repo: DEFAULT_REPO,
    units: [...PR_UNITS],
    onlyUsed: false,
    workdir: null,
    keep: false,
    dryRun: false,
    postStatus: true,
    cancelHosted: null,
    wslDistro: process.env.FL_LOCAL_GATE_WSL_DISTRO || 'fl-local-ref',
    wslUser: process.env.FL_LOCAL_GATE_WSL_USER || '',
    jobs: Number(process.env.FL_LOCAL_JOBS || '4') || 4,
  };

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const readVal = (flag) => {
      if (a.startsWith(`${flag}=`)) return a.slice(flag.length + 1);
      if (a === flag && i + 1 < argv.length) return argv[++i];
      throw new Error(`参数 ${flag} 缺少取值`);
    };
    if (a === '--pr' || a.startsWith('--pr=')) {
      const v = readVal('--pr');
      if (!/^[1-9]\d*$/.test(v)) throw new Error(`--pr 须为正整数：${v}`);
      opt.pr = Number(v);
    } else if (a === '--ref' || a.startsWith('--ref=')) {
      opt.ref = readVal('--ref').trim();
      if (!opt.ref) throw new Error('--ref 不能为空');
    } else if (a === '--base' || a.startsWith('--base=')) {
      opt.base = readVal('--base').trim();
      if (!opt.base) throw new Error('--base 不能为空');
    } else if (a === '--repo' || a.startsWith('--repo=')) {
      opt.repo = validateRepo(readVal('--repo').trim());
    } else if (a === '--only' || a.startsWith('--only=')) {
      const wanted = readVal('--only')
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      const bad = wanted.filter((u) => !isValidUnit(u));
      if (wanted.length === 0 || bad.length > 0) {
        throw new Error(`--only 仅支持 ${PR_UNITS.join(',')}（非法：${bad.join(',') || '空'}）`);
      }
      opt.units = PR_UNITS.filter((u) => wanted.includes(u));
      opt.onlyUsed = true;
    } else if (a === '--workdir' || a.startsWith('--workdir=')) {
      opt.workdir = readVal('--workdir');
    } else if (a === '--keep') {
      opt.keep = true;
    } else if (a === '--dry-run') {
      opt.dryRun = true;
    } else if (a === '--no-status') {
      opt.postStatus = false;
    } else if (a === '--cancel-hosted') {
      opt.cancelHosted = true;
    } else if (a === '--keep-hosted') {
      opt.cancelHosted = false;
    } else if (a === '--wsl-distro' || a.startsWith('--wsl-distro=')) {
      opt.wslDistro = readVal('--wsl-distro').trim();
    } else if (a === '--wsl-user' || a.startsWith('--wsl-user=')) {
      opt.wslUser = readVal('--wsl-user').trim();
    } else if (a === '--jobs' || a.startsWith('--jobs=')) {
      const v = readVal('--jobs');
      if (!/^[1-9]\d*$/.test(v)) throw new Error(`--jobs 须为正整数：${v}`);
      opt.jobs = Number(v);
    } else {
      throw new Error(`未知参数：${a}`);
    }
  }
  if ((opt.pr === null) === (opt.ref === null)) {
    throw new Error('必须且只能提供 --pr=<N> 或 --ref=<ref> 之一');
  }
  return opt;
}

/**
 * 根据 GitHub 当前 commit statuses 与托管 run job 状态，规划本机要跳过的单元与双车道执行队列。
 * 规则：
 * - 已拿到同 treeSha 匹配 digest 的 `fl-unit/<unit> = success` → 跳过；
 * - 托管尚未开始（queued / missing）的单元优先由本机执行；
 * - 托管已经在 `in_progress` 的单元放到本机队列末尾（等它先跑完时本机直接跳过）。
 * @param {{
 *   requestedUnits: readonly string[],
 *   statuses: Array<{ id: number, context: string, state: string, description: string }>,
 *   hostedJobs: Array<{ name: string, status: string, conclusion?: string | null }>,
 *   treeSha: string,
 * }} params
 * @returns {{ skip: Record<string, string>, winLane: string[], linuxLane: string[], inProgressHosted: string[] }}
 */
export function planLocalUnits({ requestedUnits, statuses, hostedJobs, treeSha }) {
  /** @type {Record<string, string>} */
  const skip = {};
  /** @type {Set<string>} */
  const inProgressUnits = new Set();
  for (const job of hostedJobs ?? []) {
    if (job?.status === 'in_progress') {
      const u = HOSTED_JOB_TO_UNIT[job.name];
      if (u) inProgressUnits.add(u);
    }
  }

  /** @type {string[]} */
  const remaining = [];
  for (const unit of requestedUnits) {
    const hit = findGreenUnit(statuses, { unit, treeSha });
    if (hit) skip[unit] = hit.description;
    else remaining.push(unit);
  }

  const winLane = remaining.filter((u) => u === 'windows-painter');
  const linuxOrderIdx = (u) => {
    const idx = COMPLEMENTARY_LINUX_ORDER.indexOf(u);
    return idx >= 0 ? idx : 99;
  };
  const linuxLane = remaining
    .filter((u) => u !== 'windows-painter')
    .sort((a, b) => {
      const aBusy = inProgressUnits.has(a) ? 1 : 0;
      const bBusy = inProgressUnits.has(b) ? 1 : 0;
      if (aBusy !== bBusy) return aBusy - bBusy;
      return linuxOrderIdx(a) - linuxOrderIdx(b);
    });

  return { skip, winLane, linuxLane, inProgressHosted: [...inProgressUnits].sort() };
}

/**
 * 决定全绿写完 `gate = success` 后是否取消同分支仍在排队/运行的托管 workflow runs。
 * 只有在明确传 `--cancel-hosted`，或检测到仓库 ruleset 已切为单状态 `gate`（不再要求 `rust`/`reference`）
 * 且未传 `--keep-hosted` 时才取消，避免在旧 ruleset 下取消托管导致 `rust`/`reference` 变 cancelled。
 * @param {{ rulesetContexts: string[] | null, cancelHosted: boolean | null }} params
 * @returns {boolean}
 */
export function shouldCancelHostedRuns({ rulesetContexts, cancelHosted }) {
  if (cancelHosted === false) return false;
  if (cancelHosted === true) return true;
  if (!Array.isArray(rulesetContexts) || rulesetContexts.length === 0) return false;
  return rulesetContexts.includes(GATE_CONTEXT) && !rulesetContexts.includes('rust') && !rulesetContexts.includes('reference');
}

/**
 * 从 `.github/actions/chrome-for-testing/action.yml` 解析锁定的 Chrome 版本与 SHA-256。
 * @param {string} yaml
 * @returns {{ version: string, sha256: string }}
 */
export function parseChromePinFromAction(yaml) {
  const ver = yaml.match(/CHROME_VERSION:\s*'([^']+)'/)?.[1];
  const sha = yaml.match(/CHROME_SHA256:\s*'([0-9a-f]{64})'/)?.[1];
  if (!ver || !sha) throw new Error('无法从 .github/actions/chrome-for-testing/action.yml 解析 CHROME_VERSION / CHROME_SHA256');
  return { version: ver, sha256: sha };
}

/**
 * 从 `.github/actions/reference-host/action.yml` 解析登记的 glibc 版本与必需 CPU 指令集。
 * @param {string} yaml
 * @returns {{ expectedGlibc: string, requiredCpuFlags: string }}
 */
export function parseReferenceHostPinFromAction(yaml) {
  const glibc = yaml.match(/EXPECTED_GLIBC:\s*'([^']+)'/)?.[1];
  const flags = yaml.match(/REQUIRED_CPU_FLAGS:\s*'([^']+)'/)?.[1];
  if (!glibc || !flags) {
    throw new Error('无法从 .github/actions/reference-host/action.yml 解析 EXPECTED_GLIBC / REQUIRED_CPU_FLAGS');
  }
  return { expectedGlibc: glibc, requiredCpuFlags: flags };
}

/**
 * 从 PR 的 base 分支（origin/<base>）读取 `tools/gate_policy.mjs` 的 ALLOWED_AUTHORS。
 * 旧 base 尚未引入 `tools/gate_policy.mjs` 时回退到本仓库内置常量 ALLOWED_AUTHORS（绝不读 PR 自身 head！）。
 * @param {string} repoRoot
 * @param {string} baseBranch
 * @returns {readonly string[] | null}
 */
export function readBaseAllowlist(repoRoot, baseBranch) {
  const git = resolveExecutable('git');
  for (const ref of [`origin/${baseBranch}`, baseBranch]) {
    const r = spawnSync(git, ['show', `${ref}:${GATE_POLICY_PATH}`], { cwd: repoRoot, encoding: 'utf8' });
    if (r.status === 0 && r.stdout) {
      return parseAllowlistFromSource(r.stdout);
    }
  }
  // 本 PR 合入 main 之前，origin/main 尚无 tools/gate_policy.mjs：回退到本机门自身代码里的维护者名单
  return ALLOWED_AUTHORS;
}

/** 查询仓库 main 分支 ruleset 的必需检查 context 列表；读取失败返回 null。 */
async function fetchMainRulesetContexts(token, repo) {
  try {
    const list = await githubApi(token, 'GET', `/repos/${repo}/rulesets`);
    if (list.status >= 300 || !Array.isArray(list.data)) return null;
    /** @type {Set<string>} */
    const contexts = new Set();
    for (const rs of list.data) {
      if (rs?.enforcement !== 'active' || !rs?.id) continue;
      const detail = await githubApi(token, 'GET', `/repos/${repo}/rulesets/${rs.id}`);
      if (detail.status >= 300 || !Array.isArray(detail.data?.rules)) continue;
      for (const rule of detail.data.rules) {
        if (rule?.type === 'required_status_checks' && Array.isArray(rule.parameters?.required_status_checks)) {
          for (const c of rule.parameters.required_status_checks) {
            if (typeof c?.context === 'string') contexts.add(c.context);
          }
        }
      }
    }
    return [...contexts];
  } catch {
    return null;
  }
}

/** 查询某提交最新一次 hosted PR workflow run 的全部 job 状态。 */
async function fetchLatestHostedJobs(token, repo, sha) {
  try {
    const runs = await githubApi(token, 'GET', `/repos/${repo}/actions/runs?head_sha=${sha}&event=pull_request&per_page=10`);
    if (runs.status >= 300 || !Array.isArray(runs.data?.workflow_runs)) return [];
    const matching = runs.data.workflow_runs
      .filter((r) => r.path === WORKFLOW_PATH && r.status !== 'completed')
      .sort((a, b) => b.run_number - a.run_number);
    const run = matching[0];
    if (!run) return [];
    const jobs = [];
    for (let page = 1; page <= 5; page++) {
      const jr = await githubApi(token, 'GET', `/repos/${repo}/actions/runs/${run.id}/jobs?per_page=100&page=${page}`);
      if (jr.status >= 300 || !Array.isArray(jr.data?.jobs)) break;
      jobs.push(...jr.data.jobs.map((j) => ({ name: j.name, status: j.status, conclusion: j.conclusion })));
      if (jr.data.jobs.length < 100) break;
    }
    return jobs;
  } catch {
    return [];
  }
}

/** 取消指定分支上仍在排队或运行中的 ci.yml pull_request runs，释放托管队列。 */
async function cancelHostedRunsForBranch(token, repo, headBranch) {
  if (!headBranch) return 0;
  try {
    const r = await githubApi(
      token,
      'GET',
      `/repos/${repo}/actions/runs?branch=${encodeURIComponent(headBranch)}&event=pull_request&per_page=30`,
    );
    if (r.status >= 300 || !Array.isArray(r.data?.workflow_runs)) return 0;
    let cancelled = 0;
    for (const run of r.data.workflow_runs) {
      if (run.path !== WORKFLOW_PATH) continue;
      if (run.status !== 'queued' && run.status !== 'in_progress' && run.status !== 'waiting') continue;
      const cr = await githubApi(token, 'POST', `/repos/${repo}/actions/runs/${run.id}/cancel`);
      if (cr.status >= 200 && cr.status < 300) cancelled++;
    }
    return cancelled;
  } catch {
    return 0;
  }
}

/**
 * 运行子进程并同时把日志写入日志文件。
 * @param {string} cmd
 * @param {string[]} args
 * @param {{ cwd?: string, env?: NodeJS.ProcessEnv, stdinText?: string, logFile: string }} opts
 * @returns {Promise<number>}
 */
function runLogged(cmd, args, { cwd, env, stdinText, logFile }) {
  return new Promise((resolveCode) => {
    mkdirSync(dirname(logFile), { recursive: true });
    const stream = createWriteStream(logFile, { flags: 'a' });
    stream.write(`\n=== ${new Date().toISOString()} $ ${cmd} ${args.join(' ')} ===\n`);
    const child = spawn(cmd, args, {
      cwd,
      env: env ?? process.env,
      stdio: [stdinText !== undefined ? 'pipe' : 'ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    child.stdout?.on('data', (chunk) => stream.write(chunk));
    child.stderr?.on('data', (chunk) => stream.write(chunk));
    child.on('error', (err) => {
      stream.write(`进程启动失败：${err.message}\n`);
      stream.end(() => resolveCode(127));
    });
    child.on('close', (code) => {
      stream.write(`=== exit ${code ?? 1} ===\n`);
      stream.end(() => resolveCode(code ?? 1));
    });
    if (stdinText !== undefined && child.stdin) {
      child.stdin.end(stdinText.replace(/\r\n/g, '\n'));
    }
  });
}

/** 构造在 Linux / WSL 中执行各单元的 bash 脚本（与 .github/workflows/ci.yml 逐条对齐）。 */
function buildLinuxUnitScript({ unit, wslWorktree, jobs, chromePin, refHostPin, hasUnitTests }) {
  const commonHeader = `
set -euo pipefail
export PATH="$HOME/.cargo/bin:/opt/node/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
export CI=true
export FL_LOCAL_JOBS=${jobs}
export CARGO_BUILD_JOBS=${jobs}
export RUST_TEST_THREADS=${jobs}
export FL_JOBS=${jobs}
export RUNNER_TEMP="$HOME/.cache/fl-local-gate/tmp/${unit.replace(/\//g, '_')}_$$"
mkdir -p "$RUNNER_TEMP" "$HOME/.cache/fl-local-gate/fonts" "$HOME/.cache/fl-local-gate/target"
trap 'rm -rf -- "$RUNNER_TEMP"' EXIT
cd ${JSON.stringify(wslWorktree)}

sync_fonts() {
  mkdir -p conformance/fonts/files
  if [ -d "$HOME/.cache/fl-local-gate/fonts" ]; then
    cp -n "$HOME/.cache/fl-local-gate/fonts/"* conformance/fonts/files/ 2>/dev/null || true
  fi
  node conformance/fonts/fetch_fonts.mjs
  cp -u conformance/fonts/files/* "$HOME/.cache/fl-local-gate/fonts/" 2>/dev/null || true
}

check_reference_host() {
  local flags
  flags="$(grep -m1 '^flags' /proc/cpuinfo || true)"
  if [[ "$(uname -m)" != x86_64 ]]; then
    echo "参考机器须为 x86_64，当前为 $(uname -m)" >&2
    exit 1
  fi
  local libc6 upstream
  libc6="$(dpkg-query -W -f='\${Version}' libc6 2>/dev/null || true)"
  upstream="\${libc6%%-*}"
  if [[ "$upstream" != ${JSON.stringify(refHostPin.expectedGlibc)} ]]; then
    echo "参考机器 glibc 为 \${libc6:-未知}，与登记值 ${refHostPin.expectedGlibc} 不符，拒绝继续" >&2
    exit 1
  fi
  local missing=()
  for f in ${refHostPin.requiredCpuFlags}; do
    grep -qw -- "$f" <<< "$flags" || missing+=("$f")
  done
  if (( \${#missing[@]} )); then
    echo "参考机器 CPU 缺少指令集 \${missing[*]}" >&2
    exit 1
  fi
}

setup_chrome() {
  local ver=${JSON.stringify(chromePin.version)}
  local sha=${JSON.stringify(chromePin.sha256)}
  local sandbox=/usr/local/libexec/fushi-layout-chrome-sandbox
  local chrome=""
  for cand in "/opt/cft/$ver/chrome-linux64/chrome" "$HOME/.cache/fl-local-gate/chrome/$ver/chrome-linux64/chrome"; do
    if [[ -x "$cand" ]]; then chrome="$cand"; break; fi
  done
  if [[ -z "$chrome" ]]; then
    local dir="$HOME/.cache/fl-local-gate/chrome/$ver"
    mkdir -p "$dir"
    local zip="$RUNNER_TEMP/chrome-linux64.zip"
    curl --proto '=https' --proto-redir '=https' --fail --silent --show-error --location --retry 3 \\
      -o "$zip" "https://storage.googleapis.com/chrome-for-testing-public/$ver/linux64/chrome-linux64.zip"
    printf '%s  %s\\n' "$sha" "$zip" | sha256sum --check --strict
    unzip -q -o "$zip" -d "$dir"
    chrome="$dir/chrome-linux64/chrome"
  fi
  local cdir
  cdir="$(dirname "$chrome")"
  if [[ ! -u "$sandbox" || "$(stat -L -c %u "$sandbox")" != 0 ]] || ! cmp -s "$cdir/chrome_sandbox" "$sandbox"; then
    echo "沙箱 $sandbox 缺失、非 root setuid 或与 Chrome $ver 不一致，请先用 root 安装 chrome_sandbox" >&2
    exit 1
  fi
  local actual_ver
  actual_ver="$("$chrome" --version)"
  read -r -a words <<< "$actual_ver"
  if [[ "\${words[-1]}" != "$ver" ]]; then
    echo "Chrome 版本不符：实际 $actual_ver，预期 $ver" >&2
    exit 1
  fi
  export CHROME="$chrome"
  export CHROME_DEVEL_SANDBOX="$sandbox"
}
`;

  if (unit === 'rust') {
    return `${commonHeader}
export CARGO_TARGET_DIR="$HOME/.cache/fl-local-gate/target/rust"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
rustup target add thumbv7em-none-eabihf
cargo build --locked -p fl_blur --target thumbv7em-none-eabihf
cargo fetch --locked
node --test third_party/check_vendor.test.mjs
node third_party/check_vendor.mjs
node --test tools/spdx.test.mjs
node tools/third_party_notices.mjs --check
${hasUnitTests ? 'node --test tools/*.test.mjs' : 'node --test tools/ci_offload.test.mjs'}
sync_fonts
cargo test
cargo run -q -p fl_conformance -- coverage conformance
cargo run -q -p fl_conformance -- ratchet check conformance/ratchet.json conformance/ratchet.json
cargo run -q -p fl_conformance -- critical validate conformance/critical_regressions.toml --conformance conformance --repo .
`;
  }

  if (unit === 'script-engine-bench') {
    return `${commonHeader}
export CARGO_TARGET_DIR="$HOME/.cache/fl-local-gate/target/script-engine-bench"
cd tools/script-engine-bench
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
`;
  }

  if (unit === 'reference-tests') {
    return `${commonHeader}
export CARGO_TARGET_DIR="$HOME/.cache/fl-local-gate/target/reference"
check_reference_host
node --check conformance/reference/extract_webkit.mjs
node --check conformance/reference/compare_refs.mjs
node --check conformance/reference/font_coverage.mjs
node --test conformance/reference/font_coverage.test.mjs conformance/reference/compare_refs.test.mjs
node --check conformance/fonts/fetch_fonts.mjs
node --check conformance/reference/extract.mjs
node --check conformance/reference/matrix_inject.mjs
node --check conformance/reference/common.mjs
node --check conformance/reference/steps.mjs
node --check conformance/reference/proc.mjs
node --check conformance/reference/script_clock.mjs
node --test conformance/reference/extract.test.mjs conformance/reference/matrix_inject.test.mjs conformance/reference/common.test.mjs conformance/reference/steps.test.mjs conformance/reference/proc.test.mjs conformance/reference/script_clock.test.mjs
node --test conformance/reference/batch.test.mjs conformance/fonts/fetch_fonts.test.mjs
for f in conformance/hosts/fushi/*.mjs; do node --check "$f"; done
node --test conformance/hosts/fushi/classify.test.mjs
for f in conformance/hosts/reader/*.mjs crates/fl_engine/scripts/*.mjs; do node --check "$f"; done
node --test conformance/hosts/reader/*.test.mjs crates/fl_engine/scripts/*.test.mjs conformance/reference/extract.stress.test.mjs
node --check conformance/corpus/epub/fetch_epub_tests.mjs
node --test conformance/corpus/epub/fetch_epub_tests.test.mjs
setup_chrome
node --test conformance/reference/matrix_inject.browser.test.mjs
node --test conformance/reference/steps.browser.test.mjs
node --test conformance/reference/extract.browser.test.mjs
sync_fonts
node --test conformance/reference/font_coverage.locked.test.mjs conformance/hosts/fushi/fonts.test.mjs
node --test conformance/reference/script_clock.browser.test.mjs
node conformance/reference/extract.stress.mjs --chrome "$CHROME" --rounds 8 --concurrency 4 \\
  --writing-mode vertical-rl --theme dark \\
  conformance/corpus/dict/mdx/jquery-entry.html conformance/corpus/dict/mdx/styled-entry.html \\
  conformance/corpus/dict/mdx/script-clock-timers.html conformance/corpus/dict/mdx/script-clock-time-model.html \\
  conformance/corpus/dict/mdx/script-clock-cap.html conformance/corpus/dict/mdx/script-clock-order.html
`;
  }

  if (unit === 'reference-extract/horizontal-wpt') {
    return `${commonHeader}
check_reference_host
setup_chrome
sync_fonts
rm -rf conformance/out/reference
node conformance/reference/extract.mjs --chrome "$CHROME" --concurrency 1 conformance/corpus
node --check conformance/fonts/fetch_fonts.mjs
node --test conformance/corpus/wpt/collect_evidence.test.mjs conformance/corpus/wpt/isolate_reftests.test.mjs
node --check conformance/corpus/wpt/wpt_manifest.mjs
node --check conformance/corpus/wpt/verify_reftests.mjs
node --check conformance/corpus/wpt/check_upstream.mjs
node conformance/corpus/wpt/verify_reftests.mjs --dir conformance/out/reference --variant w360-h640-dpr2-f16-lhnormal-hor-light-s1
node conformance/reference/extract.mjs --chrome "$CHROME" --concurrency 1 --viewport 800x600 --dpr 1 conformance/corpus/wpt
node conformance/corpus/wpt/verify_reftests.mjs --dir conformance/out/reference --variant w800-h600-dpr1-f16-lhnormal-hor-light-s1
`;
  }

  if (unit === 'reference-extract/vertical-dark') {
    return `${commonHeader}
check_reference_host
setup_chrome
sync_fonts
rm -rf conformance/out/reference
node conformance/reference/extract.mjs --chrome "$CHROME" --concurrency 1 \\
  --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 \\
  --writing-mode vertical-rl --theme dark --ui-scale 1 conformance/corpus
`;
  }

  if (unit === 'reference') {
    return `${commonHeader}
export CARGO_TARGET_DIR="$HOME/.cache/fl-local-gate/target/reference"
check_reference_host
setup_chrome
sync_fonts
cargo build --locked --release -q -p fl_engine -p fl_conformance
cargo test --release --locked -p fl_engine --no-run
# Math.tanh 与参考机器 glibc 逐位哨兵
gcc -O2 -fno-builtin -Wall -Wextra -Werror -o "$RUNNER_TEMP/tanh_ref" crates/fl_script/tests/tanh_glibc/tanh_ref.c -lm
nm -D "$RUNNER_TEMP/tanh_ref" | grep -E '^ +U tanh(@|$)' || { echo "tanh_ref 未动态导入 glibc tanh" >&2; exit 1; }
"$RUNNER_TEMP/tanh_ref" > "$RUNNER_TEMP/tanh_pairs.txt"
FL_TANH_PAIRS="$RUNNER_TEMP/tanh_pairs.txt" cargo test --locked --release -p fl_script --test script_tests \\
  tanh_matches_reference_glibc -- --ignored --exact --nocapture
rm -rf conformance/out/engine-reference conformance/out/engine-*
node crates/fl_engine/scripts/conformance.mjs --chrome "$CHROME" --concurrency 1 \\
  --extract-only --reference conformance/out/engine-reference
status=0
node crates/fl_engine/scripts/conformance.mjs --chrome "$CHROME" --skip-extract --glyph-metrics exact \\
  --jobs "$FL_JOBS" --reference conformance/out/engine-reference || status=$?
case "$status" in
  0|1) ;;
  *) exit "$status" ;;
esac
# V1/V2 与容器回归使用生产 Exact。浏览器文字差异归档，漏跑及工具错误阻断。
cargo test --locked --release -p fl_engine --test typography_specs --test typography_v2_benchmark --test grid --test tables --test flex_baselines --test style_cascade_metrics
node --test tools/typography_workbench.test.mjs tools/verify_typography_run.test.mjs
FL_BROWSER_DIAGNOSTIC=1 FL_GLYPH_METRICS=exact FL_ENGINE="$CARGO_TARGET_DIR/release/fl-engine" node --test conformance/hosts/fushi/snapshot.test.mjs conformance/hosts/fushi/layout.browser.test.mjs
FL_BROWSER_DIAGNOSTIC=1 FL_GLYPH_METRICS=exact FL_REFERENCE_DIR="$PWD/conformance/out/engine-reference" FL_HYPHEN_DATA="$(dirname "$CHROME")/hyphen-data" \\
  cargo test --release --locked -p fl_engine -- --ignored --show-output
"$CARGO_TARGET_DIR/release/fl-conformance" ratchet check conformance/ratchet.json conformance/out/engine-results.json || { status=$?; [ "$status" -eq 1 ] || exit "$status"; echo "归档 L1 差异见报告"; }
crit_status=0
"$CARGO_TARGET_DIR/release/fl-conformance" critical check conformance/critical_regressions.toml conformance/out/engine-checks.json \\
  --json-out conformance/out/engine-critical.json --markdown-out conformance/out/engine-critical.md || crit_status=$?
node tools/verify_typography_run.mjs "$crit_status"
node crates/fl_engine/scripts/conformance_report.mjs conformance/out conformance/out/engine-l1-issues.json
`;
  }

  throw new Error(`Linux 车道不支持单元：${unit}`);
}

/** 检测 Windows 上指定的 WSL 发行版是否存在且可用，并解析运行用户（优先指定或 runner）。 */
function probeWslEnv(distro, explicitUser) {
  if (process.platform !== 'win32') return { ok: true, mode: 'native', user: '' };
  if (!distro) return { ok: false, mode: 'wsl', reason: '未指定 WSL 发行版' };
  let wslExe;
  try {
    wslExe = resolveExecutable('wsl');
  } catch {
    return { ok: false, mode: 'wsl', reason: '找不到 wsl.exe' };
  }
  const userCandidates = explicitUser ? [explicitUser] : ['runner', ''];
  for (const user of userCandidates) {
    const args = ['-d', distro, ...(user ? ['-u', user] : []), '--exec', '/bin/bash', '-lc', 'echo ok'];
    const r = spawnSync(wslExe, args, { encoding: 'utf8', timeout: 15000, windowsHide: true });
    if (r.status === 0 && r.stdout.trim() === 'ok') {
      return { ok: true, mode: 'wsl', wslExe, distro, user };
    }
  }
  return { ok: false, mode: 'wsl', reason: `WSL 发行版 ${distro} 不可用` };
}

/** 在 WSL ext4 上创建独立 detached worktree，避免 DrvFs 慢 I/O 与 Windows 车道竞争。 */
async function prepareWslWorktree(wslEnv, hostCommonDir, sha, runId, logFile) {
  const wslBaseArgs = ['-d', wslEnv.distro, ...(wslEnv.user ? ['-u', wslEnv.user] : []), '--exec', '/bin/bash', '-s'];
  const wslHostPath = execFileSync(
    wslEnv.wslExe,
    ['-d', wslEnv.distro, ...(wslEnv.user ? ['-u', wslEnv.user] : []), '--exec', 'wslpath', '-a', hostCommonDir],
    { encoding: 'utf8', windowsHide: true },
  ).trim();
  const refName = `refs/fl-local-gate/${sha}`;
  // 在宿主 git 中为该 SHA 挂一条临时 ref，保证 WSL 本地 transport 始终可按 ref 拉取任意提交（含 detached/PR head）
  const git = resolveExecutable('git');
  execFileSync(git, ['update-ref', refName, sha], { cwd: REPO_ROOT, stdio: 'pipe' });
  const wslWorktree = `$HOME/.cache/fl-local-gate/worktrees/${sha.slice(0, 10)}-${runId}`;
  const setupScript = `
set -euo pipefail
mkdir -p "$HOME/.cache/fl-local-gate/worktrees"
mirror="$HOME/.cache/fl-local-gate/repo.git"
if [ ! -d "$mirror" ]; then
  git -c safe.directory='*' init --bare --quiet "$mirror"
fi
git -c safe.directory='*' -C "$mirror" fetch --quiet --no-tags ${JSON.stringify(wslHostPath)} ${JSON.stringify(`+${refName}:${refName}`)}
wt="${wslWorktree}"
rm -rf -- "$wt"
git -C "$mirror" worktree prune
git -C "$mirror" worktree add --quiet --detach "$wt" ${JSON.stringify(sha)}
echo "$wt"
`;
  const r = spawnSync(wslEnv.wslExe, wslBaseArgs, {
    input: setupScript.replace(/\r\n/g, '\n'),
    encoding: 'utf8',
    windowsHide: true,
    maxBuffer: 8 * 1024 * 1024,
  });
  spawnSync(git, ['update-ref', '-d', refName], { cwd: REPO_ROOT, stdio: 'pipe' });
  if (r.status !== 0) {
    throw new Error(`在 WSL ${wslEnv.distro} 准备 worktree 失败：${r.stderr || r.stdout}`);
  }
  const lines = r.stdout.trim().split(/\r?\n/);
  const resolvedWt = lines[lines.length - 1].trim();
  if (!resolvedWt.startsWith('/')) throw new Error(`WSL worktree 路径异常：${resolvedWt}`);
  // 记录到日志
  const s = createWriteStream(logFile, { flags: 'a' });
  s.end(`WSL worktree ready: ${resolvedWt}\n`);
  return resolvedWt;
}

/** 清理 WSL ext4 上的临时 worktree。 */
function cleanupWslWorktree(wslEnv, wslWorktree) {
  if (!wslEnv || wslEnv.mode !== 'wsl' || !wslWorktree) return;
  const wslBaseArgs = ['-d', wslEnv.distro, ...(wslEnv.user ? ['-u', wslEnv.user] : []), '--exec', '/bin/bash', '-s'];
  const script = `
set -euo pipefail
mirror="$HOME/.cache/fl-local-gate/repo.git"
git -C "$mirror" worktree remove --force --force ${JSON.stringify(wslWorktree)} 2>/dev/null || true
rm -rf -- ${JSON.stringify(wslWorktree)}
git -C "$mirror" worktree prune 2>/dev/null || true
`;
  spawnSync(wslEnv.wslExe, wslBaseArgs, { input: script, stdio: 'ignore', windowsHide: true });
}

/** 在 Windows 宿主上运行 `windows-painter` 单元（与 ci.yml 对齐）。 */
async function runWindowsPainterUnit({ winWorktree, stateDir, jobs, logFile }) {
  const cargo = resolveExecutable('cargo');
  const node = resolveExecutable('node');
  const targetDir = join(stateDir, 'target', 'windows-painter');
  mkdirSync(targetDir, { recursive: true });
  const env = {
    ...process.env,
    CARGO_TARGET_DIR: targetDir,
    CARGO_BUILD_JOBS: String(jobs),
    RUST_TEST_THREADS: String(jobs),
    FL_JOBS: String(jobs),
  };

  let code = await runLogged(
    cargo,
    ['clippy', '--locked', '--all-targets', '--features', 'fl_engine/windows-skia', '--', '-D', 'warnings'],
    { cwd: winWorktree, env, logFile },
  );
  if (code !== 0) return code;

  code = await runLogged(node, ['conformance/fonts/fetch_fonts.mjs'], { cwd: winWorktree, env, logFile });
  if (code !== 0) return code;

  code = await runLogged(
    cargo,
    ['test', '--locked', '--release', '-p', 'fl_engine', '--features', 'windows-skia', '--lib', '--bin', 'fl-engine'],
    { cwd: winWorktree, env, logFile },
  );
  if (code !== 0) return code;

  code = await runLogged(
    cargo,
    ['test', '--locked', '--release', '-p', 'fl_engine', '--features', 'windows-skia', '--lib', 'skia_painter::tests::', '--', '--ignored'],
    { cwd: winWorktree, env, logFile },
  );
  return code;
}

async function main() {
  let opt;
  try {
    opt = parseLocalGateArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`参数错误：${e.message}`);
    return 64;
  }

  const token = resolveGitHubToken();
  if (!token && (opt.pr !== null || opt.postStatus)) {
    console.error('缺少 GitHub 令牌：请设置 GH_TOKEN / GITHUB_TOKEN，或先执行 gh auth login');
    return EXIT_SETUP;
  }

  const commonDir = resolveGitCommonDir(REPO_ROOT);
  const stateDir = gateStateDir(commonDir);
  const locksDir = gateLocksDir(commonDir);
  const recordsDir = gateRecordsDir(commonDir);
  const gateCode = gateCodeHash();

  let sha = '';
  let headBranch = '';
  let baseBranch = opt.base;
  let prMeta = null;

  const git = resolveExecutable('git');
  if (opt.pr !== null) {
    const prResp = await githubApi(token, 'GET', `/repos/${opt.repo}/pulls/${opt.pr}`);
    if (prResp.status >= 300 || !prResp.data) {
      console.error(`读取 ${opt.repo}#${opt.pr} 失败：HTTP ${prResp.status} ${prResp.data?.message ?? ''}`);
      return EXIT_SETUP;
    }
    prMeta = prResp.data;
    sha = prMeta.head?.sha || '';
    headBranch = prMeta.head?.ref || '';
    baseBranch = prMeta.base?.ref || opt.base;
    if (!isValidSha(sha)) {
      console.error(`PR #${opt.pr} 缺少合法 head SHA`);
      return EXIT_SETUP;
    }
    // 合并作者许可校验（从 base 分支读白名单，绝不读 PR 自身）
    const allowlist = readBaseAllowlist(REPO_ROOT, baseBranch);
    const labels = Array.isArray(prMeta.labels) ? prMeta.labels.map((l) => l?.name).filter(Boolean) : [];
    const denied = mergeNotPermittedReason({
      author: prMeta.user?.login || '',
      labels,
      allowlist,
    });
    if (denied) {
      console.error(`local_gate 拒绝执行 PR #${opt.pr}：${denied}`);
      return EXIT_NOT_PERMITTED;
    }
    // 把 PR head 拉进本地对象库
    const fetchRes = spawnSync(git, ['fetch', '--quiet', 'origin', sha], { cwd: REPO_ROOT, encoding: 'utf8' });
    if (fetchRes.status !== 0) {
      // 某些 fork PR 需通过 pull/<n>/head 拉取
      const fetchPr = spawnSync(git, ['fetch', '--quiet', 'origin', `pull/${opt.pr}/head`], { cwd: REPO_ROOT, encoding: 'utf8' });
      if (fetchPr.status !== 0) {
        console.error(`拉取 PR #${opt.pr} 提交 ${sha} 失败：${fetchPr.stderr || fetchRes.stderr}`);
        return EXIT_SETUP;
      }
    }
  } else {
    const rev = spawnSync(git, ['rev-parse', '--verify', `${opt.ref}^{commit}`], { cwd: REPO_ROOT, encoding: 'utf8' });
    if (rev.status !== 0) {
      console.error(`无法解析 --ref ${opt.ref}：${rev.stderr}`);
      return EXIT_SETUP;
    }
    sha = rev.stdout.trim();
  }

  const treeRes = spawnSync(git, ['rev-parse', `${sha}^{tree}`], { cwd: REPO_ROOT, encoding: 'utf8' });
  if (treeRes.status !== 0 || !isValidSha(treeRes.stdout.trim())) {
    console.error(`无法读取 ${sha} 的 tree SHA`);
    return EXIT_SETUP;
  }
  const treeSha = treeRes.stdout.trim();

  // 先查询远端状态和托管运行中的 job，规划任务
  const initialStatuses = token ? await fetchCommitStatuses(token, opt.repo, sha) : [];
  const hostedJobs = token ? await fetchLatestHostedJobs(token, opt.repo, sha) : [];
  const plan = planLocalUnits({
    requestedUnits: opt.units,
    statuses: initialStatuses,
    hostedJobs,
    treeSha,
  });

  console.log(`local_gate: ${opt.pr ? `PR #${opt.pr}` : opt.ref} sha=${sha.slice(0, 10)} tree=${treeSha.slice(0, 12)}`);
  if (Object.keys(plan.skip).length > 0) {
    console.log(`  已绿跳过（${Object.keys(plan.skip).length}）：${Object.keys(plan.skip).join(', ')}`);
  }
  if (plan.inProgressHosted.length > 0) {
    console.log(`  托管正在跑（放到本机末尾）：${plan.inProgressHosted.join(', ')}`);
  }
  console.log(`  Windows 车道：${plan.winLane.join(', ') || '（无）'}`);
  console.log(`  Linux/WSL 车道：${plan.linuxLane.join(', ') || '（无）'}`);

  if (opt.dryRun) {
    console.log('dry-run 模式：不加锁、不建 worktree、不写状态。');
    return 0;
  }

  // 1. 抢占该 head 的互斥锁并清扫已死进程遗留 worktree
  const lockAttempt = acquireGateRunLock({ locksDir, sha });
  if (!lockAttempt.acquired) {
    console.error(`提交 ${sha.slice(0, 10)} 已有本机门实例正在运行（${JSON.stringify(lockAttempt.holder)}），跳过`);
    return EXIT_ALREADY_RUNNING;
  }
  const lock = lockAttempt.lock;
  const logRoot = join(tmpdir(), 'fl-local-gate', `${sha.slice(0, 10)}-${lock.runId}`);
  mkdirSync(logRoot, { recursive: true });
  console.log(`  日志目录：${logRoot}`);

  let winWorktree = '';
  let wslWorktree = '';
  let wslEnv = null;

  try {
    lock.reapDied(REPO_ROOT);
    reapDeadGateRuns({ locksDir, repoRoot: REPO_ROOT, exceptSha: sha });

    // 创建临时 Windows/宿主机 worktree（供 windows-painter 以及读取 action pin）
    const defaultWtBase = join(dirname(REPO_ROOT), 'flwt');
    winWorktree = opt.workdir
      ? resolve(opt.workdir)
      : join(defaultWtBase, `local-gate-${sha.slice(0, 10)}-${lock.runId}`);
    if (existsSync(winWorktree)) {
      console.error(`工作区目录已存在，拒绝覆盖：${winWorktree}`);
      return EXIT_SETUP;
    }
    mkdirSync(dirname(winWorktree), { recursive: true });
    lock.own(winWorktree);
    const wtRes = spawnSync(git, ['worktree', 'add', '--quiet', '--detach', winWorktree, sha], {
      cwd: REPO_ROOT,
      encoding: 'utf8',
    });
    if (wtRes.status !== 0) {
      console.error(`创建临时 worktree 失败：${wtRes.stderr}`);
      return EXIT_SETUP;
    }

    const chromePin = parseChromePinFromAction(
      readFileSync(join(winWorktree, '.github/actions/chrome-for-testing/action.yml'), 'utf8'),
    );
    const refHostPin = parseReferenceHostPinFromAction(
      readFileSync(join(winWorktree, '.github/actions/reference-host/action.yml'), 'utf8'),
    );
    const hasUnitTests = existsSync(join(winWorktree, 'tools/unit_status.test.mjs'));

    const statusBook =
      opt.postStatus && token
        ? new GateStatusBook({ token, repo: opt.repo, sha })
        : null;

    /** @type {Record<string, { state: 'green'|'red'|'skipped', source: string, seconds: number, note?: string }>} */
    const results = {};
    for (const [u, desc] of Object.entries(plan.skip)) {
      results[u] = { state: 'green', source: 'reused-status', seconds: 0, note: desc };
    }

    /** 刷新单个单元前检查是否已被托管跑绿。 */
    const checkAlreadyGreen = async (unit) => {
      if (!token) return null;
      try {
        const latest = await fetchCommitStatuses(token, opt.repo, sha);
        return findGreenUnit(latest, { unit, treeSha });
      } catch {
        return null;
      }
    };

    const runWinLane = async () => {
      for (const unit of plan.winLane) {
        const hit = await checkAlreadyGreen(unit);
        if (hit) {
          console.log(`  [${unit}] 托管已通过（${hit.description}），本机跳过`);
          results[unit] = { state: 'green', source: 'hosted', seconds: 0, note: hit.description };
          continue;
        }
        if (process.platform !== 'win32') {
          console.log(`  [${unit}] 当前非 Windows 宿主，留给托管 windows-latest`);
          results[unit] = { state: 'skipped', source: 'unsupported-host', seconds: 0, note: 'non-windows host' };
          continue;
        }
        const t0 = Date.now();
        const logFile = join(logRoot, `${unit.replace(/\//g, '_')}.log`);
        if (statusBook) await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'pending', `local: running ${unit}`);
        console.log(`  [${unit}] Windows 车道开始执行…`);
        const code = await runWindowsPainterUnit({ winWorktree, stateDir, jobs: opt.jobs, logFile });
        const sec = Math.round((Date.now() - t0) / 1000);
        if (code === 0) {
          console.log(`  [${unit}] GREEN (${sec}s)`);
          results[unit] = { state: 'green', source: 'local', seconds: sec };
          if (statusBook) {
            const d = unitDigest(unit, treeSha);
            await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'success', `local: ${unit} green (${sec}s)`);
            await statusBook.write(
              unitContext(unit),
              'success',
              unitDescription({ digest: d, by: 'local', detail: `${unit} green (${sec}s)` }),
            );
          }
        } else {
          console.error(`  [${unit}] RED exit=${code} (${sec}s)，日志：${logFile}`);
          results[unit] = { state: 'red', source: 'local', seconds: sec, note: `exit ${code}` };
          if (statusBook) {
            await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'failure', `local: ${unit} failed (exit ${code}, ${sec}s)`);
          }
        }
      }
    };

    const runLinuxLane = async () => {
      if (plan.linuxLane.length === 0) return;
      wslEnv = probeWslEnv(opt.wslDistro, opt.wslUser);
      if (!wslEnv.ok) {
        console.error(`  Linux/WSL 车道不可用（${wslEnv.reason}），跳过 ${plan.linuxLane.join(', ')}`);
        for (const u of plan.linuxLane) {
          results[u] = { state: 'skipped', source: 'unsupported-host', seconds: 0, note: wslEnv.reason };
        }
        return;
      }
      if (wslEnv.mode === 'wsl') {
        const setupLog = join(logRoot, 'wsl-setup.log');
        // 传 commonDir（真实 .git 目录，如 D:\fushilayout\.git），避免在 worktree 中执行时
        // Linux git 解析不了 .git 文件里的 Windows 路径 `gitdir: D:/...`。
        wslWorktree = await prepareWslWorktree(wslEnv, commonDir, sha, lock.runId, setupLog);
      } else {
        wslWorktree = winWorktree;
      }

      for (const unit of plan.linuxLane) {
        const hit = await checkAlreadyGreen(unit);
        if (hit) {
          console.log(`  [${unit}] 托管已通过（${hit.description}），本机跳过`);
          results[unit] = { state: 'green', source: 'hosted', seconds: 0, note: hit.description };
          continue;
        }
        const t0 = Date.now();
        const logFile = join(logRoot, `${unit.replace(/\//g, '_')}.log`);
        if (statusBook) await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'pending', `local: running ${unit}`);
        console.log(`  [${unit}] Linux/WSL 车道开始执行…`);
        const script = buildLinuxUnitScript({
          unit,
          wslWorktree,
          jobs: opt.jobs,
          chromePin,
          refHostPin,
          hasUnitTests,
        });
        const code =
          wslEnv.mode === 'wsl'
            ? await runLogged(
                wslEnv.wslExe,
                ['-d', wslEnv.distro, ...(wslEnv.user ? ['-u', wslEnv.user] : []), '--exec', '/bin/bash', '-s'],
                { stdinText: script, logFile },
              )
            : await runLogged('/bin/bash', ['-s'], { stdinText: script, logFile });
        const sec = Math.round((Date.now() - t0) / 1000);
        if (code === 0) {
          console.log(`  [${unit}] GREEN (${sec}s)`);
          results[unit] = { state: 'green', source: 'local', seconds: sec };
          if (statusBook) {
            const d = unitDigest(unit, treeSha);
            await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'success', `local: ${unit} green (${sec}s)`);
            await statusBook.write(
              unitContext(unit),
              'success',
              unitDescription({ digest: d, by: 'local', detail: `${unit} green (${sec}s)` }),
            );
          }
        } else {
          console.error(`  [${unit}] RED exit=${code} (${sec}s)，日志：${logFile}`);
          results[unit] = { state: 'red', source: 'local', seconds: sec, note: `exit ${code}` };
          if (statusBook) {
            await statusBook.write(`${LOCAL_GATE_PREFIX}${unit}`, 'failure', `local: ${unit} failed (exit ${code}, ${sec}s)`);
          }
        }
      }
    };

    // Windows 车道与 Linux/WSL 车道真正并行！
    await Promise.all([runWinLane(), runLinuxLane()]);

    // 汇总判定：先写本地记录，再核对全部 7 个工作单元是否全绿
    writeGateRecord(recordsDir, { sha, treeSha, gateCode, items: results });

    const anyRed = Object.values(results).some((r) => r.state === 'red');
    const anySkippedHost = Object.values(results).some((r) => r.state === 'skipped');

    if (!opt.onlyUsed && !anyRed) {
      // 检查合并了托管 + 本机之后的全部 7 个单元是否已经全绿
      let readyForGate = !anySkippedHost && PR_UNITS.every((u) => results[u]?.state === 'green');
      if (!readyForGate && token) {
        const finalStatuses = await fetchCommitStatuses(token, opt.repo, sha);
        readyForGate = allUnitsGreen(finalStatuses, treeSha).ok;
      }
      if (readyForGate && statusBook) {
        const desc = clipDescription(`local: all ${PR_UNITS.length} units green (tree=${treeSha.slice(0, 12)})`);
        await statusBook.write(GATE_CONTEXT, 'success', desc);
        const rulesetContexts = await fetchMainRulesetContexts(token, opt.repo);
        if (headBranch && shouldCancelHostedRuns({ rulesetContexts, cancelHosted: opt.cancelHosted })) {
          const n = await cancelHostedRunsForBranch(token, opt.repo, headBranch);
          if (n > 0) console.log(`  已取消分支 ${headBranch} 上仍在排队的 ${n} 个托管 run，释放 GitHub 并发槽`);
        }
      }
    }

    if (statusBook) {
      const mismatches = await statusBook.reconcile();
      if (mismatches === null) {
        console.error('local_gate: 无法回读 GitHub commit statuses，无法确认状态已落盘');
        return EXIT_STATUS_NOT_WRITTEN;
      }
      if (mismatches.length > 0) {
        console.error(`local_gate: 以下状态在 GitHub 上仍与本机结论不一致：${mismatches.join(', ')}`);
        return EXIT_STATUS_NOT_WRITTEN;
      }
    }

    if (anyRed) return 1;
    if (anySkippedHost) {
      console.log('local_gate: 部分单元因当前宿主不支持而留给托管 CI，未写 gate');
      return 0;
    }
    console.log(`local_gate: 全部 ${opt.units.length} 个工作单元通过`);
    return 0;
  } finally {
    cleanupWslWorktree(wslEnv, wslWorktree);
    if (winWorktree) {
      if (opt.keep) {
        lock.disown(winWorktree);
        console.log(`  --keep：保留临时 worktree ${winWorktree}`);
      } else if (removeOwnedWorktree(REPO_ROOT, winWorktree)) {
        lock.disown(winWorktree);
      }
    }
    lock.release();
  }
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  main().then(
    (code) => process.exit(code),
    (e) => {
      console.error(`local_gate 异常：${e.message}`);
      process.exit(EXIT_SETUP);
    },
  );
}
