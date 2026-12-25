/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  createAddComponentCommand, createRemoveConnectionCommand, ensureDocumentView, planCanvasConnection,
  type CanvasCommand, type SchematicDocument,
} from '@ddea/canvas';
import circuit from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { bindTerminals, projectTerminals } from '../src/terminalLinks.js';
import { instrumentCommand, instrumentDiagram } from '../src/measurements.js';
import { projectDrive } from '../src/buckDrive.js';
import { buckBranchIssue } from '../src/runPreflight.js';

const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
const fixture = (): SchematicDocument => ensureDocumentView(JSON.parse(circuit));

describe('原生网表端子适配', () => {
  it.each([false, true])('按物理端口接入电流源，保留接点并由执行目标判断是否可运行。反向 %s', reverse => {
    let doc = fixture();
    const edit = (command: CanvasCommand) => { doc = instrumentCommand(doc, command).apply(doc); };
    edit(createAddComponentCommand({ id: 'I', type: 'Current', value: 2 }));
    edit(createAddComponentCommand({ id: 'G', type: 'Ground' }));
    for (const port of ['p', 'n']) {
      const a = pin('I', port), b = port === 'p' ? pin('C1', 'p') : pin('G', 'gnd');
      const diagram = projectDrive(instrumentDiagram(doc));
      const plan = planCanvasConnection(diagram, reverse ? { from: a, to: b } : { from: b, to: a },
        !reverse && port === 'p' ? { x: 60, y: 110 } : undefined);
      if (!('command' in plan)) throw new Error('未能生成接线命令');
      edit(plan.command);
    }
    expect(doc.components!.find(c => c.id === 'I')).toMatchObject({ p: 'out', n: '0' });
    expect(buckBranchIssue(doc)).toMatchObject({ componentId: 'I' });
    const saved = JSON.parse(JSON.stringify(doc));
    const upper = saved.view.terminalLinks[0].id;
    const diagram = projectTerminals(saved);
    expect(diagram.connections?.filter(w => w.to.instanceId === 'I')).toHaveLength(2);
    if (!reverse) expect(diagram.view?.wires[upper].tap).toEqual({ x: 60, y: 110 });
    // 编辑器快照可跨结构化克隆。还原时仅按端点及稳定边标识匹配，不按对象引用比较。
    expect(bindTerminals(saved, structuredClone(diagram))).toStrictEqual(saved);
    edit(createRemoveConnectionCommand(upper));
    const part = doc.components!.find(c => c.id === 'I');
    expect(part?.p).toBeUndefined();
    expect(part?.n).toBe('0');
  });

  it('未知器件、观察端和数值模块不能依靠伪造 p/n 声明写入原生支路', () => {
    for (const type of ['Unknown', 'MeasurementProbe', 'Constant']) {
      const doc = fixture();
      doc.components!.push({ id: 'X', type, ports: [{
        portId: 'p', kind: 'physical', direction: 'inout', name: '端口', dtype: 'double', width: 1, unit: 'V', clockId: 'continuous',
      }] });
      const wire = { id: 'test', from: pin('C1', 'p'), to: pin('X', 'p') };
      const before = structuredClone(doc);
      expect(() => bindTerminals(doc, { ...doc, connections: [...doc.connections!, wire] })).toThrow('电气端口定义');
      expect(doc).toStrictEqual(before);
      doc.components!.at(-1)!.p = 'out';
      doc.view!.terminalLinks = [wire];
      expect(projectTerminals(doc)).toBe(doc);
    }
  });

  it('拒绝视图伪造同名边、跨网引用和重复记录，不能误删原有端子', () => {
    const doc = fixture();
    doc.connections![0].id = 'kept';
    const link = { id: 'valid', from: pin('C1', 'p'), to: pin('load', 'p') };
    doc.view!.terminalLinks = [{ ...link, id: 'kept' }, { ...link, id: 'short', from: pin('Vin', 'p') }, link, link];
    const projected = projectTerminals(doc);
    expect(projected.connections).toEqual([...doc.connections!, link]);
    const result = bindTerminals(doc, structuredClone(projected));
    expect(result.view?.terminalLinks).toEqual([link]);
    expect(result.components).toStrictEqual(doc.components);
    expect(result.connections).toStrictEqual(doc.connections);
  });

  it('拆分别名不能绕过仍接在两侧的电阻，也不放行无关的跨网连接', () => {
    const doc = fixture();
    doc.components!.find(c => c.id === 'Q1')!.p = 'split';
    doc.components!.push({ id: 'series', type: 'R', p: 'in', n: 'split', value: 10 });
    doc.view!.splitNodes = { split: 'in' };
    const join = { from: pin('Q1', 'p'), to: pin('Vin', 'p') };
    expect(planCanvasConnection(doc, join)).toHaveProperty('error');
    expect(planCanvasConnection(doc, { ...join, from: pin('load', 'p') })).toHaveProperty('error');
    doc.components!.pop();
    const repair = planCanvasConnection(doc, join);
    if (!('command' in repair)) throw new Error('未能恢复原网');
    const result = bindTerminals(doc, repair.command.apply(doc));
    expect(result.components?.find(c => c.id === 'Q1')?.p).toBe('in');
    expect(result.view?.splitNodes).toBeUndefined();
  });
});
