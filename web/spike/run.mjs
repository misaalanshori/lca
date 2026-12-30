// Browser driver for the gh #683 spike: static server with COOP/COEP, the two
// workers' page, Playwright launch/measurement, and the per-mode checks.
//
// Usage: node run.mjs --engine chromium|firefox|webkit --mode idle|latency|loss
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { chromium, firefox, webkit } from '@playwright/test';

const rootDir = path.dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
function arg(name) {
  const index = args.indexOf(name);
  if (index < 0 || index + 1 >= args.length) {
    throw new Error(`missing ${name}`);
  }
  return args[index + 1];
}
const engineName = arg('--engine');
const modeArg = arg('--mode');
const engines = { chromium, firefox, webkit };
const engineType = engines[engineName];
if (!engineType) {
  throw new Error(`unknown engine ${engineName}`);
}
const strict = engineName === 'chromium' || engineName === 'firefox';

const MODE_TOTALS = {
  latency: { chunks: 10_000, inputs: 1_000, controls: 0 },
  loss: { chunks: 7_000, inputs: 2_500, controls: 500 },
  'idle-50': { chunks: 0, inputs: 0, controls: 0 },
  'idle-1000': { chunks: 0, inputs: 0, controls: 0 },
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const HEADERS = {
  'cross-origin-opener-policy': 'same-origin',
  'cross-origin-embedder-policy': 'require-corp',
  'cross-origin-resource-policy': 'same-origin',
};

function mimeFor(file) {
  switch (path.extname(file)) {
    case '.html':
      return 'text/html; charset=utf-8';
    case '.js':
    case '.mjs':
      return 'text/javascript; charset=utf-8';
    case '.wasm':
      return 'application/wasm';
    case '.json':
      return 'application/json; charset=utf-8';
    case '.css':
      return 'text/css; charset=utf-8';
    default:
      return 'application/octet-stream';
  }
}

function handleStream(req, res, url) {
  const chunks = Number(url.searchParams.get('chunks') || '0');
  const intervalMs = Number(url.searchParams.get('intervalMs') || '0');
  res.writeHead(200, {
    ...HEADERS,
    'content-type': 'application/octet-stream',
    'cache-control': 'no-store',
  });
  if (intervalMs <= 0) {
    res.end(Buffer.alloc(64 * chunks));
    return;
  }
  const chunk = Buffer.alloc(64);
  const start = performance.now();
  let written = 0;
  let timer = null;
  const stop = () => {
    if (timer) clearTimeout(timer);
    timer = null;
  };
  req.on('close', stop);
  const writeNext = () => {
    if (res.destroyed) return;
    if (written >= chunks) {
      res.end();
      return;
    }
    res.write(chunk);
    written += 1;
    if (written >= chunks) {
      res.end();
      return;
    }
    const target = start + written * intervalMs;
    const delay = Math.max(0, target - performance.now());
    timer = setTimeout(writeNext, delay);
  };
  writeNext();
}

function startServer() {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    if (url.pathname === '/stream') {
      handleStream(req, res, url);
      return;
    }
    let rel = url.pathname === '/' ? 'page/index.html' : decodeURIComponent(url.pathname).replace(/^\/+/, '');
    const filePath = path.resolve(rootDir, rel);
    if (!filePath.startsWith(rootDir + path.sep)) {
      res.writeHead(403, HEADERS);
      res.end('forbidden');
      return;
    }
    fs.readFile(filePath, (err, data) => {
      if (err) {
        res.writeHead(404, HEADERS);
        res.end('not found');
        return;
      }
      res.writeHead(200, {
        ...HEADERS,
        'content-type': mimeFor(filePath),
        'cache-control': 'no-store',
      });
      res.end(data);
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ server, port: server.address().port });
    });
  });
}

let clkTck = 100;
try {
  clkTck = Number(execFileSync('getconf', ['CLK_TCK'], { encoding: 'utf8' }).trim()) || 100;
} catch {
  clkTck = 100;
}

function snapshotProcs() {
  const map = new Map();
  let names;
  try {
    names = fs.readdirSync('/proc');
  } catch {
    return map;
  }
  for (const name of names) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const stat = fs.readFileSync(`/proc/${name}/stat`, 'utf8');
      const close = stat.lastIndexOf(')');
      if (close < 0) continue;
      const rest = stat.slice(close + 2).split(' ');
      const ppid = Number(rest[1]);
      const utime = Number(rest[11]);
      const stime = Number(rest[12]);
      map.set(Number(name), { ppid, ticks: utime + stime });
    } catch {
      // process exited between readdir and read
    }
  }
  return map;
}

