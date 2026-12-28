// 仅观察正式工作台的批次和运行回执。工况、记录与摘要均由真实 CLI 生成。
(() => {
  const view = window.chrome.webview, post = view.postMessage.bind(view);
  let rendered, failure, run, summary, popup;
  const requests = [];
  const open = window.open.bind(window);
  window.open = (...args) => (popup = open(...args));
  const scope = () => popup && !popup.closed ? popup.document : document;
  const find = selector => document.querySelector(selector) ?? scope().querySelector(selector);
  const test = id => find('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  view.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (['job.run', 'batch.run', 'cblock.compile', 'cblock.debugRun'].includes(message.type)) {
      failure = '查看记录时发起了计算。';
      return;
    }
    if (['batch.load', 'run.loadPath'].includes(message.type)) requests.push(message);
    post(message);
  };
  view.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'batch.updated') {
      if (!payload.allPassed) failure = JSON.stringify(payload.diagnostics);
      summary = payload;
    }
    if (type === 'run.loaded') run = payload;
    if (['fixture.error', 'project.error', 'run.error', 'job.status'].includes(type)) failure = JSON.stringify(payload);
  });
  window.addEventListener('error', e => { failure = e.message; });
  async function wait(check, label) {
    const deadline = performance.now() + 15000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(done => setTimeout(done, 40));
    }
    throw Error(label + '失败。' + (failure || JSON.stringify({
      run: run?.engine, rows: summary?.cases?.length, wave: test('scope-waveform')?.dataset,
      text: (test('studio-dialog') ?? scope().body).innerText.slice(0, 620),
    })));
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function input(id, value) {
    const el = await wait(() => test(id), id);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set.call(el, value);
    el.dispatchEvent(new el.ownerDocument.defaultView.Event('input', { bubbles: true }));
    await draw();
  }
  const metrics = el => Object.fromEntries([...el.querySelectorAll('[data-study-metric]')]
    .map(cell => [cell.dataset.studyMetric, cell.innerText]));
  async function check(config) {
    await wait(() => run?.isComplete && run.study?.caseId === config.id &&
      test('study-details-open')?.dataset.caseId === config.id, '打开专项记录');
    const canvas = await wait(() => {
      const el = test('scope-waveform');
      return el?.width && Number(el.dataset.drawnTracks) > 0 && el;
    }, '示波器绘制采样通道');
    await click('study-details-open');
    const details = await wait(() => test('study-details')?.dataset.runId === run.runId && test('study-details'), '显示求解指标');
    const result = { metrics: metrics(details), runId: run.runId, format: run.format, frames: run.verifiedPrefixD,
      engine: run.engine, wave: { ...canvas.dataset }, descriptors: run.signals.map(s => s.descriptor ?? s),
      ids: [...scope().querySelectorAll('[data-testid="scope-solo"]')].map(s => s.dataset.signalId) };
    await click('dialog-close');
    return result;
  }
  async function load(config) {
    run = summary = null;
    await click('tab-batch');
    await input('batch-path-input', config.summary);
    await click('batch-load-btn');
    const table = await wait(() => summary && find('[data-testid="study-batch"][data-kind="' + config.kind + '"]'), '加载专项摘要');
    const count = table.querySelectorAll('[data-study-case]').length;
    const selected = table.querySelector('[data-study-case="' + config.id + '"]');
    if (count !== summary.cases.length || !selected) throw Error('指标表没有列出实际工况。');
    const batch = metrics(selected);
    await click('study-open-' + config.id);
    const result = await check(config);
    if (JSON.stringify(result.metrics) !== JSON.stringify(batch)) throw Error('批量与单案的工况指标不同。');
    return { ...result, count };
  }
  async function exercise() {
    await wait(() => rendered, '主工作台渲染');
    const pfc = await load(inputs.pfc);
    run = null;
    await click('scope-data-btn');
    await input('study-path', inputs.fault.dir);
    await click('study-load');
    const fault = await check(inputs.fault);
    await click('scope-dock');
    const llc = await load(inputs.llc);
    popup?.close();
    return { pfc, fault, llc, requests };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
