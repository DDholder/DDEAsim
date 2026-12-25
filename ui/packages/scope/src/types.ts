export type SampleSide = 'continuous' | 'left' | 'right';

export type SignalQuantity =
  | 'voltage'
  | 'current'
  | 'dimensionless'
  | 'power'
  | 'energy'
  | 'frequency'
  | 'time'
  | 'logic'
  | 'register'
  | 'other';

export type SignalKind = 'analog' | 'discrete' | 'register';

export interface Timescale {
  timeUnit: string;
  tickSeconds: number;
  epochSeconds?: number;
}

export interface SignalDescriptor {
  id: string;
  name: string;
  quantity: SignalQuantity;
  unit: string;
  kind: SignalKind;
}

export interface WaveformSample {
  time: number;
  side: SampleSide;
  value: number;
}

export interface SignalSeries {
  descriptor: SignalDescriptor;
  samples: WaveformSample[];
  /** 共享缓冲仅提供可视窗口时，仍可按全程末样本汇总功率与能量。 */
  lastSample?: WaveformSample;
  color?: string;
  visible?: boolean;
  rawSampleCount?: number;
}

export interface EventKey {
  time: number;
  tick: number;
  microstep: number;
  priority: number;
  stableId: string;
  sequence: number;
}

export interface DiscreteEventRecord {
  key: EventKey;
  source?: string;
  registers?: Record<string, unknown>;
  stateChanges?: Record<string, unknown>;
}

/**
 * Event input accepted by cursor snapping utilities (supports canonical EventKey,
 * flat event objects, or C++-style snake_case time_s).
 */
export type SnapEventLike =
  | DiscreteEventRecord
  | {
      time?: number;
      time_s?: number;
      key?: {
        time?: number;
        time_s?: number;
      };
    };

export interface AnalyticalReference {
  curveType: string;
  windowStart: number;
  windowEnd: number;
  expectedMean: Record<string, number>;
  expectedRms: Record<string, number>;
  params?: Record<string, number>;
}

export interface WindowMetrics {
  sampleCount: number;
  mean: number;
  rms: number;
  min: number;
  max: number;
  startTime: number;
  endTime: number;
}

export interface WaveformDataset {
  schemaVersion: string;
  fixtureId: string;
  sourcePath?: string;
  timescale: Timescale;
  signals: SignalSeries[];
  events: DiscreteEventRecord[];
  analyticalReference?: AnalyticalReference;
  onlineMetrics?: Record<
    string,
    Omit<WindowMetrics, 'startTime' | 'endTime'> & { startTime?: number; endTime?: number }
  >;
}

export interface TraceVertex {
  time: number;
  value: number;
  side: SampleSide;
  px: number;
}

export interface JumpMarker {
  time: number;
  leftValue: number;
  rightValue: number;
  px: number;
}

export interface TraceBuildResult {
  vertices: TraceVertex[];
  jumpMarkers: JumpMarker[];
  decimated: boolean;
  rawVisibleCount: number;
  kind: SignalKind;
}

export interface SampleProbeResult {
  inRange: boolean;
  time: number;
  value: number | null;
  atDiscontinuity: boolean;
  leftValue?: number;
  rightValue?: number;
}

export interface EnvelopeBucket {
  tStart: number;
  tEnd: number;
  vMin: number;
  vMax: number;
  vEntry: number;
  vExit: number;
}

export interface EnvelopeJumpMarker {
  time: number;
  leftValue: number;
  rightValue: number;
}

export interface EnvelopeSignalTrace {
  descriptor: SignalDescriptor;
  bucketCount: number;
  /** Zero-copy Float64Array view: [tStart, tEnd, vMin, vMax, vEntry, vExit] * bucketCount */
  bucketFloats: Float64Array;
  jumpCount: number;
  /** Zero-copy Float64Array view: [time, leftValue, rightValue] * jumpCount */
  jumpFloats: Float64Array;
  color?: string;
  visible?: boolean;
}

export interface EnvelopeDataset {
  viewStart: number;
  viewEnd: number;
  verifiedPrefixD: number;
  lastCommitS: number;
  isComplete: boolean;
  hasGap: boolean;
  hasPartialTail: boolean;
  signals: EnvelopeSignalTrace[];
}

export interface EnvelopeProbeResult {
  inRange: boolean;
  time: number;
  vMin: number | null;
  vMax: number | null;
  vEntry: number | null;
  vExit: number | null;
  atDiscontinuity: boolean;
  leftValue?: number;
  rightValue?: number;
}

export interface ScopeRenderStats {
  fixtureId: string;
  signalCount: number;
  renderedVertexCount: number;
  rawSampleCount: number;
  sharedBufferReceived?: boolean;
  envelopeSignalCount?: number;
  envelopeBucketCount?: number;
}

export type AppMode = 'circuit' | 'control';

export type ScopeSelectionMode = 'pan' | 'window';

export interface TimeWindowRange {
  startTime: number;
  endTime: number;
}

export const OPEN_LOOP_REPLAY_LABEL = '开环重放（不向 L1 反馈）' as const;
