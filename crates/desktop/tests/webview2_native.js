// 通过实际工作台授权临时副本、生成头、发起两个作业，再通过既有读回协议打开刚生成的运行目录。
(() => {
  const view = window.chrome.webview, post = view.postMessage.bind(view);
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, failure, run, completed, generated, build, sent = 0;
  view.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'cblock.debugRun') sent++;
    post(message);
  };
  view.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'cblock.headerGenerated') generated = payload;
    if (type === 'cblock.buildResult') build = payload;
    if (type === 'job.status' && payload.status === 'completed') completed = payload;
    if (type === 'run.loaded' && payload.isComplete) run = payload;
    if (['fixture.error', 'project.error', 'run.error'].includes(type) ||
        (type === 'job.status' && ['failed', 'cancelled'].includes(payload.status))) failure = JSON.stringify(payload);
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
      sent, generated: generated?.diagnostics, status: completed?.status, error: build?.diagnostics, engine: run?.engine,
      text: (test('cblock-wizard-modal') ?? document.body).innerText.slice(-920),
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

  async function start(input, joint) {
    run = completed = build = null;
    await change('cblock-vectors-input', JSON.stringify(input));
    await click('cblock-debug-run-btn');
    await wait(() => completed && run?.runId === completed.runId &&
      test('cblock-comparison')?.dataset.runId === run.runId, '查看调试结果');
    if (!build?.ok || run.engine !== 'cblock-runner/1' || run.format !== 'ddea.cblock-debug/1') {
      throw Error('原生作业缺少构建结果或来源标识。');
    }
    const rows = [];
    for (const id of ['ctrlA', 'ctrlB']) {
      await change('cblock-result-instance', JSON.stringify([id]));
      await change('cblock-result-sequence', '2');
      if (joint && test('cblock-first-difference')) await click('cblock-first-difference');
      const sequence = Number(test('cblock-result-sequence').value);
      const event = run.events.find(e => e.source === 'cblock.step' && e.stateChanges.path[0] === id &&
        e.stateChanges.sequence === sequence);
      const cells = [...document.querySelectorAll('[data-testid="cblock-output"][data-port="duty"] td')].map(c => c.innerText);
      const detail = test('cblock-step-detail').innerText;
      if (!event || cells.length !== 5 || !detail.includes(event.stateChanges.tick + ' ps') ||
          joint !== (cells[2] === 'duty')) throw Error('同拍对照显示与记录不符。');
      rows.push({ event, cells, detail, first: test('cblock-first-difference')?.innerText });
    }
    return { runId: run.runId, dir: run.sourcePath, count: run.events.length, frames: run.verifiedPrefixD,
      rows, label: test('cblock-comparison').querySelector('strong').innerText };
  }

  async function exercise() {
    await wait(() => rendered, '进入工作台');
    await click('dock-tab-project');
    (await wait(() => document.querySelector('[data-component-id="CB1"]'), '定位元件')).click();
    await click('open-cblock-wizard-btn');
    await change('cblock-input-mode', 'rows');
    if (!test('cblock-trust-guard') || !test('cblock-input-fields').disabled || !test('cblock-debug-run-btn').disabled) {
      throw Error('未授权时允许修改或执行逐端口调试。');
    }
    await click('cblock-vector-header');
    const header = await wait(() => generated?.headerText && test('cblock-header-text')?.value === generated.headerText &&
      generated.headerText, '查看严格接口');
    await click('cblock-grant-trust-btn');
    await wait(() => !test('cblock-input-fields').disabled && !test('cblock-trust-guard'), '仅授权临时工程');
    await change('cblock-vectors-input', '{"format":"ddea.cblock-input/9"}');
    if (!test('cblock-vector-error') || !test('cblock-debug-run-btn').disabled || sent) throw Error('未知格式未被阻止。');
    const independent = await start(vectorsForTest[0], false);
    await change('cblock-input-mode', 'circuit');
    const joint = await start(vectorsForTest[1], true);
    run = null;
    post({ protocolVersion: rendered.protocolVersion, id: 'native-read', type: 'run.loadPath', payload: { path: independent.dir } });
    await wait(() => run?.runId === independent.runId, '只读打开第一份原生记录');
    if (run.events.length !== independent.count || run.verifiedPrefixD !== independent.frames ||
        run.engine !== 'cblock-runner/1' || sent !== 2) throw Error('只读回看与原记录不一致。');
    return { independent, joint, header, opened: run.runId, sent };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
