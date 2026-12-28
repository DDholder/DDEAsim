/// <reference types="vite/client" />
import { computeModelDigest, validateSchematic, type SchematicDocument } from '@ddea/canvas';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import controlSource from '../../../../tests/control/unified/joint/m2-control.ddea?raw';
import rootSource from '../../../../tests/control/unified/joint/m2.ddec?raw';
import pidRoot from '../../../../tests/control/unified/joint/m2-pid.ddec?raw';
import template from '../../../../tests/control/unified/joint/controller.ddea?raw';
import pidTemplate from '../../../../tests/control/unified/joint/controller-pid.ddea?raw';
import type { CircuitCompileReport, HostTuningAnalyzeRequest, TuningAnalyzeResult } from '../src/bridge.js';
import { normalizeDatasetPayload } from '../src/bridge.js';
import { ControlEventDetails, JointEventSearch, controlEventIndex } from '../src/components/ControlEventDetails.js';
import { JointBindings } from '../src/components/JointBindings.js';
import { TuningBodePanel } from '../src/components/TuningBodePanel.js';
import { tuningPreview } from '../src/controlTuning.js';
import { bindJointPort, coupledChannel, couplingIssue, couplingOf, jointDiagram } from '../src/coupling.js';
import { jointAnalysis, jointDesign, type JointTarget } from '../src/jointTuning.js';
import { incompleteWiring, scopeSignalIds } from '../src/measurements.js';
import {
  applyProjectLoaded, applyTuningEdit, beginTuning, createInitialWorkbenchState, prepareJobRun, receiveTuning, undoWorkbench,
} from '../src/workbenchState.js';

function fixture(pid = false) {
  const doc: SchematicDocument = JSON.parse(pid ? pidRoot : rootSource);
  const child: SchematicDocument = JSON.parse(pid ? pidTemplate : template);
  const inst = doc.instances![0];
  const path = [inst.instanceId];
  const parameters = { ...Object.fromEntries(child.parameters!.map(p => [p.parameterId, p.default])), ...inst.overrides };
  const address = (a: { instanceId?: string; portId: string }) => ({ path: a.instanceId === 'self' ? [] : path, portId: a.portId });
  const local = child.controlLinks as { from: { portId: string }; to: { portId: string } }[];
  const plan = {
    version: 'ddea.control-plan/1', digest: 'control-1', sources: [],
    instances: [{ path, parameters }], ports: child.ports.map(port => ({ ...port, path })),
    blocks: child.components!.map(({ type, id, clockId, ...fields }) => ({
      path, type, id, clockId, parameters: Object.fromEntries(Object.entries(fields).map(([key, v]) => [key, parameters[key] ?? v])),
    })),
    routes: [
      ...doc.connections!.map(edge => ({ from: address(edge.from), to: address(edge.to) })),
      ...local.map(edge => ({ from: Object.assign({ path }, edge.from), to: Object.assign({ path }, edge.to) })),
    ],
    tasks: [{ path, clockId: 'sample', period: 1e-5, phase: 0 }],
  };
  const coupling = couplingOf(doc)!;
  const report: CircuitCompileReport = {
    controlPlan: plan, coupling: { ...coupling, measurements: [...coupling.measurements].reverse(), continuous: [] },
    requestId: 'preflight', planDigest: 'plan-1', ok: true, frozenRevision: 0, diagnostics: [],
  };
  function open(alias = false) {
    return applyProjectLoaded(createInitialWorkbenchState(), {
      sourcePath: alias ? 'm2-control.ddea' : 'm2.ddec', rootDocument: doc,
      document: alias ? JSON.parse(controlSource) : doc,
      tree: { rootPath: 'm2.ddec', entryPath: alias ? 'm2-control.ddea' : 'm2.ddec', redirectedFromEntry: alias,
        nodes: {}, instances: [], clocks: [], contentDigest: 'template-1' },
      normalizedPlan: null, probeTree: null, readOnly: false, trustGranted: false, knownDigests: {}, diagnostics: [],
      controlInspection: { mode: 'file', ok: true, plan, requiresTrust: false, diagnostics: [], migration: { readOnly: true, changes: [] } },
    });
  }
  function target() {
    const analysis = jointAnalysis(doc, report);
    if (!analysis.target) throw new Error(analysis.error);
    return analysis.target;
  }
  return { doc, report, plan, child, open, target };
}

