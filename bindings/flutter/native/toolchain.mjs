// 构建目录会作为子进程的工作目录，不能让仓库文件参与命令查找。
import { realpathSync, statSync } from 'node:fs';
import { delimiter, isAbsolute, relative, sep } from 'node:path';

/** @param {string} root @param {string} path @returns {boolean} */
function outside(root, path) {
  const rel = relative(root, path);
  return rel === '..' || rel.startsWith('..' + sep) || isAbsolute(rel);
}

/** @param {string} root @param {string} dir @returns {string | undefined} */
function toolDirectory(root, dir) {
  if (!isAbsolute(dir)) return;
  try {
    const path = realpathSync(dir);
    const info = statSync(path);
    // POSIX 下排除其他用户可改写的公共目录。Windows 由工具链安装目录的 ACL 管理。
    if (process.platform !== 'win32' && (info.mode & 0o002) !== 0) return;
    if (info.isDirectory() && outside(root, path)) return path;
  } catch {
    // 未安装或无法访问的候选目录不参与查找。
  }
}

/**
 * 本进程解析工具和子进程查找辅助工具时共用这组目录。
 * Windows 的 Path 和 PATH 可能同时存在，传给子进程时只保留一份。
 * @param {string} workspace @param {NodeJS.ProcessEnv} source @returns {NodeJS.ProcessEnv}
 */
export function buildEnvironment(workspace, source) {
  const env = { ...source };
  const root = realpathSync(workspace);
  const dirs = (env.PATH ?? env.Path ?? '').split(delimiter);
  if (process.platform === 'win32') {
    for (const key of Object.keys(env)) {
      if (key.toUpperCase() === 'PATH') delete env[key];
    }
    env.PATHEXT = '.EXE';
  }
  const trusted = dirs.map(dir => toolDirectory(root, dir)).filter(Boolean);
  env.PATH = [...new Set(trusted)].join(delimiter);
  if (!env.PATH) throw new Error('构建需要工作区外的工具链目录');
  return env;
}
