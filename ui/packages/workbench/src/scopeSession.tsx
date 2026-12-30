import React, { useEffect, useLayoutEffect, useMemo, useState } from 'react';
import { computeWindowMetrics, type DiscreteEventRecord, type EnvelopeDataset, type SignalDisplayMode,
  type VerticalRange, type WaveformDataset, type WindowMetrics } from '@ddea/scope';
import type { SchematicDocument } from '@ddea/canvas';
import type { RunLoadedMetadata, ScopeEnvelopeBufferMeta, WorkbenchBridge } from './bridge.js';
import { instrumentDiagram, scopeSignalIds, voltageProbeEnvelope } from './measurements.js';
import {
  addRulerToState,
  cycleActiveRulerInState,
  getRulerDeltaInfo,
  initRulerState,
  moveRulerInState,
  removeRulerFromState,
  selectRulerInState,
  setDeltaPairSlotInState,
  swapDeltaPairInState,
  toggleRulerValuesInState,
  type ScopeRulerState,
} from './scopeRulers.js';
import { localEnvelope } from './scopeWindow.js';
import { endpointId } from './signals.js';

type Bounds = { minTime: number; maxTime: number };
type Span = { start: number; end: number };
export type ScopeBaseline = { runId: string; metrics: Map<string, WindowMetrics>; units: Map<string, string> };
type View = {
  baseline?: ScopeBaseline | null;
  span?: Span;
  following: boolean;
  vertical: Map<string, VerticalRange>;
  hidden: string[];
  rulerState?: ScopeRulerState;
  mode: SignalDisplayMode;
  details?: boolean;
  event?: DiscreteEventRecord;
  page?: number;
};

export function scopeSpan(bounds: Bounds, span: Span | undefined, following: boolean): Span {
  const { minTime, maxTime } = bounds;
  if (!span || span.end - span.start >= maxTime - minTime) return { start: minTime, end: maxTime };
  const width = span.end - span.start;
  const end = following ? maxTime : Math.max(minTime + width, Math.min(span.end, maxTime));
  return { start: end - width, end };
}

export function useSignalMetrics(dataset: WaveformDataset | null, bounds: Bounds, cursor1: number | null,
  cursor2: number | null, runMeta: RunLoadedMetadata | null, circuit: boolean) {
  const statWindow = useMemo(() => {
    if (!dataset) return { startTime: 0, endTime: 1e-3 };
    if (cursor1 !== null && cursor2 !== null && Math.abs(cursor2 - cursor1) > 1e-15) {
      const s = Math.max(bounds.minTime, Math.min(cursor1, cursor2));
      const e = Math.min(bounds.maxTime, Math.max(cursor1, cursor2));
      if (e > s) return { startTime: s, endTime: e };
    }
    return { startTime: bounds.minTime, endTime: bounds.maxTime };
  }, [dataset, bounds, cursor1, cursor2]);

  const signalMetrics = useMemo(() => {
    const map = new Map<string, WindowMetrics>();
    if (!dataset) return map;
    for (const sig of dataset.signals) {
      if (sig.samples.length >= 2) {
        const sigMin = sig.samples[0].time;
        const sigMax = sig.samples[sig.samples.length - 1].time;
        const s = Math.max(sigMin, statWindow.startTime);
        const e = Math.min(sigMax, statWindow.endTime);
        if (e > s) {
          try {
            map.set(
              sig.descriptor.id,
              computeWindowMetrics(sig.samples, s, e, sig.descriptor.kind),
            );
          } catch {
            // 不完整的采样区间没有有效统计值。
          }
        }
      } else if (runMeta?.metrics?.signals?.[sig.descriptor.id] &&
                 (!circuit || (statWindow.startTime === bounds.minTime && statWindow.endTime === bounds.maxTime))) {
        const rm = runMeta.metrics.signals[sig.descriptor.id];
        map.set(sig.descriptor.id, {
          sampleCount: rm.sampleCount ?? sig.rawSampleCount ?? 0,
          mean: rm.mean,
          rms: rm.rms,
          min: rm.min,
          max: rm.max,
          startTime: statWindow.startTime,
          endTime: statWindow.endTime,
        });
      }
    }
    return map;
  }, [dataset, statWindow, runMeta, circuit, bounds]);
  return signalMetrics;
}

export function scopeChannels(model: SchematicDocument, id: string) {
  const diagram = instrumentDiagram(model);
  if (!diagram.components?.some(c => c.id === id && c.type === 'Scope')) {
    throw new Error('这台示波器未参与上次采样，请接线后重新运行。');
  }
  const ids = scopeSignalIds(model, id);
  const ports = (diagram.connections ?? []).filter(w => endpointId(w.to) === id)
    .map(w => Number(w.to.portId.slice(2))).sort((a, b) => a - b);
  const seen = new Set<string>();
  return ids.map((source, index) => {
    const port = ports[index];
    // 同一来源可接到多个独立输入端。复用样本，绘图键须区分这些端口。
    const key = seen.has(source) ? `${source} · 通道 ${port}` : source;
    seen.add(source);
    return { source, port, key };
  });
}