function analysisFor(target: JointTarget) {
  const request: HostTuningAnalyzeRequest = { requestId: 'candidate', buckDesign: jointDesign(target,
    { ...target.values, kp: 0.02, kd: 2e-6, filterRadS: 21000 }) };
  const result: TuningAnalyzeResult = {
    ok: true, requestId: request.requestId, parameterVersion: 'params', diagnostics: [],
    continuous: null, discrete: null, margins: { continuous: null, discrete: null },
    discretePoles: [], algebraicLoop: null, multirate: null,
    buckAnalysis: { design: request.buckDesign, trace: Array.from({ length: 100 }, () => ({ linearization_valid: true })) },
    ...(target.kind === 'PI' && { l1Pi: { kp: 0.0199, ki: 10, bias: 0.5 } }),
    buckOperatingPoint: { ccm: true, vin: 24, duty: 0.5, rLoad: 12, switchingHz: 100000,
      l: 0.0001, c: 0.00022, voltageV: 12, currentA: 1, valleyCurrentA: 0.7 },
  };
  return { request, result };
}

describe('统一联合工作台', () => {
  it('双入口加载同一个根，接线端口仅用于画布，冻结仍然保留原始引用', () => {
    const { doc, open } = fixture();
    const direct = open(), alias = open(true);
    expect(alias.sourcePath).toBe('m2.ddec');
    expect(alias.entryProjectId).toBe('joint-m2-control');
    expect(alias.history.present).toEqual(direct.history.present);
    const projected = jointDiagram(alias.history.present, alias.jointPorts);
    expect(projected.instances![0].ports).toHaveLength(4);
    expect(validateSchematic(projected).diagnostics.filter(d => d.severity === 'error')).toEqual([]);
    expect(prepareJobRun(alias).frozenDocument.instances).toEqual(doc.instances);
    expect(incompleteWiring(alias.history.present)).toBeUndefined();
    expect(scopeSignalIds(alias.history.present)).toEqual([]);
    const html = renderToStaticMarkup(<JointBindings draft={doc} ports={alias.jointPorts} set={vi.fn()} />);
    for (const id of ['joint-port-ctrl_pi-duty', 'joint-reverse-1', 'joint-initial-0', 'joint-duty-0']) {
      expect(html).toContain(`data-testid="${id}"`);
    }
  });

  it('支持断开、重接与根端口观测，拒绝方向和单位不兼容的连接与旧驱动混用', () => {
    const { doc, child } = fixture();
    const duty = child.ports.find(p => p.portId === 'duty')!;
    const address = { instanceId: 'ctrl_pi', portId: duty.portId };
    expect(couplingIssue(doc)).toBeUndefined();
    expect(coupledChannel(doc, address)).toBe('Y["duty"]');
    const removed = bindJointPort(doc, 'ctrl_pi', duty, '');
    expect(coupledChannel(removed, address)).toBeUndefined();
    expect(coupledChannel(bindJointPort(removed, 'ctrl_pi', duty, 'duty'), address)).toBe('Y["duty"]');
    expect(() => bindJointPort(removed, 'ctrl_pi', duty, 'measurement')).toThrow('方向');
    expect(couplingIssue({ ...doc, experiment: { ...doc.experiment, controls: [] } })).toBeTruthy();
  });

  it.each([false, true])('按生效参数生成差异，重新编译一致后仅写入当前实例并支持撤销，PID=%s', pid => {
    const { doc, target, open } = fixture(pid);
    const joint = target();
    expect(joint.values.kp).toBeCloseTo(pid ? 0.01 : 0.0101, 12);
    const { request, result } = analysisFor(joint);
    const digest = computeModelDigest(doc);
    const preview = tuningPreview(doc, request, result, digest, joint);
    if (!preview.edit) throw new Error(preview.error);
    const html = renderToStaticMarkup(<TuningBodePanel document={doc} selectedIds={[]} request={request}
      result={result} digest={digest} joint={{ target: joint }} analyzedJoint={joint} onAnalyze={vi.fn()} onApply={vi.fn()} />);
    expect(html).toContain('data-testid="joint-tuning-target"');
    expect(html).not.toContain('data-testid="tuning-stale"');
    const ready = receiveTuning(beginTuning(open(), request, joint), result);
    const { edit } = preview;
    expect(edit.target).toBe('ctrl_pi');
    expect(edit.patch).toEqual(pid ? { kp: 0.02, ki: 10, kd: 2e-6, filterRadS: 21000 } : { kp: 0.0199, ki: 10, bias: 0.5 });
    expect(applyTuningEdit(ready, edit)).toBe(ready);
    expect(applyTuningEdit(ready, edit, { ...joint, controlDigest: 'changed' })).toBe(ready);
    expect(applyTuningEdit(ready, edit, { ...joint, planDigest: 'changed' })).toBe(ready);
    const next = applyTuningEdit(ready, edit, joint);
    expect(next.history.present.instances![0].overrides).toEqual({ ...doc.instances![0].overrides, ...edit.patch });
    expect(undoWorkbench(next).history.present).toEqual(ready.history.present);
    expect(applyTuningEdit(next, edit, joint)).toBe(next);
  });

  it('切换接线、缺失完整 PID、饱和或示例结果均不得直接覆盖', () => {
    const { doc, plan, report, target } = fixture(true);
    const joint = target(), digest = computeModelDigest(doc);
    const { request, result } = analysisFor(joint);
    expect(jointAnalysis(doc, { ...report, coupling: { version: 1, measurements: [], drivers: [] } }).target).toBeUndefined();
    expect(tuningPreview(doc, request, result, digest).edit).toBeUndefined();
    expect(tuningPreview(doc, request, { ...result, buckAnalysis: { ...result.buckAnalysis,
      trace: [{ linearization_valid: false }] } }, digest, joint).edit).toBeUndefined();
    delete request.buckDesign!.derivative;
    expect(tuningPreview(doc, request, result, digest, joint).edit).toBeUndefined();
    const wire = plan.routes.find(r => r.from.path.length === 0 && r.from.portId === 'measurement')!;
    wire.from.portId = 'reference';
    expect(jointAnalysis(doc, report).target).toBeUndefined();
  });

  it('按实例、时钟和本地任务序号定位同名块，独立显示采样、内部状态及载波装载值', () => {
    const task = { clockId: 'sample', sequence: 10, left: 0.49, right: 0.5, inputs: { in: 1 }, state: { integral: 0.01 } };
    const { events } = normalizeDatasetPayload({ runId: 'joint', signals: [], events: [
      { source: 'pwm.load', stateChanges: { drive: 'duty', left: 49, right: 50 } },
      { source: 'control.sample', stateChanges: { path: ['a'], inputs: { reference: 12 }, left: { duty: 0.49 }, right: { duty: 0.5 } } },
      { source: 'controller.out', stateChanges: { path: ['a'], ...task } },
      { source: 'controller.out', stateChanges: { path: ['b'], ...task } },
    ].map((e, sequence) => ({ ...e, sequence, time: 1e-4, tick: 100000000, microstep: 0 })) });
    const index = controlEventIndex(events);
    expect(index.size).toBe(2);
    expect([...index.values()].map(group => group.rows.get(10))).toEqual([2, 3]);
    const locator = renderToStaticMarkup(<JointEventSearch events={events} onLocate={vi.fn()} />);
    expect(locator).toContain('data-testid="joint-event-source"');
    const detail = events.map(event => renderToStaticMarkup(<ControlEventDetails event={event} />));
    expect(detail[0]).toContain('驱动 duty');
    expect(detail[1]).toContain('duty=0.5');
    expect(detail[2]).toContain('data-instance-path="a"');
    expect(detail[3]).toContain('积分=0.01');
    expect(detail.join('')).not.toMatch(/undefined|\[object Object\]/);
  });
});
