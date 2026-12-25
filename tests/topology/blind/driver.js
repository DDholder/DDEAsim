// 仅暂存宿主的冒烟完成回执；编辑与作业均从生产工作台的可见控件发起。
(async () => {
  const webview = window.chrome.webview;
  const send = webview.postMessage.bind(webview);
  const log = { actions: [], jobs: [], saves: [], loads: [], templates: [], records: [] };
  let rendered, fault, popup, report;
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type !== 'scope.rendered') send(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') log.loads.push(payload.sourcePath);
    if (type === 'circuit.compiled.v1') report = payload;
    if (type === 'circuit.templateExported.v1') {
      log.templates.push(payload);
      if (payload.error || payload.cancelled) fault = payload.error || '模板导出已取消。';
    }
    if (type === 'project.saved' || type === 'circuit.saved.v1') {
      log.saves.push({ type, path: payload.path, error: payload.error, viewOnly: payload.viewOnly });
      if (payload.error || payload.cancelled) fault = payload.error || '工程保存已取消。';
    }
    if (type === 'fixture.error') fault = JSON.stringify(payload);
    if (type === 'job.status') {
      log.jobs.push({ status: payload.status, outDir: payload.outDir, id: payload.jobId });
      if (payload.status === 'failed') fault = JSON.stringify(payload);
    }
    if (type === 'run.loaded' && payload.isComplete) {
      log.records.push({ runId: payload.runId, simulated: payload.simulated, engine: payload.engine,
        signals: payload.signals.map(s => [s.id, s.rawSampleCount]) });
    }
  });
  window.addEventListener('error', event => { fault = event.message; });
  const open = window.open.bind(window);
  window.open = (...args) => (popup = open(...args));
  const find = selector => document.querySelector(selector)
    ?? (popup && !popup.closed ? popup.document.querySelector(selector) : null);
  const test = id => find('[data-testid="' + id + '"]');
  const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  async function wait(condition, label, limit = 12000) {
    const end = performance.now() + limit;
    while (!fault && performance.now() < end) {
      const result = condition();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw Error(label + '失败。' + (fault || '等待超时。'));
  }
  async function click(id) {
    log.actions.push(['点击', id]);
    const button = await wait(() => !test(id)?.disabled && test(id), id);
    button.click();
    await frame();
  }
  async function input(element, value) {
    if (!element || element.disabled) throw Error('输入控件不可用。');
    log.actions.push(['输入', element.dataset.testid ?? element.dataset.parameter, value]);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, String(value));
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await frame();
  }
  const canvas = () => test('schematic-canvas');
  const pins = () => JSON.parse(canvas()?.dataset.ports ?? '[]');
  const options = ({ x, y }) => {
    const box = canvas().getBoundingClientRect();
    return { bubbles: true, pointerId: 1, clientX: box.x + x, clientY: box.y + y };
  };
  async function blank() {
    await click('new-model-btn');
    await click('new-circuit');
    if (log.templates.at(-1)?.path && test('discard-btn')) await click('discard-btn');
    await wait(() => canvas()?.dataset.ports && !pins().length, '新建空白画布');
  }
  async function place(type, x, y) {
    log.actions.push(['放置', type, x, y]);
    if (!test('library-' + type)) await click('dock-tab-library');
    const tile = await wait(() => test('library-' + type), '元件库 ' + type);
    const existing = new Set(pins().map(p => p.instanceId));
    const transfer = new DataTransfer();
    tile.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: transfer }));
    const data = canvas().dataset;
    const position = { x: +data.panX + x * +data.zoom, y: +data.panY + y * +data.zoom };
    canvas().dispatchEvent(new DragEvent('drop', { ...options(position), dataTransfer: transfer }));
    const id = await wait(() => pins().find(p => !existing.has(p.instanceId))?.instanceId, '放置 ' + type);
    log.actions.push(['生成标识', id]);
    return id;
  }
  async function wire(a, p, b, q) {
    log.actions.push(['连线', a, p, b, q]);
    for (const [part, port] of [[a, p], [b, q]]) {
      const point = await wait(() => pins().find(pin => pin.instanceId === part && pin.portId === port), part + '.' + port);
      canvas().dispatchEvent(new PointerEvent('pointerdown', options(point)));
      await frame();
    }
  }
  async function parameters(id, values) {
    await click('dock-tab-project');
    (await wait(() => find('[data-component-id="' + id + '"]'), '选择 ' + id)).click();
    await frame();
    for (const [key, value] of Object.entries(values)) {
      await input(await wait(() => find('[data-parameter="' + key + '"]'), '参数 ' + key), value);
    }
    await click('parameters-apply');
    await click('dialog-close');
  }
  async function save() {
    const previous = log.saves.length;
    await click('save-project-btn');
    await wait(() => log.saves.length > previous && !log.saves.at(-1).viewOnly, '宿主保存');
    const saved = log.saves.at(-1);
    if (saved.path) await wait(() => log.loads.at(-1) === saved.path, '保存后自动加载');
  }
  async function hierarchy(exporting, config) {
    const form = await wait(() => test('circuit-hierarchy'), '层次子电路表单');
    if (!form.open) form.querySelector('summary').click();
    await click(exporting ? 'hierarchy-export' : 'hierarchy-new');
    if (exporting && test('hierarchy-boundary-pin')) {
      const exposed = test('hierarchy-boundary-pin').dataset.node;
      log.boundary = exposed;
      config.bindings = 'top=' + exposed + ', ref=0';
    }
    for (const [key, value] of Object.entries(config)) await input(test('hierarchy-' + key), value);
    const before = log.templates.length;
    await click('hierarchy-apply');
    if (exporting) await wait(() => log.templates.length > before, '模板导出');
    else await wait(() => form.querySelector('[data-instance-id="' + config.instanceId + '"]'), '应用层次实例');
  }
  async function simulate() {
    const before = log.records.length;
    await click('job-run-btn');
    const done = await wait(() => log.jobs.find(job => job.status === 'completed'), '作业完成', 25000);
    await wait(() => log.records.length > before && log.records.at(-1).simulated, '完整仿真记录');
    log.outDir = done.outDir;
  }
  try {
    await wait(() => rendered && log.loads.length && canvas()?.dataset.ports, '载入工作台');
    /* 执行盲测动作 */
  } catch (error) {
    log.failure = String(error);
    log.stack = error.stack;
    log.screen = document.body.innerText.slice(0, 3000);
  } finally {
    log.ports = pins();
    log.reason = test('job-run-btn')?.title;
    log.hint = test('canvas-wire-hint')?.textContent;
    log.status = test('circuit-compile-status')?.textContent;
    log.report = report;
    if (fault) log.failure ??= fault;
    try {
      await fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(log) });
    } finally {
      if (rendered) send(rendered);
    }
  }
})();
