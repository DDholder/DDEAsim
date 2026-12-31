import type { ComponentDecl } from '@ddea/canvas';

type Point = NonNullable<ComponentDecl['temperatureCurve']>[number];
type Column = Exclude<keyof Point, 'temperatureC'>;
type Draft = Record<string, string>;
type Parsed = { error: string; field: string } | { error: null; patch: Pick<ComponentDecl, 'temperatureC' | 'temperatureCurve'> };

const mosfet: Column[] = ['onResistance', 'offConductance', 'forwardVoltage', 'bodyResistance'];
const deviceFields: Record<string, Column[]> = {
  MOSFET: mosfet, Mosfet: mosfet, Diode: ['forwardVoltage', 'onResistance', 'offConductance'],
  Switch: ['onResistance', 'offConductance'],
};
const legacyFields = {
  L: ['dcr'], C: ['esr', 'esl', 'leakageResistance'], Voltage: ['internalResistance'],
  IGBT: ['saturationVoltage', 'onResistance'],
} as const;

export function boundDevice(component: ComponentDecl): boolean {
  return Object.hasOwn(deviceFields, component.type) && component.model !== undefined;
}

/** 属性和差异预览展示已应用的 L1 配置。L2 卡的温度与它相互独立。 */
export function deviceModelLabel(component: ComponentDecl, wiringV2: boolean): string {
  const engineering = component.modelLevel === 'engineering';
  const fixed = engineering && component.temperatureC !== undefined ? ` · 固定 ${component.temperatureC} ℃` : '';
  if (component.type === 'IGBT') {
    const level = engineering ? '工程 IGBT' : '理想 IGBT';
    const reference = component.model ? ` · ${component.model} 仅校验引用` : '';
    return level + '（反向阻断）' + fixed + reference;
  }
  if (component.model !== undefined) return component.model;
  if (!wiringV2) return '—';
  return engineering ? '元件工程参数' + fixed : '理想模型';
}

export function engineeringFields(component: ComponentDecl, wiringV2: boolean): readonly string[] {
  if (Object.hasOwn(legacyFields, component.type)) return legacyFields[component.type as keyof typeof legacyFields];
  if (wiringV2 && Object.hasOwn(deviceFields, component.type) && !boundDevice(component)) {
    return deviceFields[component.type];
  }
  return [];
}

export function temperatureColumns(component: ComponentDecl, wiringV2: boolean): readonly Column[] {
  if (!wiringV2) return [];
  if (component.type === 'L' || component.type === 'IGBT') return legacyFields[component.type];
  return !boundDevice(component) && Object.hasOwn(deviceFields, component.type) ? deviceFields[component.type] : [];
}

// 草稿保留负号、未完成的指数等中间输入。不能把空项当成零。
export function decimal(text: string): number {
  const token = text.trim();
  return /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(token) ? Number(token) : NaN;
}

export function temperatureDraft(component: ComponentDecl, columns: readonly Column[]) {
  const curve = component.temperatureCurve;
  if (!curve) return '';
  if (!Array.isArray(curve) || curve.some(p => !p || typeof p !== 'object' ||
    Object.keys(p).some(k => k !== 'temperatureC' && !columns.some(c => c === k)))) {
    return JSON.stringify(curve);
  }
  return curve.map(p => [p.temperatureC, ...columns.map(k => p[k] ?? '-')]
    .join(', ').replace(/(, -)+$/, '')).join('\n');
}

function rows(text: string) {
  return text.replace(/\r\n?/g, '\n').split('\n').filter(line => line.trim())
    .map(line => line.split(/[,，\t]/).map(value => value.trim()));
}

export function sameTemperatureTable(before: string, after: string): boolean {
  const normalized = (text: string) => rows(text).map(row => {
    while (row.at(-1) === '-') row.pop();
    return row.map(v => v === '-' ? '-' : decimal(v));
  });
  return JSON.stringify(normalized(before)) === JSON.stringify(normalized(after));
}

function validCoefficient(value: number) {
  return Number.isFinite(value) && (value === 0 || (value > 0 && Number.isFinite(1 / value)));
}

export function parseTemperature(columns: readonly Column[], draft: Draft): Parsed {
  const temperature = draft.temperatureC?.trim() ?? '';
  const table = draft.temperatureCurve ?? '';
  if (!temperature && !table.trim()) return { error: null, patch: {} };
  if (!columns.length || draft.modelLevel !== 'engineering') {
    return { error: '当前元件不支持工程温度表。', field: 'temperatureCurve' };
  }
  const temperatureC = decimal(temperature);
  if (!Number.isFinite(temperatureC) || temperatureC < -273.15) {
    return { error: '请填写固定工作温度，不能低于 −273.15 ℃。', field: 'temperatureC' };
  }
  const fail = (error: string): Parsed => ({ error, field: 'temperatureCurve' });
  const lines = rows(table);
  if (lines.length < 2 || lines.length > 64) return fail('温度表须有 2～64 个温度点，与固定工作温度一起填写或清空。');
  const temperatureCurve: Point[] = [];
  for (const [i, [temperatureText, ...values]] of lines.entries()) {
    const row = '温度表第' + (i + 1) + '行';
    const t = decimal(temperatureText);
    if (!Number.isFinite(t) || t < -273.15 || (i > 0 && t <= temperatureCurve[i - 1].temperatureC)) {
      return fail(row + '温度须为不低于 −273.15 ℃ 的有限数值，按严格升序排列。');
    }
    if (values.length > columns.length) return fail(row + '的参数列过多。');
    const point: Point = { temperatureC: t };
    for (const [j, column] of columns.entries()) {
      const token = values[j] ?? '-';
      if (i > 0 && (token !== '-') !== Object.hasOwn(temperatureCurve[0], column)) {
        return fail(row + '的参数列须与首行一致。');
      }
      if (token === '-') continue;
      const value = decimal(token);
      if (!validCoefficient(value)) {
        return fail(row + '第' + (j + 2) + '列须填有限非负数，非零值的倒数须有限。不使用的列填 -。');
      }
      point[column] = value;
    }
    if (Object.keys(point).length === 1) return fail(row + '须至少填写一个参数。');
    temperatureCurve.push(point);
  }
  const low = temperatureCurve[0].temperatureC, high = temperatureCurve.at(-1)!.temperatureC;
  if (temperatureC < low || temperatureC > high) {
    return { error: '工作温度必须在 ' + low + '～' + high + ' ℃ 范围内，不做外推。', field: 'temperatureC' };
  }
  if (temperaturePreview(columns, temperatureCurve, temperatureC).some(({ value }) => !validCoefficient(value))) {
    return fail('当前工作温度下的插值结果超出数值范围。');
  }
  return { error: null, patch: { temperatureC, temperatureCurve } };
}

// 只预览表内列，保存时保留原表和工程常量。
export function temperaturePreview(columns: readonly Column[], curve: Point[], temperature: number) {
  const i = curve.findIndex(p => p.temperatureC >= temperature);
  const right = curve[i], left = curve[Math.max(0, i - 1)];
  return columns.flatMap(column => {
    const a = left[column], b = right[column];
    if (a === undefined || b === undefined) return [];
    const value = right.temperatureC === temperature ? b :
      a + (b - a) * ((temperature - left.temperatureC) / (right.temperatureC - left.temperatureC));
    return [{ column, value }];
  });
}
