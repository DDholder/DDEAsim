// U4 实际工作台。只截取冒烟退出回执，预检、整定和运行均操作正式控件。
(() => {
  const mode = document.currentScript.dataset.editor;
  const webview = window.chrome.webview, post = webview.postMessage.bind(webview);
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, loaded, compiled, frozen, tuning, completed, run, failure;
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen = message.payload;
    post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'circuit.compiled.v1') compiled = payload;
    if (type === 'tuning.result') tuning = payload;
    if (type === 'job.status' && payload.status === 'completed') completed = payload;
    if (type === 'run.loaded' && payload.isComplete) run = payload;
    if (['fixture.error', 'project.error', 'run.error'].includes(type) ||
      (type === 'job.status' && ['failed', 'cancelled'].includes(payload.status))) {
      failure = JSON.stringify(payload);
    }
  });
  window.addEventListener('error', e => { failure = e.message; });

  async function wait(check, label) {
    const deadline = performance.now() + 22000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(done => setTimeout(done, 40));
    }
    throw Error(label + '失败。' + (failure || JSON.stringify({
      reason: test('job-run-btn')?.title, diagnostics: compiled?.diagnostics,
      tuning: tuning?.diagnostics, status: completed?.status, run: run?.engine,
      text: document.body.innerText.slice(0, 1150),
    })));
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function change(id, value) {
    const field = await wait(() => test(id), id);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await draw();
    if (field.value !== value) throw Error('设置未生效 ' + id);
  }

  async function inspect(instance, sequence) {
    const source = 'controller.out';
    const event = run.events.find(e => e.source === source && e.stateChanges?.path?.[0] === instance &&
      e.stateChanges.clockId === 'sample' && e.stateChanges.sequence === sequence);
    if (!event) throw Error('运行记录缺少实例控制事件 ' + instance + ' 第 ' + sequence + ' 拍。');
    await change('joint-event-source', JSON.stringify([[instance], 'sample', source]));
    await change('joint-event-sequence', String(sequence));
    await click('joint-event-locate');
    const detail = await wait(() => {
      const el = test('control-event-details');
      return el?.dataset.instancePath === instance && el.dataset.source === source &&
        Number(el.dataset.sequence) === event.sequence && Number(el.dataset.taskSequence) === sequence && el;
    }, '定位实例事件');
    const row = document.querySelector('[data-testid="control-event-row"][data-sequence="' + event.sequence + '"]');
    if (row?.dataset.instancePath !== instance || Number(row.cells[1].textContent) !== event.time ||
        Number(row.cells[5].textContent) !== event.stateChanges.right) {
      throw Error('事件列表与工作进程的提交值不一致。');
    }
    return { instance, sequence, event, detail: detail.textContent };
  }

  async function tune(original) {
    await click('tab-tuning');
    await wait(() => test('joint-tuning-target')?.dataset.instance === 'ctrl_pi', '解析负反馈的真实控制实例');
    await change('tuning-kp', '0.02');
    if (mode === 'pid') await change('tuning-kd', '0.000002');
    await click('tuning-analyze-btn');
    await wait(() => tuning, 'L0 分析');
    if (!tuning.ok) throw Error(JSON.stringify(tuning.diagnostics));
    const diff = await wait(() => test('tuning-diff')?.textContent, '整定差异预览');
    await change('tuning-kp', '0.03');
    if (test('tuning-apply-l1')?.disabled === false || test('tuning-diff') || !test('tuning-stale')) throw Error('过期参数仍可应用。');
    await change('tuning-kp', '0.02');
    await click('tuning-apply-l1');
    const candidate = await wait(() => compiled?.ok && compiled.planDigest !== original.planDigest && compiled, '新覆盖的预检');
    const parameters = candidate.controlPlan.blocks.find(b => b.id === 'controller' && b.path[0] === 'ctrl_pi').parameters;
    await click('tuning-undo');
    await wait(() => compiled?.ok && compiled.planDigest === original.planDigest, '撤销到原执行计划');
    return { diff, parameters, candidate: candidate.planDigest, parameterVersion: tuning.parameterVersion };
  }

  async function wired() {
    const adc = mode === 'wired-adc';
    const [part, key, next, scope, tracks] = mode === 'wired-cells' ? ['SourceA', 'value', '8', 'Scope1', 2]
      : adc ? ['ADC1', 'bits', '12', 'Sampling', 3]
      : ['PI1', 'kp', '0.02', 'Scope1', 2];
    const original = await wait(() => compiled?.ok && compiled.planDigest, '预检接线电路');
    await click('dock-tab-project');
    (await wait(() => document.querySelector('[data-component-id="' + part + '"]'), '选择 ' + part)).click();
    const field = await wait(() => document.querySelector('[data-parameter="' + key + '"]'), '编辑 ' + key);
    const set = async value => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
      await draw();
    };
    if (adc) {
      await set('33');
      if (!test('parameters-apply').disabled) throw Error('超出 ADC 最大位数仍可应用。');
    }
    await set(next);
    await click('parameters-apply');
    await click('dialog-close');
    const changed = await wait(() => compiled?.ok && compiled.planDigest !== original && compiled.planDigest, '修改后重新预检');
    await click('canvas-undo');
    await wait(() => compiled?.ok && compiled.planDigest === original, '撤销并恢复原接线计划');
    const canvas = test('schematic-canvas'), box = canvas.getBoundingClientRect();
    const pins = JSON.parse(canvas.dataset.ports).filter(p => p.instanceId === scope);
    const open = window.open.bind(window);
    let popup;
    window.open = (...args) => (popup = open(...args));
    canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
      clientX: box.left + pins[0].x + 40 * Number(canvas.dataset.zoom),
      clientY: box.top + pins.reduce((sum, p) => sum + p.y, 0) / pins.length }));
    await wait(() => popup?.document.querySelector('[data-testid="scope-window"]'), '打开接线示波器');
    await click('job-run-btn');
    await wait(() => frozen && completed && run?.runId === completed.runId, '载入接线运行记录');
    await wait(() => Number(popup.document.querySelector('[data-testid="scope-waveform"]')?.dataset.drawnTracks) === tracks,
      '绘制独立接线波形');
    const shown = [...popup.document.querySelectorAll('[data-testid="scope-solo"]')].map(e => e.dataset.signalId);
    popup.close();
    return { original, changed, completed, shown, entry: loaded.sourcePath, root: frozen.sourcePath,
      plan: frozen.circuitPlanDigest, engine: run.engine,
      simulated: run.simulated, events: run.events, channels: run.signals.map(s => [s.id, s.rawSampleCount]) };
  }

  async function exercise() {
    await wait(() => loaded && rendered && test('schematic-canvas'), '工程加载');
    if (mode.startsWith('wired-')) return wired();
    const original = await wait(() => compiled?.ok && compiled.controlPlan && compiled, '联合编译');
    const adjusted = mode === 'pi' || mode === 'pid' ? await tune(original) : null;
    await click('simulation-settings-btn');
    await wait(() => test('joint-bindings'), '检查实验绑定');
    const instance = mode === 'dual' ? 'ctrlA' : 'ctrl_pi';
    const selected = test('joint-port-' + instance + '-duty')?.value;
    if (selected !== test('joint-duty-0')?.value || !selected) throw Error('占空比输出与门极绑定不一致。');
    if (mode === 'feedback') await change('joint-positive-1', 'node_1');
    await change('simulation-display', 'drawer');
    await click('simulation-apply');
    if (mode === 'feedback') await wait(() => compiled?.ok && compiled.planDigest !== original.planDigest, '改接反馈后重新编译');
    await click('job-run-btn');
    await wait(() => frozen && completed && run?.runId === completed.runId, '载入完整的 L1 记录');
    if (frozen.circuitPlanDigest !== compiled.planDigest || run.engine !== 'circuit-l1/1' || !run.simulated) {
      throw Error('冻结计划、引擎或运行记录不匹配。');
    }
    const toggle = await wait(() => test('scope-details'), '显示示波器事件');
    if (toggle.getAttribute('aria-expanded') !== 'true') await click('scope-details');
    const events = mode === 'dual'
      ? [await inspect('ctrlA', 3), await inspect('ctrlB', 3), await inspect('ctrlB', 6)]
      : [await inspect(instance, 0), await inspect(instance, 501), await inspect(instance, 1999)];
    const revision = await wait(() => test('circuit-result-revision')?.textContent, '读取联合实验修订');
    return {
      entry: loaded.sourcePath, root: frozen.sourcePath, project: frozen.frozenDocument.projectId, completed,
      plan: frozen.circuitPlanDigest, original: original.planDigest, control: original.controlPlan.digest,
      selected, adjusted, revision, events, count: run.events.length, channels: run.signals.map(s => s.id),
    };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
