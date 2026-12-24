#!/usr/bin/env node
// 拉取锁定的 W3C EPUB 3 测试子集（issue #44）。
//
// 清单 epub-tests.json 是唯一来源：上游仓库、固定提交、许可与每个文件的 sha256。
// 本脚本只从固定提交的 raw 地址取清单里列出的路径，写缓存前、复用缓存时都核对摘要，
// 然后把每个测试目录原样（不改任何字节）打包成 EPUB：mimetype 第一项、全部 STORED、
// 固定时间戳，同一清单在任何机器上得到逐字节相同的书。产物只进被忽略的 conformance/out/。
//
// 用法：
//   node conformance/corpus/epub/fetch_epub_tests.mjs [--offline] [--out <目录>] [--group <分组>]
//   node conformance/corpus/epub/fetch_epub_tests.mjs --check-upstream
//     --offline          只用本地缓存，缺文件即失败
//     --out              输出目录，默认 conformance/out/epub-tests
//     --group            只打包某一组（layout / pagination / reading-order），可重复
//     --check-upstream   忽略缓存重新下载全部文件，逐个比对摘要（升级提交前后手动跑）
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const CONFORMANCE = path.resolve(HERE, "..", "..");
export const MANIFEST_PATH = path.join(HERE, "epub-tests.json");
export const GROUPS = ["layout", "pagination", "reading-order"];
export const CHECKS = ["spine", "layout", "pagination"];
const HEX40 = /^[0-9a-f]{40}$/;
const HEX64 = /^[0-9a-f]{64}$/;

/** 校验清单结构；返回错误列表，空表示通过。 */
export function validateManifest(manifest) {
  const errors = [];
  const up = manifest?.upstream ?? {};
  if (up.repo !== "https://github.com/w3c/epub-tests") errors.push("upstream.repo 必须是 w3c/epub-tests");
  if (!HEX40.test(up.commit ?? "")) errors.push("upstream.commit 必须是 40 位提交哈希");
  if (!up.license || !up.license_url) errors.push("upstream 缺少 license / license_url");
  if (!safePath(up.license_notice ?? "") || !HEX64.test(up.license_notice_sha256 ?? "")) {
    errors.push("upstream.license_notice 路径或摘要无效");
  }
  const ids = new Set();
  for (const c of manifest?.cases ?? []) {
    const name = typeof c.upstream === "string" ? c.upstream.replace(/^tests\//, "") : "";
    const where = c.id ?? "(无 id)";
    if (!/^tests\/[A-Za-z0-9._-]+$/.test(c.upstream ?? "")) errors.push(`${where}: upstream 必须是 tests/<目录>`);
    if (c.id !== `epub/${name}`) errors.push(`${where}: id 必须是 epub/<上游目录名>`);
    if (ids.has(c.id)) errors.push(`${where}: id 重复`);
    ids.add(c.id);
    if (!GROUPS.includes(c.group)) errors.push(`${where}: group 只能取 ${GROUPS.join(" / ")}`);
    if (!c.topic) errors.push(`${where}: 缺少 topic`);
    if (!Array.isArray(c.checks) || c.checks.some((k) => !CHECKS.includes(k))) {
      errors.push(`${where}: checks 只能取 ${CHECKS.join(" / ")}`);
    }
    if (Array.isArray(c.checks) &&
        (new Set(c.checks).size !== c.checks.length ||
        c.checks.some((tag) => tag !== "spine" && tag !== c.group))) {
      errors.push(`${where}: 检查重复或与组别不符`);
    }
    const files = c.files ?? {};
    for (const required of ["mimetype", "META-INF/container.xml"]) {
      if (!(required in files)) errors.push(`${where}: 缺少 ${required}`);
    }
    for (const [p, sha] of Object.entries(files)) {
      if (!safePath(p)) errors.push(`${where}: 路径非法 ${p}`);
      if (!HEX64.test(sha)) errors.push(`${where}: ${p} 的 sha256 无效`);
    }
  }
  if (ids.size === 0) errors.push("cases 为空");
  return errors;
}

/** 只允许清单内的相对正斜杠路径，不允许回溯、绝对路径或反斜杠。 */
function safePath(p) {
  return (
    typeof p === "string" &&
    p.length > 0 &&
    !p.startsWith("/") &&
    !p.includes("\\") &&
    !p.split("/").some((seg) => seg === "" || seg === "." || seg === "..")
  );
}

const sha256 = (buf) => createHash("sha256").update(buf).digest("hex");

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

/** ZIP 使用的 CRC-32（IEEE 802.3）。 */
export function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/**
 * 写一个只含 STORED 条目的 ZIP。条目按给定顺序写入，时间固定为 1980-01-01 00:00，
 * 不带扩展字段；调用方负责把 mimetype 放在第一位（OCF 3.3 §4.2）。
 * @param {{name: string, data: Uint8Array}[]} entries
 * @returns {Buffer}
 */
export function storedZip(entries) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  const DOS_TIME = 0;
  const DOS_DATE = (0 << 9) | (1 << 5) | 1; // 1980-01-01
  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, "utf8");
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(10, 4); // 解压所需版本 1.0
    local.writeUInt16LE(0x0800, 6); // 文件名为 UTF-8
    local.writeUInt16LE(0, 8); // STORED
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    locals.push(local, nameBuf, Buffer.from(data));
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(10, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, nameBuf);
    offset += 30 + nameBuf.length + data.length;
  }
  const centralSize = centrals.reduce((n, b) => n + b.length, 0);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(centralSize, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, ...centrals, end]);
}

