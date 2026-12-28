// Loaded before the production React bundle by webview2_g2.py. Hold only smoke
// completion receipts; all editor commands and replies use the real bridge.
(() => {
  const driveTest = document.currentScript.dataset.drive === '1';
  const loadTest = document.currentScript.dataset.load === '1';
  const branchTest = document.currentScript.dataset.branch === '1';
  const meterTest = document.currentScript.dataset.meter === '1';
  const editorTest = document.currentScript.dataset.editor;
  const series = document.currentScript.dataset.series;
  const pwmStep = document.currentScript.dataset.pwmStep;
  const igbtVoltage = Number(document.currentScript.dataset.igbtVoltage);
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const replies = [];
  let rendered;
  let failure;
  let draftOutput, frozen;
  webview.postMessage = message => {
    if (message.type === 'job.run') frozen = message.payload;
    if (editorTest === 'draft' && message.type === 'editorDraft.save.v1') draftOutput = message.payload.text;
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  webview.addEventListener('message', ({ data }) => {
    const { type, payload } = data;
    if (type === 'job.status' && payload.status === 'failed') failure = JSON.stringify(payload);
    if (type === 'circuit.saved.v1' && payload.error) failure = payload.error;
    if (type === 'run.loaded') {
      // 预览只保留通道及运行身份。
      replies.push({ type, payload: { runId: payload.runId, D: payload.verifiedPrefixD,
        engine: payload.engine, simulated: payload.simulated, complete: payload.isComplete,
        signals: payload.signals.map(s => [s.id, s.rawSampleCount]) } });
    } else replies.push(data);
  });
  window.addEventListener('error', e => { failure = e.message; });
  const open = window.open.bind(window);
  let popup;
  window.open = (...args) => (popup = open(...args));
  const scopeDocument = () => popup && !popup.closed ? popup.document : document;
  const find = selector => document.querySelector(selector) ?? scopeDocument().querySelector(selector);
  const test = name => find(`[data-testid="${name}"]`);
  const until = async (get, label) => {
    const deadline = performance.now() + 25000;
    while (!get()) {
      if (failure || performance.now() > deadline) {
        throw Error(`${label}: ${failure || document.body.innerText.slice(0, 1200)}`);
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    }
    return get();
  };
  const reply = (type, start = 0, accept = () => true) => until(() =>
    replies.slice(start).find(m => m.type === type && accept(m.payload))?.payload, type);
  const click = async name => {
    const button = await until(() => !test(name)?.disabled && test(name), name);
    button.click();
  };
  const setInput = (element, value) => {
    // Invoke the native setter, not React's tracker, then deliver the DOM event.
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, value);
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  };
  const send = (path, data) => fetch(path, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data),
  });

  async function diagram(name) {
    const canvas = await until(() => test('schematic-canvas'), name);
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const {width, height} = canvas.getBoundingClientRect();
    const info = { ...canvas.dataset, width, height, project: test('active-project').textContent,
      diagnostics: test('dock-tab-diagnostics').textContent, viewport: [innerWidth, innerHeight] };
    if (['circuit', 'control'].includes(name) && info.diagnostics !== '诊断 (0)') {
      await click('dock-tab-diagnostics');
      const panel = await until(() => find('.diagnostics-dock-panel'), '显示诊断详情');
      throw Error(name + ' 画布存在意外诊断。' + panel.innerText.slice(0, 1600));
    }
    await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
    return info;
  }

  async function checkScope() {
    const wave = await reply('run.loaded', 0, p => p.complete);
    const total = wave.signals.length;
    const output = channel('V','out','0');
    if (wave.engine !== 'circuit-l1/1' || !wave.simulated || !total) throw Error('未收到通用仿真记录');
    const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    async function capture(name, count) {
      // 切换停靠状态时旧画布可能还在 DOM 中。等目标窗口完成布局和绘制再取引用。
      let viewport;
      const canvas = await until(() => {
        const host = name === 'scope-drawer' ? window : popup;
        if (!host || host.closed) return;
        const c = host.document.querySelector('[data-testid="scope-waveform"]');
        viewport = c && [c.width, c.height, c.clientWidth, c.clientHeight, host.devicePixelRatio,
          c.parentElement.clientWidth, c.parentElement.clientHeight, c.dataset.trackCount,
          c.dataset.eventCount, c.dataset.envelope, host.document.visibilityState];
        if (!c?.isConnected || !c.clientWidth || !c.clientHeight) return;
        return Number(c.dataset.trackCount) === count &&
          Number(c.dataset.drawnTracks) === count && Number(c.dataset.eventCount) > 0 &&
          Math.abs(c.width / host.devicePixelRatio - c.clientWidth) <= 1 &&
          Math.abs(c.height / host.devicePixelRatio - c.clientHeight) <= 1 && c;
      }, name + ' 画布适应视口').catch(error => {
        throw Error(`示波器视口状态 ${JSON.stringify(viewport)}，${error.message}`);
      });
      await frame();
      const { width, height } = canvas.getBoundingClientRect();
      const info = { ...canvas.dataset, width, height, channels: [...canvas.ownerDocument.querySelectorAll('[data-testid="scope-solo"]')].map(b => b.dataset.signalId) };
      if (+info.pitch < 60 || height > test('scope-tracks').clientHeight + 1) throw Error('波形轨高不足或被裁切');
      const dpr = canvas.width / width;
      const pixels = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
      const start = Math.ceil((Number(info.plotLeft) + 5) * dpr);
      let yellow = 0;
      for (let y = Math.ceil(30 * dpr); y < canvas.height - 28 * dpr; y++) {
        for (let x = start; x < canvas.width; x++) {
          const i = (y * canvas.width + x) * 4;
          if (pixels[i] > 140 && pixels[i + 1] > 115 && pixels[i + 2] < 65) yellow++;
        }
      }
      info.yellowRatio = yellow / ((canvas.width - start) * (canvas.height - 58 * dpr));
      if (info.yellowRatio > 0.08) throw Error(`事件标记覆盖了波形：${name}，${JSON.stringify(info)}`);
      await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
      return canvas;
    }
    await until(() => test('scope-window'), '默认新窗口');
    if (document.querySelector('[data-testid="scope-waveform"]') || !test('schematic-canvas')) throw Error('波形遮盖主画布');
    if (editorTest === 'redock') {
      for (let i = 0; i < 6; i++) {
        await click('scope-dock');
        await capture('scope-drawer', total);
        await click('scope-expand');
        await capture('scope', total);
      }
      popup.close();
      return send('/result', { cycles: 6 });
    }
    await click('scope-dock');
    await until(() => document.querySelector('[data-testid="scope-waveform"]'), '手动停靠');
    await capture('scope-drawer', total);
    if (!scopeChannel('scope-solo',channel('G','Q1')) || !scopeChannel('scope-solo',output))
      throw Error('通用示波器缺少门极或输出电压');
    const drawer = test('scope-tracks');
    drawer.scrollTop = drawer.scrollHeight;
    await frame();
    if (drawer.scrollHeight > drawer.clientHeight && !drawer.scrollTop) throw Error('无法滚动到末轨');
    await click('scope-expand');
    await until(() => popup && !popup.closed && popup.document.querySelector('[data-testid="scope-details"]'), '独立示波器');
    const chart = await capture('scope', total);
    const box = chart.getBoundingClientRect();
    for (let i = 0; i < 5; i++) {
      const previous = chart.dataset.drawnWindow;
      chart.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true,
        deltaY: -100, clientY: box.top + box.height / 2,
        clientX: box.left + Number(chart.dataset.plotLeft) + (box.width - Number(chart.dataset.plotLeft) - 16) / 6 }));
      await until(() => chart.dataset.drawnWindow !== previous, '完成示波器缩放重绘');
      await frame();
    }
    await capture('scope-zoom', total);
    scopeChannel('scope-solo',output).click();
    await capture('scope-solo', 1);
    await click('scope-show-all');
    await click('scope-details');
    await until(() => test('scope-details').ariaExpanded === 'true', '展开事件及读数');
    await capture('scope-expanded', total);
  }

  async function inspectPart(component, key) {
    await click('dock-tab-project');
    (await until(() => find(`[data-component-id="${component}"]`), component)).click();
    return until(() => find(`[data-parameter="${key}"]`), key);
  }

  async function setBreakpoint(value) {
    await click('simulation-settings-btn');
    setInput(await until(() => test('job-breakpoint-input'), '断点输入'), value);
    await click('simulation-apply');
    await until(() => !test('studio-dialog'), '应用断点');
  }

  async function inputCount(scope, count) {
    await click('dock-tab-probes');
    const panel = await until(() => test('probe-tree-panel'), '测量面板');
    if (panel.querySelector('[data-probe-key]') || !test('place-scope')) throw Error('测量面板未切换到示波器接线');
    const section = await until(() => panel.querySelector(`[data-scope-id="${scope}"]`)?.parentElement, '选择示波器');
    const input = await until(() => section.querySelector('[data-testid="scope-input-count"]'), '示波器端口设置');
    setInput(input, String(count));
    const apply = section.querySelector('[data-testid="scope-input-apply"]');
    await until(() => !apply.disabled, '应用端口数量');
    apply.click();
    await click('dialog-close');
    await until(() => !test('studio-dialog'), '关闭端口设置');
  }

  async function measureNode(ui, scope, input, component, port, type = 'MeasurementProbe', target) {
    await ui.press(ui.pin(scope, input));
    await ui.press(target ?? ui.pin(component, port));
    const field = await until(() => test('meter-type'), '选择电气测量');
    if (field.value !== type) {
      setInput(field, type);
      await ui.frame();
    }
    if (type === 'MeasurementProbe' && test('meter-reference')?.value !== '0') throw Error('电压表未选用本地参考点');
    if (type === 'Ammeter') {
      const branches = await until(() => test('meter-branch'), '选择电流支路');
      const chosen = [...branches.options].find(item => item.text.endsWith(' → ' + component + '.' + port) ||
        item.text.startsWith(component + '.' + port + ' → '));
      if (!chosen) throw Error('未找到测量支路 ' + branches.innerText);
      setInput(branches, chosen.value);
      await ui.frame();
      const positive = chosen.text.startsWith(component + '.' + port + ' → ') === (port === 'n');
      if (!positive) await click('meter-reverse');
    }
    await click('insert-meter');
    await until(() => !test('meter-dialog'), '完成插表');
    await ui.frame();
  }

  async function connectDriveScope() {
    const ui = await driveCanvas();
    const { pin, pins, pwm, press, place, canvas } = ui;
    const saved = pins().find(p => p.instanceId.startsWith('Scope_') && p.portId === 'in1');
    if (saved) return saved.instanceId;
    const scope = await place('Scope');
    await measureNode(ui, scope, 'in1', 'C1', 'p');
    await press(pin(scope,'in2'));
    await press(pin('Q1','gateState'));
    await press(pin(scope,'in3'));
    await press(pin(pwm,'commandDuty'));
    if (loadTest) await measureNode(ui, scope, 'in4', 'load', 'n', 'Ammeter');
    await until(() => +canvas.dataset.measurementCount === (loadTest ? 4 : 3), '输出电压、门极和实际占空比接线');
    return scope;
  }

  async function connectScope(scope) {
    await inputCount(scope, 1);
    await inputCount(scope, 2);
    const { pin, place, press, canvas } = await driveCanvas();
    const source = await place('Constant');
    await press(pin(scope,'in2'));
    await press(pin(source,'out'));
    await until(() => +canvas.dataset.measurementCount === 2, '独立常量与输出电压接线');
  }

  async function driveCanvas() {
    const canvas = await until(() => test('schematic-canvas')?.dataset.ports && test('schematic-canvas'), '电路端口');
    const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const pin = (id, port) => JSON.parse(canvas.dataset.ports).find(p => p.instanceId === id && p.portId === port);
    const point = (x, y) => ({ x: +canvas.dataset.panX + x * +canvas.dataset.zoom, y: +canvas.dataset.panY + y * +canvas.dataset.zoom });
    const options = p => {
      const box = canvas.getBoundingClientRect();
      return { bubbles: true, clientX: box.left + p.x, clientY: box.top + p.y, pointerId: 1 };
    };
    const press = async p => {
      canvas.dispatchEvent(new PointerEvent('pointerdown', options(p)));
      await frame();
    };
    const pins = () => JSON.parse(canvas.dataset.ports);
    const pwm = await until(() => pins().find(p => p.portId === 'ref' &&
      pin(p.instanceId, 'in') && pin(p.instanceId, 'out'))?.instanceId, '普通 PWM 元件');
    const controller = 'PI1';
    if (pin('self','duty') || pin('self','vout')) throw Error('存在未连接的旧信号边界');
    canvas.dataset.inspectWires = '1';
    canvas.dispatchEvent(new PointerEvent('pointermove', options(pin(pwm, 'in'))));
    const wires = () => JSON.parse(canvas.dataset.wires || '[]');
    const wire = (a, b) => wires().find(w => [w.from, w.to].every(ep =>
      [a, b].some(p => p.instanceId === ep.instanceId && p.portId === ep.portId)));
    const removeWire = async (a, b) => {
      const {path} = await until(() => wire(a, b), '读取端子连线 ' + a.instanceId + ' → ' + b.instanceId);
      const segments = path.slice(1).map((p, i) => ({
        x: (path[i].x + p.x) / 2, y: (path[i].y + p.y) / 2,
        length: Math.hypot(p.x - path[i].x, p.y - path[i].y),
      }));
      await press(segments.sort((a,b) => b.length - a.length)[0]);
      await click('canvas-delete-wire');
      await until(() => !wire(a, b) && test('job-run-btn').disabled, '断开驱动后禁止运行');
    };
    const place = async type => {
      const old = new Set(pins().map(p => p.instanceId));
      const target = { x: Math.min(...pins().map(p => p.x)) + 40 * +canvas.dataset.zoom,
        y: Math.max(...pins().map(p => p.y)) + 88 * +canvas.dataset.zoom };
      const dataTransfer = new DataTransfer();
      test('library-' + type).dispatchEvent(new DragEvent('dragstart', {bubbles:true, dataTransfer}));
      canvas.dispatchEvent(new DragEvent('drop', { ...options(target), dataTransfer }));
      const id = await until(() => pins().find(p => !old.has(p.instanceId) &&
        p.instanceId.startsWith(type + '_'))?.instanceId, '拖入 ' + type);
      await click('canvas-fit');
      await frame();
      return id;
    };
    const returnBus = async () => {
      const cap = pin('C1','n');
      await press({x:cap.x, y:cap.y + 14 * +canvas.dataset.zoom});
      const lead = JSON.parse(canvas.dataset.selectedSegment ?? '[]');
      if (lead.length < 2) throw Error('未选中电容回流引线');
      const y = Math.max(...lead.map(p => point(p.x,p.y).y));
      const junction = id => ({ x: pin(id, id === 'D1' ? 'p' : 'n').x, y });
      const span = (a,b) => ({ x: (junction(a).x + junction(b).x) / 2, y });
      return { junction, span, stub:{ x:cap.x, y:(cap.y+y)/2 } };
    };
    return { canvas, frame, pin, point, options, press, pwm, controller, pins, wire, removeWire, place, returnBus };
  }

  async function testFixedDrive() {
    const { canvas, frame, pin, options, press, pwm, controller, pins, wire, removeWire, place } = await driveCanvas();
    const position = () => (pin(pwm,'in').x - +canvas.dataset.panX) / +canvas.dataset.zoom;
    const existing = pins().find(p => p.instanceId.startsWith('Constant_'));
    if (existing) {
      await until(() => wire(existing, pin(pwm,'in')) && !test('job-run-btn').disabled, '重开后保留固定驱动');
      const value = await inspectPart(existing.instanceId, 'value');
      const saved = value.value;
      // 通用常量允许大于 1 的实数，输入端使用普通数值校验。
      setInput(value, 'bad');
      await until(() => test('parameters-error') && test('parameters-apply').disabled, '拒绝非法数值');
      setInput(value, '0.4');
      await click('parameters-apply');
      await click('dialog-close');
      await until(() => !test('job-run-btn').disabled, '常量改值后更新驱动');
      return send('/result', { saved, position: position() });
    }
    await until(() => !test('job-run-btn').disabled, '原控制回路编译');
    await removeWire(pin(controller, 'out'), pin(pwm,'in'));
    await press(pin(controller,'out'));
    await press(pin(pwm,'in'));
    await until(() => !test('job-run-btn').disabled, '从 PI 直接接回 PWM');
    await removeWire(pin('Q1','drive'), pin(pwm,'out'));
    await press(pin('Q1','drive'));
    await press(pin(pwm,'out'));
    await until(() => wire(pin('Q1','drive'), pin(pwm,'out')) && !test('job-run-btn').disabled, '接回门极');
    const a = pin(pwm, 'in'), b = pin(pwm, 'out'), previous = position();
    const start = { x: (a.x+b.x)/2, y: (a.y+b.y)/2 };
    const end = { x: start.x + 60 * +canvas.dataset.zoom, y: start.y };
    await press(start);
    canvas.dispatchEvent(new PointerEvent('pointermove', { ...options(end), buttons:1 }));
    await frame();
    canvas.dispatchEvent(new PointerEvent('pointerup', options(end)));
    await until(() => position() > previous + 25, '移动 PWM');
    await removeWire(pin(controller, 'out'), pin(pwm,'in'));
    const name = await place('Constant');
    setInput(await inspectPart(name, 'value'), '0.35');
    await click('parameters-apply');
    await click('dialog-close');
    await press(pin(name,'out'));
    await press(pin(pwm,'in'));
    await until(() => wire(pin(name, 'out'), pin(pwm,'in')) && !test('job-run-btn').disabled, '固定占空比');
    const moved = position();
    const result = await runAndSaveDrive(canvas);
    const reopened = await driveCanvas();
    await reopened.removeWire(reopened.pin(name,'out'), reopened.pin(pwm,'in'));
    await reopened.press(reopened.pin(controller,'out'));
    await reopened.press(reopened.pin(pwm,'in'));
    await until(() => reopened.wire(reopened.pin(controller,'out'), reopened.pin(pwm,'in')) &&
      !test('job-run-btn').disabled, '重新接回 PI 闭环');
    await send('/result', { ...result, pwm, position: moved });
  }

  const channel = (kind, ...ids) => kind + JSON.stringify(ids);
  const scopeChannel = (control, id) => [...scopeDocument().querySelectorAll('[data-testid="' + control + '"]')]
    .find(item => item.dataset.signalId === id);
  async function saveCircuit() {
    const from = replies.length;
    await click('save-project-btn');
    const saved = await until(() => replies.slice(from).find(m =>
      m.type === 'circuit.saved.v1' || m.type === 'project.saved'), '保存通用电路');
    if (saved.type === 'project.saved') return saved.payload.sourcePath;
    const path = saved.payload.path;
    await reply('project.loaded', from, p => p.sourcePath === path);
    return path;
  }

  async function runAndSaveDrive(canvas, soloGate = false) {
    if (+canvas.dataset.wireErrors) throw Error('电路存在接线错误');
    await connectDriveScope();
    await click('simulation-settings-btn');
    setInput(await until(() => test('circuit-endTime'), '停止时间'), '0.001');
    setInput(test('circuit-samplePeriod'), '0.00001');
    await click('simulation-apply');
    const from = replies.length;
    await click('job-run-btn');
    const result = await reply('job.status', from, p => p.status === 'completed');
    const wave = await reply('run.loaded', from, p => p.runId === result.runId && p.complete);
    if (wave.engine !== 'circuit-l1/1' || !wave.simulated || !frozen.circuitPlanDigest ||
        frozen.frozenRevision !== result.frozenRevision) throw Error('运行身份或冻结修订不符');
    const channels = new Map(wave.signals);
    const gate = channel('G','Q1');
    for (const id of [gate, channel('Y','PWM1'), channel('V','out','0')]) {
      if (!channels.has(id)) throw Error('缺少通用波形 ' + id);
    }
    await until(() => +test('scope-waveform')?.dataset.drawnTracks > 0, '显示实际仿真波形');
    if (soloGate) {
      const solo = await until(() => scopeChannel('scope-solo', gate), '门极状态');
      solo.click();
      await until(() => test('scope-waveform')?.dataset.trackCount === '1', '单独显示门极状态');
    }
    popup?.close();
    return { ...result, planDigest: frozen.circuitPlanDigest, path: await saveCircuit() };
  }

  async function testIgbt() {
    const { canvas, frame, pin, press, pwm, removeWire } = await driveCanvas();
    const threshold = await inspectPart('Q1', 'thresholdVoltage');
    if (igbtVoltage === 4) {
      setInput(threshold, '6');
      await click('parameters-apply');
    } else if (+threshold.value !== 6) throw Error('重开后 IGBT 阈值未保留');
    await click('dialog-close');
    await frame();
    for (const [id, port] of [[pwm,'out'], [pwm,'ref'], ['Q1','drive']]) {
      const p = pin(id, port);
      if (p?.domain !== 'electrical' || p.role !== 'terminal') {
        throw Error(`${id}.${port} 不是普通电气端子：${JSON.stringify(p)}`);
      }
    }
    if (igbtVoltage === 4) {
      await removeWire(pin('Q1','n'), pin(pwm,'ref'));
      await press(pin('Q1','n'));
      await press(pin(pwm,'ref'));
      await until(() => !test('job-run-btn').disabled && canvas.dataset.refCount === '1', '发射极接回负端');
      await click('canvas-undo');
      await until(() => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled, '撤销接线');
      await click('canvas-redo');
      await until(() => canvas.dataset.refCount === '1' && !test('job-run-btn').disabled, '恢复接线');
    } else if (canvas.dataset.refCount !== '1') throw Error('重开工程后参考端丢失');
    const voltage = await inspectPart(pwm, 'gateVoltage');
    if (igbtVoltage === 12 && +voltage.value !== 4) throw Error('重开后 PWM 电压未保留');
    setInput(voltage, String(igbtVoltage));
    await click('parameters-apply');
    await click('dialog-close');
    return send('/result', await runAndSaveDrive(canvas, true));
  }

  async function testPwmStep() {
    const { canvas, pin, pwm, wire, place, pins, press, removeWire } = await driveCanvas();
    const field = key => find(`[data-parameter="${key}"]`);
    if (pwmStep === 'reopen') {
      const source = await until(() => pins().find(p => p.instanceId.startsWith('Step_') &&
        p.portId === 'out' && wire(p, pin(pwm,'in'))), '重开后的阶跃输出端');
      const id = source.instanceId;
      await until(() => !test('job-run-btn').disabled, '重开后保留 PWM 驱动');
      await inspectPart(id, 'stepTime');
      const saved = { id, stepTime: +field('stepTime').value, initialValue: +field('initialValue').value,
        finalValue: +field('finalValue').value };
      await click('dialog-close');
      await click('simulation-settings-btn');
      const end = await until(() => test('circuit-endTime'), '重开后的停止时间');
      return send('/result', { saved, endTime: +end.value });
    }
    const id = await place('Step');
    setInput(await inspectPart(id, 'stepTime'), '0.0004');
    setInput(field('initialValue'), '0.2');
    setInput(field('finalValue'), '0.6');
    await click('parameters-apply');
    await click('dialog-close');
    // 输入只允许一个来源。先断开控制器，再接入阶跃。
    await removeWire(pin('PI1','out'), pin(pwm,'in'));
    await press(pin(id,'out'));
    await press(pin(pwm,'in'));
    await until(() => wire(pin(id,'out'), pin(pwm,'in')) && !test('job-run-btn').disabled, '阶跃替换 PI 驱动');
    const finalValue = await inspectPart(id, 'finalValue');
    if (+finalValue.value !== 0.6) throw Error('接线后阶跃参数丢失');
    setInput(finalValue, '0.7');
    await click('parameters-apply');
    await click('dialog-close');
    return send('/result', { id, ...await runAndSaveDrive(canvas) });
  }

  async function testEditorDraft() {
    const { canvas, frame, press, returnBus, pin } = await driveCanvas();
    const key = async (key, ctrlKey = false) => {
      canvas.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key, ctrlKey }));
      await frame();
    };
    // 在真实窗口中复制负载，副本不能偷偷接到原网络。
    const a = pin('load','p'), b = pin('load','n');
    await press({ x: (a.x+b.x)/2, y: (a.y+b.y)/2 });
    canvas.dispatchEvent(new PointerEvent('pointerup', { bubbles:true, pointerId:1 }));
    await key('c', true);
    await key('v', true);
    const clone = () => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('load_'));
    await until(() => clone() && test('job-run-btn').disabled, '粘贴独立负载');
    await click('canvas-undo');
    await until(() => !clone() && !test('job-run-btn').disabled, '撤销粘贴');
    await press((await returnBus()).span('D1','C1'));
    await click('canvas-delete-wire');
    await until(() => canvas.dataset.wireGaps === '1', '创建未闭合的草稿');
    await click('dock-tab-project');
    await click('export-draft-btn');
    const answer = await reply('editorDraft.result.v1');
    if (!answer.error || !draftOutput) throw Error('冒烟模式应抑制原生文件弹窗并返回可定位错误');
    await click('dialog-close');
    await click('canvas-undo');
    await until(() => canvas.dataset.wireGaps === '0', '撤销断线');
    const importFile = async text => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([text], '独立草稿.ddraft', { type:'application/json' }));
      const input = test('draft-file-input');
      input.files = transfer.files;
      input.dispatchEvent(new Event('change', { bubbles:true }));
      await frame();
    };
    await importFile(draftOutput);
    await until(() => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled, '恢复断口后保持运行阻断');
    await click('canvas-undo');
    await until(() => canvas.dataset.wireGaps === '0', '一次撤销恢复原件');
    const conflicting = JSON.parse(draftOutput);
    conflicting.base.digest = 'a'.repeat(64);
    await importFile(JSON.stringify(conflicting));
    await click('draft-copy');
    await until(() => test('draft-return-btn') && !test('trust-gate-banner') &&
      test('schematic-canvas').dataset.wireGaps === '1', '隔离无授权的冲突副本');
    await click('draft-return-btn');
    await click('discard-btn');
    await until(() => !test('draft-return-btn') && test('schematic-canvas').dataset.wireGaps === '0', '返回原件');
    return send('/result', { restored:true });
  }

  async function testVoltageProbe() {
    const ui = await driveCanvas();
    const { canvas, place, press, pin, pins, wire } = ui;
    const count = editorTest === 'differential' ? 3 : 2;
    const scopePin = pins().find(p => p.instanceId.startsWith('Scope_') && p.portId === 'in1');
    if (!scopePin) {
      const meter = await place('MeasurementProbe');
      const scope = await place('Scope');
      await press(pin(meter, 'p'));
      await press(editorTest === 'differential' ? pin('L1', 'p') : pin('load', 'p'));
      await until(() => test('job-run-btn').disabled, '表笔未接完时阻止运行');
      await press(editorTest === 'differential' ? pin('L1', 'n') : pin('load', 'n'));
      await press(pin(meter, 'n'));
      await press(pin(meter, 'out'));
      await press(pin(scope, 'in1'));
      await measureNode(ui, scope, 'in2', 'C1', 'p');
      if (count === 3) await measureNode(ui, scope, 'in3', 'L1', 'p');
      if (+canvas.dataset.measurementCount !== count) throw Error('电压表或参考通道未接通');
      await until(() => !test('job-run-btn').disabled, '表笔与示波器接线完成后可运行');
      return send('/result', { meter, reopened: false, path: await saveCircuit() });
    }
    const meter = await until(() => pins().find(p => p.instanceId.startsWith('MeasurementProbe_') &&
      p.portId === 'out' && wire(p, scopePin))?.instanceId, '重开示波器与电压表接线');
    if (+canvas.dataset.measurementCount !== count || +canvas.dataset.wireErrors) throw Error('重开后电压表接线异常');
    await click('job-run-btn');
    const job = await reply('job.status', 0, p => p.status === 'completed');
    const details = await until(() => test('scope-details'), '查看示波器读数');
    if (details.getAttribute('aria-expanded') !== 'true') details.click();
    const readings = id => {
      const row = scopeChannel('scope-reading', id);
      const values = row && [row.cells[1].textContent, row.cells[2].textContent];
      return values?.every(v => v.includes('V')) && values;
    };
    const reference = await until(() => readings(channel('V','out','0') + (count === 2 ? ' · 通道 2' : '')), '输出电压参考通道读数');
    const pair = editorTest === 'differential' ? ['sw','out'] : ['out','0'];
    const values = await until(() => readings(channel('V',...pair)), '电压表双光标读数');
    popup?.close();
    return send('/result', { meter, reopened: true, reference, readings: values, outDir: job.outDir, planDigest: frozen.circuitPlanDigest, path: frozen.sourcePath });
  }

  async function testWireBranches() {
    const { canvas, frame, pin, point, options, press, returnBus } = await driveCanvas();
    const added = () => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('R_'))?.instanceId;
    if (added()) {
      await until(() => canvas.dataset.electricalTaps === '2' && canvas.dataset.wireErrors === '0' &&
        canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '重开并联电阻并等待接线预检通过');
      return send('/result', { id: added() });
    }
    // 回流线在 D1、C1 处有两个分支，PWM 穿越处没有接点，不能按整网或拐角删除。
    const { junction, span, stub } = await returnBus();
    const middle = span('D1','C1');
    const selected = () => JSON.parse(canvas.dataset.selectedSegment ?? 'null');
    const checkMiddle = () => {
      if (!['D1','C1'].every(id => selected()?.some(p => {
        const hit = point(p.x,p.y), expected = junction(id);
        return Math.hypot(hit.x-expected.x, hit.y-expected.y) < 1;
      }))) {
        throw Error(`选中了相邻线段：${canvas.dataset.selectedSegment}`);
      }
    };
    await press(middle);
    checkMiddle();
    const blue = p => {
      const scale = canvas.width / canvas.getBoundingClientRect().width;
      const [r,g,b] = canvas.getContext('2d').getImageData(Math.round(p.x * scale), Math.round(p.y * scale), 1, 1).data;
      return b > 160 && b > g + 70 && r < 90;
    };
    // 中点为白底拖动手柄，分别检查它两侧的选中笔画和三条未选中分支。
    const quarter = (junction('C1').x - junction('D1').x) / 4;
    if (![middle.x - quarter, middle.x + quarter].every(x => blue({ x, y: middle.y }))) {
      throw Error('选中线段未完整高亮');
    }
    const outside = [span('Vin','D1'), span('C1','load'), { x: stub.x, y: (stub.y + pin('C1','n').y) / 2 }];
    const highlighted = outside.filter(blue);
    if (highlighted.length) {
      await press({ x: 4, y: 4 });
      if (!highlighted.every(blue)) throw Error('高亮越过分支结点 ' + JSON.stringify(highlighted));
      await press(middle);
      checkMiddle();
    }
    await diagram('segment-selected');
    await click('canvas-delete-wire');
    await until(() => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled, '删除单段后断路保护');
    await diagram('segment-open');
    await press(middle);
    if (selected()) throw Error('已删除的线段仍可选');
    await press(span('C1','load'));
    if (!selected()) throw Error('误删相邻回流线');
    await click('canvas-undo');
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '撤销断线');
    await press(middle);
    checkMiddle();
    await click('canvas-delete-wire');
    await click('canvas-reconnect-wire');
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '接回两个结点之间的线段');
    await press(stub);
    await click('canvas-delete-wire');
    await press(pin('C1','n'));
    await press(junction('C1'));
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '从电容端子接回回流线');
    const dataTransfer = new DataTransfer();
    test('library-R').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
    const top = pin('load','p'), bottom = pin('load','n');
    const branch = { x:top.x + 160 * +canvas.dataset.zoom, y:(top.y+bottom.y)/2 };
    canvas.dispatchEvent(new DragEvent('drop', { ...options(branch), dataTransfer }));
    const id = await until(added, '放置并联电阻');
    await press(pin(id,'p'));
    await press({ x:(pin('C1','p').x + top.x)/2, y:pin('L1','n').y });
    await until(() => canvas.dataset.electricalTaps === '1' && test('job-run-btn').disabled, '仅接好一端时禁止运行');
    await press(pin(id,'n'));
    const ground = span('C1','load');
    canvas.dispatchEvent(new PointerEvent('pointermove', { ...options(ground), buttons: 1 }));
    await frame();
    canvas.dispatchEvent(new PointerEvent('pointerup', options(ground)));
    await until(() => canvas.dataset.electricalTaps === '2' && !test('job-run-btn').disabled, '另一端拖到回流线');
    return send('/result', { id, ...await runAndSaveDrive(canvas) });
  }

  async function testSeriesRewire() {
    const { canvas, pin, point, options, press } = await driveCanvas();
    const added = () => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('R_'))?.instanceId;
    const ready = () => canvas.dataset.wireGaps === '0' && canvas.dataset.wireErrors === '0' &&
      !test('job-run-btn').disabled && !test('save-project-btn').disabled;
    // 在 Q1 的引脚命中区外点选导线；只核对两端，不依赖自动布线的拐点和路径方向。
    async function selectInput(id, port) {
      const q = pin('Q1', 'p'), other = pin(id, port);
      await press({ x: q.x - 14 * +canvas.dataset.zoom, y: q.y });
      const path = JSON.parse(canvas.dataset.selectedSegment ?? '[]');
      const matches = p => [path[0], path.at(-1)].some(end => {
        if (!end) return false;
        const pos = point(end.x, end.y);
        return Math.hypot(pos.x - p.x, pos.y - p.y) < 1;
      });
      if (!test('canvas-delete-wire') || !matches(q) || !matches(other)) {
        throw Error(`未选中 ${id}.${port} 与 Q1.p 之间的电气线：${canvas.dataset.selectedSegment}`);
      }
    }
    if (series === 'reopen') {
      const id = await until(added, '重开后的串联电阻');
      await until(ready, '重开后无断路且可运行');
      await selectInput(id, 'n');
      await click('canvas-delete-wire');
      await until(() => test('job-run-btn').disabled, '重新断开串联支路');
      await press(pin('Q1', 'p'));
      await press(pin(id, 'n'));
      await until(ready, '从集电极反向接回电阻');
      return send('/result', { id });
    }
    await selectInput('Vin', 'p');
    await click('canvas-delete-wire');
    await until(() => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled, '断开输入线');
    const dataTransfer = new DataTransfer();
    test('library-R').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
    const position = { x:pin('Vin','p').x - 20 * +canvas.dataset.zoom, y:pin('Q1','p').y };
    canvas.dispatchEvent(new DragEvent('drop', { ...options(position), dataTransfer }));
    const id = await until(added, '在 Vin 上方放置普通电阻');
    await press(pin(id, 'n'));
    await press(pin('Q1', 'p'));
    if (test('canvas-wire-hint') || !test('job-run-btn').disabled) throw Error('串联电阻只接一端时接线或运行状态错误');
    await selectInput(id, 'n');
    await press(pin('Vin', 'p'));
    await press(pin(id, 'p'));
    await until(ready, '串联接线完成后清除断路并允许保存和运行');
    const vin = pin('Vin', 'p');
    await press({ x: vin.x, y: vin.y - 12 * +canvas.dataset.zoom });
    const lead = JSON.parse(canvas.dataset.selectedSegment ?? '[]');
    const left = pin(id, 'p');
    if (!lead.length || !lead.some(p => point(p.x, p.y).x < left.x - 1)) {
      throw Error(`Vin 引线未从电阻左侧接入：${canvas.dataset.selectedSegment}`);
    }
    await diagram('series-rewired');
    const result = await runAndSaveDrive(canvas, true);
    return send('/result', { id, ...result });
  }

  async function run() {
    if (editorTest === 'output-ammeter') {
      await reply('project.loaded');
      const ui = await driveCanvas();
      const { pin, place, press, canvas, wire } = ui;
      const scope = await place('Scope');
      await measureNode(ui, scope, 'in1', 'Vin', 'p');
      await press(pin(scope, 'in2'));
      await press(pin('Vout', 'out'));
      await until(() => +canvas.dataset.measurementCount === 2, '接通输入电压与 PI 反馈电压');
      // 点中电感与电容之间的导线，避免直接点端子跳过分支选择。
      const left = pin('L1', 'n'), right = pin('C1', 'p');
      await measureNode(ui, scope, 'in3', 'L1', 'n', 'Ammeter', { x: (left.x + right.x) / 2, y: left.y });
      const meter = ui.pins().find(p => p.instanceId.startsWith('Ammeter_') && p.portId === 'out');
      if (!meter || !wire(meter, pin(scope, 'in3')) || +canvas.dataset.measurementCount !== 3 ||
          +canvas.dataset.wireErrors) throw Error('电流表未接入第三通道。' + document.body.innerText.slice(0, 320));
      await click('job-run-btn');
      const job = await reply('job.status', 0, p => p.status === 'completed');
      const wave = await reply('run.loaded', 0, p => p.runId === job.runId && p.complete);
      await until(() => +test('scope-waveform')?.dataset.drawnTracks === 3, '显示输入电压、反馈电压与电感电流');
      popup?.close();
      return send('/result', { meter: meter.instanceId, channels: wave.signals, outDir: job.outDir, path: await saveCircuit() });
    }
    if (editorTest === 'two-scopes') {
      await reply('project.loaded');
      const { pin, pins, place, press, pwm, canvas, frame } = await driveCanvas();
      const a = await place('Scope');
      const b = await place('Scope');
      for (const id of [a, b]) {
        await press(pin(id, 'in1'));
        await press(pin('Q1', 'gateState'));
      }
      await press(pin(b, 'in3'));
      await press(pin('C1', 'p'));
      await click('insert-meter');
      await until(() => +canvas.dataset.measurementCount === 3, '接通两台示波器');
      await click('simulation-settings-btn');
      setInput(await until(() => test('circuit-endTime'), '停止时间'), '0.002');
      setInput(test('circuit-samplePeriod'), '0.000001');
      setInput(test('job-breakpoint-input'), '500');
      await click('simulation-apply');
      const open = async id => {
        const inputs = pins().filter(p => p.instanceId === id);
        const box = canvas.getBoundingClientRect();
        canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
          clientX: box.left + inputs[0].x + 40 * +canvas.dataset.zoom,
          clientY: box.top + inputs.reduce((y, p) => y + p.y, 0) / inputs.length }));
        await until(() => popup?.document.querySelector('[data-testid="scope-window"]')?.dataset.scopeId === id, id);
        return popup;
      };
      const first = await open(a), second = await open(b);
      if (first === second || first.closed) throw Error('两台示波器复用了窗口');
      await click('job-run-btn');
      const pause = await reply('job.status', 0, p => p.status === 'paused');
      const trace = win => win.document.querySelector('[data-testid="scope-waveform"]');
      await until(() => trace(first)?.dataset.drawnTracks === '1' && trace(second)?.dataset.drawnTracks === '2' &&
        trace(first).dataset.envelope === 'true' && trace(second).dataset.envelope === 'true', '暂停时两台示波器绘制独立包络');
      const names = win => [...win.document.querySelectorAll('[data-testid="scope-solo"]')].map(btn => btn.dataset.signalId);
      const gate = channel('G','Q1'), out = channel('V','out','0');
      if (JSON.stringify(names(first)) !== JSON.stringify([gate]) ||
          JSON.stringify(names(second)) !== JSON.stringify([gate, out])) throw Error('接线归属错误');
      const chart = trace(first);
      const initial = chart.dataset.drawnWindow;
      const rect = chart.getBoundingClientRect();
      chart.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: -100,
        clientX: rect.left + +chart.dataset.plotLeft + 40, clientY: rect.bottom - 5 }));
      await until(() => chart.dataset.drawnWindow !== initial, '第一台缩放');
      const frozen = chart.dataset.drawnWindow;
      await click('job-resume-btn');
      const done = await reply('run.loaded', 0, p => p.runId === pause.runId && p.complete);
      await until(() => +JSON.parse(trace(second).dataset.drawnWindow)[1] >= 0.002, '第二台跟随至末点');
      await frame();
      if (trace(first).dataset.drawnWindow !== frozen) throw Error('恢复时覆盖了第一台的手动窗口');
      first.document.querySelector('[data-testid="scope-follow"]').click();
      await until(() => +JSON.parse(trace(first).dataset.drawnWindow)[1] >= 0.002, '第一台恢复跟随');
      first.close();
      second.close();
      return send('/result', { channels: done.signals, start: pause.D, end: done.D });
    }
    if (editorTest === 'redock') {
      await reply('project.loaded');
      const { pin, place, press, pwm, canvas } = await driveCanvas();
      const scope = await place('Scope');
      await press(pin(scope, 'in1'));
      await press(pin('Q1', 'gateState'));
      await press(pin(scope, 'in2'));
      const cap = pin('C1', 'p');
      await press(cap);
      await click('insert-meter');
      await click('simulation-settings-btn');
      setInput(await until(() => test('circuit-endTime'), '停止时间'), '0.002');
      setInput(test('circuit-samplePeriod'), '0.000001');
      await click('simulation-apply');
      await click('job-run-btn');
      const wave = await reply('run.loaded', 0, p => p.complete && p.D === 2001);
      if (wave.signals.length !== 2 || !new Map(wave.signals).has(channel('V','out','0')) ||
          !new Map(wave.signals).has(channel('G','Q1'))) throw Error('示波器未按两路接线记录');
      return checkScope();
    }
    if (editorTest === 'draft') {
      await reply('project.loaded');
      return testEditorDraft();
    }
    if (meterTest) {
      await reply('project.loaded');
      return testVoltageProbe();
    }
    if (series) {
      await reply('project.loaded');
      return testSeriesRewire();
    }
    if (branchTest) {
      await reply('project.loaded');
      return testWireBranches();
    }
    if (igbtVoltage) {
      await reply('project.loaded');
      return testIgbt();
    }
    if (pwmStep) {
      await reply('project.loaded');
      return testPwmStep();
    }
    if (loadTest) {
      await reply('project.loaded');
      const canvas = await until(() => test('schematic-canvas')?.dataset.ports && test('schematic-canvas'), '电路图');
      const pin = () => JSON.parse(canvas.dataset.ports).find(p => p.instanceId === 'load' && p.portId === 'resistance');
      if (!pin()) throw Error('未显示阻值输入');
      const step = await inspectPart('LoadStep', 'stepTime');
      if (+step.value === 0.0004) {
        const saved = step.value;
        await click('dialog-close');
        const ui = await driveCanvas();
        await ui.removeWire(ui.pin('LoadStep','out'), pin());
        await ui.press(ui.pin('LoadStep','out'));
        await ui.press(pin());
        await until(() => !test('job-run-btn').disabled, '重接负载阻值输入');
        return send('/result', { saved });
      }
      setInput(step, '0.0004');
      setInput(find('[data-parameter="initialValue"]'), '12');
      setInput(find('[data-parameter="finalValue"]'), '9');
      await click('parameters-apply');
      await click('dialog-close');
      return send('/result', await runAndSaveDrive(canvas));
    }
    if (driveTest) {
      await reply('project.loaded');
      return testFixedDrive();
    }
    if (new URLSearchParams(location.search).get('surface') === 'control') {
      const edit = async (component, key, value) => {
        setInput(await inspectPart(component, key), value);
        await click('parameters-apply');
        await until(() => test('active-project').textContent.includes('*'), '示例草稿');
        await click('dialog-close');
      };
      const insert = async type => {
        const canvas = await until(() => test('schematic-canvas')?.dataset.ports && test('schematic-canvas'), '空白画布');
        const item = await until(() => test('library-' + type), '元件库 ' + type);
        const box = canvas.getBoundingClientRect();
        const dataTransfer = new DataTransfer();
        item.dispatchEvent(new DragEvent('dragstart', { bubbles:true, dataTransfer }));
        canvas.dispatchEvent(new DragEvent('drop', { bubbles:true, dataTransfer,
          clientX:box.left + box.width/2, clientY:box.top + box.height/2 }));
        return until(() => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith(type + '_'))?.instanceId,
          '放置 ' + type);
      };
      const pi = await insert('PI');
      await edit(pi, 'kp', '0.023');
      await click('mode-btn-circuit');
      const voltage = await insert('Voltage');
      await edit(voltage, 'value', '30');
      await click('mode-btn-control');
      const control = (await inspectPart(pi, 'kp')).value;
      await click('dialog-close');
      await insert('Scope');
      await click('mode-btn-scope');
      await until(() => test('scope-window') && test('active-project'), '查看独立窗口波形');
      popup.close();
      await until(() => popup.closed, '关闭示波器');
      await click('mode-btn-circuit');
      const circuit = (await inspectPart(voltage, 'value')).value;
      await click('dialog-close');
      const drawing = await diagram('demo');
      await click('new-model-btn');
      await click('new-signal-demo');
      await click('discard-btn');
      await until(() => test('library-Step') && test('active-project').textContent.includes('signal-demo'), '信号源示例');
      await click('canvas-fit');
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const canvas = test('schematic-canvas');
      await inspectPart('Step1','finalValue');
      await until(() => test('signal-preview'), '查看阶跃预览');
      setInput(find('[data-parameter="finalValue"]'), '3');
      await click('parameters-apply');
      await click('dialog-close');
      await click('simulation-settings-btn');
      setInput(await until(() => test('simulation-step'), '仿真步长'), '-1');
      await until(() => test('simulation-apply').disabled, '拒绝无效步长');
      setInput(test('simulation-step'), '0.01');
      await click('simulation-apply');
      await click('job-run-btn');
      await until(() => test('scope-window') && test('scope-waveform')?.dataset.trackCount === '2' && find('[data-signal-id="Gain1.out"]') &&
        find('.signal-list')?.textContent.includes('101 点'), '本地控制图波形');
      if (find('[data-signal-id="Sum1.out"]') || !find('[data-signal-id="Step1.out"]')) throw Error('未按示波器输入显示通道');
      popup.close();
      await until(() => popup.closed, '关闭本地示波器');
      const box = canvas.getBoundingClientRect();
      const inputs = JSON.parse(canvas.dataset.ports).filter(p => p.instanceId === 'Scope1');
      canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
        clientX:box.left + inputs[0].x + 40 * +canvas.dataset.zoom,
        clientY:box.top + inputs.reduce((y,p) => y+p.y,0) / inputs.length }));
      await until(() => test('scope-window')?.querySelector('.brand-title')?.textContent.includes('Scope1') &&
        test('scope-waveform')?.dataset.trackCount === '2', '双击已接线的示波器重新打开');
      popup.close();
      await send('/result', {control, circuit, drawing});
      return;
    }
    const loaded = await reply('project.loaded');
    const receipt = await until(() => rendered?.payload, 'React render');
    const evidence = { receipt, plan: loaded.normalizedPlan };
    const circuit = editorTest === 'circuit';
    evidence.circuit = await diagram('circuit');
    if (loaded.document.experiment?.wiringVersion !== 2) throw Error('电路不是接线版');
    const scope = await connectDriveScope();
    await setBreakpoint('50');
    await click('job-run-btn');
    evidence.pause = await reply('job.status', 0, p => p.status === 'paused');
    evidence.preview = await reply('run.loaded', 0, p => p.D === 50);
    await until(() => test('job-status-badge')?.textContent.includes('已暂停'), 'paused UI');
    if (!test('mode-btn-control').disabled) throw Error('暂停期间仍允许切换工程');
    await inputCount(scope, 5);
    const { pin } = await driveCanvas();
    await until(() => pin(scope, 'in5'), '暂停期间编辑示波器');
    evidence.editedScope = scope;
    evidence.frozenInputs = frozen.frozenDocument.experiment.wiring.components.find(c => c.id === scope).inputCount ?? 4;
    evidence.pausedAfterEdit = test('job-status-badge').textContent;
    await click('job-resume-btn');
    evidence.baseline = await reply('job.status', 0, p => p.status === 'completed');
    evidence.channels = await reply('run.loaded', 0, p => p.D === 2001);
    if (circuit) {
      await checkScope();
      popup.close();
      await until(() => popup.closed, '关闭独立窗口');
      const { pwm } = await driveCanvas();
      const frequency = await inspectPart(pwm, 'switchFrequency');
      if (+frequency.value !== 100000) throw Error('PWM 未读取原生频率');
      setInput(frequency, '0');
      await until(() => test('parameters-apply').disabled, '无效频率不可应用');
      setInput(frequency, '50000');
      await click('parameters-apply');
      await click('dialog-close');
      await until(() => !test('studio-dialog'), '应用 PWM 设置');
      await click('simulation-settings-btn');
      const end = await until(() => test('circuit-endTime'), 'L1 停止时间');
      if (+end.value !== 0.02 || test('simulation-switch-frequency')) throw Error('L1 与 PWM 参数未分离');
      setInput(end, '0.001005');
      setInput(test('circuit-samplePeriod'), '0.00002');
      setInput(test('job-breakpoint-input'), '');
      await click('simulation-apply');
      await until(() => !test('studio-dialog'), '应用 L1 时间与频率');
      await connectScope(scope);
      const from = replies.length;
      await click('job-run-btn');
      const timed = await reply('job.status', from, p => p.status === 'completed');
      const waveform = await reply('run.loaded', from, p => p.runId === timed.runId && p.D === 52);
      if (timed.S !== 52 || Math.abs(timed.timeS - 0.001005) > 1e-14 ||
          new Map(waveform.signals).get(channel('V','out','0')) !== 52) throw Error('L1 仿真时长、PWM 提交数或波形点数错误');
      evidence.timed = timed;
      await until(() => test('scope-window') && test('scope-waveform')?.dataset.trackCount === '2' &&
        scopeChannel('scope-solo',channel('V','out','0')) &&
        find('[data-signal-id^="Y["]'), '示波器接线通道');
      evidence.path = await saveCircuit();
    }

    if (!circuit) {
      await click('tab-tuning');
      const source = await until(() => test('tuning-source'), 'tuning panel');
      const analyze = async preset => {
        setInput(source, preset);
        const from = replies.length;
        await click('tuning-analyze-btn');
        const result = await reply('tuning.result', from);
        if (!result.ok) throw Error(JSON.stringify(result.diagnostics));
        return result;
      };
      await analyze('buck_c3');
      const displayed = await until(() => test('tuning-c3-result')?.querySelector('pre'), 'C3 design');
      evidence.c3 = JSON.parse(displayed.textContent);
      const pi = await analyze('buck_l0');
      evidence.pi = pi.l1Pi;
      evidence.analysis = pi.buckAnalysis;
      evidence.rates = pi.multirate.rates;
      // PI 是可见的接线元件。整定后直接修改元件参数，不再通过旧实例强制注入。
      await click('tab-schematic');
      setInput(await inspectPart('PI1', 'kp'), String(evidence.pi.kp));
      setInput(find('[data-parameter="ki"]'), String(evidence.pi.ki));
      setInput(find('[data-parameter="bias"]'), String(evidence.pi.bias));
      setInput(find('[data-parameter="initial"]'), '0');
      await click('parameters-apply');
      await click('dialog-close');
      await setBreakpoint('');
      const from = replies.length;
      await click('job-run-btn'); // no save: must freeze the edited in-memory root
      evidence.tuned = await reply('job.status', from, p => p.status === 'completed');
      evidence.path = await saveCircuit();
    }
    popup?.close();
    await send('/result', evidence);
  }
  run().catch(e => send('/result', { error: String(e), stack: e.stack }))
    .finally(() => { if (rendered) post(rendered); });
})();
