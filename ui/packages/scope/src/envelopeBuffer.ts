import type {
  EnvelopeBucket,
  EnvelopeDataset,
  EnvelopeJumpMarker,
  EnvelopeProbeResult,
  EnvelopeSignalTrace,
  SignalKind,
  SignalQuantity,
  SnapEventLike,
} from './types.js';

export const DDEAENV1_MAGIC = 'DDEAENV1';
export const DDEAENV1_VERSION = 1;
export const DDEAENV1_HEADER_BYTES = 64;
export const DDEAENV1_SIGNAL_ENTRY_BYTES = 104;
export const DDEAENV1_BUCKET_FLOATS = 6;
export const DDEAENV1_BUCKET_BYTES = 48;
export const DDEAENV1_JUMP_FLOATS = 3;
export const DDEAENV1_JUMP_BYTES = 24;

export const DDEAENV1_FLAG_COMPLETE = 1 << 0;
export const DDEAENV1_FLAG_HAS_GAP = 1 << 1;
export const DDEAENV1_FLAG_HAS_PARTIAL_TAIL = 1 << 2;

const QUANTITY_TABLE: readonly SignalQuantity[] = [
  'voltage',
  'current',
  'dimensionless',
  'power',
  'energy',
  'frequency',
  'time',
  'logic',
  'register',
  'other',
];

const KIND_TABLE: readonly SignalKind[] = ['analog', 'discrete', 'register'];

const utf8Decoder = new TextDecoder('utf-8');

function decodeFixedCStr(bytes: Uint8Array, offset: number, maxLen: number): string {
  let len = 0;
  while (len < maxLen && bytes[offset + len] !== 0) {
    len += 1;
  }
  return utf8Decoder.decode(bytes.subarray(offset, offset + len));
}

function readUint64AsNumber(dv: DataView, byteOffset: number): number {
  const lo = dv.getUint32(byteOffset, true);
  const hi = dv.getUint32(byteOffset + 4, true);
  return lo + hi * 4294967296;
}

function makeFloat64View(buffer: ArrayBuffer, byteOffset: number, floatCount: number): Float64Array {
  if (floatCount === 0) {
    return new Float64Array(0);
  }
  if (byteOffset % 8 === 0) {
    return new Float64Array(buffer, byteOffset, floatCount);
  }
  // Defensive fallback only if a caller passes a non-8-byte-aligned sub-slice.
  const byteLen = floatCount * 8;
  const copy = new Uint8Array(byteLen);
  copy.set(new Uint8Array(buffer, byteOffset, byteLen));
  return new Float64Array(copy.buffer);
}

/**
 * Zero-copy parser for the C++ DDEAENV1 binary envelope buffer posted via
 * WebView2 ICoreWebView2_17::PostSharedBufferToScript.
 */
