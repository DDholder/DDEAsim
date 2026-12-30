import {
  computeRulerDelta,
  createDefaultRulers,
  createNextRuler,
  resolveRulerPair,
  updateRulerPairSelection,
  type ScopeRuler,
  type ScopeRulerDelta,
  type ScopeRulerPair,
} from '@ddea/scope';

export interface ScopeRulerState {
  rulers: ScopeRuler[];
  activeRulerId: string | null;
  deltaPair: ScopeRulerPair | null;
  showRulerValues: boolean;
}

export function initRulerState(start: number, end: number, showRulerValues = true): ScopeRulerState {
  const rulers = createDefaultRulers(start, end);
  return {
    rulers,
    activeRulerId: rulers[0]?.id ?? null,
    deltaPair: resolveRulerPair(rulers),
    showRulerValues,
  };
}

export function addRulerToState(
  state: ScopeRulerState,
  viewStart: number,
  viewEnd: number,
  explicitTime?: number,
): ScopeRulerState {
  const next = createNextRuler(state.rulers, viewStart, viewEnd, explicitTime);
  const rulers = [...state.rulers, next];
  const deltaPair = resolveRulerPair(rulers, state.deltaPair);
  return {
    ...state,
    rulers,
    activeRulerId: next.id,
    deltaPair,
  };
}

export function removeRulerFromState(state: ScopeRulerState, rulerId: string): ScopeRulerState {
  const rulers = state.rulers.filter((r) => r.id !== rulerId);
  const activeRulerId =
    state.activeRulerId === rulerId
      ? (rulers[0]?.id ?? null)
      : state.activeRulerId && rulers.some((r) => r.id === state.activeRulerId)
        ? state.activeRulerId
        : (rulers[0]?.id ?? null);
  return {
    ...state,
    rulers,
    activeRulerId,
    deltaPair: resolveRulerPair(rulers, state.deltaPair),
  };
}

export function moveRulerInState(
  state: ScopeRulerState,
  rulerId: string,
  time: number,
): ScopeRulerState {
  if (!Number.isFinite(time)) return state;
  const idx = state.rulers.findIndex((r) => r.id === rulerId);
  if (idx < 0) {
    const created = createNextRuler(state.rulers, time, time + 1e-3, time);
    const rulers = [...state.rulers, created];
    return {
      ...state,
      rulers,
      activeRulerId: created.id,
      deltaPair: resolveRulerPair(rulers, state.deltaPair),
    };
  }
  const rulers = state.rulers.map((r, i) => (i === idx ? { ...r, time } : r));
  return {
    ...state,
    rulers,
    activeRulerId: rulerId,
  };
}

export function selectRulerInState(state: ScopeRulerState, rulerId: string): ScopeRulerState {
  if (!state.rulers.some((r) => r.id === rulerId)) return state;
  return { ...state, activeRulerId: rulerId };
}

export function cycleActiveRulerInState(
  state: ScopeRulerState,
  viewStart: number,
  viewEnd: number,
): ScopeRulerState {
  if (state.rulers.length === 0) {
    return addRulerToState(state, viewStart, viewEnd);
  }
  const idx = state.rulers.findIndex((r) => r.id === state.activeRulerId);
  const next = state.rulers[(idx + 1) % state.rulers.length];
  return { ...state, activeRulerId: next.id };
}

export function setDeltaPairSlotInState(
  state: ScopeRulerState,
  slot: 'from' | 'to',
  rulerId: string,
): ScopeRulerState {
  return {
    ...state,
    deltaPair: updateRulerPairSelection(state.rulers, state.deltaPair, slot, rulerId),
  };
}

export function swapDeltaPairInState(state: ScopeRulerState): ScopeRulerState {
  const pair = resolveRulerPair(state.rulers, state.deltaPair);
  if (!pair) return state;
  return { ...state, deltaPair: [pair[1], pair[0]] };
}

export function toggleRulerValuesInState(state: ScopeRulerState): ScopeRulerState {
  return { ...state, showRulerValues: !state.showRulerValues };
}

export function getRulerDeltaInfo(state: ScopeRulerState): ScopeRulerDelta | null {
  return computeRulerDelta(state.rulers, state.deltaPair);
}
