// The page's main thread: creates the shared rings and the workers, and
// produces input and control events (or nothing for the idle modes).
import {
  RingProducer,
  createRing,
  createDoorbell,
  MAIN_CAPACITY,
  IO_CAPACITY,
  KIND_INPUT,
  KIND_CONTROL,
} from './ring.mjs';

const params = new URLSearchParams(location.search);
const baseline = params.get('baseline') === '1';
const mode = params.get('mode') || 'loss';

function totalsFor(mode) {
  if (mode === 'latency') return { chunks: 10_000, inputs: 1_000, controls: 0 };
  if (mode === 'loss') return { chunks: 7_000, inputs: 2_500, controls: 500 };
  return { chunks: 0, inputs: 0, controls: 0 };
}

function now() {
  return performance.timeOrigin + performance.now();
}

if (baseline) {
  window.__spikeResult = Promise.resolve({ ok: true, baseline: true });
} else {
  window.__spikeResult = new Promise((resolve) => {
    start(resolve).catch((err) => {
      resolve({ ok: false, error: String(err && err.stack ? err.stack : err) });
    });
  });
}

async function start(resolve) {
  if (!self.crossOriginIsolated) {
    throw new Error('spike: page is not cross-origin isolated (COOP/COEP missing)');
  }
  const totals = totalsFor(mode);
  const idle = mode.startsWith('idle');
  const latency = mode === 'latency';
  const mainSab = createRing(MAIN_CAPACITY);
  const ioSab = createRing(IO_CAPACITY);
  const doorbellSab = createDoorbell();
  const doorbell = new Int32Array(doorbellSab);
  const sampleCount = Math.max(1, totals.inputs);
  const samplesSab = new SharedArrayBuffer(sampleCount * 8);
  const samples = new Float64Array(samplesSab);

  let finished = false;
  function finish(result) {
    if (finished) return;
    finished = true;
    resolve(result);
  }

  let readyCount = 0;
  const needReady = idle ? 1 : 2;
  let resolveReady;
  let rejectReady;
  const ready = new Promise((res, rej) => {
    resolveReady = res;
    rejectReady = rej;
  });
  function markReady() {
    readyCount += 1;
    if (readyCount === needReady) resolveReady();
  }

  const agent = new Worker(new URL('./agent.mjs', import.meta.url), { type: 'module' });
  agent.onmessage = (event) => {
    const message = event.data;
    if (message.type === 'ready') {
      markReady();
    } else if (message.type === 'report') {
      let report = null;
      try {
        report = message.reportPresent ? JSON.parse(message.json) : null;
      } catch (err) {
        finish({ ok: false, error: `spike: bad report JSON: ${err}` });
        return;
      }
      finish({
        ok: true,
        report,
        trapCount: message.trapCount,
        handled: message.handled,
        samples: latency ? Array.from(samples) : undefined,
      });
    } else if (message.type === 'error') {
      finish({
        ok: false,
        error: message.message,
        trapCount: message.trapCount ?? 0,
      });
    }
  };
  agent.onerror = (event) => {
    rejectReady(new Error(event.message || 'spike: agent worker error'));
    finish({ ok: false, error: event.message || 'spike: agent worker error' });
  };
  agent.postMessage({
    type: 'init',
    mode,
    mainSab,
    ioSab,
    doorbellSab,
    samplesSab,
  });

  if (!idle) {
    const ioWorker = new Worker(new URL('./io.mjs', import.meta.url), { type: 'module' });
    ioWorker.onmessage = (event) => {
      const message = event.data;
      if (message.type === 'ready') {
        markReady();
      } else if (message.type === 'error') {
        finish({ ok: false, error: message.message });
      }
    };
    ioWorker.onerror = (event) => {
      rejectReady(new Error(event.message || 'spike: io worker error'));
      finish({ ok: false, error: event.message || 'spike: io worker error' });
    };
    ioWorker.postMessage({
      type: 'init',
      ringSab: ioSab,
      doorbellSab,
      chunks: totals.chunks,
      intervalMs: latency ? 2 : 0,
    });
  }

  await ready;
  if (finished) return;

  const producer = new RingProducer(mainSab, MAIN_CAPACITY, doorbell);
  if (mode === 'loss') {
    for (let i = 0; i < totals.inputs; i += 1) {
      producer.push(KIND_INPUT, i, now());
    }
    for (let i = 0; i < totals.controls; i += 1) {
      producer.push(KIND_CONTROL, i, 0);
    }
  } else if (mode === 'latency') {
    const startAt = performance.now();
    let i = 0;
    const scheduleNext = () => {
      if (i >= totals.inputs) return;
      const target = startAt + i * 20;
      const delay = Math.max(0, target - performance.now());
      setTimeout(() => {
        producer.push(KIND_INPUT, i, now());
        i += 1;
        scheduleNext();
      }, delay);
    };
    scheduleNext();
  }
}