function processTree(rootPid) {
  const map = snapshotProcs();
  const children = new Map();
  for (const [pid, entry] of map) {
    if (!children.has(entry.ppid)) children.set(entry.ppid, []);
    children.get(entry.ppid).push(pid);
  }
  const seen = new Set();
  const stack = [rootPid];
  let ticks = 0;
  while (stack.length > 0) {
    const pid = stack.pop();
    if (seen.has(pid)) continue;
    seen.add(pid);
    const entry = map.get(pid);
    if (entry) ticks += entry.ticks;
    for (const child of children.get(pid) || []) stack.push(child);
  }
  return { ticks, seconds: ticks / clkTck, count: seen.size };
}

async function launchBrowser() {
  const server = await engineType.launchServer({ headless: true });
  const pid = server.process().pid;
  const browser = await engineType.connect(server.wsEndpoint());
  return { server, browser, pid };
}

async function closeBrowser(handle) {
  await handle.browser.close().catch(() => {});
  await handle.server.close().catch(() => {});
}

function wirePage(page) {
  page.on('console', (message) => console.error(`[page console] ${message.type()}: ${message.text()}`));
  page.on('pageerror', (error) => console.error(`[page error] ${error && error.stack ? error.stack : error}`));
  page.on('crash', () => console.error('[page crash]'));
}

async function measureIdleInBrowser(port) {
  // The risk table's remedy: the no-component baseline is taken in the same
  // browser process as the idle runs, so browser background work cancels out.
  const handle = await launchBrowser();
  try {
    const measurePage = async (query, waitResult) => {
      const page = await handle.browser.newPage();
      wirePage(page);
      page.setDefaultTimeout(0);
      await page.goto(`http://127.0.0.1:${port}/page/index.html?${query}`, { waitUntil: 'load' });
      await page.waitForFunction(() => window.__spikeResult !== undefined);
      await sleep(15000);
      const start = processTree(handle.pid);
      await sleep(60000);
      const end = processTree(handle.pid);
      const seconds = end.seconds - start.seconds;
      let result = null;
      if (waitResult) {
        result = await page.evaluate(() => window.__spikeResult);
      }
      await page.close().catch(() => {});
      return { seconds, result, processes: end.count };
    };
    const baseline = await measurePage('baseline=1', false);
    const modes = {};
    for (const mode of ['idle-50', 'idle-1000']) {
      modes[mode] = await measurePage(`mode=${mode}`, true);
    }
    return { baseline, modes };
  } finally {
    await closeBrowser(handle);
  }
}

async function runActive(port, mode) {
  const handle = await launchBrowser();
  try {
    const page = await handle.browser.newPage();
    wirePage(page);
    page.setDefaultTimeout(0);
    await page.goto(`http://127.0.0.1:${port}/page/index.html?mode=${mode}`, { waitUntil: 'load' });
    await page.waitForFunction(() => window.__spikeResult !== undefined);
    return await page.evaluate(() => window.__spikeResult);
  } finally {
    await closeBrowser(handle);
  }
}

function checkReport(result, mode) {
  const totals = MODE_TOTALS[mode];
  const errors = [];
  if (!result || !result.ok) {
    errors.push(`run failed: ${result ? result.error : 'no result'}`);
    return { pass: false, errors, report: result ? result.report : null };
  }
  if (result.trapCount !== 0) {
    errors.push(`trap wire counted ${result.trapCount} wait(s) outside io.wait`);
  }
  const report = result.report;
  if (!report) {
    errors.push('report absent');
  } else {
    for (const kind of ['chunks', 'inputs', 'controls']) {
      const got = report[kind] || {};
      const want = totals[kind];
      if (got.seen !== want) errors.push(`${kind}.seen=${got.seen}, want ${want}`);
      if (got.missing !== 0) errors.push(`${kind}.missing=${got.missing}`);
      if (got.repeated !== 0) errors.push(`${kind}.repeated=${got.repeated}`);
      if (got.out_of_order !== 0) errors.push(`${kind}.out_of_order=${got.out_of_order}`);
    }
  }
  return { pass: errors.length === 0, errors, report };
}

function summarizeReport(report) {
  if (!report) return {};
  const out = { late_ms: report.late_ms };
  for (const kind of ['chunks', 'inputs', 'controls']) {
    out[kind] = report[kind];
  }
  return out;
}

