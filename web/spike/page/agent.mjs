// Runs the transpiled spike component in a dedicated worker. This is the
// agent's thread: one blocking wait in the component, Atomics.wait in wait().
import { cli, clocks, io as wasiIo } from '/node_modules/@bytecodealliance/preview2-shim/dist/browser/index.js';
import {
  RingConsumer,
  MAIN_CAPACITY,
  IO_CAPACITY,
  KIND_CHUNK,
  KIND_INPUT,
  KIND_CONTROL,
} from './ring.mjs';
import { instantiate } from './gen/spike.js';

const MAX_EVENTS = 256;
let trapCount = 0;

function trap(name) {
  trapCount += 1;
  throw new Error(`spike: waited outside io.wait (${name})`);
}

// The trap wire: any blocking WASI wait is a named failure, not a quiet wait.
wasiIo.poll.Pollable.prototype.block = function block() {
  trap('pollable.block');
};
const trappedPoll = {
  ...wasiIo.poll,
  poll: () => trap('poll'),
};

function toWitEvent(entry) {
  switch (entry.kind) {
    case KIND_CHUNK:
      return { tag: 'chunk', val: entry.id };
    case KIND_INPUT:
      return { tag: 'input', val: [entry.id, entry.sentAt] };
    case KIND_CONTROL:
      return { tag: 'control', val: entry.id };
    default:
      throw new Error(`spike: unknown ring event kind ${entry.kind}`);
  }
}

self.onmessage = async (event) => {
  if (event.data.type !== 'init') return;
  const { mode, mainSab, ioSab, doorbellSab, samplesSab } = event.data;
  const doorbell = new Int32Array(doorbellSab);
  const mainConsumer = new RingConsumer(mainSab, MAIN_CAPACITY);
  const ioConsumer = new RingConsumer(ioSab, IO_CAPACITY);
  const samples = new Float64Array(samplesSab);
  let reportJson = null;
  let handledCount = 0;

  function wait(timeoutMs) {
    const events = [];
    const fill = () => {
      while (events.length < MAX_EVENTS) {
        let entry = mainConsumer.pop();
        if (!entry) entry = ioConsumer.pop();
        if (!entry) break;
        events.push(toWitEvent(entry));
      }
    };
    const seen = Atomics.load(doorbell, 0);
    fill();
    if (events.length === 0) {
      if (timeoutMs === undefined) {
        Atomics.wait(doorbell, 0, seen);
      } else if (timeoutMs > 0) {
        Atomics.wait(doorbell, 0, seen, timeoutMs);
      }
      fill();
    }
    return events;
  }

  function handled(id, sentAt) {
    handledCount += 1;
    const now = performance.timeOrigin + performance.now();
    if (id < samples.length) {
      samples[id] = now - sentAt;
    }
  }

  function report(json) {
    reportJson = json;
  }

  const imports = {
    'spike:wait/io': { wait, handled, report },
    'wasi:cli/environment': cli.environment,
    'wasi:cli/exit': cli.exit,
    'wasi:cli/stderr': cli.stderr,
    'wasi:cli/stdin': cli.stdin,
    'wasi:cli/stdout': cli.stdout,
    'wasi:cli/terminal-input': cli.terminalInput,
    'wasi:cli/terminal-output': cli.terminalOutput,
    'wasi:cli/terminal-stderr': cli.terminalStderr,
    'wasi:cli/terminal-stdin': cli.terminalStdin,
    'wasi:cli/terminal-stdout': cli.terminalStdout,
    'wasi:clocks/monotonic-clock': clocks.monotonicClock,
    'wasi:clocks/wall-clock': clocks.wallClock,
    'wasi:io/error': wasiIo.error,
    'wasi:io/poll': trappedPoll,
    'wasi:io/streams': wasiIo.streams,
  };

  const getCoreModule = async (name) => {
    const url = new URL(`./gen/${name}`, import.meta.url);
    const response = await fetch(url);
    if (!response.ok) {
      throw new Error(`spike: core module ${name} returned ${response.status}`);
    }
    return WebAssembly.compileStreaming(response);
  };

  try {
    const root = await instantiate(getCoreModule, imports, undefined, {});
    self.postMessage({ type: 'ready' });
    root.run(mode);
    self.postMessage({
      type: 'report',
      json: reportJson,
      trapCount,
      handled: handledCount,
      reportPresent: reportJson !== null,
    });
  } catch (err) {
    self.postMessage({
      type: 'error',
      message: String(err && err.stack ? err.stack : err),
      trapCount,
    });
  }
};
