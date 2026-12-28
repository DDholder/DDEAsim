import type { ComponentDecl } from '@ddea/canvas';

type Draft = Record<string, string>;
export const modeOptions = {
  domain: { continuous: '连续模型，按任务周期离散化', discrete: '已离散模型' },
  realization: { sampled: '逐拍积分与限幅', c3: 'C3 离散控制器' },
  method: { zoh: 'ZOH（零阶保持）', tustin: 'Tustin（双线性变换）' },
};

export function controlModelDraft(part: ComponentDecl): Draft {
  const controller = part.type === 'PI' || part.type === 'PID';
  if (!controller && !['StateSpace', 'TransferFn', 'TransferFunction'].includes(part.type)) return {};
  const draft: Draft = {};
  if (controller) draft.realization = String(part.realization ?? 'sampled');
  else {
    draft.domain = String(part.domain ?? 'continuous');
    if (part.type === 'StateSpace') {
      for (const key of ['a', 'b', 'c']) draft[key] = JSON.stringify(part[key] ?? []);
      draft.d = String(part.d ?? 0);
    } else {
      for (const [key, alias] of [['numerator', 'num'], ['denominator', 'den']]) {
        const field = part[key] !== undefined ? key : alias;
        const values = part[field];
        draft[field] = Array.isArray(values) ? values.join(', ') : '';
      }
    }
    draft.initialState = part.initialState !== undefined ? JSON.stringify(part.initialState) : '';
  }
  const method = part.method as { kind?: string; prewarpRadS?: number } | undefined;
  draft.method = method?.kind ?? 'zoh';
  draft.prewarpRadS = String(method?.prewarpRadS ?? '');
  return draft;
}

export function modelFieldVisible(key: string, draft: Draft) {
  if (key === 'method' || key === 'prewarpRadS') {
    return (draft.domain === 'continuous' || draft.realization === 'c3') && (key !== 'prewarpRadS' || draft.method === 'tustin');
  }
  return true;
}

export function modelField(key: string, draft: Draft) {
  return key in modeOptions || key === 'initialState' || key === 'prewarpRadS' ||
    (draft.domain !== undefined && ['a', 'b', 'c'].includes(key));
}

type Parsed = { patch: Record<string, unknown>; error: null } | { error: string; field?: string };

export function parseControlModel(part: ComponentDecl, draft: Draft, numbers: Record<string, number | number[]>, period?: number): Parsed {
  const patch: Record<string, unknown> = {};
  if (draft.domain) {
    patch.domain = draft.domain;
    let n: number;
    if (part.type === 'StateSpace') {
      for (const key of ['a', 'b', 'c']) {
        try { patch[key] = JSON.parse(draft[key]); }
        catch { return { field: key, error: `请为 ${key} 输入有效的 JSON 数组。` }; }
      }
      const a = patch.a;
      const vector = (v: unknown, length: number) => Array.isArray(v) && v.length === length && v.every(Number.isFinite);
      if (!Array.isArray(a) || a.length > 32 || !a.every(row => vector(row, a.length))) {
        return { field: 'a', error: 'a 必须是至多 32 阶的有限数值方阵。' };
      }
      n = a.length;
      for (const key of ['b', 'c']) {
        if (!vector(patch[key], n)) return { field: key, error: `${key} 必须是长度为 ${n} 的有限数值向量。` };
      }
    } else {
      const den = numbers.denominator ?? numbers.den;
      const num = numbers.numerator ?? numbers.num;
      if (!Array.isArray(den) || !Array.isArray(num) || den.length > 33 || num.length > 33) {
        return { error: '请为分子与分母各填写 1 至 33 项系数。' };
      }
      n = den.length - 1;
    }
    if (draft.initialState.trim()) {
      try { patch.initialState = JSON.parse(draft.initialState); }
      catch { return { field: 'initialState', error: '请用 JSON 数组填写离散状态初值。' }; }
      const initial = patch.initialState;
      if (!Array.isArray(initial) || initial.length !== n || !initial.every(Number.isFinite)) {
        return { field: 'initialState', error: `离散状态初值须为包含 ${n} 个有限数值的向量。` };
      }
    } else patch.initialState = undefined;
  }
  if (draft.realization) {
    patch.realization = draft.realization === 'c3' ? 'c3' : undefined;
    if (draft.realization === 'c3') {
      const min = Number(numbers.min ?? numbers.lowerLimit), max = Number(numbers.max ?? numbers.upperLimit);
      const bias = Number(numbers.bias);
      if (!(0 <= min && min < max && max <= 1 && min <= bias && bias <= max)) {
        return { error: 'C3 的上下限须在 0 到 1 之间，偏置须在限幅范围内。' };
      }
      if ((numbers.initialIntegral ?? numbers.initial) || numbers.initialFilter) return { error: 'C3 的积分和滤波初值必须为零。' };
    }
  }
  if (draft.method) {
    if (!modelFieldVisible('method', draft)) patch.method = undefined;
    else if (draft.method === 'tustin' && draft.prewarpRadS.trim()) {
      const prewarpRadS = Number(draft.prewarpRadS);
      if (!Number.isFinite(prewarpRadS) || prewarpRadS <= 0 || (period && prewarpRadS >= Math.PI / period)) {
        return { field: 'prewarpRadS', error: '预畸变角频率须大于零且低于奈奎斯特角频率 π/Ts。' };
      }
      patch.method = { kind: 'tustin', prewarpRadS };
    } else patch.method = { kind: draft.method };
  }
  return { error: null, patch };
}