/** 按 OCF 顺序排列：mimetype 第一，其余按路径字典序。 */
export function bookEntries(files) {
  const names = Object.keys(files).filter((n) => n !== "mimetype").sort();
  return [{ name: "mimetype", data: files.mimetype }, ...names.map((name) => ({ name, data: files[name] }))];
}

async function source(upstream, rel, expected, opts) {
  const cache = path.join(opts.out, "cache", upstream.commit);
  const dest = path.resolve(cache, rel);
  if (!dest.startsWith(path.resolve(cache) + path.sep)) throw new Error(`路径越出缓存：${rel}`);
  let data = null;
  if (!opts.refresh) {
    data = await readFile(dest).catch(() => null);
  }
  if (data === null) {
    if (opts.offline) throw new Error(`离线模式缺少缓存：${rel}`);
    const url = `https://raw.githubusercontent.com/w3c/epub-tests/${upstream.commit}/${rel}`;
    const resp = await fetch(url);
    if (!resp.ok) throw new Error(`下载失败 ${resp.status}：${url}`);
    data = Buffer.from(await resp.arrayBuffer());
  }
  const actual = sha256(data);
  if (actual !== expected) throw new Error(`摘要不符 ${rel}：清单 ${expected}，实际 ${actual}`);
  await mkdir(path.dirname(dest), { recursive: true });
  await writeFile(dest, data);
  return data;
}

function parseArgs(argv) {
  const opts = { offline: false, refresh: false, out: path.join(CONFORMANCE, "out", "epub-tests"), groups: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--offline") opts.offline = true;
    else if (a === "--check-upstream") opts.refresh = true;
    else if (a === "--out") opts.out = path.resolve(argv[++i] ?? "");
    else if (a === "--group") opts.groups.push(argv[++i]);
    else throw new Error(`未知参数：${a}`);
  }
  if (opts.offline && opts.refresh) throw new Error("--offline 与 --check-upstream 不能同时使用");
  for (const g of opts.groups) if (!GROUPS.includes(g)) throw new Error(`未知分组：${g}`);
  return opts;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const manifest = JSON.parse(await readFile(MANIFEST_PATH, "utf8"));
  const errors = validateManifest(manifest);
  if (errors.length) throw new Error(`清单无效：\n${errors.join("\n")}`);
  const up = manifest.upstream;
  const notice = await source(up, up.license_notice, up.license_notice_sha256, opts);
  const books = path.join(opts.out, "books");
  await mkdir(books, { recursive: true });
  await writeFile(path.join(books, "LICENSE.md"), notice);
  const index = [];
  for (const c of manifest.cases) {
    if (opts.groups.length && !opts.groups.includes(c.group)) continue;
    const files = {};
    for (const [rel, sha] of Object.entries(c.files)) {
      files[rel] = await source(up, `${c.upstream}/${rel}`, sha, opts);
    }
    if (files.mimetype.toString("ascii") !== "application/epub+zip") {
      throw new Error(`${c.id} 的 mimetype 无效`);
    }
    const name = c.upstream.replace(/^tests\//, "");
    await writeFile(path.join(books, `${name}.epub`), storedZip(bookEntries(files)));
    index.push({ id: c.id, epub: `${name}.epub`, group: c.group, checks: c.checks });
  }
  await writeFile(
    path.join(opts.out, "index.json"),
    `${JSON.stringify({ commit: up.commit, books: index }, null, 2)}\n`,
  );
  const verb = opts.refresh ? "上游比对通过" : "已打包";
  console.error(`${verb}：${index.length} 本 EPUB（提交 ${up.commit.slice(0, 12)}），目录 ${books}`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((e) => {
    console.error(e.message);
    process.exit(1);
  });
}
