#!/usr/bin/env node
// 编译并运行原生 C99 回归程序（crates/fl_ffi/tests/c_abi_test.c），链接 fl_ffi 动态库。
// 用法：node crates/fl_ffi/tests/run_c_test.mjs [--profile debug|release]
import { execFileSync, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const profile = process.argv.includes('release') ? 'release' : 'debug';
const targetDir = process.env.CARGO_TARGET_DIR || join(repo, 'target');
const libDir = join(targetDir, profile);
const outDir = join(targetDir, 'c-abi-test', profile);
mkdirSync(outDir, { recursive: true });

const includeDir = join(repo, 'crates', 'fl_ffi', 'include');
const cSrc = join(here, 'c_abi_test.c');
const fontFixture = join(repo, 'crates', 'fl_engine', 'tests', 'corpus', 'assets', 'ahem.woff');

function run(cmd, args, opts = {}) {
  const res = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (res.error) throw res.error;
  if (res.status !== 0) process.exit(res.status ?? 1);
}

if (process.platform === 'win32') {
  const dll = join(libDir, 'fl_ffi.dll');
  const importLib = join(libDir, 'fl_ffi.dll.lib');
  if (!existsSync(dll) || !existsSync(importLib)) {
    throw new Error(`找不到 ${dll} 或 ${importLib}，请先构建 cargo build -p fl_ffi`);
  }
  const vswhere = 'C:\\Program Files (x86)\\Microsoft Visual Studio\\Installer\\vswhere.exe';
  if (!existsSync(vswhere)) throw new Error('找不到 vswhere.exe，无法定位 MSVC cl.exe');
  const vsPath = execFileSync(
    vswhere,
    ['-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationPath'],
    { encoding: 'utf8' },
  ).trim();
  const vcvars = join(vsPath, 'VC', 'Auxiliary', 'Build', 'vcvars64.bat');
  if (!existsSync(vcvars)) throw new Error(`找不到 ${vcvars}`);

  const exe = join(outDir, 'c_abi_test.exe');
  copyFileSync(dll, join(outDir, 'fl_ffi.dll'));
  const buildBat = join(outDir, 'build_c_abi_test.cmd');
  writeFileSync(
    buildBat,
    [
      '@echo off',
      `call "${vcvars}" >nul`,
      'if errorlevel 1 exit /b %errorlevel%',
      `cl /nologo /utf-8 /W4 /WX /D_CRT_SECURE_NO_WARNINGS /std:c11 /TC /I"${includeDir}" "${cSrc}" /Fe:"${exe}" /Fo:"${join(outDir, 'c_abi_test.obj')}" /link "${importLib}"`,
    ].join('\r\n') + '\r\n',
    'utf8',
  );
  run('cmd.exe', ['/d', '/c', buildBat], { cwd: outDir });
  run(exe, [fontFixture], { cwd: outDir });
} else {
  const isMac = process.platform === 'darwin';
  const libFile = join(libDir, isMac ? 'libfl_ffi.dylib' : 'libfl_ffi.so');
  if (!existsSync(libFile)) {
    throw new Error(`找不到 ${libFile}，请先构建 cargo build -p fl_ffi`);
  }
  const exe = join(outDir, 'c_abi_test');
  const cc = process.env.CC || 'cc';
  const rpath = isMac ? `-Wl,-rpath,${libDir}` : `-Wl,-rpath,${libDir}`;
  const args = ['-std=c99', '-Wall', '-Wextra', '-Werror', `-I${includeDir}`, cSrc, libFile, rpath, '-lpthread', '-o', exe];
  run(cc, args, { cwd: outDir });
  run(exe, [fontFixture], { cwd: outDir });
}