function checkLatency(result) {
  const check = checkReport(result, 'latency');
  if (!check.pass) return check;
  if (result.handled !== MODE_TOTALS.latency.inputs) {
    check.errors.push(`handled=${result.handled}, want ${MODE_TOTALS.latency.inputs}`);
  }
  const samples = (result.samples || []).slice(0, MODE_TOTALS.latency.inputs);
  if (samples.length !== MODE_TOTALS.latency.inputs) {
    check.errors.push(`samples length ${samples.length}, want ${MODE_TOTALS.latency.inputs}`);
  }
  let min = Infinity;
  let max = -Infinity;
  for (const value of samples) {
    if (!Number.isFinite(value)) {
      check.errors.push(`non-finite latency sample ${value}`);
      continue;
    }
    if (value < min) min = value;
    if (value > max) max = value;
  }
  if (min < -1) {
    check.errors.push(`latency sample below -1 ms: ${min.toFixed(3)}`);
  }
  const sorted = [...samples].filter(Number.isFinite).sort((a, b) => a - b);
  const p95 = sorted.length === 0
    ? Infinity
    : sorted[Math.min(sorted.length - 1, Math.ceil(0.95 * sorted.length) - 1)];
  const median = sorted.length === 0 ? Infinity : sorted[Math.floor(sorted.length / 2)];
  if (!(p95 < 16)) {
    check.errors.push(`input-to-handler p95 ${p95.toFixed(3)} ms is not under 16 ms`);
  }
  check.latency = { min, median, p95, max };
  check.pass = check.errors.length === 0;
  return check;
}

async function main() {
  const { server, port } = await startServer();
  const rows = [];
  let strictFailure = false;
  try {
    if (modeArg === 'idle') {
      const { baseline, modes } = await measureIdleInBrowser(port);
      console.error(
        `# baseline ${engineName}: ${baseline.seconds.toFixed(3)} cpu-s over 60 s (${baseline.processes} processes)`,
      );
      for (const mode of ['idle-50', 'idle-1000']) {
        const { seconds, result, processes } = modes[mode];
        const check = checkReport(result, mode);
        const netSeconds = seconds - baseline.seconds;
        const cpuPercent = (netSeconds / 60) * 100;
        const cpuPass = cpuPercent < 1.0;
        const row = {
          engine: engineName,
          mode,
          reportPass: check.pass,
          cpuPass,
          cpuPercent,
          componentSeconds: seconds,
          baselineSeconds: baseline.seconds,
          netSeconds,
          processes,
          errors: check.errors,
          report: summarizeReport(check.report),
          trapCount: result ? result.trapCount : null,
          pass: check.pass && cpuPass,
        };
        rows.push(row);
        console.log(`RESULT ${JSON.stringify(row)}`);
      }
      const reportOk = rows.every((row) => row.reportPass);
      const slow = rows.find((row) => row.mode === 'idle-1000');
      const fifty = rows.find((row) => row.mode === 'idle-50');
      if (reportOk && !slow.cpuPass) {
        strictFailure = true;
      }
      if (reportOk && fifty.cpuPass === false && slow.cpuPass) {
        console.error('# note: idle-50 exceeded 1% but idle-1000 passed; accepted per the issue remedy');
      }
      if (!reportOk) strictFailure = true;
      console.log(
        `SUMMARY ${JSON.stringify({
          engine: engineName,
          mode: 'idle',
          pass: reportOk && slow.cpuPass,
          note: !fifty.cpuPass && slow.cpuPass ? 'idle-50 remedy accepted' : undefined,
        })}`,
      );
    } else if (modeArg === 'latency' || modeArg === 'loss') {
      const result = await runActive(port, modeArg);
      const check = modeArg === 'latency' ? checkLatency(result) : checkReport(result, modeArg);
      const row = {
        engine: engineName,
        mode: modeArg,
        pass: check.pass,
        errors: check.errors,
        latency: check.latency,
        report: summarizeReport(check.report),
        trapCount: result ? result.trapCount : null,
      };
      rows.push(row);
      console.log(`RESULT ${JSON.stringify(row)}`);
      if (!check.pass) strictFailure = true;
      console.log(`SUMMARY ${JSON.stringify({ engine: engineName, mode: modeArg, pass: check.pass })}`);
    } else {
      throw new Error(`unknown mode ${modeArg}`);
    }
  } finally {
    server.close();
  }
  if (strict && strictFailure) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exitCode = 1;
});
