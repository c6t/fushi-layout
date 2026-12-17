import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

test('跨 checkout 离线复用字体，损坏内容不落盘，缓存不可写仍校验下载', t => {
  const root = mkdtempSync(join(tmpdir(), 'fl-fonts-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const script = join(root, 'fetch_fonts.mjs');
  copyFileSync(new URL('./fetch_fonts.mjs', import.meta.url), script);
  const cache = join(root, 'cache');
  const file = join(root, 'files', 'font.ttf');
  const hash = createHash('sha256').update('valid').digest('hex');
  const cached = join(cache, hash);
  /** @param {string} data @returns {number | null} */
  function run(data) {
    writeFileSync(join(root, 'fonts.json'), JSON.stringify({
      source: 'data:text/plain,', files: [{ file: 'font.ttf', path: data, sha256: hash }],
    }));
    return spawnSync(process.execPath, [script], {
      env: { ...process.env, FL_FONT_CACHE: cache },
    }).status;
  }
  mkdirSync(join(root, 'files'));
  writeFileSync(file, 'valid');
  assert.equal(run('wrong'), 0);
  assert.equal(readFileSync(cached, 'utf8'), 'valid');
  rmSync(file);
  assert.equal(run('wrong'), 0);
  assert.equal(readFileSync(file, 'utf8'), 'valid');
  rmSync(file);
  writeFileSync(cached, 'corrupt');
  assert.equal(run('wrong'), 1);
  assert.equal(existsSync(file), false);
  assert.equal(run('valid'), 0);
  assert.equal(readFileSync(cached, 'utf8'), 'valid');
  rmSync(file);
  rmSync(cache, { recursive: true });
  writeFileSync(cache, 'blocked');
  assert.equal(run('valid'), 0);
  assert.equal(readFileSync(file, 'utf8'), 'valid');
});
