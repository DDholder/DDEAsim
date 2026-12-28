import { createEmptyDocument, type SchematicDocument } from '@ddea/canvas';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { createCatalogComponent } from '../src/componentCatalog.js';
import { ControlTemplate } from '../src/components/ControlTemplate.js';
import { controlDiagram } from '../src/controlInspection.js';
import {
  addPort, buildTemplate, candidates, connect, deletePort, pinValue, removeClock, templateDraft, wire,
} from '../src/controlTemplateModel.js';

const pin = (componentId: string, portId: string) => ({ componentId, portId });

function blank(...types: string[]) {
  const doc = createEmptyDocument('control', 'test-template');
  doc.components = types.map((type, i) => createCatalogComponent(doc, type, 'u' + i));
  return doc;
}

function dialog(document: SchematicDocument) {
  return renderToStaticMarkup(<ControlTemplate document={document} onApply={() => undefined} onClose={() => undefined} />);
}

function rates() {
  const doc = blank('Sum', 'UnitDelay', 'Gain');
  doc.components![0].signs = [1, -1];
  doc.connections = [
    { id: 'a', from: { instanceId: 'u0', portId: 'out' }, to: { instanceId: 'u1', portId: 'in' } },
    { id: 'b', from: { instanceId: 'u1', portId: 'out' }, to: { instanceId: 'u2', portId: 'in' } },
  ];
  let d = addPort(addPort(addPort(templateDraft(doc), 'input'), 'input'), 'output');
  d.clocks = [...d.clocks, { clockId: 'slow', period: 3e-5, microstep: 1 }];
  d.blocks[1].clock = 1;
  d.blocks[0].unit = d.blocks[1].unit = 'V';
  d.ports[0].unit = d.ports[1].unit = 'V';
  d = connect(d, pin('u0', 'in1'), { portId: d.ports[0].key });
  d = connect(d, pin('u0', 'in2'), { portId: d.ports[1].key });
  d = connect(d, { portId: d.ports[2].key }, pin('u2', 'out'));
  return d;
}

describe('控制模板编辑与导出', () => {
  it('空白和未接入的图均明确指出下一步，任务、块、端口与来源有独立入口', () => {
    expect(dialog(blank())).toContain('请在画布放置');
    const html = dialog(blank('PI'));
    for (const id of ['project', 'mode', 'clock-add', 'block-clock', 'input-add', 'output-add', 'source', 'parameter', 'apply']) {
      expect(html).toContain('control-template-' + id);
    }
    expect(html).toContain('请声明至少一个输出端口');
    expect(html).toContain('data-block-id="u0" data-port-id="in"');
  });

  it('从画布的单个 PI 创建连续模板，端口改名不丢线，暴露参数不改原图', () => {
    const doc = blank('PI');
    const before = structuredClone(doc);
    let d = addPort(addPort({ ...templateDraft(doc), continuous: true }, 'input'), 'output');
    d = connect(d, pin('u0', 'in'), { portId: d.ports[0].key });
    d = connect(d, { portId: d.ports[1].key }, pin('u0', 'out'));
    d.ports[0].portId = 'signal';
    d.ports[1].portId = 'result';
    d.exposed = ['kp'];
    expect(pinValue(d, wire(d, pin('u0', 'in'))!.from)).toEqual('["self","signal"]');
    const model = buildTemplate(d);
    expect(doc).toEqual(before);
    expect(model).not.toHaveProperty('experiment');
    expect(model.clocks).toEqual([]);
    expect(model.parameters).toMatchObject([{ parameterId: 'kp', default: 0.01, visible: true, structural: false }]);
    expect(model.components![0]).toMatchObject({ clockId: 'continuous', ports: [
      { portId: 'in', unit: 'V' }, { portId: 'out', unit: 'V' },
    ] });
    expect(model.ports[1]).toMatchObject({ portId: 'result', directInputs: ['signal'], clockId: 'continuous' });
    expect(model.controlLinks).toEqual([
      { from: { portId: 'signal' }, to: pin('u0', 'in') },
      { from: pin('u0', 'out'), to: { portId: 'result' } },
    ]);
    expect(buildTemplate(templateDraft(model))).toEqual(model);
    d.ports[0].unit = 'A';
    expect(() => buildTemplate(d)).toThrow('均为 V');
  });

  it('保留画布原线，重建跨速率保持、抽取和普通直连的正确契约', () => {
    const d = rates();
    const fastToSlow = connect(d, pin('u1', 'in'), pin('u0', 'out'), { kind: 'decimate', phase: 2, filter: 'boxcar' });
    const model = buildTemplate(fastToSlow);
    expect(model.components![0]).toMatchObject({ weights: { in1: 1, in2: -1 } });
    expect(model.components![0]).not.toHaveProperty('signs');
    expect(model.connections).toEqual([]);
    expect(model.controlLinks).toContainEqual(expect.objectContaining({ id: 'a', transfer: { kind: 'decimate', phase: 2, filter: 'boxcar' } }));
    expect(model.controlLinks).toContainEqual(expect.objectContaining({ id: 'b', transfer: { kind: 'hold' } }));
    expect(model.ports[2].directInputs).toEqual([]);
    expect(controlDiagram(model).connections).toHaveLength(5);
    expect(dialog(model)).toContain('control-template-decimation-phase');
    const removed = removeClock(templateDraft(model), 1);
    expect(() => buildTemplate(removed)).toThrow('请为 u1 选择时钟');
    removed.blocks[1].clock = 0;
    expect(buildTemplate(removed).controlLinks).not.toContainEqual(expect.objectContaining({ transfer: expect.anything() }));
  });

  it('拒绝端口重名、失去来源、多时钟输入、非整数比、越界相位与时间精度错误', () => {
    const d = rates();
    expect(() => buildTemplate(deletePort(d, d.ports[0].key))).toThrow('u0.in1');
    expect(() => buildTemplate(connect(d, pin('u1', 'in'), { portId: d.ports[0].key }))).toThrow('多个时钟');
    expect(() => buildTemplate(connect(d, pin('u1', 'in'), pin('u0', 'out'), { kind: 'decimate', phase: 3, filter: 'none' }))).toThrow('抽取相位');
    d.clocks[1].period = 25e-6;
    expect(() => buildTemplate(d)).toThrow('整数周期比');
    d.clocks[1].period = 30e-6 + 0.25e-12;
    expect(() => buildTemplate(d)).toThrow('整数皮秒');
    d.clocks[1].period = 30e-6;
    d.ports[1].portId = d.ports[0].portId;
    expect(() => buildTemplate(d)).toThrow('重复');
  });

  it('同名参数有不同值时不合并为同一实例参数', () => {
    const doc = blank('Gain', 'Gain');
    doc.components![1].gain = -1;
    expect(candidates(templateDraft(doc))).toEqual([]);
  });
});
