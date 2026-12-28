// 生产工作台上的模板制作、双实例绑定与重开运行。冒烟入口负责分配临时工程目录。
(() => {
  const action = document.currentScript.dataset.editor;
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const loads = [], exports = [];
  let rendered, saved, report, failure, terminal, waveform, popup;
  const open = window.open.bind(window);
  window.open = (...args) => (popup = open(...args));
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loads.push(payload.sourcePath);
    if (type === 'project.saved') saved = payload;
    if (type === 'circuit.templateExported.v1') exports.push(payload);
    if (type === 'circuit.compiled.v1') report = payload;
    if (type === 'fixture.error' || (type === 'job.status' && payload.status === 'failed')) failure = JSON.stringify(payload);
    if (type === 'job.status' && payload.status === 'completed') terminal = payload;
    if (type === 'run.loaded' && payload.isComplete) waveform = {
      runId: payload.runId, engine: payload.engine, simulated: payload.simulated,
      channels: payload.signals.map(s => [s.id, s.rawSampleCount]),
    };
  });
  window.addEventListener('error', event => { failure = event.message; });
  const find = selector => document.querySelector(selector)
    ?? (popup && !popup.closed ? popup.document.querySelector(selector) : null);
  const test = id => find('[data-testid="' + id + '"]');
  const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  async function wait(get, label) {
    const limit = performance.now() + 12000;
    while (!get()) {
      if (failure || performance.now() > limit) throw Error(label + '失败。' + (failure || JSON.stringify({
        review: report?.diagnostics, exports, reason: test('job-run-btn')?.title,
        panel: test('circuit-hierarchy')?.innerText, text: document.body.innerText.slice(0, 600),
      })));
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    return get();
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function configure(values) {
    for (const [key, value] of Object.entries(values)) {
      const field = await wait(() => test('hierarchy-' + key), key);
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
      await draw();
    }
    await click('hierarchy-apply');
  }
  async function run() {
    await wait(() => rendered && loads.length && test('schematic-canvas'), '打开电路');
    await click('dock-tab-project');
    const panel = await wait(() => test('circuit-hierarchy'), '层次子电路面板');
    panel.querySelector('summary').click();
    await draw();
    const instance = id => panel.querySelector('[data-instance-id="' + id + '"]');
    if (action === 'template') {
      await click('hierarchy-export');
      await configure({ projectId: 'filter', bindings: 'line=src, ref=0', parameters: 'ohms=R' });
      const first = await wait(() => exports[0], '模板导出回执');
      if (!first.path) throw Error('模板未写入。' + JSON.stringify(first));
      await wait(() => panel.querySelector('[role="status"]').innerText.includes('已另存模板'), '工作台确认另存');
      await click('hierarchy-apply');
      await wait(() => exports[1]?.error, '阻止覆盖已有模板');
      return { loads, exports };
    }
    const filters = { left: 1000, right: 2000 };
    for (const [id, value] of Object.entries(filters)) {
      if (action === 'bind') {
        await click('hierarchy-new');
        await configure({ instanceId: id, projectId: 'filter', file: 'filter.ddec',
          bindings: 'line=bus, ref=0', parameters: 'ohms=' + value });
      }
      (await wait(() => instance(id), '实例 ' + id)).click();
      await draw();
      if (test('hierarchy-bindings').value !== 'line=bus, ref=0' ||
          test('hierarchy-parameters').value !== 'ohms=' + value) throw Error('实例参数或物理端口绑定丢失。');
    }
    await click('dialog-close');
    await wait(() => report?.ok && report.channels.some(c => c.id === 'V["right/tap","0"]')
      && !test('job-run-btn')?.disabled, '解析模板及两套独立内部网络');
    const planDigest = report.planDigest;
    if (action === 'bind') {
      await click('save-project-btn');
      await wait(() => saved && !saved.viewOnly, '保存父工程');
      return { loads, saved, planDigest };
    }
    const canvasModel = test('schematic-canvas');
    const input = JSON.parse(canvasModel.dataset.ports).find(p => p.instanceId === 'Scope1');
    const box = canvasModel.getBoundingClientRect();
    canvasModel.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2,
      clientX: box.left + input.x + 40 * Number(canvasModel.dataset.zoom), clientY: box.top + input.y }));
    await wait(() => test('scope-window'), '打开父工程示波器');
    await click('job-run-btn');
    await wait(() => terminal && waveform?.runId === terminal.runId, '运行并发布波形');
    const canvas = await wait(() => {
      const wave = test('scope-waveform');
      return +wave?.dataset.drawnTracks > 0 && wave;
    }, '示波器重绘');
    return { loads, terminal, waveform, planDigest, tracks: +canvas.dataset.drawnTracks };
  }
  run().catch(error => ({ error: String(error), stack: error.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
