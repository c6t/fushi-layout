// 比对嵌套滚动后的两个滚动口和目标客户矩形。每次在新文档内同步读取，避免复用滚动位置。
import { Cdp, createPageTarget, launch } from '../../../conformance/reference/extract.mjs';
import { readFileSync, rmSync } from 'node:fs';

const cases = JSON.parse(readFileSync(0, 'utf8'));
const html = readFileSync(new URL('./scroll_into_view.html', import.meta.url), 'utf8');
async function measure(markup, rows) {
  const out = [];
  for (const [mode, direction, options] of rows) {
    const frame = document.createElement('iframe');
    frame.width = 300;
    frame.height = 200;
    frame.style.border = '0';
    document.body.appendChild(frame);
    await new Promise(resolve => {
      frame.onload = resolve;
      frame.srcdoc = markup.replace('horizontal-tb', mode).replace('ltr', direction)
        .replace('OPTIONS', JSON.stringify(options));
    });
    out.push(frame.contentDocument.getElementById('log').textContent);
    frame.remove();
  }
  return out;
}

const { proc, transport, profile } = await launch(process.env.FL_CHROME, 30000);
try {
  const cdp = await Cdp.connect(transport, 30000);
  const targetId = await createPageTarget(cdp);
  const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  const expression = '(' + measure.toString() + ')(' + JSON.stringify(html) + ',' + JSON.stringify(cases) + ')';
  for (const dpr of [1, 2]) {
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 300, height: 200, deviceScaleFactor: dpr, mobile: false,
    }, sid);
    const r = await cdp.send('Runtime.evaluate', {
      expression, returnByValue: true, awaitPromise: true,
    }, sid);
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
    console.log(JSON.stringify(r.result.value));
  }
  cdp.ws.close();
} finally {
  proc.kill();
  if (proc.exitCode === null && proc.signalCode === null) {
    await new Promise(resolve => proc.once('exit', resolve));
  }
  rmSync(profile, { recursive: true, force: true });
}
