// 生产工作台启动前加载。仅拦截冒烟完成回执，保留宿主编译、作业、保存和共享波形。
(() => {
  const mode = document.currentScript.dataset.editor;
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  let rendered, loaded, report, failed, frozen, terminal, result, saved, exported, popup;
  const jobs = [], previews = [];
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen = message.payload;
    if (message.type === 'circuit.saveAs.v1') exported = message.payload.document;
    post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'project.saved') saved = payload;
    if (type === 'circuit.saved.v1') {
      saved = payload;
      if (payload.error) failed = payload.error;
    }
    if (type === 'circuit.compiled.v1') report = payload;
    if (type === 'fixture.error' || (type === 'job.status' && payload.status === 'failed')) {
      failed = JSON.stringify(payload);
    }
    if (type === 'job.status' && payload.status === 'completed') terminal = payload;
    if (type === 'job.status') jobs.push(payload);
    if (type === 'run.loaded') previews.push({ runId: payload.runId, D: payload.verifiedPrefixD, complete: payload.isComplete });
    if (type === 'run.loaded' && payload.isComplete) {
      result = { id: payload.runId, simulated: payload.simulated, engine: payload.engine,
        signals: payload.signals.map(s => [s.id, s.rawSampleCount]) };
    }
  });
  window.addEventListener('error', event => { failed = event.message; });
  const open = window.open.bind(window);
  window.open = (...args) => (popup = open(...args));
  const find = selector => document.querySelector(selector)
    ?? (popup && !popup.closed ? popup.document.querySelector(selector) : null);
  const test = id => find('[data-testid="' + id + '"]');
  const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  async function wait(condition, label) {
    const deadline = performance.now() + 18000;
    while (!condition()) {
      if (failed || performance.now() > deadline) {
        throw Error(label + '失败。' + (failed || JSON.stringify({
          diagnostics: report?.diagnostics, hint: test('canvas-wire-hint')?.textContent,
          reason: test('job-run-btn')?.title, status: test('circuit-compile-status')?.textContent,
          text: document.body.innerText.slice(0, 850),
        })));
      }
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    return condition();
  }
  async function click(id) {
    const button = await wait(() => !test(id)?.disabled && test(id), id);
    button.click();
    await draw();
  }
  async function input(element, value) {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, value);
    element.dispatchEvent(new Event('input', { bubbles: true }));
    await draw();
  }
  async function changeResistance(resistor, value) {
    await click('dock-tab-project');
    (await wait(() => find('[data-component-id="' + resistor + '"]'), '选择电阻')).click();
    const field = await wait(() => find('[data-parameter="value"]'), '电阻参数');
    if (field.disabled) throw Error('暂停期间无法编辑下一版阻值。');
    await input(field, value);
    await click('parameters-apply');
    await click('dialog-close');
  }
  async function breakpoint(value) {
    await click('simulation-settings-btn');
    await input(await wait(() => test('job-breakpoint-input'), '设置断点'), value);
    await click('simulation-apply');
    await wait(() => !test('studio-dialog'), '应用断点');
  }
  async function drawn() {
    return wait(() => {
      const c = test('scope-waveform');
      return c?.width > 0 && +c.dataset.drawnTracks > 0 && c;
    }, '示波器完成重绘');
  }
  async function exerciseFreeze() {
    const status = (start, name, seq) => wait(() => jobs.slice(start)
      .find(j => j.status === name && (seq === undefined || j.S === seq)), '作业 ' + name);
    const preview = async job => {
      await wait(() => previews.some(p => p.runId === job.runId && p.D === job.S), '已提交波形前缀');
      await drawn();
    };
    await breakpoint('5');
    await click('job-run-btn');
    const original = frozen;
    const first = await status(0, 'paused', 5);
    await preview(first);
    await changeResistance('Rm', '20');
    await click('save-project-btn');
    await wait(() => saved && !saved.viewOnly, '暂停时保存下一版');
    const start = jobs.length;
    await click('circuit-step-btn');
    const step = await status(start, 'paused', 6);
    await preview(step);
    await click('job-resume-btn');
    const complete = await status(start, 'completed');
    await preview(complete);
    const stale = await wait(() => test('circuit-result-stale'), '已完成结果明确标识为旧版本');
    const staleText = stale.textContent;
    const next = jobs.length;
    await click('job-run-btn');
    const edited = frozen;
    const second = await status(next, 'paused', 5);
    await preview(second);
    await click('job-cancel-btn');
    const stopped = await status(next, 'cancelled');
    await wait(() => previews.at(-1)?.complete && previews.at(-1)?.runId === complete.runId, '停止后恢复上次已验证波形');
    await drawn();
    await breakpoint('');
    const last = jobs.length;
    await click('job-run-btn');
    const current = await status(last, 'completed');
    await preview(current);
    await wait(() => !test('circuit-result-stale'), '新版本完成后清除过期标记');
    return { original, edited, frozen, first, step, complete, staleText, second, stopped, current, saved, previews };
  }
  async function run() {
    await wait(() => rendered && loaded?.document && test('schematic-canvas')?.dataset.ports, '载入');
    if (mode === 'freeze') return exerciseFreeze();
    if (mode === 'blank') {
      await click('new-model-btn');
      await click('new-circuit');
      await wait(() => test('schematic-canvas')?.dataset.ports === '[]', '新建空白画布');
    }
    let resistor, capacitor, meter, blocking;
    if (mode === 'migrate' || mode === 'branch') {
      if (test('switch-circuit-l1') || document.body.innerText.includes('Buck 专用模式')) {
        throw Error('工作台仍要求选择电路求解模式。');
      }
      if (test('job-run-btn')?.textContent.trim() !== '运行') throw Error('电路应使用统一的运行入口。');
    }
    const canvas = test('schematic-canvas');
    const pins = () => JSON.parse(canvas.dataset.ports);
    const pin = (id, port) => pins().find(p => p.instanceId === id && p.portId === port);
    const feedback = mode === 'feedback' || mode === 'feedback-reopen';
    const coupled = feedback || mode === 'migrate' || mode === 'branch';
    const checkController = () => {
      if (pin('self', 'duty') || pin('self', 'vout') || !pin('ctrl_pi', 'duty') ||
          !pin('ctrl_pi', 'vout') || !pin('PWM_1', 'in') || !pin('MeasurementProbe_1', 'out')) {
        throw Error('控制器、调制器和电压表必须按真实端口连接。');
      }
    };
    if (coupled) {
      checkController();
      canvas.dataset.inspectWires = '1';
      await click('canvas-fit');
      await wait(() => canvas.dataset.wires, '原理图导线');
    }
    const options = ({ x, y }) => {
      const box = canvas.getBoundingClientRect();
      return { bubbles: true, pointerId: 1, clientX: box.x + x, clientY: box.y + y };
    };
    async function place(type, x, y) {
      const existing = new Set(pins().map(p => p.instanceId));
      const transfer = new DataTransfer();
      const tile = await wait(() => test('library-' + type), '元件库 ' + type);
      tile.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: transfer }));
      const data = canvas.dataset;
      const position = { x: +data.panX + x * +data.zoom, y: +data.panY + y * +data.zoom };
      canvas.dispatchEvent(new DragEvent('drop', { ...options(position), dataTransfer: transfer }));
      return wait(() => pins().find(p => !existing.has(p.instanceId)
        && p.instanceId.startsWith(type + '_'))?.instanceId, '放置 ' + type);
    }
    async function wire(a, p, b, n) {
      for (const [part, port] of [[a, p], [b, n]]) {
        const point = await wait(() => pin(part, port), part + '.' + port);
        canvas.dispatchEvent(new PointerEvent('pointerdown', options(point)));
        await draw();
      }
    }
    if (feedback) {
      meter = 'MeasurementProbe_1';
      const wires = () => JSON.parse(canvas.dataset.wires);
      const link = (from, out, to, input) => wires().find(w => w.from.instanceId === from && w.from.portId === out &&
        w.to.instanceId === to && w.to.portId === input);
      const output = () => link(meter, 'out', 'ctrl_pi', 'vout');
      const positive = () => wires().find(w => w.to.instanceId === meter && w.to.portId === 'p');
      if (!output() || !link('ctrl_pi', 'duty', 'PWM_1', 'in')) throw Error('控制链缺少直接连线。');
      const disconnect = async get => {
        const path = get().path;
        const segments = path.slice(1).map((b, i) => ({ a: path[i], b, length: Math.hypot(b.x - path[i].x, b.y - path[i].y) }));
        const { a, b } = segments.sort((a, b) => b.length - a.length)[0];
        canvas.dispatchEvent(new PointerEvent('pointerdown', options({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 })));
        await click('canvas-delete-wire');
        await wait(() => !get() && test('job-run-btn')?.disabled, '断开反馈后阻止运行');
      };
      if (mode === 'feedback') {
        await disconnect(output);
        await wire('ctrl_pi', 'vout', meter, 'out');
        await wait(output, '反向接回电压表输出');
        await disconnect(positive);
        await wire(meter, 'p', 'Vin', 'p');
        await wait(() => positive()?.from.instanceId === 'Vin', '改接至电源正端');
        await click('canvas-undo');
        await wait(() => positive()?.from.instanceId !== 'Vin', '撤销表笔接线');
        await click('canvas-redo');
      }
      await wait(() => positive()?.from.instanceId === 'Vin' && output(), '保存的电压表测点');
    } else if (mode === 'open-loop') {
      if (pin('self', 'duty') || pin('self', 'vout') || !pin('Constant_1', 'out') || !pin('PWM_1', 'in')) {
        throw Error('旧开环工程没有转换成普通信号源和 PWM。');
      }
      await click('simulation-settings-btn');
      const level = await wait(() => test('simulation-level'), '仿真档位');
      for (const value of ['L2', 'L0', 'L1']) {
        level.value = value;
        level.dispatchEvent(new Event('change', { bubbles: true }));
        const field = await wait(() => test({ L2: 'l2-kind', L0: 'simulation-lower', L1: 'circuit-endTime' }[value]), '切换仿真档位');
        if (value === 'L2' && (field.value !== 'dpt' || field.querySelector('[value="shortWindow"]'))) {
          throw Error('通用电路误选旧版门极回放。');
        }
      }
      await input(test('circuit-endTime'), '0.00004');
      await click('simulation-apply');
    } else if (mode === 'blank' || mode === 'migrate') {
      const blank = mode === 'blank';
      const source = blank ? await place('Voltage', 80, 140) : 'L1';
      const ground = blank ? await place('Ground', 80, 350) : 'C1';
      const base = blank ? 0 : 680;
      resistor = await place('R', base + 270, 100);
      capacitor = await place('C', base + 460, 160);
      meter = await place('MeasurementProbe', base + 660, 140);
      const scope = await place('Scope', base + 900, 140);
      await click('canvas-fit');
      await wait(() => test('job-run-btn')?.disabled, '断口阻断运行');
      blocking = test('job-run-btn').title;
      if (blank) await wire(ground, 'gnd', source, 'n');
      await wire(resistor, 'p', source, blank ? 'p' : 'n');
      await wire(resistor, 'n', capacitor, 'p');
      await wire(capacitor, 'n', ground, blank ? 'gnd' : 'n');
      await wire(meter, 'p', capacitor, 'p');
      await wire(meter, 'n', capacitor, 'n');
      await wire(meter, 'out', scope, 'in1');
    } else if (mode === 'branch') {
      resistor = 'Rf';
      capacitor = 'C_11';
    } else {
      const part = type => pins().find(p => p.instanceId.startsWith(type + '_'))?.instanceId;
      resistor = part('R');
      capacitor = part('C');
      meter = part('MeasurementProbe');
      if (!resistor || !capacitor || !meter) throw Error('重开后元件缺失。');
      if (mode === 'edit') await changeResistance(resistor, '20');
    }
    await wait(() => report?.ok && !test('job-run-btn')?.disabled, '接线后编译');
    if (coupled) checkController();
    let cleared;
    if (mode === 'branch') {
      await click('run-view-diagnostics');
      await wait(() => test('circuit-review'), '电路编译与诊断');
      const stale = find('[data-testid="locate-diagnostic"][data-component-id="C_11"]');
      cleared = !stale && !report.diagnostics.some(d => d.severity === 'error');
      if (!cleared) throw Error('旧 Buck 支路诊断仍在阻止新计划。');
      await click('dialog-close');
    }
    if (mode === 'edit' || mode === 'migrate' || mode === 'feedback' || mode === 'open-loop') {
      await click('save-project-btn');
      await wait(() => saved && !saved.viewOnly && (!saved.path || loaded?.sourcePath === saved.path), '工程保存');
      await wait(() => !test('job-run-btn')?.disabled && report?.ok, '保存后重新编译');
      if (coupled) checkController();
    }
    await click('job-run-btn');
    await wait(() => terminal && result?.id === terminal.runId, '真实仿真与波形');
    if (!result.simulated || result.engine !== 'circuit-l1/1' || frozen.circuitPlanDigest !== report.planDigest
      || frozen.frozenRevision !== terminal.frozenRevision) throw Error('运行身份或修订不符。');
    const wave = await drawn();
    const tracks = +wave.dataset.drawnTracks;
    if (mode === 'branch') {
      if (saved || exported || frozen.sourcePath !== loaded.sourcePath) throw Error('首次运行前不应改写或另存原工程。');
      await click('save-project-btn');
      await wait(() => saved?.path && loaded?.sourcePath === saved.path, '运行后另存电路副本');
    }
    if (mode === 'blank') {
      if (frozen.sourcePath) throw Error('空白电路误用之前打开的工程。');
      await click('save-project-btn');
      await wait(() => exported && saved?.path && loaded?.sourcePath === saved.path, '空白电路另存与自动重开');
    }
    return { blocking, cleared, exported, saved, meter, capacitor, resistor, tracks, result, outDir: terminal.outDir,
      frozen: frozen.frozenDocument, planDigest: frozen.circuitPlanDigest };
  }
  run().catch(error => ({ error: String(error), stack: error.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
