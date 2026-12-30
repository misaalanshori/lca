// Gh #683 spike channel: one SPSC ring per producer plus one shared doorbell.
// Layout of a ring SharedArrayBuffer (all int32 words unless noted):
//   [0] push count (monotonic, producer)
//   [1] pop count  (monotonic, consumer)
//   [2 + slot*4 + 0] event kind (0 chunk, 1 input, 2 control)
//   [2 + slot*4 + 1] event id
//   f64 view index [2 + slot*2] = sent_at milliseconds (input only)
// Each producer writes its slot, stores the new push count, adds one to the
// doorbell and notifies it. The consumer reads the doorbell before scanning.

export const MAIN_CAPACITY = 16_384;
export const IO_CAPACITY = 16_384;
export const KIND_CHUNK = 0;
export const KIND_INPUT = 1;
export const KIND_CONTROL = 2;

export function createRing(capacity) {
  return new SharedArrayBuffer((2 + capacity * 4) * 4);
}

export function createDoorbell() {
  return new SharedArrayBuffer(4);
}

export class RingProducer {
  constructor(sab, capacity, doorbell) {
    this.i32 = new Int32Array(sab);
    this.f64 = new Float64Array(sab);
    this.capacity = capacity;
    this.doorbell = doorbell;
    this.pushed = 0;
  }

  push(kind, id, sentAt = 0) {
    const consumed = Atomics.load(this.i32, 1);
    if (this.pushed - consumed >= this.capacity) {
      throw new Error(`spike ring overflow: ${this.pushed - consumed} unread of ${this.capacity}`);
    }
    const slot = this.pushed % this.capacity;
    const base = 2 + slot * 4;
    this.i32[base] = kind;
    this.i32[base + 1] = id;
    this.f64[2 + slot * 2] = sentAt;
    this.pushed += 1;
    Atomics.store(this.i32, 0, this.pushed);
    Atomics.add(this.doorbell, 0, 1);
    Atomics.notify(this.doorbell, 0);
  }
}

export class RingConsumer {
  constructor(sab, capacity) {
    this.i32 = new Int32Array(sab);
    this.f64 = new Float64Array(sab);
    this.capacity = capacity;
    this.consumed = 0;
  }

  pop() {
    const pushed = Atomics.load(this.i32, 0);
    if (this.consumed >= pushed) {
      return null;
    }
    const slot = this.consumed % this.capacity;
    const base = 2 + slot * 4;
    const kind = this.i32[base];
    const id = this.i32[base + 1];
    const sentAt = this.f64[2 + slot * 2];
    this.consumed += 1;
    Atomics.store(this.i32, 1, this.consumed);
    return { kind, id, sentAt };
  }
}