export function parseEnvelopeBuffer(
  buffer: ArrayBuffer,
  byteOffset = 0,
  byteLength = buffer.byteLength - byteOffset,
): EnvelopeDataset {
  if (byteOffset < 0 || byteLength < DDEAENV1_HEADER_BYTES || byteOffset + byteLength > buffer.byteLength) {
    throw new Error(`envelope.truncated_header: DDEAENV1 buffer smaller than ${DDEAENV1_HEADER_BYTES} bytes`);
  }

  const dv = new DataView(buffer, byteOffset, byteLength);
  const bytes = new Uint8Array(buffer, byteOffset, byteLength);

  let magic = '';
  for (let i = 0; i < 8; i += 1) {
    magic += String.fromCharCode(bytes[i]);
  }
  if (magic !== DDEAENV1_MAGIC) {
    throw new Error(`envelope.invalid_magic: expected "${DDEAENV1_MAGIC}", got "${magic}"`);
  }

  const version = dv.getUint32(8, true);
  if (version !== DDEAENV1_VERSION) {
    throw new Error(`envelope.unsupported_version: unsupported DDEAENV1 version ${version}`);
  }

  const signalCount = dv.getUint32(12, true);
  const viewStart = dv.getFloat64(16, true);
  const viewEnd = dv.getFloat64(24, true);
  const verifiedPrefixD = readUint64AsNumber(dv, 32);
  const lastCommitS = readUint64AsNumber(dv, 40);
  const flags = dv.getUint32(48, true);
  const totalBuckets = dv.getUint32(52, true);
  const totalJumpMarkers = dv.getUint32(56, true);

  const sigTableOffset = DDEAENV1_HEADER_BYTES;
  const bucketsOffset = sigTableOffset + signalCount * DDEAENV1_SIGNAL_ENTRY_BYTES;
  const jumpsOffset = bucketsOffset + totalBuckets * DDEAENV1_BUCKET_BYTES;
  const requiredBytes = jumpsOffset + totalJumpMarkers * DDEAENV1_JUMP_BYTES;

  if (byteLength < requiredBytes) {
    throw new Error(
      `envelope.truncated_payload: expected ${requiredBytes} bytes, got ${byteLength}`,
    );
  }

  const signals: EnvelopeSignalTrace[] = [];
  for (let i = 0; i < signalCount; i += 1) {
    const entryOff = sigTableOffset + i * DDEAENV1_SIGNAL_ENTRY_BYTES;
    const id = decodeFixedCStr(bytes, entryOff, 64);
    const unit = decodeFixedCStr(bytes, entryOff + 64, 16);
    const kindCode = bytes[entryOff + 80];
    const quantityCode = bytes[entryOff + 81];

    if (kindCode >= KIND_TABLE.length || quantityCode >= QUANTITY_TABLE.length) {
      throw new Error(
        `envelope.invalid_descriptor: invalid kind=${kindCode} or quantity=${quantityCode} for "${id}"`,
      );
    }

    const bucketOffset = dv.getUint32(entryOff + 84, true);
    const bucketCount = dv.getUint32(entryOff + 88, true);
    const jumpOffset = dv.getUint32(entryOff + 92, true);
    const jumpCount = dv.getUint32(entryOff + 96, true);

    if (bucketOffset + bucketCount > totalBuckets || jumpOffset + jumpCount > totalJumpMarkers) {
      throw new Error(`envelope.invalid_slice: signal "${id}" slice exceeds DDEAENV1 bounds`);
    }

    const absBucketByteOff = byteOffset + bucketsOffset + bucketOffset * DDEAENV1_BUCKET_BYTES;
    const absJumpByteOff = byteOffset + jumpsOffset + jumpOffset * DDEAENV1_JUMP_BYTES;

    signals.push({
      descriptor: {
        id,
        name: id,
        kind: KIND_TABLE[kindCode],
        quantity: QUANTITY_TABLE[quantityCode],
        unit,
      },
      bucketCount,
      bucketFloats: makeFloat64View(buffer, absBucketByteOff, bucketCount * DDEAENV1_BUCKET_FLOATS),
      jumpCount,
      jumpFloats: makeFloat64View(buffer, absJumpByteOff, jumpCount * DDEAENV1_JUMP_FLOATS),
      visible: true,
    });
  }

  return {
    viewStart,
    viewEnd,
    verifiedPrefixD,
    lastCommitS,
    isComplete: (flags & DDEAENV1_FLAG_COMPLETE) !== 0,
    hasGap: (flags & DDEAENV1_FLAG_HAS_GAP) !== 0,
    hasPartialTail: (flags & DDEAENV1_FLAG_HAS_PARTIAL_TAIL) !== 0,
    signals,
  };
}

export function getEnvelopeBucket(signal: EnvelopeSignalTrace, index: number): EnvelopeBucket {
  const base = index * DDEAENV1_BUCKET_FLOATS;
  const f = signal.bucketFloats;
  return {
    tStart: f[base],
    tEnd: f[base + 1],
    vMin: f[base + 2],
    vMax: f[base + 3],
    vEntry: f[base + 4],
    vExit: f[base + 5],
  };
}

export function getEnvelopeJumpMarker(signal: EnvelopeSignalTrace, index: number): EnvelopeJumpMarker {
  const base = index * DDEAENV1_JUMP_FLOATS;
  const f = signal.jumpFloats;
  return {
    time: f[base],
    leftValue: f[base + 1],
    rightValue: f[base + 2],
  };
}

