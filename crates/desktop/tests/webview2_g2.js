// Loaded before the production React bundle by webview2_g2.py. Hold only smoke
// completion receipts; all editor commands and replies use the real bridge.
(() => {
  const driveTest = document.currentScript.dataset.drive === '1';
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const replies = [];
  let rendered;
  let failure;
  webview.postMessage = message => {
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
      const canvas = await until(() => {
        const c = test('scope-waveform');
        return c?.dataset.envelope === 'true' && Number(c.dataset.trackCount) === count &&
          Number(c.dataset.eventCount) === 12001 && c;
      }, name);
      await until(() => Math.abs(canvas.width / devicePixelRatio - canvas.clientWidth) <= 1 &&
        Math.abs(canvas.height / devicePixelRatio - canvas.clientHeight) <= 1, '画布适应视口');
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
      if (info.yellowRatio > 0.08) throw Error('事件标记覆盖了波形');
      await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
      return canvas;
    }
    await until(() => test('scope-window'), '默认新窗口');
    if (document.querySelector('[data-testid="scope-waveform"]') || !test('schematic-canvas')) throw Error('波形遮盖主画布');
    await click('scope-dock');
    await until(() => document.querySelector('[data-testid="scope-waveform"]'), '手动停靠');
    await capture('scope-drawer', 9);
    if (find('[data-testid="scope-solo"]').dataset.signalId !== 'vout') throw Error('未优先展示输出电压');
    const drawer = test('scope-tracks');
    drawer.scrollTop = drawer.scrollHeight;
    await frame();
    if (!drawer.scrollTop) throw Error('无法滚动到末轨');
    await click('scope-expand');
    await until(() => test('scope-details'), '独立示波器');
    const chart = await capture('scope', 9);
    const box = chart.getBoundingClientRect();
    for (let i = 0; i < 5; i++) {
      chart.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true,
        deltaY: -100, clientX: box.left + Number(chart.dataset.plotLeft) + (box.width - Number(chart.dataset.plotLeft) - 16) / 6 }));
      await frame();
    }
    await capture('scope-zoom', 9);
    find('[data-testid="scope-solo"][data-signal-id="vout"]').click();
    await capture('scope-solo', 1);
    await click('scope-show-all');
    await click('scope-details');
    await until(() => test('scope-details').ariaExpanded === 'true', '展开事件及读数');
    await capture('scope-expanded', 9);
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

  async function testFixedDrive() {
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
    if (+canvas.dataset.wireErrors) throw Error('开环存在电气接线错误');
    await click('simulation-settings-btn');
    setInput(await until(() => test('simulation-end-time'), '停止时间'), '0.001');
    await click('simulation-apply');
    await click('job-run-btn');
    const result = await reply('job.status', 0, p => p.status === 'completed');
    const wave = await reply('run.loaded', 0, p => p.D === 101);
    if (new Map(wave.signals).has('ctrl_pi/p_duty')) throw Error('未运行的 PI 仍有输出');
    await until(() => test('scope-window') && find('[data-signal-id="gate"]'), '实际开环门极波形');
    popup.close();
    await click('save-project-btn');
    await reply('project.saved');
    await click('restore-pi');
    await until(() => !test('drive-status') && !test('job-run-btn').disabled, '恢复 PI 闭环');
    await send('/result', result);
  }

  async function run() {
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
