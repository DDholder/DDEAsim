// 使用正式粘贴入口。冒烟模式仅提供导出目录，不改写来源、曲线或交越结果。
(() => {
  const view = window.chrome.webview, post = view.postMessage.bind(view);
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, failure, current, exported;
  view.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'report.exportComparison') message.payload.outputPath = sweepFiles.outputs[message.payload.format];
    post(message);
  };
  view.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'sweep.overlayResult') current = payload;
    if (type === 'report.exported') exported = payload;
    if ((type === 'sweep.curveImported' && !payload.curves?.length) || (type === 'sweep.overlayResult' && !payload.ok) ||
        ['project.error', 'report.error'].includes(type)) failure = JSON.stringify(payload.diagnostics || payload);
  });
  window.addEventListener('error', e => { failure = e.message; });
  async function wait(check, label) {
    const deadline = performance.now() + 12000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(done => setTimeout(done, 40));
    }
    throw Error(label + '失败。' + (failure || test('sweep-overlay-panel')?.innerText.slice(-640)));
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function input(id, value) {
    const el = await wait(() => test(id), id);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set.call(el, value);
    el.dispatchEvent(new Event(el.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await draw();
  }
  async function load(text, count, status) {
    current = null;
    await input('sweep-paste-textarea', text);
    await click('sweep-import-paste-btn');
    await wait(() => current?.curves.length === count && test('sweep-comparison')?.dataset.status === status, '核对曲线来源与测量');
    await draw();
    return test('sweep-comparison').innerText;
  }
  async function exercise() {
    await wait(() => rendered, '工作台');
    await click('tab-sweep');
    test('sweep-paste-textarea').closest('details').open = true;
    await input('sweep-paste-format', 'json');
    const missing = await load(sweepFiles.l1, 1, 'missing');
    const synthetic = await load(sweepFiles.external, 2, 'synthetic');
    const freq = () => test('sweep-crossovers-table').querySelector('tbody td:nth-child(3)').innerText;
    const hz = freq();
    await click('sweep-freq-unit-toggle');
    await wait(() => current.displayFreqUnit === 'rad/s', '切换角频率');
    const rad = freq();
    const rows = test('sweep-crossovers-table').querySelectorAll('tbody tr').length;
    const gaps = test('sweep-invalid-table').innerText;
    const sources = test('sweep-curves-table').innerText;
    const chart = ['sweep-mag-svg', 'sweep-phase-svg'].map(id =>
      [...test(id).querySelectorAll('path')].map(p => p.getAttribute('d')).filter(Boolean));
    for (const [format, id] of [['json', 'json'], ['markdown', 'md'], ['html', 'html']]) {
      exported = null;
      await click('sweep-export-' + id + '-btn');
      await wait(() => exported?.format === format, '导出报告');
    }
    return { missing, synthetic, hz, rad, rows, gaps, sources, chart, comparison: current.comparisons[0] };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
