// M3 在正式工作台切换外设。只延迟冒烟退出信号，不向宿主注入配置或事件。
(() => {
  const view = window.chrome.webview, post = view.postMessage.bind(view);
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, loaded, compiled, frozen, completed, run, failure;
  view.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen = message.payload;
    post(message);
  };
  view.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'circuit.compiled.v1') compiled = payload;
    if (type === 'job.status' && payload.status === 'completed') completed = payload;
    if (type === 'run.loaded' && payload.isComplete) run = payload;
    if (['fixture.error', 'project.error', 'run.error'].includes(type) ||
      (type === 'job.status' && ['failed', 'cancelled'].includes(payload.status))) failure = JSON.stringify(payload);
  });
  window.addEventListener('error', e => { failure = e.message; });

  async function wait(check, label) {
    const deadline = performance.now() + 32000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(done => setTimeout(done, 40));
    }
    throw Error(label + '失败。' + (failure || JSON.stringify({
      reason: test('job-run-btn')?.title, diagnostics: compiled?.diagnostics, status: completed?.status,
      run: run?.engine, text: (test('studio-dialog') ?? document.body).innerText.slice(0, 1150),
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
    if (field.value !== value) throw Error('设置没有生效 ' + id);
  }

  async function sample(n) {
    await change('hardware-sample', String(n));
    const status = test('hardware-status').textContent;
    const rows = [...document.querySelectorAll('[data-testid="hardware-event"]')].map(el => {
      const sequence = Number(el.dataset.sequence), event = run.events[sequence];
      if (!event || event.source !== el.dataset.source || event.sequence !== sequence ||
          (el.dataset.tick !== undefined && event.stateChanges.hardwareTick !== Number(el.dataset.tick))) {
        throw Error('事件行与原生记录不一致。');
      }
      return { sequence, source: event.source, commit: el.dataset.commit === 'true', event, text: el.innerText };
    });
    return { n, rows, status };
  }

  async function exercise() {
    await wait(() => loaded && rendered && test('schematic-canvas'), '加载 M2');
    const original = await wait(() => compiled?.ok && compiled.planDigest, '同步 PWM 预检');
    await click('simulation-settings-btn');
    test('joint-drivers').querySelector('summary').click();
    await draw();
    if (test('joint-mode-0').value !== 'synchronous') throw Error('源工程必须从同步调制开始。');
    await change('joint-mode-0', 'hardware');
    if (test('hardware-adc-port-0').value !== 'measurement') throw Error('未使用实际的反馈端口。');
    await change('hardware-dead-0', '-1');
    if (!test('simulation-apply').disabled) throw Error('负死区未阻断。');
    await change('hardware-dead-0', '0');
    for (const [name, before, after] of [['side', 'left', 'right'], ['bits', '12', '13'],
      ['busy', 'drop', 'coalesce'], ['delay', '8', '9']]) {
      await change('hardware-' + name + '-0', after);
      await change('hardware-' + name + '-0', before);
    }
    await change('simulation-display', 'drawer');
    await click('simulation-apply');
    await wait(() => compiled?.ok && compiled.planDigest !== original, '重新编译外设时序');
    await click('job-run-btn');
    await wait(() => frozen && completed && run?.runId === completed.runId, '加载完整记录');
    if (run.engine !== 'circuit-l1/1' || !run.simulated) throw Error('联合仿真没有产生真实结果。');
    await click('hardware-timing');
    const samples = [];
    for (const n of [0, 1, 2, 3, 1999]) samples.push(await sample(n));
    const control = document.querySelector('[data-testid="hardware-event"][data-source="controller.out"]');
    if (!control) throw Error('控制器事件未关联。');
    control.querySelector('button').click();
    const detail = await wait(() => test('control-event-details')?.dataset.sequence === control.dataset.sequence &&
      test('control-event-details').innerText, '从时序表定位实际控制块');
    await click('hardware-timing');
    if (test('hardware-sample')?.value !== '1999') throw Error('选中的控制块事件没有关联到原采样。');
    await click('dialog-close');
    return { original, plan: frozen.circuitPlanDigest, frozen: frozen.frozenDocument, completed, samples,
      detail, count: run.events.length };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
