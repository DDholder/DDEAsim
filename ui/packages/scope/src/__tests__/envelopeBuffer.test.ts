import { describe, expect, it } from 'vitest';
import {
  DDEAENV1_BUCKET_BYTES,
  DDEAENV1_FLAG_COMPLETE,
  DDEAENV1_FLAG_HAS_GAP,
  DDEAENV1_FLAG_HAS_PARTIAL_TAIL,
  DDEAENV1_HEADER_BYTES,
  DDEAENV1_JUMP_BYTES,
  DDEAENV1_MAGIC,
  DDEAENV1_SIGNAL_ENTRY_BYTES,
  DDEAENV1_VERSION,
  extractEnvelopeJumpSnapTargets,
  getEnvelopeBucket,
  getEnvelopeJumpMarker,
  parseEnvelopeBuffer,
  sampleEnvelopeAtTime,
} from '../envelopeBuffer.js';

interface RawSignalInput {
  id: string;
  unit: string;
  kindCode: number;
  quantityCode: number;
  buckets: Array<[number, number, number, number, number, number]>;
  jumps: Array<[number, number, number]>;
}

function writeFixedAscii(bytes: Uint8Array, offset: number, maxLen: number, text: string): void {
  const encoded = new TextEncoder().encode(text);
  const n = Math.min(maxLen - 1, encoded.length);
  bytes.set(encoded.subarray(0, n), offset);
}

function buildEnvelopeBuffer(opts: {
  viewStart: number;
  viewEnd: number;
  verifiedPrefixD: number;
  lastCommitS: number;
  flags: number;
  signals: RawSignalInput[];
}): ArrayBuffer {
  let totalBuckets = 0;
  let totalJumps = 0;
  for (const s of opts.signals) {
    totalBuckets += s.buckets.length;
    totalJumps += s.jumps.length;
  }

  const sigTableOff = DDEAENV1_HEADER_BYTES;
  const bucketsOff = sigTableOff + opts.signals.length * DDEAENV1_SIGNAL_ENTRY_BYTES;
  const jumpsOff = bucketsOff + totalBuckets * DDEAENV1_BUCKET_BYTES;
  const totalBytes = jumpsOff + totalJumps * DDEAENV1_JUMP_BYTES;

  const buf = new ArrayBuffer(totalBytes);
  const dv = new DataView(buf);
  const bytes = new Uint8Array(buf);

  for (let i = 0; i < DDEAENV1_MAGIC.length; i += 1) {
    bytes[i] = DDEAENV1_MAGIC.charCodeAt(i);
  }
  dv.setUint32(8, DDEAENV1_VERSION, true);
  dv.setUint32(12, opts.signals.length, true);
  dv.setFloat64(16, opts.viewStart, true);
  dv.setFloat64(24, opts.viewEnd, true);
  dv.setUint32(32, opts.verifiedPrefixD >>> 0, true);
  dv.setUint32(36, Math.floor(opts.verifiedPrefixD / 4294967296) >>> 0, true);
  dv.setUint32(40, opts.lastCommitS >>> 0, true);
  dv.setUint32(44, Math.floor(opts.lastCommitS / 4294967296) >>> 0, true);
  dv.setUint32(48, opts.flags, true);
  dv.setUint32(52, totalBuckets, true);
  dv.setUint32(56, totalJumps, true);

  let curBucket = 0;
  let curJump = 0;
  for (let i = 0; i < opts.signals.length; i += 1) {
    const sig = opts.signals[i];
    const entryOff = sigTableOff + i * DDEAENV1_SIGNAL_ENTRY_BYTES;
    writeFixedAscii(bytes, entryOff, 64, sig.id);
    writeFixedAscii(bytes, entryOff + 64, 16, sig.unit);
    bytes[entryOff + 80] = sig.kindCode;
    bytes[entryOff + 81] = sig.quantityCode;
    dv.setUint32(entryOff + 84, curBucket, true);
    dv.setUint32(entryOff + 88, sig.buckets.length, true);
    dv.setUint32(entryOff + 92, curJump, true);
    dv.setUint32(entryOff + 96, sig.jumps.length, true);

    for (let b = 0; b < sig.buckets.length; b += 1) {
      const bOff = bucketsOff + (curBucket + b) * DDEAENV1_BUCKET_BYTES;
      for (let f = 0; f < 6; f += 1) {
        dv.setFloat64(bOff + f * 8, sig.buckets[b][f], true);
      }
    }
    for (let j = 0; j < sig.jumps.length; j += 1) {
      const jOff = jumpsOff + (curJump + j) * DDEAENV1_JUMP_BYTES;
      for (let f = 0; f < 3; f += 1) {
        dv.setFloat64(jOff + f * 8, sig.jumps[j][f], true);
      }
    }

    curBucket += sig.buckets.length;
    curJump += sig.jumps.length;
  }

  return buf;
}

