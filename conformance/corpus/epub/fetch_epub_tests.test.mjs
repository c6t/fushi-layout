// fetch_epub_tests.mjs 的离线单测：清单结构、CRC-32 与确定性 STORED 打包。不访问网络。
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bookEntries, crc32, MANIFEST_PATH, storedZip, validateManifest } from "./fetch_epub_tests.mjs";

const manifest = JSON.parse(readFileSync(MANIFEST_PATH, "utf8"));

test("锁定清单结构有效，覆盖三个分组", () => {
  assert.deepEqual(validateManifest(manifest), []);
  const groups = new Set(manifest.cases.map((c) => c.group));
  assert.deepEqual([...groups].sort(), ["layout", "pagination", "reading-order"]);
  assert.ok(manifest.cases.some((c) => c.checks.includes("spine")));
});

test("清单拒绝越界路径、错误 id 与未知分组", () => {
  const bad = structuredClone(manifest);
  bad.cases[0].files["../escape"] = "0".repeat(64);
  bad.cases[1].id = "epub/other";
  bad.cases[2].group = "unknown";
  const errors = validateManifest(bad);
  assert.ok(errors.some((e) => e.includes("路径非法")));
  assert.ok(errors.some((e) => e.includes("id 必须是")));
  assert.ok(errors.some((e) => e.includes("group 只能取")));
});

test("检查标签不能重复或挂到无关的书组", () => {
  for (const checks of [["spine", "spine"], ["pagination"], ["missing"]]) {
    const copy = structuredClone(manifest);
    copy.cases.find((c) => c.group === "layout").checks = checks;
    assert.ok(validateManifest(copy).length > 0);
  }
});

test("CRC-32 与标准校验值一致", () => {
  assert.equal(crc32(Buffer.from("123456789")), 0xcbf43926);
  assert.equal(crc32(Buffer.alloc(0)), 0);
});

test("STORED 打包把 mimetype 放在第一项且不压缩", () => {
  const files = {
    "META-INF/container.xml": Buffer.from("<container/>"),
    mimetype: Buffer.from("application/epub+zip"),
    "EPUB/a.xhtml": Buffer.from("<html/>"),
  };
  const zip = storedZip(bookEntries(files));
  assert.equal(zip.readUInt32LE(0), 0x04034b50);
  assert.equal(zip.readUInt16LE(8), 0, "STORED");
  assert.equal(zip.readUInt16LE(26), "mimetype".length);
  assert.equal(zip.readUInt16LE(28), 0, "无扩展字段");
  assert.equal(zip.subarray(30, 38).toString("ascii"), "mimetype");
  assert.equal(zip.subarray(38, 58).toString("ascii"), "application/epub+zip");
  const end = zip.length - 22;
  assert.equal(zip.readUInt32LE(end), 0x06054b50);
  assert.equal(zip.readUInt16LE(end + 10), 3);
  // 同样输入逐字节相同。
  assert.deepEqual(storedZip(bookEntries(files)), zip);
});