export function extractEnvelopeJumpSnapTargets(signal: EnvelopeSignalTrace): SnapEventLike[] {
  const out: SnapEventLike[] = [];
  for (let i = 0; i < signal.jumpCount; i += 1) {
    out.push({ time: signal.jumpFloats[i * DDEAENV1_JUMP_FLOATS] });
  }
  return out;
}

/**
 * Probes an EnvelopeSignalTrace at timestamp `t` for dual-cursor readout,
 * surfacing exact `(leftValue, rightValue)` jump markers and bucket `[vMin, vMax]` ranges.
 */
export function sampleEnvelopeAtTime(signal: EnvelopeSignalTrace, t: number): EnvelopeProbeResult {
  if (!Number.isFinite(t)) {
    return {
      inRange: false,
      time: t,
      vMin: null,
      vMax: null,
      vEntry: null,
      vExit: null,
      atDiscontinuity: false,
    };
  }

  // 1. Check exact jump markers via binary search first
  if (signal.jumpCount > 0) {
    const jf = signal.jumpFloats;
    const tol = 1e-15 * Math.max(1, Math.abs(t));
    let lo = 0;
    let hi = signal.jumpCount;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (jf[mid * DDEAENV1_JUMP_FLOATS] < t - tol) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    if (lo < signal.jumpCount) {
      const jBase = lo * DDEAENV1_JUMP_FLOATS;
      const jt = jf[jBase];
      if (Math.abs(jt - t) <= tol) {
        const leftValue = jf[jBase + 1];
        const rightValue = jf[jBase + 2];
        return {
          inRange: true,
          time: jt,
          vMin: Math.min(leftValue, rightValue),
          vMax: Math.max(leftValue, rightValue),
          vEntry: leftValue,
          vExit: rightValue,
          atDiscontinuity: true,
          leftValue,
          rightValue,
        };
      }
    }
  }

  const n = signal.bucketCount;
  if (n === 0) {
    return {
      inRange: false,
      time: t,
      vMin: null,
      vMax: null,
      vEntry: null,
      vExit: null,
      atDiscontinuity: false,
    };
  }

  const bf = signal.bucketFloats;
  const firstStart = bf[0];
  const lastEnd = bf[(n - 1) * DDEAENV1_BUCKET_FLOATS + 1];
  if (t < firstStart || t > lastEnd) {
    return {
      inRange: false,
      time: t,
      vMin: null,
      vMax: null,
      vEntry: null,
      vExit: null,
      atDiscontinuity: false,
    };
  }

  // Binary search last bucket with tStart <= t
  let lo = 0;
  let hi = n;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (bf[mid * DDEAENV1_BUCKET_FLOATS] <= t) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  const idx = Math.max(0, lo - 1);
  const bBase = idx * DDEAENV1_BUCKET_FLOATS;
  const bStart = bf[bBase];
  const bEnd = bf[bBase + 1];
  const bMin = bf[bBase + 2];
  const bMax = bf[bBase + 3];
  const bEntry = bf[bBase + 4];
  const bExit = bf[bBase + 5];

  if (t >= bStart && t <= bEnd) {
    return {
      inRange: true,
      time: t,
      vMin: bMin,
      vMax: bMax,
      vEntry: bEntry,
      vExit: bExit,
      atDiscontinuity: false,
    };
  }

  // Strictly between bucket idx.tEnd and bucket (idx + 1).tStart
  if (idx + 1 < n) {
    const nBase = (idx + 1) * DDEAENV1_BUCKET_FLOATS;
    const nextStart = bf[nBase];
    const nextEntry = bf[nBase + 4];
    const isStep = signal.descriptor.kind === 'discrete' || signal.descriptor.kind === 'register';
    let val = bExit;
    if (!isStep && nextStart > bEnd) {
      const alpha = (t - bEnd) / (nextStart - bEnd);
      val = bExit + alpha * (nextEntry - bExit);
    }
    return {
      inRange: true,
      time: t,
      vMin: val,
      vMax: val,
      vEntry: val,
      vExit: val,
      atDiscontinuity: false,
    };
  }

  return {
    inRange: true,
    time: t,
    vMin: bMin,
    vMax: bMax,
    vEntry: bEntry,
    vExit: bExit,
    atDiscontinuity: false,
  };
}
