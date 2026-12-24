// node conformance/hosts/corpus/templates.mjs <Flutter 测试生成目录>
import { pathToFileURL } from 'node:url';
import { check, fonts, inputSet } from './template_inputs.mjs';
import { runHost } from './template_host.mjs';
import { withBrowser } from './template_browser.mjs';

export async function report(dir, chrome) {
  check(typeof chrome === 'string' && chrome.length > 0);
  const { pages, revision } = inputSet(dir);
  const lockedFonts = fonts();
  return withBrowser(chrome, async (browser, product) => {
    const results = {};
    for (const page of pages) {
      const reference = await browser(page);
      const host = await runHost(page, lockedFonts);
      results[page.name] = { reference, host };
    }
    return { application:revision, product, results };
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    check(process.argv.length === 3);
    const data = await report(process.argv[2], process.env.FL_CHROME);
    console.log(JSON.stringify(data, null, 2));
  } catch {
    console.error('验收失败。请核对公开应用版本、模板、浏览器、宿主构建和离线资源包。');
    process.exitCode = 1;
  }
}
