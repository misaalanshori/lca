// The streaming half: reads chunks from a streaming fetch and pushes each
// 64-byte chunk into its own ring.
import { RingProducer, IO_CAPACITY, KIND_CHUNK } from './ring.mjs';

const CHUNK_BYTES = 64;

async function run(ringSab, doorbellSab, chunks, intervalMs) {
  const producer = new RingProducer(ringSab, IO_CAPACITY, new Int32Array(doorbellSab));
  const response = await fetch(`/stream?chunks=${chunks}&intervalMs=${intervalMs}`);
  if (!response.ok) {
    throw new Error(`spike io: stream returned ${response.status}`);
  }
  const reader = response.body.getReader();
  let carry = new Uint8Array(0);
  let nextId = 0;
  while (nextId < chunks) {
    const { value, done } = await reader.read();
    if (done) break;
    let merged;
    if (carry.length === 0) {
      merged = value;
    } else {
      merged = new Uint8Array(carry.length + value.length);
      merged.set(carry);
      merged.set(value, carry.length);
    }
    let off = 0;
    while (merged.length - off >= CHUNK_BYTES && nextId < chunks) {
      off += CHUNK_BYTES;
      producer.push(KIND_CHUNK, nextId, 0);
      nextId += 1;
    }
    carry = merged.slice(off);
  }
  if (nextId < chunks) {
    throw new Error(`spike io: stream ended after ${nextId} of ${chunks} chunks`);
  }
}

self.onmessage = (event) => {
  if (event.data.type !== 'init') return;
  const { ringSab, doorbellSab, chunks, intervalMs } = event.data;
  self.postMessage({ type: 'ready' });
  run(ringSab, doorbellSab, chunks, intervalMs).catch((err) => {
    self.postMessage({
      type: 'error',
      message: String(err && err.stack ? err.stack : err),
    });
  });
};
