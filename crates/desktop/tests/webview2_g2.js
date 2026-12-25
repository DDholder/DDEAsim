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
  let draftOutput;
  webview.postMessage = message => {
    if (editorTest === 'draft' && message.type === 'editorDraft.save.v1') draftOutput = message.payload.text;
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  webview.addEventListener('message', ({ data }) => {
    const { type, payload } = data;
    if (type === 'job.status' && payload.status === 'failed') failure = JSON.stringify(payload);
    if (type === 'run.loaded') {
      // Do not retain the full event history for every preview.
      replies.push({ type, payload: { runId: payload.runId, D: payload.verifiedPrefixD,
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
    await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
    return info;
  }

  async function checkScope() {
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
        return c.dataset.envelope === 'true' && Number(c.dataset.trackCount) === count &&
          Number(c.dataset.drawnTracks) === count && Number(c.dataset.eventCount) === 12001 &&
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
        await capture('scope-drawer', 10);
        await click('scope-expand');
        await capture('scope', 10);
      }
      popup.close();
      return send('/result', { cycles: 6 });
    }
    await click('scope-dock');
    await until(() => document.querySelector('[data-testid="scope-waveform"]'), '手动停靠');
    await capture('scope-drawer', 10);
    if (!find('[data-testid="scope-solo"][data-signal-id="vge"]')) throw Error('旧开关记录缺少换算的栅射电压');
    if (find('[data-testid="scope-solo"]').dataset.signalId !== 'vout') throw Error('未优先展示输出电压');
    const drawer = test('scope-tracks');
    drawer.scrollTop = drawer.scrollHeight;
    await frame();
    if (!drawer.scrollTop) throw Error('无法滚动到末轨');
    await click('scope-expand');
    await until(() => popup && !popup.closed && popup.document.querySelector('[data-testid="scope-details"]'), '独立示波器');
    const chart = await capture('scope', 10);
    const box = chart.getBoundingClientRect();
    for (let i = 0; i < 5; i++) {
      const previous = chart.dataset.drawnWindow;
      chart.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true,
        deltaY: -100, clientX: box.left + Number(chart.dataset.plotLeft) + (box.width - Number(chart.dataset.plotLeft) - 16) / 6 }));
      await until(() => chart.dataset.drawnWindow !== previous, '完成示波器缩放重绘');
      await frame();
    }
    await capture('scope-zoom', 10);
    find('[data-testid="scope-solo"][data-signal-id="vout"]').click();
    await capture('scope-solo', 1);
    await click('scope-show-all');
    await click('scope-details');
    await until(() => test('scope-details').ariaExpanded === 'true', '展开事件及读数');
    await capture('scope-expanded', 10);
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

  async function connectBuckScope() {
    const canvas = test('schematic-canvas');
    const rect = canvas.getBoundingClientRect();
    const screen = (x, y) => ({clientX: rect.left + x, clientY: rect.top + y, bubbles: true});
    const world = (x, y) => screen(+canvas.dataset.panX + x * +canvas.dataset.zoom, +canvas.dataset.panY + y * +canvas.dataset.zoom);
    const drag = async (type, x, y) => {
      const dataTransfer = new DataTransfer();
      test(`library-${type}`).dispatchEvent(new DragEvent('dragstart', { bubbles:true, dataTransfer }));
      canvas.dispatchEvent(new DragEvent('drop', { ...world(x,y), dataTransfer }));
      await until(() => pin(type, type === 'Scope' ? 'in1' : 'out'), '拖入 ' + type);
    };
    const pin = (type, port) => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith(type + '_') && p.portId === port);
    const press = async pos => {
      canvas.dispatchEvent(new PointerEvent('pointerdown', pos));
      await new Promise(resolve => requestAnimationFrame(resolve));
    };
    const port = (type, id) => { const p = pin(type, id); return press(screen(p.x, p.y)); };
    await drag('Scope', 920, 220);
    await drag('Constant', 920, 360);
    await click('canvas-fit');
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    await port('Scope','in1');
    await press(world(600,100));
    if (+canvas.dataset.tapCount !== 1) throw Error('输出母线接线失败：' + test('canvas-wire-hint')?.textContent);
    await port('Scope','in2');
    await port('Constant','out');
    if (+canvas.dataset.measurementCount !== 2) throw Error('独立常量接线失败');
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
    const pwm = await until(() => test('buck-pwm'), '内置 PWM');
    if (!pin('BuckPWM','in')) throw Error('PWM 没有输入引脚');
    return { canvas, frame, pin, point, options, press, pwm };
  }

  async function testFixedDrive() {
    const { canvas, frame, pin, point, options, press, pwm } = await driveCanvas();
    if (test('drive-status')) {
      await until(() => test('drive-status').textContent.includes('35%') && Math.abs(pin('BuckPWM','in').x - point(300,320).x) < 1, '重开后保留驱动和位置');
      const id = JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('Constant_')).instanceId;
      const value = await inspectPart(id, 'value');
      const saved = value.value;
      setInput(value, '35');
      await until(() => test('parameters-error') && test('parameters-apply').disabled, '拒绝超范围占空比');
      setInput(value, '0.4');
      await click('parameters-apply');
      await until(() => test('drive-status').textContent.includes('40%'), '常量改值后更新驱动');
      await send('/result', { saved });
      return;
    }
    await press(point(330,380));
    await until(() => test('canvas-delete-wire'), '点选 PI 占空比连线');
    document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {key:'Delete', bubbles:true, cancelable:true}));
    await until(() => test('drive-status') && test('job-run-btn').disabled, '删除后不得按原闭环运行');
    await click('restore-pi');
    await until(() => !test('job-run-btn').disabled, '恢复闭环');
    await press(point(200,190));
    await click('canvas-delete-wire');
    await until(() => canvas.dataset.driveCount === '0' && test('job-run-btn').disabled, '断开门极');
    await press(pin('Q1','drive'));
    await press(pin('BuckPWM','out'));
    await until(() => canvas.dataset.driveCount === '1' && !test('job-run-btn').disabled, '接回门极');
    const start = point(200,324), end = point(300,320);
    pwm.dispatchEvent(new PointerEvent('pointerdown', options(start)));
    pwm.dispatchEvent(new PointerEvent('pointermove', options(end)));
    pwm.dispatchEvent(new PointerEvent('pointerup', options(end)));
    await until(() => Math.abs(pin('BuckPWM','in').x - point(300,320).x) < 1, '移动 PWM');
    const dataTransfer = new DataTransfer();
    test('library-Constant').dispatchEvent(new DragEvent('dragstart', {bubbles:true, dataTransfer}));
    canvas.dispatchEvent(new DragEvent('drop', { ...options(point(80,360)), dataTransfer }));
    await frame();
    const name = JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('Constant_')).instanceId;
    canvas.dispatchEvent(new MouseEvent('dblclick', options(point(80,360))));
    setInput(await until(() => find('[data-parameter="value"]'), '常量值'), '0.35');
    await click('parameters-apply');
    await click('dialog-close');
    await press(pin(name,'out'));
    await press(pin('BuckPWM','in'));
    await until(() => test('drive-status')?.textContent.includes('35%'), '固定占空比');
    const result = await runAndSaveDrive(canvas);
    await click('restore-pi');
    await until(() => !test('drive-status') && !test('job-run-btn').disabled, '恢复 PI 闭环');
    await send('/result', result);
  }

  async function runAndSaveDrive(canvas, checkVge = false) {
    if (+canvas.dataset.wireErrors) throw Error('开环存在电气接线错误');
    await click('simulation-settings-btn');
    setInput(await until(() => test('simulation-end-time'), '停止时间'), '0.001');
    await click('simulation-apply');
    const from = replies.length;
    await click('job-run-btn');
    const result = await reply('job.status', from, p => p.status === 'completed');
    const wave = await reply('run.loaded', from, p => p.D === 101);
    const channels = new Map(wave.signals);
    if (channels.has('ctrl_pi/p_duty')) throw Error('未运行的 PI 仍有输出');
    if (!channels.has('duty') || !channels.has('gate')) throw Error('缺少开环占空比或门极波形');
    await until(() => test('scope-window') && find('[data-signal-id="gate"]'), '实际开环门极波形');
    if (checkVge) {
      if (!channels.has('vge')) throw Error('原生记录缺少门极电压');
      const solo = await until(() => scopeDocument().querySelector('[data-testid="scope-solo"][data-signal-id="vge"]'), '门极电压通道');
      solo.click();
      await until(() => test('scope-waveform')?.dataset.trackCount === '1', '示波器单独显示门极电压');
    }
    popup.close();
    await click('save-project-btn');
    await reply('project.saved');
    return result;
  }

  async function testIgbt() {
    const { canvas, frame, pin, press, point, options } = await driveCanvas();
    const threshold = await inspectPart('Q1', 'thresholdVoltage');
    if (igbtVoltage === 4) {
      setInput(threshold, '6');
      await click('parameters-apply');
    } else if (+threshold.value !== 6) throw Error('重开后 IGBT 阈值未保留');
    await click('dialog-close');
    await frame();
    for (const [id, port] of [['BuckPWM','out'], ['BuckPWM','ref'], ['Q1','drive']]) {
      const p = pin(id, port);
      if (p?.domain !== 'electrical' || p.role !== 'terminal') {
        throw Error(`${id}.${port} 不是普通电气端子：${JSON.stringify(p)}`);
      }
    }
    if (igbtVoltage === 4) {
      for (const [id, x, y] of [['in',120,100], ['out',600,100], ['0',600,260], ['sw',286,100]]) {
        await press(point(x, y));
        if (canvas.dataset.selectedNet !== id) throw Error(`点选电气线 ${id} 失败：${canvas.dataset.selectedNet}`);
      }
      const emitter = pin('Q1','n'), negative = pin('BuckPWM','ref');
      await press({x: negative.x, y: (emitter.y + negative.y) / 2});
      await click('canvas-delete-wire');
      await until(() => test('drive-status')?.textContent.includes('发射极') && test('job-run-btn').disabled, '负端断开后禁止运行');
      await press(emitter);
      await press(negative);
      await until(() => !test('job-run-btn').disabled && canvas.dataset.netCount === '5', '发射极接回负端');
      await press({x: negative.x, y: (emitter.y + negative.y) / 2});
      await click('canvas-delete-wire');
      const tap = point(286, 102);
      await press(negative);
      await press(tap);
      const connected = () => !test('job-run-btn').disabled && canvas.dataset.electricalTaps === '1';
      await until(connected, '从负端点击已有开关节点导线接入');
      await click('canvas-undo');
      await until(() => canvas.dataset.refCount === '0' && test('job-run-btn').disabled, '撤销接线');
      await click('canvas-redo');
      await until(connected, '恢复接点');
      await click('canvas-undo');
      await frame();
      await press(tap);
      canvas.dispatchEvent(new PointerEvent('pointermove', { ...options(negative), buttons: 1 }));
      await frame();
      canvas.dispatchEvent(new PointerEvent('pointerup', options(negative)));
      await until(connected, '从已有电气线反向拖至负端');
    } else if (canvas.dataset.electricalTaps !== '1' || canvas.dataset.netCount !== '5') {
      throw Error('重开工程后电气接点或网络丢失');
    }
    test('buck-pwm').dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
    const voltage = await until(() => test('pwm-gate-voltage'), 'PWM 门极电压');
    if (igbtVoltage === 12 && +voltage.value !== 4) throw Error('重开后 PWM 电压未保留');
    setInput(voltage, String(igbtVoltage));
    await click('pwm-apply');
    await until(() => !test('studio-dialog'), '应用 PWM 电压');
    return send('/result', await runAndSaveDrive(canvas, true));
  }

  async function testPwmStep() {
    const { canvas, pin, point, options, press } = await driveCanvas();
    const source = () => JSON.parse(canvas.dataset.ports).find(p =>
      p.instanceId?.startsWith('Step_') && p.instanceId !== 'Step_load' && p.portId === 'out');
    const field = key => find(`[data-parameter="${key}"]`);
    if (pwmStep === 'reopen') {
      const id = (await until(source, '重开后的阶跃输出端')).instanceId;
      await until(() => test('drive-status') && !test('job-run-btn').disabled, '重开后保留 PWM 驱动');
      await inspectPart(id, 'stepTime');
      const saved = { id, stepTime: +field('stepTime').value, initialValue: +field('initialValue').value,
        finalValue: +field('finalValue').value };
      await click('dialog-close');
      await click('simulation-settings-btn');
      const end = await until(() => test('simulation-end-time'), '重开后的停止时间');
      return send('/result', { saved, endTime: +end.value });
    }
    const dataTransfer = new DataTransfer();
    test('library-Step').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
    canvas.dispatchEvent(new DragEvent('drop', { ...options(point(80,360)), dataTransfer }));
    const id = (await until(source, '拖入阶跃源')).instanceId;
    canvas.dispatchEvent(new MouseEvent('dblclick', options(point(80,360))));
    setInput(await until(() => field('stepTime'), '阶跃时刻'), '0.0004');
    setInput(field('initialValue'), '0.2');
    setInput(field('finalValue'), '0.6');
    await click('parameters-apply');
    await click('dialog-close');
    // 不先删 PI 线，直接替换驱动；接线后再改终值，防止求解使用接线时的旧参数。
    await press(pin(id,'out'));
    await press(pin('BuckPWM','in'));
    await until(() => test('drive-status') && !test('job-run-btn').disabled, '阶跃替换 PI 驱动');
    const finalValue = await inspectPart(id, 'finalValue');
    if (+finalValue.value !== 0.6) throw Error('接线后阶跃参数丢失');
    setInput(finalValue, '0.7');
    await click('parameters-apply');
    await click('dialog-close');
    const result = await runAndSaveDrive(canvas);
    return send('/result', { id, outDir: result.outDir });
  }

  async function testEditorDraft() {
    const { canvas, frame, press, point, pin } = await driveCanvas();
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
    await press(point(410,260));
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
    const { canvas, frame, pin, point, options, press } = await driveCanvas();
    const part = type => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith(type + '_'))?.instanceId;
    const place = async (type, x, y) => {
      const dataTransfer = new DataTransfer();
      test('library-' + type).dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
      canvas.dispatchEvent(new DragEvent('drop', { ...options(point(x, y)), dataTransfer }));
      return until(() => part(type), '放置 ' + type);
    };
    if (!part('MeasurementProbe')) {
      const meter = await place('MeasurementProbe', 880, 160);
      const scope = await place('Scope', 1080, 160);
      await click('canvas-fit');
      await frame();
      await press(pin(meter, 'p'));
      await press(editorTest === 'differential' ? pin('L1', 'p') : point(600, 100));
      await until(() => test('job-run-btn').disabled, '表笔未接完时阻止运行');
      await press(editorTest === 'differential' ? pin('L1', 'n') : pin('load', 'n'));
      await press(pin(meter, 'n'));
      await press(pin(meter, 'out'));
      await press(pin(scope, 'in1'));
      await press(pin(scope, 'in2'));
      await press(pin('C1', 'p'));
      if (+canvas.dataset.measurementCount !== 2) throw Error('电压表或参考通道未接通');
      await until(() => !test('job-run-btn').disabled, '表笔与示波器接线完成后可运行');
      await click('save-project-btn');
      await reply('project.saved');
      return send('/result', { meter, reopened: false });
    }
    const meter = part('MeasurementProbe');
    if (+canvas.dataset.measurementCount !== 2 || +canvas.dataset.wireErrors) throw Error('重开后电压表接线异常');
    await click('job-run-btn');
    const job = await reply('job.status', 0, p => p.status === 'completed');
    const details = await until(() => test('scope-details'), '查看示波器读数');
    if (details.getAttribute('aria-expanded') !== 'true') details.click();
    const readings = id => {
      const row = find(`[data-testid="scope-reading"][data-signal-id="${id}"]`);
      const values = row && [row.cells[1].textContent, row.cells[2].textContent];
      return values?.every(v => v.includes('V')) && values;
    };
    const reference = await until(() => readings('vout'), '原生输出电压读数');
    const values = await until(() => readings(meter + '.out'), '电压表双光标读数');
    popup?.close();
    return send('/result', { meter, reopened: true, reference, readings: values, outDir: job.outDir });
  }

  async function testWireBranches() {
    const { canvas, frame, pin, point, options, press } = await driveCanvas();
    const added = () => JSON.parse(canvas.dataset.ports).find(p => p.instanceId.startsWith('R_'))?.instanceId;
    if (added()) {
      if (canvas.dataset.electricalTaps !== '2' || test('job-run-btn').disabled) throw Error('重开并联电阻时接点或接线异常');
      return send('/result', { id: added() });
    }
    // 回流线在 D1、C1 处有两个分支，PWM 穿越处没有接点，不能按整网或拐角删除。
    const middle = point(410,260);
    const selected = () => JSON.parse(canvas.dataset.selectedSegment ?? 'null');
    const checkMiddle = () => {
      if (JSON.stringify(selected()) !== JSON.stringify([{ x:320, y:260 }, { x:520, y:260 }])) {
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
    if (!blue(middle) || blue(point(150,260)) || blue(point(600,260)) || blue(point(520,241))) throw Error('高亮越过分支结点');
    await diagram('segment-selected');
    document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key:'Delete', bubbles:true, cancelable:true }));
    await until(() => canvas.dataset.wireGaps === '1' && test('job-run-btn').disabled, '删除单段后断路保护');
    await diagram('segment-open');
    await press(middle);
    if (selected()) throw Error('已删除的线段仍可选');
    await press(point(600,260));
    if (!selected()) throw Error('误删相邻回流线');
    await click('canvas-undo');
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '撤销断线');
    await press(middle);
    checkMiddle();
    await click('canvas-delete-wire');
    await click('canvas-reconnect-wire');
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '接回两个结点之间的线段');
    await press(point(520,241));
    await click('canvas-delete-wire');
    await press(pin('C1','n'));
    await press(point(520,260));
    await until(() => canvas.dataset.wireGaps === '0' && !test('job-run-btn').disabled, '从电容端子接回回流线');
    const dataTransfer = new DataTransfer();
    test('library-R').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
    canvas.dispatchEvent(new DragEvent('drop', { ...options(point(860,180)), dataTransfer }));
    const id = await until(added, '放置并联电阻');
    await press(pin(id,'p'));
    await press(point(600, 100));
    await until(() => canvas.dataset.electricalTaps === '1' && test('job-run-btn').disabled, '仅接好一端时禁止运行');
    await press(pin(id,'n'));
    const ground = point(600,260);
    canvas.dispatchEvent(new PointerEvent('pointermove', { ...options(ground), buttons: 1 }));
    await frame();
    canvas.dispatchEvent(new PointerEvent('pointerup', options(ground)));
    await until(() => canvas.dataset.electricalTaps === '2' && !test('job-run-btn').disabled, '另一端拖到回流线');
    await runAndSaveDrive(canvas);
    return send('/result', { id });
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
    canvas.dispatchEvent(new DragEvent('drop', { ...options(point(60, 100)), dataTransfer }));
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
    await press(point(400, 40));
    await diagram('series-rewired');
    const result = await runAndSaveDrive(canvas, true);
    return send('/result', { id, outDir: result.outDir });
  }

  async function run() {
    if (editorTest === 'redock') {
      await reply('project.loaded');
      await click('job-run-btn');
      await reply('run.loaded', 0, p => p.D === 2001);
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
      if (pin()) {
        const saved = (await inspectPart('Step_load', 'stepTime')).value;
        await click('dialog-close');
        await inspectPart('load', 'initialValue');
        await click('resistor-fixed');
        await until(() => !pin() && !test('load-error'), '改回恒阻');
        return send('/result', { saved });
      }
      await inspectPart('load', 'value');
      await click('resistor-step');
      await until(pin, '可变电阻输入');
      await click('dialog-close');
      setInput(await inspectPart('Step_load', 'stepTime'), '0.0004');
      setInput(find('[data-parameter="finalValue"]'), '9');
      await click('parameters-apply');
      await click('dialog-close');
      await click('simulation-settings-btn');
      const end = await until(() => test('simulation-end-time'), '停止时间');
      setInput(end, '1');
      await click('simulation-apply');
      await click('simulation-settings-btn');
      await until(() => test('simulation-end-time')?.value === '1', '一秒停止时间');
      setInput(test('simulation-end-time'), '0.001');
      await click('simulation-apply');
      await click('job-run-btn');
      const result = await reply('job.status', 0, p => p.status === 'completed');
      await reply('run.loaded', 0, p => p.D === 101);
      await until(() => test('scope-window'), '波形');
      popup.close();
      await click('save-project-btn');
      await reply('project.saved');
      return send('/result', result);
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
      await edit('PI1', 'kp', '0.023');
      await click('mode-btn-circuit');
      await edit('Vin', 'value', '30');
      await click('mode-btn-control');
      const control = (await inspectPart('PI1', 'kp')).value;
      await click('dialog-close');
      await click('mode-btn-scope');
      await until(() => test('scope-window') && test('active-project'), '查看独立窗口波形');
      popup.close();
      await until(() => popup.closed, '关闭示波器');
      await click('mode-btn-circuit');
      const circuit = (await inspectPart('Vin', 'value')).value;
      await click('dialog-close');
      const drawing = await diagram('demo');
      await click('new-model-btn');
      await click('new-signal-demo');
      await click('discard-btn');
      await until(() => test('library-Step') && test('active-project').textContent.includes('signal-demo'), '信号源示例');
      await click('canvas-fit');
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const canvas = test('schematic-canvas'), box = canvas.getBoundingClientRect();
      canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
        clientX: box.left + Number(canvas.dataset.panX) + 120 * Number(canvas.dataset.zoom),
        clientY: box.top + Number(canvas.dataset.panY) + 110 * Number(canvas.dataset.zoom) }));
      await until(() => test('signal-preview'), '双击预览阶跃');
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
      canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
        clientX: box.left + Number(canvas.dataset.panX) + 800 * Number(canvas.dataset.zoom),
        clientY: box.top + Number(canvas.dataset.panY) + 190 * Number(canvas.dataset.zoom) }));
      await until(() => test('scope-window')?.querySelector('.brand-title')?.textContent.includes('Scope1') &&
        test('scope-waveform')?.dataset.trackCount === '2', '双击已接线的示波器重新打开');
      popup.close();
      await send('/result', {control, circuit, drawing});
      return;
    }
    const loaded = await reply('project.loaded');
    const receipt = await until(() => rendered?.payload, 'React render');
    const evidence = { receipt, plan: loaded.normalizedPlan };
    const circuit = loaded.document.kind === 'circuit';
    if (circuit) {
      evidence.circuit = await diagram('circuit');
      await click('dock-tab-project');
      const card = await until(() => find('[data-instance-id="ctrl_pi"]'), 'PI instance');
      card.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
      evidence.peer = await reply('editor.peerOpened');
      const child = await reply('project.loaded', 0, p => p.document?.projectId === 'buck-pi');
      const childReceipt = await until(() => rendered?.payload?.projectId === 'buck-pi' && rendered.payload, '控制算法回执');
      await send('/peer', { sourcePath: child.sourcePath, receipt: childReceipt });
      evidence.control = await diagram('control');
      await click('dock-tab-project');
      await until(() => test('implicit-pi'), '模板端口');
      if (!test('implicit-pi') || !test('job-run-btn').disabled) throw Error('PI 模板视图或运行状态错误');
      find('[data-component-id="PI1"]').click();
      const kp = await until(() => find('[data-parameter="kp"]'), 'PI 比例系数');
      setInput(kp, '0.018');
      await click('parameters-apply');
      await until(() => test('active-project').textContent.includes('*'), '控制草稿');
      await click('dialog-close');
      await click('mode-btn-circuit');
      await click('stay-btn');
      if ((await inspectPart('PI1', 'kp')).value !== '0.018') throw Error('取消切换丢失 PI 草稿');
      await click('dialog-close');
      await click('mode-btn-circuit');
      const from = replies.length;
      await click('discard-btn');
      await reply('project.loaded', from, p => p.sourcePath === loaded.sourcePath);
      await until(() => test('active-project')?.textContent.includes('buck-coupled') && !test('project-back-btn'), '返回电路');
      await click('mode-btn-control');
      await until(() => test('project-back-btn'), '进入子工程');
      await click('dock-tab-project');
      await until(() => test('implicit-pi'), '顶部入口进入子工程');
      await click('dialog-close');
      await click('project-back-btn');
      await until(() => test('active-project')?.textContent.includes('buck-coupled') && !test('project-back-btn'), '再次返回电路');
    }

    await setBreakpoint('50');
    await click('job-run-btn');
    evidence.pause = await reply('job.status', 0, p => p.status === 'paused');
    evidence.preview = await reply('run.loaded', 0, p => p.D === 50);
    await until(() => test('job-status-badge')?.textContent.includes('已暂停'), 'paused UI');
    if (!test('mode-btn-control').disabled) throw Error('暂停期间仍允许切换工程');
    test('dock-tab-probes').click();
    const row = await until(() => find('[data-probe-key="p_vout"]'), 'root probe');
    row.querySelector('button').click();
    const input = await until(() => row.querySelector('input[type=text]'), 'rename field');
    setInput(input, 'Measured voltage');
    row.querySelector('button').click();
    await until(() => row.querySelector('.probe-display-name')?.textContent === 'Measured voltage', 'rename');
    evidence.selected = row.querySelector('input[type=checkbox]').checked;
    await click('dialog-close');
    await click('save-project-btn');
    evidence.saved = await reply('project.saved');
    evidence.pausedAfterSave = test('job-status-badge').textContent;
    await click('job-resume-btn');
    evidence.baseline = await reply('job.status', 0, p => p.status === 'completed');
    evidence.channels = await reply('run.loaded', 0, p => p.D === 2001);
    if (circuit) {
      await checkScope();
      popup.close();
      await until(() => popup.closed, '关闭独立窗口');
      test('buck-pwm').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
      const frequency = await until(() => test('simulation-switch-frequency'), 'PWM 属性');
      if (+frequency.value !== 100000) throw Error('PWM 未读取原生频率');
      setInput(frequency, '0');
      await until(() => test('pwm-apply').disabled, '无效频率不可应用');
      setInput(frequency, '50000');
      await click('pwm-apply');
      await until(() => !test('studio-dialog'), '应用 PWM 设置');
      await click('simulation-settings-btn');
      const end = await until(() => test('simulation-end-time'), 'L1 停止时间');
      if (+end.value !== 0.02 || test('simulation-switch-frequency')) throw Error('L1 与 PWM 参数未分离');
      setInput(end, '0.001005');
      setInput(test('job-breakpoint-input'), '');
      await click('simulation-apply');
      await until(() => !test('studio-dialog'), '应用 L1 时间与频率');
      await connectBuckScope();
      const from = replies.length;
      await click('job-run-btn');
      const timed = await reply('job.status', from, p => p.status === 'completed');
      const waveform = await reply('run.loaded', from, p => p.runId === timed.runId && p.D === 52);
      if (timed.S !== 52 || Math.abs(timed.timeS - 0.001005) > 1e-14 ||
          new Map(waveform.signals).get('vout') !== 10051) throw Error('L1 仿真时长、PWM 提交数或波形点数错误');
      evidence.timed = timed;
      await until(() => test('scope-window') && test('scope-waveform')?.dataset.trackCount === '2' &&
        test('scope-waveform').dataset.envelope === 'true' && find('[data-signal-id="vout"]') &&
        find('[data-signal-id^="Constant_"]'), '示波器接线通道');
      const saveIndex = replies.length;
      await click('save-project-btn');
      await reply('project.saved', saveIndex);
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
      await click('tuning-apply-l1');
      evidence.validated = await reply('project.treeValidated');
      await setBreakpoint('');
      const from = replies.length;
      await click('job-run-btn'); // no save: must freeze the edited in-memory root
      evidence.tuned = await reply('job.status', from, p => p.status === 'completed');
      await click('save-project-btn');
      await reply('project.saved', from);
    }
    popup?.close();
    await send('/result', evidence);
  }
  run().catch(e => send('/result', { error: String(e), stack: e.stack }))
    .finally(() => { if (rendered) post(rendered); });
})();
