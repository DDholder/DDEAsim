/// <reference types="vite/client" />
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { createEmptyDocument, validateSchematic, type SchematicDocument } from '@ddea/canvas';
import { circuitTarget } from '../src/circuitExperiment.js';
import pi from '../../../../tests/control/unified/continuous/pi.ddea?raw';
import control from '../../../../tests/control/unified/joint/controller.ddea?raw';
import { CircuitSimulation, circuitSettingsIssue } from '../src/components/CircuitSimulation.js';
import { defaultRun } from '../src/components/SimulationSettings.js';
import { createBlankWorkspace } from '../src/workbenchState.js';
import {
  addJointInstance, addJointRoot, bindJointPort, connectJointEnds, couplingOf, jointDiagram, readJointInterface,
  removeJointRoot, startJoint,
} from '../src/coupling.js';
import { instrumentDiagram } from '../src/measurements.js';

const blank = () => circuitTarget(createEmptyDocument('circuit'));
const html = (draft: SchematicDocument) => renderToStaticMarkup(
  <CircuitSimulation draft={draft} run={defaultRun} set={vi.fn()} update={vi.fn()} />);
const spec = readJointInterface(control);
const linked = () => addJointInstance(startJoint(blank()), 'left', '控制 1.ddea', spec, true, '', { kp: 0.013 });

describe('电气接线版本和联合实验边界', () => {
  it('新版空白工程只显示积分、记录和初始化设置', () => {
    const draft = createBlankWorkspace('circuit').history.present;
    expect(draft.experiment?.wiringVersion).toBe(2);
    const settings = html(draft);
    expect(settings).toContain('circuit-maxStep');
    for (const id of ['joint-create', 'circuit-controls', 'circuit-drives', 'circuit-sources']) {
      expect(settings).not.toContain(id);
    }
  });
});

describe('历史联合实验配置的独立回归', () => {
  it('显式创建，既有控制列表不能静默丢失', () => {
    const doc = blank();
    expect(html(doc)).toContain('joint-create');
    const draft = startJoint(doc);
    expect(couplingOf(draft)).toEqual({ version: 1, measurements: [], drivers: [] });
    expect(couplingOf(doc)).toBeUndefined();
    expect(() => startJoint({ ...doc, experiment: { ...doc.experiment, drives: [{ id: 'keep' }] } })).toThrow('驱动');
    const content = html(draft);
    for (const id of ['joint-template-file', 'joint-instance-add', 'joint-auto-roots', 'joint-decl-add',
      'joint-root-add', 'joint-wire-add', 'joint-add-continuous']) expect(content).toContain(id);
  });

  it('预读真实接口，生成互补根端口、周期、双实例与有向接线，临时声明不进入保存数据', () => {
    const instance = linked();
    const doc = addJointInstance(instance, 'right', '控制 1.ddea', spec, true, 'other_');
    expect(doc.ports).toHaveLength(8);
    expect(doc.connections).toHaveLength(8);
    expect(doc.instances?.map(i => i.instanceId)).toEqual(['left', 'right']);
    expect(doc.instances?.[0].overrides).toEqual({ kp: 0.013 });
    expect(doc.instances?.[0].ports).toBeUndefined();
    const projected = jointDiagram(instrumentDiagram(doc));
    expect(projected.instances?.[1].ports?.length).toBe(4);
    expect(validateSchematic(projected).diagnostics.filter(d => d.severity === 'error')).toEqual([]);
    expect(html(doc)).toContain('joint-port-right-measurement');
    const reload: SchematicDocument = JSON.parse(JSON.stringify(doc));
    expect(reload.instances?.[1].ports).toBeUndefined();
    const ports = spec.ports.map(p => ({ ...p, path: ['right'] }));
    expect(jointDiagram(reload, ports).instances?.[1].ports?.length).toBe(4);
    expect(() => addJointInstance(instance, 'right', '右.ddea', spec, true, '')).toThrow('重名');
    expect(() => addJointInstance(instance, 'left', '左.ddea', spec, false, '')).toThrow('标识');
    const faster = { ...spec, clocks: [{ clockId: 'sample', period: 2e-6 }] };
    expect(addJointInstance(startJoint(blank()), 'x', 'x.ddea', faster, true, '').clocks?.[0].period).toBe(2e-6);
    expect(() => addJointInstance(instance, 'right', 'x.ddea', faster, true, 'x_')).toThrow('时钟');
  });

  it('连续端口联接真实连续模板，明确直通依赖，反馈行可增删', () => {
    const doc = addJointInstance(startJoint(blank()), 'plant', 'pi.ddea', readJointInterface(pi), true, '');
    expect(doc.ports.find(p => p.portId === 'e')).toMatchObject({ clockId: 'continuous', directInputs: ['u'] });
    const draft = { ...doc, experiment: { ...doc.experiment, coupling: { ...couplingOf(doc), continuous: [
      { id: 'bias', sensePort: 'e', commandPort: 'u', controlP: 'vin', controlN: 'feedback', p: 'drive', n: '0' },
    ] } } };
    expect(circuitSettingsIssue(draft, '')).toBeUndefined();
    const content = html(draft);
    for (const id of ['joint-remove-continuous-0', 'joint-sensePort-0', 'joint-commandPort-0', 'joint-controlP-0']) {
      expect(content).toContain(id);
    }
  });

  it('手工根端口与改线有方向约束，已占用目标和在用根端口不能被覆盖', () => {
    const single = addJointInstance(startJoint(blank()), 'x', 'x.ddea', spec, false, '');
    const target = spec.ports[0];
    const doc = addJointRoot(single, { ...target, portId: 'source', direction: 'output', directInputs: [] }, spec.clocks[0]);
    const source = { instanceId: 'self', portId: 'source' }, dest = { instanceId: 'x', portId: target.portId };
    const wired = connectJointEnds(doc, jointDiagram(doc), source, dest);
    expect(wired.connections).toEqual([{ from: source, to: dest }]);
    expect(() => removeJointRoot(wired, 'source')).toThrow('解除');
    expect(() => connectJointEnds(wired, jointDiagram(wired), source, dest)).toThrow('已有驱动');
    expect(() => connectJointEnds(doc, jointDiagram(doc), dest, source)).toThrow('兼容');
    const detached = bindJointPort(wired, 'x', target, '');
    expect(removeJointRoot(detached, 'source').ports).toEqual([]);
  });

  it('拒绝原生、损坏声明和宿主不允许的路径', () => {
    expect(() => readJointInterface('[]')).toThrow();
    expect(() => readJointInterface(JSON.stringify({ ...JSON.parse(control), components: [{ type: 'CBlock' }] }))).toThrow();
    for (const path of ['../a.ddea', 'x/a.ddea', 'X:/a.ddea', 'a.ddec', 'NUL.ddea', 'a:d.ddea', 'a.DDEA']) {
      expect(() => addJointInstance(startJoint(blank()), 'x', path, spec, true, '')).toThrow('文件名');
    }
  });
});
