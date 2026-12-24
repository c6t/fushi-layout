// proc.mjs 单测：外部命令只从覆盖变量、工具安装根与 PATH 的绝对目录解析。
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, isAbsolute, join, relative, resolve } from 'node:path';
import { after, test } from 'node:test';

import { resolveExecutable } from './proc.mjs';

const root = mkdtempSync(join(tmpdir(), 'fl-proc-'));
after(() => rmSync(root, { recursive: true, force: true }));

/** @param {string} dir @param {string} name @returns {string} */
function touch(dir, name) {
  mkdirSync(dir, { recursive: true });
  const p = join(dir, name);
  writeFileSync(p, '');
  return p;
}

test('覆盖变量必须是存在的绝对路径，设置后优先于其他来源', () => {
  const pathDir = join(root, 'path');
  touch(pathDir, 'git');
  const pinned = touch(join(root, 'pinned'), 'git');
  assert.equal(resolveExecutable('git', { FL_GIT: pinned, PATH: pathDir }, 'linux'), pinned);
  assert.throws(() => resolveExecutable('git', { FL_GIT: 'git', PATH: pathDir }, 'linux'), /FL_GIT 必须是绝对路径/);
  assert.throws(() => resolveExecutable('git', { FL_GIT: join(root, 'missing'), PATH: pathDir }, 'linux'), /不存在/);
});

test('cargo 认 CARGO 与 CARGO_HOME，根目录变量拒绝相对路径', () => {
  const home = join(root, 'cargo-home');
  const cargo = touch(join(home, 'bin'), 'cargo');
  const other = touch(join(root, 'other-bin'), 'cargo');
  assert.equal(resolveExecutable('cargo', { CARGO_HOME: home, PATH: join(root, 'other-bin') }, 'linux'), cargo);
  assert.equal(resolveExecutable('cargo', { CARGO: other, CARGO_HOME: home }, 'linux'), other);
  assert.throws(() => resolveExecutable('cargo', { CARGO: 'cargo' }, 'linux'), /CARGO 必须是绝对路径/);
  assert.throws(() => resolveExecutable('cargo', { CARGO_HOME: './bin' }, 'linux'), /CARGO_HOME 必须是绝对路径/);
});

test('rustc 与 Cargo 共用安装根并核验显式编译器', () => {
  const home = join(root, 'rust-home');
  const rustc = touch(join(home, 'bin'), 'rustc');
  const other = touch(join(root, 'rust-other'), 'rustc');
  assert.equal(resolveExecutable('rustc', { CARGO_HOME: home }, 'linux'), rustc);
  assert.equal(resolveExecutable('rustc', { RUSTC: other, CARGO_HOME: home }, 'linux'), other);
  assert.throws(() => resolveExecutable('rustc', { RUSTC: './rustc' }, 'linux'), /RUSTC 必须是绝对路径/);
});

test('PATH 只取绝对目录，相对项与空项不会落到当前目录', () => {
  // 用本机平台与分隔符：相对项要能真正指到一个存在的目录，才说明它是被规则跳过的。
  // Windows 的系统临时目录和工作树可能不在同一盘，跨盘 relative 会返回绝对路径。
  const dir = mkdtempSync(join(process.cwd(), '.fl-proc-rel-'));
  after(() => rmSync(dir, { recursive: true, force: true }));
  const tool = touch(dir, process.platform === 'win32' ? 'fl-tool.exe' : 'fl-tool');
  const rel = relative(process.cwd(), dir);
  assert.equal(isAbsolute(rel), false);
  assert.equal(resolve(rel), dir);
  assert.throws(() => resolveExecutable('fl-tool', { PATH: ['', '.', rel].join(delimiter) }), /找不到 fl-tool/);
  assert.equal(resolveExecutable('fl-tool', { PATH: ['', rel, dir].join(delimiter) }), tool);
});

test('Windows 按 PATHEXT 补扩展名，不接受无扩展名文件', () => {
  const dir = join(root, 'win');
  touch(dir, 'flutter');
  assert.throws(() => resolveExecutable('flutter', { PATH: dir, PATHEXT: '.EXE;.BAT' }, 'win32'), /找不到 flutter/);
  const bat = touch(dir, 'flutter.bat');
  assert.equal(resolveExecutable('flutter', { PATH: dir, PATHEXT: '.EXE;.BAT' }, 'win32'), bat);
});

test('flutter / dart 认 SDK 根目录', () => {
  const flutterRoot = join(root, 'flutter');
  const dart = touch(join(flutterRoot, 'bin'), 'dart');
  assert.equal(resolveExecutable('dart', { FLUTTER_ROOT: flutterRoot }, 'linux'), dart);
  assert.throws(() => resolveExecutable('flutter', { FLUTTER_ROOT: 'sdk' }, 'linux'), /FLUTTER_ROOT 必须是绝对路径/);
});

test('命令名只能是裸名字或绝对路径', () => {
  assert.throws(() => resolveExecutable('../bin/git', { PATH: root }, 'linux'), /命令名不合法/);
  assert.throws(() => resolveExecutable(join(root, 'nope'), {}, 'linux'), /找不到可执行文件/);
});
