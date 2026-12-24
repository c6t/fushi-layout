#!/usr/bin/env node
// 在仓库内构建可直接随应用打包的适配器。目标和工具参数均来自受控的宿主构建。
// 用法与静态链接设置见 README.md。
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync } from 'node:fs';
import { dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../../../conformance/reference/proc.mjs';
import { buildEnvironment } from './toolchain.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const workspace = resolve(here, '../../..');
const targetRoot = resolve(process.env.CARGO_TARGET_DIR ?? join(workspace, 'target'));
const include = join(workspace, 'crates/fl_ffi/include');
const source = join(here, 'binding.c');
const android = JSON.parse(readFileSync(join(here, '../android_preview/abis.json'), 'utf8'));
const env = buildEnvironment(workspace, process.env);
env.CARGO_TARGET_DIR = targetRoot;
env.RUSTC = resolveExecutable('rustc', env);
const host = execFileSync(env.RUSTC, ['-vV'], { encoding: 'utf8', cwd: workspace, env })
  .match(/^host: (\S+)$/m)?.[1];
const args = process.argv.slice(2);
const target = args[0] ?? host;
if (!target || args.length > 1 || !/^[a-z0-9_-]+$/.test(target)) {
  throw new Error('请指定一个 Rust 目标三元组，默认使用 rustc 的宿主平台');
}
const release = join(targetRoot, target, 'release');
const output = join(targetRoot, 'fl-dart', target);
const archive = join(release, 'libfl_ffi.a');
const cflags = ['-std=c99', '-Wall', '-Wextra', '-Werror', '-pedantic',
  '-fvisibility=hidden', '-fPIC', '-O2', '-I', include];

/** @param {string} command @param {string[]} argv @returns {void} */
function run(command, argv) {
  execFileSync(resolveExecutable(command, env), argv, { cwd: workspace, env, stdio: 'inherit' });
}

/** @param {'staticlib'|'cdylib'} type @returns {void} */
function compile(type) {
  mkdirSync(output, { recursive: true });
  run('cargo', ['rustc', '--locked', '--release', '--lib', '-p', 'fl_ffi',
    '--target', target, '--crate-type', type]);
}

/** @param {{clang:string}} abi @returns {string} */
function buildAndroid(abi) {
  const ndk = env.ANDROID_NDK_HOME;
  const platform = { darwin: 'darwin-x86_64', linux: 'linux-x86_64', win32: 'windows-x86_64' }[process.platform];
  if (!platform || !ndk || !isAbsolute(ndk)) {
    throw new Error('请将 ANDROID_NDK_HOME 设为绝对路径，并使用 NDK 支持的主机');
  }
  const bin = resolve(ndk, 'toolchains/llvm/prebuilt', platform, 'bin');
  const exe = process.platform === 'win32' ? '.exe' : '';
  const cc = join(bin, 'clang' + exe);
  const flag = '--target=' + abi.clang + '24';
  const key = target.replaceAll('-', '_');
  env['CC_' + key] = cc;
  env['AR_' + key] = join(bin, 'llvm-ar' + exe);
  env['CFLAGS_' + key] = [env['CFLAGS_' + key], flag].filter(Boolean).join(' ');
  compile('staticlib');
  const library = join(output, 'libfl_dart.so');
  run(cc, [flag, ...cflags, '-shared', source, archive,
    '-Wl,-soname,libfl_dart.so', '-Wl,-z,max-page-size=16384', '-Wl,-z,defs',
    '-Wl,--exclude-libs,ALL', '-Wl,--gc-sections', '-Wl,-s',
    '-llog', '-landroid', '-ldl', '-lm', '-o', library]);
  return library;
}

const appleTargets = new Map([
  ['aarch64-apple-ios', ['iphoneos', 'arm64', '']],
  ['aarch64-apple-ios-sim', ['iphonesimulator', 'arm64', '-simulator']],
  ['x86_64-apple-ios', ['iphonesimulator', 'x86_64', '-simulator']],
  ['aarch64-apple-darwin', ['macosx', 'arm64', '']],
  ['x86_64-apple-darwin', ['macosx', 'x86_64', '']],
]);

/** @param {string[]} platform @returns {string} */
function buildApple([sdk, arch, suffix]) {
  const mac = sdk === 'macosx';
  const minimum = mac ? 'MACOSX_DEPLOYMENT_TARGET' : 'IPHONEOS_DEPLOYMENT_TARGET';
  env[minimum] ??= mac ? '14.0' : '13.0';
  const triple = arch + '-apple-' + (mac ? 'macos' : 'ios') + env[minimum] + suffix;
  const clang = ['--sdk', sdk, 'clang', '-target', triple, ...cflags, source];
  compile('staticlib');
  if (mac) {
    const library = join(output, 'libfl_dart.dylib');
    run('xcrun', [...clang, '-dynamiclib', archive, '-install_name', '@rpath/libfl_dart.dylib',
      '-Wl,-exported_symbol,_fl_dart_api_v1', '-Wl,-dead_strip', '-framework', 'CoreFoundation',
      '-framework', 'Security', '-liconv', '-o', library]);
    return library;
  }
  const obj = join(output, 'binding.o');
  const library = join(output, 'libfl_dart.a');
  run('xcrun', [...clang, '-c', '-o', obj]);
  // 固定归档成员的时间、所有者和权限，避免把构建机器的身份写进发布库。
  run('xcrun', ['--sdk', sdk, 'libtool', '-static', '-D', '-o', library, obj, archive]);
  return library;
}

/** @returns {string} */
function buildHost() {
  if (target === host && process.platform === 'linux') {
    compile('staticlib');
    const library = join(output, 'libfl_dart.so');
    run('cc', [...cflags, '-shared', source, archive, '-Wl,-soname,libfl_dart.so', '-Wl,--exclude-libs,ALL',
      '-Wl,-z,defs', '-ldl', '-lpthread', '-lrt', '-lm', '-o', library]);
    return library;
  }
  if (target === host && target.endsWith('-windows-msvc')) {
    // 这里用 MSVC 的导入库。运行时两个 DLL 均放在应用程序目录中。
    compile('cdylib');
    const library = join(output, 'fl_dart.dll');
    run('cl', ['/nologo', '/std:c11', '/utf-8', '/W4', '/O2', '/MD', '/LD',
      '/I' + include, '/Fo' + join(output, 'binding.obj'), source,
      join(release, 'fl_ffi.dll.lib'), '/link', '/OUT:' + library]);
    return library;
  }
  throw new Error('不支持此宿主和目标的组合');
}

/** @returns {string} */
function build() {
  const abi = android.find((entry) => entry.rust === target);
  if (abi) return buildAndroid(abi);
  const apple = appleTargets.get(target);
  if (apple) return buildApple(apple);
  return buildHost();
}

console.log(build());
