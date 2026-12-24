// 外部命令解析（参考端、宿主与引擎对照脚本共用的唯一实现）：一律先解析出绝对路径再交给 spawn，
// 不把「按命令名找哪个可执行文件」交给 spawn。spawn 自己查找时，Windows 会先查当前目录，
// POSIX 会把 PATH 里的空项和相对项当作当前目录，工作区里的同名程序可能被意外执行。
//
// 解析顺序（找到即停）：
// 1. 覆盖变量：`FL_<名字大写>`（如 FL_GIT、FL_FLUTTER），cargo、rustc 另认 Cargo 约定的 CARGO、RUSTC。
//    设置了就必须是存在的绝对路径，否则直接报错，不再往下猜。
// 2. 工具自身约定的安装根：cargo 和 rustc 取 CARGO_HOME（缺省 ~/.cargo）/bin；flutter 取 FLUTTER_ROOT/bin；
//    dart 取 DART_SDK/bin 与 FLUTTER_ROOT/bin。根目录变量必须是绝对路径。
// 3. PATH 中的绝对目录。保留这一步是因为 git、flutter、dart 在各平台的安装位置不固定，
//    PATH 是用户声明工具链的唯一通用途径；只接受绝对目录，空项与相对项一律跳过，
//    也不查当前目录，因此不会执行工作区里的同名文件。

import { existsSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { isAbsolute, join } from 'node:path';

/**
 * @param {NodeJS.ProcessEnv} env
 * @returns {string[]}
 */
function cargoBins(env) {
  return [join(rootVar(env, 'CARGO_HOME') ?? join(homedir(), '.cargo'), 'bin')];
}

/**
 * 各工具在覆盖变量之外认可的安装根（返回 bin 目录列表）。
 * @type {Record<string, { env?: string[], dirs?: (env: NodeJS.ProcessEnv) => Array<string | undefined> }>}
 */
const TOOLS = {
  rustc: {
    env: ['RUSTC'],
    dirs: cargoBins,
  },
  cargo: {
    env: ['CARGO'],
    dirs: cargoBins,
  },
  flutter: { dirs: (env) => [binOf(rootVar(env, 'FLUTTER_ROOT'))] },
  dart: { dirs: (env) => [binOf(rootVar(env, 'DART_SDK')), binOf(rootVar(env, 'FLUTTER_ROOT'))] },
};

/** @param {NodeJS.ProcessEnv} env @param {string} key @returns {string | undefined} */
function rootVar(env, key) {
  const v = env[key];
  if (!v) return undefined;
  if (!isAbsolute(v)) throw new Error(`${key} 必须是绝对路径`);
  return v;
}

/** @param {string | undefined} root @returns {string | undefined} */
function binOf(root) {
  return root ? join(root, 'bin') : undefined;
}

/** @param {string} p @returns {boolean} */
function isFile(p) {
  return existsSync(p) && statSync(p).isFile();
}

/**
 * 可执行文件在一个目录里的候选文件名。Windows 按 PATHEXT 补扩展名，不接受无扩展名文件
 * （Git Bash 的 shell 脚本之类不能直接 spawn）。
 * @param {string} dir @param {string} name @param {NodeJS.ProcessEnv} env @param {NodeJS.Platform} platform
 * @returns {string[]}
 */
function candidates(dir, name, env, platform) {
  if (platform !== 'win32') return [join(dir, name)];
  const exts = (env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD').split(';').filter(Boolean).map((e) => e.toLowerCase());
  return exts.map((ext) => join(dir, name + ext));
}

/**
 * 解析外部命令的绝对路径；找不到抛错。已是绝对路径的只校验存在性。
 * @param {string} name 命令名（如 cargo、git、flutter、dart）或绝对路径
 * @param {NodeJS.ProcessEnv} [env]
 * @param {NodeJS.Platform} [platform]
 * @returns {string}
 */
export function resolveExecutable(name, env = process.env, platform = process.platform) {
  if (isAbsolute(name)) {
    if (isFile(name)) return name;
    throw new Error(`找不到可执行文件：${name}`);
  }
  if (!/^[A-Za-z][\w.-]*$/.test(name)) throw new Error(`命令名不合法：${name}`);
  const tool = TOOLS[name] ?? {};
  const override = `FL_${name.toUpperCase().replace(/[.-]/g, '_')}`;
  for (const key of [...(tool.env ?? []), override]) {
    const v = env[key];
    if (!v) continue;
    if (!isAbsolute(v)) throw new Error(`${key} 必须是绝对路径`);
    if (!isFile(v)) throw new Error(`${key} 指向的文件不存在：${v}`);
    return v;
  }
  const pathDirs = (env.PATH ?? env.Path ?? '').split(platform === 'win32' ? ';' : ':');
  const dirs = [...(tool.dirs?.(env) ?? []), ...pathDirs].filter(
    /** @returns {d is string} */ (d) => typeof d === 'string' && isAbsolute(d),
  );
  for (const dir of dirs) {
    for (const p of candidates(dir, name, env, platform)) if (isFile(p)) return p;
  }
  throw new Error(`找不到 ${name}：请把 ${override} 设为其绝对路径，或把所在目录以绝对路径加入 PATH`);
}

/**
 * 生成可直接交给 spawn 的「绝对路径命令 + 参数 + 选项」。Windows 上的 .bat / .cmd 只能经 cmd.exe 起，
 * 这时命令是 %ComSpec% 的绝对路径，批处理本身也以绝对路径出现在命令行里（原样传给 cmd，不经 Node 转义）。
 * @param {string} name
 * @param {string[]} args
 * @returns {{ cmd: string, args: string[], options: { windowsVerbatimArguments?: boolean } }}
 */
export function commandLine(name, args) {
  const exe = resolveExecutable(name);
  if (process.platform === 'win32' && /\.(bat|cmd)$/i.test(exe)) {
    const comspec = resolveExecutable(
      process.env.ComSpec ?? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'cmd.exe'),
    );
    const line = [exe, ...args].map(quoteCmdArg).join(' ');
    return { cmd: comspec, args: ['/d', '/s', '/c', `"${line}"`], options: { windowsVerbatimArguments: true } };
  }
  return { cmd: exe, args, options: {} };
}

/**
 * cmd.exe 参数加引号（只处理本工具会传的路径与选项：含空格或特殊字符时整体加双引号）。
 * @param {string} a
 * @returns {string}
 */
function quoteCmdArg(a) {
  if (/["%^&|<>]/.test(a)) throw new Error(`参数含 cmd.exe 特殊字符，拒绝执行：${a}`);
  return /\s/.test(a) ? `"${a}"` : a;
}