type FrameReceiver = (frame: EnvelopeDataset, meta: ScopeEnvelopeBufferMeta) => void;

export class ScopeSessions {
  views = new Map<string, View>();
  receivers = new Map<string, FrameReceiver>();
  sequence = 0;

  clear() {
    this.views.clear();
    this.receivers.clear();
  }
}

type SessionProps = {
  id: string;
  sessions: ScopeSessions;
  bridge: WorkbenchBridge | null;
  model: SchematicDocument;
  dataset: WaveformDataset | null;
  runMeta: RunLoadedMetadata | null;
  bounds: Bounds;
  selected: DiscreteEventRecord | null;
  page: number;
};

function useSession({ id, sessions, bridge, model, dataset, runMeta, bounds, selected, page }: SessionProps) {
  const [state, set] = useState<View>(() => sessions.views.get(id) ?? {
    following: true, vertical: new Map(), hidden: [], mode: 'stacked',
  });
  useLayoutEffect(() => { sessions.views.set(id, state); }, [id, sessions, state]);
  const update = (patch: Partial<View>) => set(prev => ({ ...prev, ...patch }));
  const { start: viewStart, end: viewEnd } = scopeSpan(bounds, state.span, state.following);
  const [width, setWidth] = useState(960);
  const [packet, setPacket] = useState<{ runId: string; frame: EnvelopeDataset }>();
  const runId = runMeta?.runId;
  const envelope = runId && runId === packet?.runId ? packet.frame : undefined;
  const wiring = useMemo(() => {
    try { return { channels: scopeChannels(model, id) }; }
    catch (err) { return { channels: [], error: err instanceof Error ? err.message : String(err) }; }
  }, [model, id]);
  const channels = wiring.channels;
  const shared = runMeta?.envelopeMode === 'shared_buffer' && channels.length > 0 && !!dataset;
  useEffect(() => {
    if (!shared || !runId || !bridge) return;
    const seq = ++sessions.sequence;
    sessions.receivers.set(id, (frame, meta) => {
      if (meta.requestSeq === seq && meta.runId === runId) setPacket({ runId, frame });
    });
    const inputs = new Map(dataset?.signals.map(s => [s.descriptor.id, s]));
    const needed = channels.map(({ source }) => {
      const signal = inputs.get(source);
      return signal && 'voltageSource' in signal && typeof signal.voltageSource === 'string'
        ? signal.voltageSource : source;
    });
    bridge.requestEnvelope(viewStart, viewEnd, width, id, seq, needed);
    return () => { sessions.receivers.delete(id); };
  }, [bridge, id, sessions, runId, shared, runMeta?.verifiedPrefixD, runMeta?.status, viewStart, viewEnd, width, channels, dataset]);
  useEffect(() => () => bridge?.releaseScopeBuffer(id), [id, bridge, runId]);

  const { scopeOrder, envelopeSignalById, labels, sources, scoped } = useMemo(() => {
    const raw = new Map(dataset?.signals.map(s => [s.descriptor.id, s]));
    const traces = new Map(envelope?.signals.map(s => [s.descriptor.id, s]));
    const labels = new Map<string, number>();
    const sources = new Map<string, string>();
    const envelopeSignalById = new Map<string, EnvelopeDataset['signals'][number]>();
    const signals = channels.flatMap(({ source, key, port }) => {
      const sig = raw.get(source);
      if (!sig) return [];
      labels.set(key, port);
      sources.set(key, source);
      const descriptor = key === source ? sig.descriptor : { ...sig.descriptor, id: key };
      if (envelope) {
        const trace = traces.get(source) ?? voltageProbeEnvelope(sig, envelope.signals)
          ?? (sig.samples.length ? localEnvelope(sig) : undefined);
        if (trace) envelopeSignalById.set(key, { ...trace, descriptor });
      }
      return [{ ...sig, descriptor, visible: !state.hidden.includes(key) }];
    });
    const scopeOrder = { signals, envelope: envelope ? Array.from(envelopeSignalById.values()) : undefined };
    return { scopeOrder, envelopeSignalById, labels, sources, scoped: dataset && { ...dataset, signals } };
  }, [dataset, channels, envelope, state.hidden]);

  const rulerState = state.rulerState ?? initRulerState(viewStart, viewEnd);
  const deltaInfo = getRulerDeltaInfo(rulerState);
  const cursor1 = rulerState.rulers.find(r => r.id === 'c1')?.time ?? rulerState.rulers[0]?.time ?? null;
  const cursor2 = rulerState.rulers.find(r => r.id === 'c2')?.time ?? rulerState.rulers[1]?.time ?? null;
  const activeRuler = rulerState.rulers.find(r => r.id === rulerState.activeRulerId) ?? rulerState.rulers[0] ?? null;
  const activeCursor: 1 | 2 = activeRuler?.id === 'c2' ? 2 : 1;
  const signalMetrics = useSignalMetrics(
    scoped,
    bounds,
    deltaInfo?.from.time ?? null,
    deltaInfo?.to.time ?? null,
    runMeta,
    true,
  );
  const mutateRulers = (
    fn: (current: ScopeRulerState) => ScopeRulerState,
    extra?: Partial<View>,
  ) => {
    set(prev => ({
      ...prev,
      ...extra,
      rulerState: fn(prev.rulerState ?? initRulerState(viewStart, viewEnd)),
    }));
  };
  const setSelectedEvent = (event: DiscreteEventRecord) => update({ event });
  const handleResetView = () => update({ span: undefined, following: true, vertical: new Map() });
  const addRuler = () => mutateRulers(s => addRulerToState(s, viewStart, viewEnd), { details: true });
  const removeRuler = (rulerId: string) => mutateRulers(s => removeRulerFromState(s, rulerId));
  const moveRuler = (rulerId: string, time: number) => mutateRulers(s => moveRulerInState(s, rulerId, time));
  const selectRuler = (rulerId: string) => mutateRulers(s => selectRulerInState(s, rulerId));
  const changeDeltaSlot = (slot: 'from' | 'to', rulerId: string) =>
    mutateRulers(s => setDeltaPairSlotInState(s, slot, rulerId));
  const swapDeltaPair = () => mutateRulers(swapDeltaPairInState);
  const toggleRulerValues = () => mutateRulers(toggleRulerValuesInState);
  const setCursor1 = (time: number) => moveRuler('c1', time);
  const setCursor2 = (time: number) => moveRuler('c2', time);
  const handleSelectEventRow = (ev: DiscreteEventRecord) => {
    setSelectedEvent(ev);
    moveRuler(activeRuler?.id ?? 'c1', ev.key.time);
  };
  const handleToggleSignal = (key: string) => update({
    hidden: state.hidden.includes(key) ? state.hidden.filter(x => x !== key) : [...state.hidden, key],
  });
  const showSignals = (only?: string) => update({ hidden: only ? channels.map(c => c.key).filter(x => x !== only) : [] });
  const onViewChange = (start: number, end: number) =>
    set(prev => ({
      ...prev,
      span: { start, end },
      following: false,
      rulerState: prev.rulerState ?? initRulerState(viewStart, viewEnd),
    }));
  const follow = () => update({ following: true });
  const setScopeDetails = (details: boolean) => update({ details });
  const setEventPage = (page: number) => update({ page });
  const toggleCursor = () => mutateRulers(s => cycleActiveRulerInState(s, viewStart, viewEnd));
  const toggleDisplay = () => update({ mode: state.mode === 'stacked' ? 'overlay' : 'stacked' });
  const onVerticalChange = (vertical: View['vertical']) => update({ vertical });
  const selectedEvent = state.event && dataset?.events.includes(state.event) ? state.event : selected;
  const eventPage = state.page !== undefined && state.page * 100 < (dataset?.events.length ?? 0) ? state.page : page;
  return {
    baseline: state.baseline ?? null, setBaseline: (baseline: ScopeBaseline | null) => update({ baseline }),
    id, labels, sources, channels, error: wiring.error, scopeOrder, envelopeSignalById, signalMetrics,
    handleSelectEventRow, handleToggleSignal, showSignals, onViewChange, viewStart, viewEnd, handleResetView,
    handlePlotWidthChange: setWidth, cursor1, cursor2, deltaT: deltaInfo?.deltaT ?? null, setCursor1, setCursor2, activeCursor,
    rulers: rulerState.rulers, activeRulerId: activeRuler?.id ?? null, activeRulerLabel: activeRuler?.label ?? '无',
    activeRulerColor: activeRuler?.color, deltaPair: rulerState.deltaPair, deltaInfo,
    showRulerValues: rulerState.showRulerValues, addRuler, removeRuler, moveRuler, selectRuler,
    changeDeltaSlot, swapDeltaPair, toggleRulerValues,
    eventPage, setEventPage, selectedEvent, setSelectedEvent, scopeDetails: state.details ?? runMeta?.status === 'paused',
    setScopeDetails, displayMode: state.mode, verticalRanges: state.vertical, onVerticalChange, following: state.following,
    follow, toggleCursor, toggleDisplay,
  };
}

export type ScopePanel = ReturnType<typeof useSession>;

export function ScopeSession(props: SessionProps & { children: (view: ScopePanel) => React.ReactNode }) {
  return <>{props.children(useSession(props))}</>;
}
