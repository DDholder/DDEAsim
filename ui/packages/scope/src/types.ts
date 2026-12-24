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
  color?: string;
  visible?: boolean;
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
  onlineMetrics?: Record<string, Omit<WindowMetrics, 'startTime' | 'endTime'> & { startTime?: number; endTime?: number }>;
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

export interface ScopeRenderStats {
  fixtureId: string;
  signalCount: number;
  renderedVertexCount: number;
  rawSampleCount: number;
}

export type AppMode = 'circuit' | 'control';