describe('parseEnvelopeBuffer (DDEAENV1 zero-copy)', () => {
  it('parses odd signal count=3 with 8-byte aligned zero-copy Float64Array views', () => {
    const buf = buildEnvelopeBuffer({
      viewStart: 0.0,
      viewEnd: 0.02,
      verifiedPrefixD: 100,
      lastCommitS: 105,
      flags: DDEAENV1_FLAG_HAS_GAP | DDEAENV1_FLAG_HAS_PARTIAL_TAIL,
      signals: [
        {
          id: 'v_sw',
          unit: 'V',
          kindCode: 0, // analog
          quantityCode: 0, // voltage
          buckets: [
            [0.0, 0.005, -2.5, 24.5, 0.0, 24.0],
            [0.01, 0.02, 11.8, 12.2, 12.0, 12.0],
          ],
          jumps: [[0.005, 24.0, 0.0]],
        },
        {
          id: 'i_l',
          unit: 'A',
          kindCode: 0,
          quantityCode: 1, // current
          buckets: [[0.0, 0.02, 1.5, 2.5, 1.8, 2.0]],
          jumps: [],
        },
        {
          id: 'duty',
          unit: '1',
          kindCode: 2, // register
          quantityCode: 2, // dimensionless
          buckets: [
            [0.0, 0.005, 0.5, 0.5, 0.5, 0.5],
            [0.01, 0.02, 0.65, 0.65, 0.65, 0.65],
          ],
          jumps: [],
        },
      ],
    });

    const parsed = parseEnvelopeBuffer(buf);
    expect(parsed.viewStart).toBe(0.0);
    expect(parsed.viewEnd).toBe(0.02);
    expect(parsed.verifiedPrefixD).toBe(100);
    expect(parsed.lastCommitS).toBe(105);
    expect(parsed.isComplete).toBe(false);
    expect(parsed.hasGap).toBe(true);
    expect(parsed.hasPartialTail).toBe(true);
    expect(parsed.signals).toHaveLength(3);

    // Zero-copy & 8-byte alignment checks for Float64Array views
    for (const sig of parsed.signals) {
      if (sig.bucketCount > 0) {
        expect(sig.bucketFloats.buffer).toBe(buf);
        expect(sig.bucketFloats.byteOffset % 8).toBe(0);
      }
      if (sig.jumpCount > 0) {
        expect(sig.jumpFloats.buffer).toBe(buf);
        expect(sig.jumpFloats.byteOffset % 8).toBe(0);
      }
    }

    expect(getEnvelopeBucket(parsed.signals[0], 0)).toEqual({
      tStart: 0.0,
      tEnd: 0.005,
      vMin: -2.5,
      vMax: 24.5,
      vEntry: 0.0,
      vExit: 24.0,
    });
    expect(getEnvelopeJumpMarker(parsed.signals[0], 0)).toEqual({
      time: 0.005,
      leftValue: 24.0,
      rightValue: 0.0,
    });
    expect(extractEnvelopeJumpSnapTargets(parsed.signals[0])).toEqual([{ time: 0.005 }]);

    // Discontinuity probe at jump marker
    const jumpProbe = sampleEnvelopeAtTime(parsed.signals[0], 0.005);
    expect(jumpProbe).toMatchObject({
      inRange: true,
      time: 0.005,
      atDiscontinuity: true,
      leftValue: 24.0,
      rightValue: 0.0,
      vMin: 0.0,
      vMax: 24.0,
    });

    // Bucket range probe inside bucket 1
    const insideBucket = sampleEnvelopeAtTime(parsed.signals[0], 0.015);
    expect(insideBucket).toMatchObject({
      inRange: true,
      atDiscontinuity: false,
      vMin: 11.8,
      vMax: 12.2,
    });

    // Gap between buckets: analog interpolates linearly, register holds ZOH
    const analogMid = sampleEnvelopeAtTime(parsed.signals[0], 0.0075);
    expect(analogMid.inRange).toBe(true);
    expect(analogMid.vMin).toBeCloseTo(18.0, 10);

    const regMid = sampleEnvelopeAtTime(parsed.signals[2], 0.0075);
    expect(regMid.inRange).toBe(true);
    expect(regMid.vMin).toBe(0.5);

    // Out-of-range and NaN probes
    expect(sampleEnvelopeAtTime(parsed.signals[0], -0.001).inRange).toBe(false);
    expect(sampleEnvelopeAtTime(parsed.signals[0], 0.03).inRange).toBe(false);
    expect(sampleEnvelopeAtTime(parsed.signals[0], Number.NaN).inRange).toBe(false);
  });

  it('rejects bad magic, truncated headers/payloads, and invalid signal metadata', () => {
    const valid = buildEnvelopeBuffer({
      viewStart: 0.0,
      viewEnd: 1.0,
      verifiedPrefixD: 10,
      lastCommitS: 10,
      flags: DDEAENV1_FLAG_COMPLETE,
      signals: [
        {
          id: 'v_c',
          unit: 'V',
          kindCode: 0,
          quantityCode: 0,
          buckets: [[0.0, 1.0, 1.0, 2.0, 1.0, 2.0]],
          jumps: [],
        },
      ],
    });

    // Truncated header
    expect(() => parseEnvelopeBuffer(valid.slice(0, 32))).toThrow(/envelope\.truncated_header/);

    // Truncated payload
    expect(() => parseEnvelopeBuffer(valid.slice(0, valid.byteLength - 8))).toThrow(
      /envelope\.truncated_payload/,
    );

    // Bad magic
    const badMagic = valid.slice(0);
    new Uint8Array(badMagic)[0] = 'X'.charCodeAt(0);
    expect(() => parseEnvelopeBuffer(badMagic)).toThrow(/envelope\.invalid_magic/);

    // Unsupported version
    const badVer = valid.slice(0);
    new DataView(badVer).setUint32(8, 99, true);
    expect(() => parseEnvelopeBuffer(badVer)).toThrow(/envelope\.unsupported_version/);

    // Invalid kind code
    const badKind = valid.slice(0);
    new Uint8Array(badKind)[DDEAENV1_HEADER_BYTES + 80] = 7;
    expect(() => parseEnvelopeBuffer(badKind)).toThrow(/envelope\.invalid_descriptor/);
  });
});
