import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { after, test } from 'node:test';
import { resolveExecutable } from '../../../conformance/reference/proc.mjs';
import { buildEnvironment } from './toolchain.mjs';

const root = realpathSync(mkdtempSync(join(tmpdir(), 'fl-build-tools-')));
after(() => rmSync(root, { recursive: true, force: true }));
const repo = join(root, 'repo');
const bin = join(root, 'sdk bin');
const nested = join(repo, 'bin');
for (const path of [repo, bin, nested]) {
  mkdirSync(path);
  writeFileSync(join(path, process.platform === 'win32' ? 'rustc.exe' : 'rustc'), '');
}

test('启动编译器及其子进程时都排除工作区、别名、空项和相对目录', () => {
  const alias = join(root, 'workspace-alias');
  symlinkSync(nested, alias, process.platform === 'win32' ? 'junction' : 'dir');
  const sdk = join(root, 'sdk-alias');
  symlinkSync(bin, sdk, process.platform === 'win32' ? 'junction' : 'dir');
  const paths = ['', '.', 'relative', repo, nested, alias, join(root, 'missing'), sdk, bin];
  const source = { PATH: paths.join(delimiter), CARGO_HOME: join(root, 'empty') };
  const env = buildEnvironment(repo, source);
  assert.equal(env.PATH, bin);
  assert.equal(source.PATH, paths.join(delimiter));
  assert.equal(resolveExecutable('rustc', env), join(bin, process.platform === 'win32' ? 'rustc.exe' : 'rustc'));
  assert.throws(() => buildEnvironment(repo, { PATH: ['', repo, alias].join(delimiter) }), /工具链目录/);
});

test('POSIX 搜索路径跳过任何用户均可写的目录', { skip: process.platform === 'win32' }, () => {
  const dir = join(root, 'shared');
  mkdirSync(dir);
  chmodSync(dir, 0o777);
  assert.equal(buildEnvironment(repo, { PATH: [dir, bin].join(delimiter) }).PATH, bin);
});

test('Windows 子进程只保留一份可执行程序查找路径', { skip: process.platform !== 'win32' }, () => {
  const env = buildEnvironment(repo, { PATH: bin, Path: repo, path: nested });
  assert.equal(env.PATH, bin);
  assert.equal(env.Path, undefined);
  assert.equal(env.path, undefined);
  assert.equal(env.PATHEXT, '.EXE');
});
