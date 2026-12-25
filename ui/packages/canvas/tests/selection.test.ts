import { describe, expect, it } from 'vitest';
import { createEmptyDocument, ensureDocumentView, getConnectionId } from '../src/model.js';
import { CommandHistory } from '../src/history.js';
import { copySelection, planPaste } from '../src/selection.js';

const offset = { x: 40, y: 40 };
const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
describe('画布选区复制', () => {
  it('显式边、折点、抽头和隐式节点独立重映射，外接端子不短接原图', () => {
    const base = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: [{ id: 'R1', type: 'R', p: 'in', n: 'sw' }, { id: 'R2', type: 'R', p: 'sw', n: '0' },
        { id: 'R1_1', type: 'R', p: 'node_1', n: '0' }],
      connections: [{ from: pin('R1','n'), to: pin('R2','p') }, { from: pin('R2','n'), to: pin('R1_1','n') }],
    });
    base.view!.wires[getConnectionId(base.connections[0],0)] = { waypoints: [{x:1,y:2}], tap: {x:3,y:4} };
    const history = new CommandHistory(base);
    const selection = copySelection(base, ['R1','R2']);
    const paste = planPaste(base, selection, offset);
    expect(paste.ids).toEqual(['R1_2','R2_1']);
    history.pushCommand(paste.command);
    const result = history.getDocument();
    expect(result.components!.slice(-2)).toEqual([
      { id: 'R1_2', type: 'R', n: 'node_2' }, { id: 'R2_1', type: 'R', p: 'node_2' },
    ]);
    expect(result.connections).toHaveLength(3);
    expect(result.connections!.at(-1)).toMatchObject({ from: pin('R1_2','n'), to: pin('R2_1','p') });
    expect(result.view!.wires.wire_1).toEqual({ waypoints: [{x:41,y:42}], tap: {x:43,y:44} });
    history.undo();
    expect(history.getDocument()).toEqual(base);
    history.redo();
    expect(history.getDocument()).toEqual(result);
    expect(() => paste.command.apply(result)).toThrow('目标已变化');
  });

  it('子实例引用保留相对路径，覆盖、端点和引用树各自隔离', () => {
    const base = ensureDocumentView({ ...createEmptyDocument('control'),
      instances: [{instanceId:'ctrl', relativePath:'pi.ddea', targetProjectId:'pi', interfaceVersion:'1.0', overrides:{kp:1}}],
      components: [{id:'gain',type:'Gain'}],
      connections: [{ from: pin('ctrl','duty'), to: {instanceId:'self', componentId:'gain', portId:'in'} }],
      pathOverrides: [{path:'ctrl/nested', overrides:{kp:2}}],
    });
    const copied = copySelection(base,['ctrl','gain']);
    const next = planPaste(base, copied, offset).command.apply(base);
    expect(next.instances![1]).toEqual({...base.instances[0],instanceId:'ctrl_1'});
    expect(next.instances![1].overrides).not.toBe(base.instances[0].overrides);
    expect(next.pathOverrides![1].path).toBe('ctrl_1/nested');
    expect(next.connections![1]).toMatchObject({from:pin('ctrl_1','duty'),to:{instanceId:'self',componentId:'gain_1'}});
    expect(() => planPaste({...base,projectId:'other'},copied,offset)).toThrow('原工程');
  });

  it('按普通 PWM 复制旧标识的调制器，拒绝不完整的断口选区', () => {
    const base = createEmptyDocument('circuit');
    base.components = [{ id:'BuckPWM', type:'PWM' }, { id:'r', type:'R' }];
    expect(planPaste(base, copySelection(base, ['BuckPWM']), offset).ids).toEqual(['BuckPWM_1']);
    base.view!.openNets = [{netId:'out',pins:[{key:'term:r.p',point:{x:0,y:0}}],segments:[],removed:[]}];
    expect(() => copySelection(base,['r'])).toThrow('断口');
  });
});
