// 仅延后宿主的冒烟完成回执。所有模型改动、运行请求和波形数据都通过真实工作台。
(() => {
  const editor = document.currentScript.dataset.editor;
  const blank = editor === 'blank';
  const view = window.chrome.webview;
  const post = view.postMessage.bind(view);
  const open = window.open.bind(window);
  const windows = [], replies = [];
  let rendered, failure, draft;
  view.postMessage = message => {
    if (message.type === 'editorDraft.save.v1') draft = message.payload.text;
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  view.addEventListener('message', ({ data }) => {
    const { type, payload } = data;
    if ((type === 'job.status' && payload.status === 'failed') || type === 'error') failure = JSON.stringify(payload);
    if (type === 'run.loaded') {
      replies.push({ type, payload: { runId: payload.runId, complete: payload.isComplete,
        samples: payload.verifiedPrefixD, channels: payload.signals.map(s => s.id) } });
    } else if ((type === 'circuit.compiled.v1' && ['temperature', 'small-signal'].includes(editor))
        || type === 'circuit.sweepResult.v1') {
      replies.push(data);
    } else if (['project.loaded', 'project.saved', 'circuit.saved.v1', 'editorDraft.result.v1', 'job.status', 'trust.status', 'l2.result'].includes(type)) replies.push(data);
  });
  window.open = (...args) => {
    const target = open(...args);
    if (target) windows.push(target);
    return target;
  };
  window.addEventListener('error', event => { failure = event.message; });
  const test = (id, host = document) => host.querySelector('[data-testid="' + id + '"]');
  const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const wait = async (read, label) => {
    const end = performance.now() + 12000;
    while (true) {
      const value = read();
      if (value) return value;
      if (failure || performance.now() > end) {
        throw Error(label + '失败。' + (failure || document.body.innerText.slice(0, 1050)));
      }
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const reply = (name, accept = () => true) => wait(() =>
    replies.find(({ type, payload }) => type === name && accept(payload))?.payload, '等待 ' + name);
  const click = async name => {
    const button = await wait(() => !test(name)?.disabled && test(name), '点击 ' + name);
    button.click();
    await frame();
  };
  function set(field, value) {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  }

  async function fromBlank(canvas, pins, pin, press) {
    const place = async (type, x, y) => {
      const tile = await wait(() => test('library-' + type), '查找元件 ' + type);
      const dataTransfer = new DataTransfer();
      tile.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
      const box = canvas.getBoundingClientRect();
      const { zoom, panX, panY } = canvas.dataset;
      canvas.dispatchEvent(new DragEvent('drop', { bubbles: true, dataTransfer,
        clientX: box.x + Number(panX) + x * zoom, clientY: box.y + Number(panY) + y * zoom }));
      return wait(() => pins().find(p => p.instanceId.startsWith(type + '_'))?.instanceId, '放置 ' + type);
    };
    const wire = async (a, p, b, n) => {
      await press(await wait(() => pin(a, p), '定位 ' + a + '.' + p));
      await press(await wait(() => pin(b, n), '定位 ' + b + '.' + n));
    };
    const source = await place('Voltage', 100, 220);
    const ground = await place('Ground', 100, 360);
    const switchId = await place('Switch', 320, 100);
    const load = await place('R', 540, 100);
    const reference = await place('Constant', 170, 490);
    const pwm = await place('PWM', 340, 490);
    const scope = await place('Scope', 800, 320);
    await click('dock-tab-project');
    (await wait(() => document.querySelector('[data-component-id="' + reference + '"]'), '选择常量')).click();
    set(await wait(() => document.querySelector('[data-parameter="value"]'), '编辑占空比'), '0.5');
    await click('parameters-apply');
    await click('dialog-close');
    await wire(source, 'p', switchId, 'p');
    await wire(switchId, 'n', load, 'p');
    await wire(load, 'n', ground, 'gnd');
    await wire(ground, 'gnd', source, 'n');
    await wire(pwm, 'out', switchId, 'drive');
    await wire(pwm, 'ref', switchId, 'n');
    await wire(reference, 'out', pwm, 'in');
    await wire(scope, 'in1', switchId, 'drive');
    const ref = await wait(() => test('meter-reference'), '读取栅极参考');
    if (!ref.value || ref.value === '0') throw Error('浮动驱动没有使用开关本地参考。');
    await click('insert-meter');
    await wire(load, 'p', scope, 'in2');
    await click('insert-meter');
    await wait(() => Number(canvas.dataset.measurementCount) === 2 && !Number(canvas.dataset.wireErrors), '确认表笔接线');
    await click('simulation-settings-btn');
    set(await wait(() => test('circuit-endTime'), '修改停止时间'), '0.00005');
    set(test('circuit-samplePeriod'), '0.0000002');
    await click('simulation-apply');
    await click('save-project-btn');
    const saved = await reply('circuit.saved.v1');
    if (!saved.path) throw Error(saved.error || '另存失败');
    await reply('project.loaded', p => p.sourcePath === saved.path);
    await wait(() => {
      const c = test('schematic-canvas');
      return Number(c?.dataset.measurementCount) === 2 && JSON.parse(c.dataset.ports).some(
        p => p.instanceId === pwm && p.portId === 'ref' && p.role === 'terminal');
    }, '重开工程并显示原接线');
    await click('job-run-btn');
    const completed = await reply('job.status', p => p.status === 'completed');
    const loaded = await reply('run.loaded', p => p.complete && p.runId === completed.runId);
    return { path: saved.path, source, switchId, pwm, load, outDir: completed.outDir, channels: loaded.channels };
  }

  async function runCircuit() {
    const previous = new Set(replies);
    await click('job-run-btn');
    const completed = await wait(() => replies.find(m => !previous.has(m) &&
      m.type === 'job.status' && m.payload.status === 'completed')?.payload, '等待仿真结束');
    const loaded = await reply('run.loaded', p => p.complete && p.runId === completed.runId);
    return { channels: loaded.channels, samples: loaded.samples, outDir: completed.outDir };
  }

  async function temperature() {
    async function audit(afterRevision) {
      const receipt = await reply('circuit.compiled.v1', r => r.ok && r.frozenRevision > afterRevision);
      await click('run-view-diagnostics');
      const panel = await wait(() => test('model-audit'), '展开模型生效清单');
      panel.querySelector('summary').click();
      set(test('model-audit-filter', panel), 'q1');
      const row = await wait(() => {
        const rows = panel.querySelectorAll('[data-testid="model-audit-row"]');
        return rows.length === 1 && rows[0].dataset.componentId === 'Q1' && rows[0];
      }, '从清单筛选 Q1');
      row.querySelector('summary').click();
      await frame();
      const device = receipt.modelAudit.devices.find(d => d.id === 'Q1');
      if (!device?.parameters.length || !device.limitations.length) throw Error('缺少 Q1 参数或模型限制。');
      for (const p of device.parameters) {
        if (!row.innerText.includes(p.value + ' ' + p.unit) || !row.innerText.includes(p.source)) {
          throw Error('Q1 显示与编译回执不符。' + row.innerText);
        }
      }
      if (!device.limitations.every(s => row.innerText.includes(s))) throw Error('未显示 Q1 的模型限制。');
      return { digest: receipt.planDigest, revision: receipt.frozenRevision, parameters: device.parameters };
    }
    const before = await audit(-1);
    await click('model-audit-locate');
    await click('dock-tab-inspector');
    const level = await wait(() => test('component-model-level'), '读取 Q1 模型级别');
    if (level.value !== 'ideal') throw Error('初始模型应为理想 IGBT。');
    set(level, 'engineering');
    const field = await wait(() => test('component-parameters')?.querySelector('[data-parameter="temperatureC"]'),
      '显示固定工作温度');
    set(field, '150');
    await frame();
    set(test('component-temperature-curve'), '25, 1, 0.125\n125, 2, 0.375');
    await wait(() => field.getAttribute('aria-invalid') === 'true' && test('parameters-apply').disabled
      && test('parameters-error') && !test('component-temperature-preview'), '禁止温度表外推');
    set(field, '75');
    const preview = await wait(() => !test('parameters-apply').disabled && test('component-temperature-preview'),
      '预览表内插值');
    if (!preview.innerText.includes('1.5 V') || !preview.innerText.includes('0.25 Ω')) {
      throw Error('温度表预览不符。' + preview.innerText);
    }
    await click('parameters-apply');
    await click('dialog-close');
    const after = await audit(before.revision);
    await click('dialog-close');
    await click('save-project-btn');
    const saved = await wait(() => replies.find(m => ['project.saved', 'circuit.saved.v1'].includes(m.type))?.payload,
      '保存工程温度表');
    return { before, after, path: saved.sourcePath ?? saved.path, ...await runCircuit() };
  }

  async function divider(canvas, pin, press) {
    const ready = () => canvas.dataset.wireGaps === '0' && canvas.dataset.wireErrors === '0' &&
      canvas.dataset.measurementCount === '2' && !test('job-run-btn').disabled;
    await wait(ready, '读取两路分压测量');
    const original = await runCircuit();
    if (editor === 'reopened') return original;
    // 断开受控电压源的正控制端，保留分压电阻及其两只电压表。
    const ctrl = pin('E1', 'controlP');
    if (!ctrl || ctrl.role !== 'terminal') throw Error('缺少受控源正控制端。');
    await press({ x: ctrl.x - 20 * Number(canvas.dataset.zoom), y: ctrl.y });
    if (canvas.dataset.selectedNet !== 'b') throw Error('未选中分压节点 b 的控制线，实际选中 ' + canvas.dataset.selectedNet);
    await click('canvas-delete-wire');
    const blocked = () => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled;
    await wait(blocked, '断开控制端后阻止运行');
    await click('dock-tab-project');
    await click('export-draft-btn');
    const exported = await reply('editorDraft.result.v1');
    if (!exported.error || !draft) throw Error('未取得断线草稿或冒烟模式未抑制原生弹窗。');
    await click('dialog-close');
    await click('canvas-undo');
    await wait(ready, '撤销断线');
    const transfer = new DataTransfer();
    transfer.items.add(new File([draft], '分压断线.ddraft', { type: 'application/json' }));
    const input = test('draft-file-input');
    input.files = transfer.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
    await wait(blocked, '导入草稿后仍保持断路');
    // 改接到 12 V 电源正极，受控源应输出 12 V，原分压点仍是 6 V。
    await press(pin('E1', 'controlP'));
    await press(pin('Vin', 'p'));
    await wait(ready, '接入新节点并解除预检阻断');
    await click('save-project-btn');
    const saved = await wait(() => replies.find(m => ['project.saved', 'circuit.saved.v1'].includes(m.type))?.payload, '保存新接线');
    return { original, path: saved.sourcePath ?? saved.path };
  }

  async function run() {
    const loadedProject = await reply('project.loaded');
    if (editor === 'continuous') {
      await click('simulation-settings-btn');
      set(await wait(() => test('simulation-level'), '选择仿真档位'), 'L2');
      await frame();
      set(await wait(() => test('l2-kind'), '选择短窗'), 'shortWindow');
      await frame();
      await wait(() => test('l2-originCommit'), '按提交号选窗');
      set(test('l2-card-path'), loadedProject.sourcePath.replace(/[^/\\]+$/, 'double.json'));
      await frame();
      await click('simulation-apply');
      if (!test('job-run-btn').disabled) throw Error('短窗缺少信任拦截');
      await click('grant-trust-btn');
      await reply('trust.status', p => p.trustGranted);
      await click('job-run-btn');
      const l1 = await reply('job.status', p => p.status === 'completed');
      const l2 = await reply('l2.result');
      if (!l2.ok) throw Error(JSON.stringify(l2.diagnostics));
      await wait(() => test('l2-v2-source'), '显示连续短窗来源');
      return { runId: l1.runId, replay: l2.evidence.replay, label: l2.openLoopLabel };
    }
    if (editor === 'small-signal') {
      const plan = await reply('circuit.compiled.v1', p => p.ok);
      await click('tab-sweep');
      const field = await wait(() => test('small-signal-frequencies'), '加载小信号设置');
      set(field, '100, 1000, 5000');
      await frame();
      await click('small-signal-run');
      const result = await reply('circuit.sweepResult.v1');
      if (result.error) throw Error(result.error);
      await wait(() => test('small-signal-result'), '显示扫频结果');
      return { plan: plan.planDigest, result: result.result };
    }
    if (editor === 'temperature') return temperature();
    if (blank) {
      await click('new-model-btn');
      await click('new-circuit');
      await wait(() => test('schematic-canvas')?.dataset.ports === '[]', '打开空白电路');
    }
    const canvas = await wait(() => test('schematic-canvas')?.dataset.ports && test('schematic-canvas'), '读取电路端口');
    const pins = () => JSON.parse(canvas.dataset.ports);
    const pin = (id, port) => pins().find(p => p.instanceId === id && p.portId === port);
    const press = async p => {
      const box = canvas.getBoundingClientRect();
      canvas.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerId: 1,
        clientX: box.left + p.x, clientY: box.top + p.y }));
      await frame();
    };
    if (blank) return fromBlank(canvas, pins, pin, press);
    if (editor === 'divider' || editor === 'reopened') return divider(canvas, pin, press);
    await click('dock-tab-probes');
    const section = await wait(() => test('probe-tree-panel')?.querySelector('[data-scope-id="Scope1"]')?.parentElement, '选择示波器');
    set(test('scope-input-count', section), '4');
    const apply = await wait(() => !test('scope-input-apply', section)?.disabled && test('scope-input-apply', section), '扩充示波器通道');
    apply.click();
    await wait(() => pin('Scope1', 'in4'), '展开四个输入');
    await click('dialog-close');
    // 从 G 引出的垂直线取样。正端使用门极所在节点，负端默认随发射极浮动。
    const g = pin('Q1', 'drive');
    await press(pin('Scope1', 'in3'));
    await press({ x: g.x, y: g.y + 44 * Number(canvas.dataset.zoom) });
    const ref = await wait(() => test('meter-reference'), '打开栅极电压测量选择');
    if (ref.value !== 'sw') throw Error('默认参考端没有选中发射极，实际为 ' + ref.value);
    await click('insert-meter');
    const probe = await wait(() => pins().find(p => p.instanceId.startsWith('MeasurementProbe_'))?.instanceId, '插入电压表');
    // 在输出三通前断开电感支路，保留原电压反馈和已有的栅极测量。
    const l = pin('L1', 'n'), c = pin('C1', 'p');
    await press(pin('Scope1', 'in4'));
    await press({ x: (l.x + c.x) / 2, y: l.y });
    set(await wait(() => test('meter-type'), '打开支路选择'), 'Ammeter');
    const branches = await wait(() => test('meter-branch'), '读取电流方向');
    const branch = [...branches.options].find(p => p.text.startsWith('L1.n → '));
    if (!branch) throw Error('未识别电感支路。' + branches.innerText);
    set(branches, branch.value);
    await click('insert-meter');
    const meter = await wait(() => pins().find(p => p.instanceId.startsWith('Ammeter_'))?.instanceId, '串入电流表');
    await wait(() => Number(canvas.dataset.measurementCount) === 8 && !Number(canvas.dataset.wireErrors), '检查八条测量连线');

    await click('simulation-settings-btn');
    set(await wait(() => test('job-breakpoint-input'), '设置断点'), '500');
    await click('simulation-apply');
    await wait(() => !test('studio-dialog'), '确认仿真设置');
    const openScope = async id => {
      const inputs = pins().filter(p => p.instanceId === id);
      const box = canvas.getBoundingClientRect();
      canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
        clientX: box.left + inputs[0].x + 40 * Number(canvas.dataset.zoom),
        clientY: box.top + inputs.reduce((y, p) => y + p.y, 0) / inputs.length }));
      return wait(() => windows.find(w => !w.closed && test('scope-window', w.document)?.dataset.scopeId === id), '打开 ' + id);
    };
    const first = await openScope('Scope1'), second = await openScope('Scope2');
    if (first === second || first.closed) throw Error('两台示波器未独立打开。');
    await click('job-run-btn');
    const pause = await reply('job.status', p => p.status === 'paused');
    const chart = win => test('scope-waveform', win.document);
    const drawn = win => Number(chart(win)?.dataset.drawnTracks) === 4;
    // 状态消息会早于最后一段已提交波形到达。两张图都画到断点后再比较手动量程。
    const atBreakpoint = win => drawn(win) && chart(win).dataset.envelope === 'true' &&
      JSON.parse(chart(win).dataset.drawnRanges).length === 4 &&
      JSON.parse(chart(win).dataset.drawnWindow)[1] >= (pause.D - 1) * 2e-7 - 1e-12;
    await wait(() => atBreakpoint(first) && atBreakpoint(second), '运行完成前绘制两组独立波形');
    await frame();
    const ids = win => [...win.document.querySelectorAll('[data-testid="scope-solo"]')].map(e => e.dataset.signalId);
    const scope1 = ids(first), scope2 = ids(second);
    const curve = chart(first), rect = curve.getBoundingClientRect();
    const otherTime = chart(second).dataset.drawnWindow, otherRanges = chart(second).dataset.drawnRanges;
    const zoom = async (horizontal, vertical, label) => {
      const time = curve.dataset.drawnWindow, ranges = curve.dataset.drawnRanges;
      curve.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: -100,
        clientX: rect.left + Number(curve.dataset.plotLeft) + (horizontal ? 40 : -12),
        clientY: vertical ? rect.top + 80 : rect.bottom - 5 }));
      await wait(() => (curve.dataset.drawnWindow !== time) === horizontal &&
        (curve.dataset.drawnRanges !== ranges) === vertical, label);
      if (chart(second).dataset.drawnWindow !== otherTime || chart(second).dataset.drawnRanges !== otherRanges) {
        throw Error('滚轮缩放影响到另一台示波器。');
      }
    };
    await zoom(false, true, '纵轴单独缩放');
    await zoom(true, false, '时间轴单独缩放');
    await zoom(true, true, '图中双轴同时缩放');
    const manual = curve.dataset.drawnWindow;
    await click('job-resume-btn');
    const completed = await reply('job.status', p => p.runId === pause.runId && p.status === 'completed');
    const loaded = await reply('run.loaded', p => p.runId === pause.runId && p.complete);
    await wait(() => Number(JSON.parse(chart(second).dataset.drawnWindow)[1]) >= 0.001, '跟随到停止时刻');
    if (curve.dataset.drawnWindow !== manual) throw Error('查看历史波形时手动量程被覆盖。');
    test('scope-dock', first.document).click();
    await wait(() => test('scope-docked')?.dataset.scopeId === 'Scope1' &&
      test('scope-waveform', test('scope-docked'))?.dataset.drawnTracks === '4', '停靠第一台示波器');
    if (second.closed || !drawn(second)) throw Error('停靠操作影响了另一台示波器。');
    second.close();
    await click('save-project-btn');
    const saved = await wait(() => replies.find(m => ['project.saved', 'circuit.saved.v1'].includes(m.type))?.payload, '保存接线');
    return { meter, probe, channelCount: canvas.dataset.measurementCount, scope1, scope2, channels: loaded.channels,
      paused: pause.D, completed: loaded.samples, outDir: completed.outDir, path: saved.sourcePath ?? saved.path };
  }
  run().catch(err => ({ error: String(err), stack: err.stack })).then(result =>
    fetch('/result', { method: 'POST', body: JSON.stringify(result), headers: { 'Content-Type': 'application/json' } })
  ).finally(() => {
    for (const win of windows) if (!win.closed) win.close();
    if (rendered) post(rendered);
  });
})();
