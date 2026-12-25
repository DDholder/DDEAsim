import { createEmptyDocument, getComponentTypeDescriptor, resolveComponentPorts, validateControlDomain } from '@ddea/canvas';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ComponentLibrary, componentLabel, filterLibrary } from '../src/components/ComponentLibrary.js';

const sources = ['Constant', 'Step', 'Ramp', 'SineWave', 'PulseGenerator', 'TriangleWave', 'Sawtooth', 'Clock'];

function matches(kind: 'control' | 'circuit', term: string) {
  return filterLibrary(kind, term).flatMap(group => group.items.map(item => item.type));
}

describe('图形元件库', () => {
  it('按图种显示原有元件，并为每个图形提供有效的端口定义', () => {
    const original = {
      circuit: ['R', 'L', 'C', 'Voltage', 'Current', 'Switch', 'Diode', 'Ground', 'VCVS', 'VCCS', 'MeasurementProbe'],
      control: ['PI', 'PID', 'Gain', 'Sum', 'TransferFn', 'UnitDelay', 'Hold', 'BuckAveragePlant', 'CBlock'],
    };
    for (const kind of ['circuit', 'control'] as const) {
      const types = matches(kind, '');
      expect(types.slice(0, 10)).toEqual(['Scope', 'PWM', ...sources]);
      expect(types).toEqual(expect.arrayContaining(original[kind]));
      expect(new Set(types).size).toBe(types.length);
      const html = renderToStaticMarkup(<ComponentLibrary kind={kind} activeType={null} onSelect={vi.fn()} />);
      expect(html).toContain('data-testid="library-search"');
      for (const type of types) {
        const descriptor = getComponentTypeDescriptor(type);
        expect(descriptor?.ports.length).toBeGreaterThan(0);
        expect(descriptor?.domain === 'control').toBe(kind === 'control' || ['Scope', 'PWM', ...sources].includes(type));
        expect(html).toMatch(new RegExp(`data-testid="library-${type}"[^>]*draggable="true"[^>]*><svg`));
        expect(html).toContain(componentLabel(type));
      }
    }
  });

  it('可按分类、中文名、别名或不区分大小写的类型搜索', () => {
    expect(matches('control', '信号源')).toEqual(sources);
    expect(matches('control', '  正弦  ')).toEqual(['SineWave']);
    expect(matches('control', 'SINEwave')).toEqual(['SineWave']);
    expect(matches('control', '方波')).toEqual(['PulseGenerator']);
    expect(matches('control', 'ZOH')).toEqual(['Hold']);
    expect(matches('circuit', '三角波')).toEqual(['TriangleWave']);
    expect(matches('control', '示波器')).toEqual(['Scope']);
    expect(matches('circuit', '开关频率')).toEqual(['PWM']);
    expect(matches('circuit', '场效应管')).toEqual(['MOSFET']);
    expect(matches('circuit', '电压表')).toEqual(['MeasurementProbe']);
    expect(matches('control', '电压表')).toEqual([]);
    expect(componentLabel('SineWave')).toBe('正弦波');
    expect(componentLabel('ZOH')).toBe('零阶保持');
  });

  it('电压表提示接线方向与测量限制', () => {
    const html = renderToStaticMarkup(<ComponentLibrary kind="circuit" activeType="MeasurementProbe" onSelect={vi.fn()} />);
    expect(html).toMatch(/data-testid="library-MeasurementProbe"[^>]*title="将正负端接到被测节点，右侧输出接示波器。可测范围取决于仿真记录。"/);
  });

  it('选中状态与只读限制由工作台传入', () => {
    const html = renderToStaticMarkup(<ComponentLibrary kind="control" activeType="SineWave" disabled onSelect={vi.fn()} />);
    expect(html).toMatch(/data-testid="library-SineWave"[^>]*aria-pressed="true"/);
    expect(html.match(/aria-pressed="true"/g)).toHaveLength(1);
    expect(html).not.toContain('draggable="true"');
    expect(html.match(/<button[^>]*disabled/g)).toHaveLength(matches('control', '').length);
  });
});

describe('控制信号源端口', () => {
  it.each(sources)('%s 只有一个无量纲数值输出，可直接连接增益块', type => {
    const source = { type, id: 'source' };
    expect(resolveComponentPorts(source, 'fast')).toMatchObject([{
      side: 'right',
      port: { portId: 'out', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', clockId: 'fast', directInputs: [] },
    }]);
    const validation = validateControlDomain({
      ...createEmptyDocument('control', 'signals'),
      components: [source, { type: 'Gain', id: 'gain', gain: 2 }],
      connections: [{ id: 'wire', from: { instanceId: 'source', portId: 'out' }, to: { instanceId: 'gain', portId: 'in' } }],
    });
    expect(validation.diagnostics).toEqual([]);
  });

  it('仿真时间与触发时钟使用不同的名称和端口', () => {
    expect(componentLabel('Clock')).toBe('仿真时间');
    expect(componentLabel('ClockSource')).toBe('触发时钟');
    expect(resolveComponentPorts({ type: 'ClockSource', id: 'trigger' })).toMatchObject([
      { port: { portId: 'trig', kind: 'trigger', dtype: 'uint8_t' } },
    ]);
  });
});
