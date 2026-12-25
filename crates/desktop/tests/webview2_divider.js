// Q05 只操作生产界面。观察编译、作业、保存和示波器回执，不改写仿真输入。
(() => {
  const mode = document.currentScript.dataset.editor;
  const reopen = mode === 'reopen';
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  let rendered, loaded, report, frozen, saved, exported, popup, failure;
  const jobs = [], waves = [];
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen = message.payload;
    if (message.type === 'circuit.saveAs.v1') exported = message.payload.document;
    post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'circuit.compiled.v1') report = payload;
    if (type === 'circuit.saved.v1') {
      saved = payload;
      if (saved.error) failure = saved.error;
    }
    if (type === 'fixture.error' || (type === 'job.status' && payload.status === 'failed')) failure = JSON.stringify(payload);
    if (type === 'job.status' && payload.status === 'completed') jobs.push(payload);
    if (type === 'run.loaded' && payload.isComplete) {
      waves.push({ id: payload.runId, simulated: payload.simulated, engine: payload.engine,
        signals: payload.signals.map(s => [s.id, s.rawSampleCount]) });
    }
  });
  window.addEventListener('error', event => { failure = event.message; });
  const open = window.open.bind(window);
  window.open = (...args) => (popup = open(...args));
  const find = selector => document.querySelector(selector) ??
    (popup && !popup.closed ? popup.document.querySelector(selector) : null);
  const test = id => find('[data-testid="' + id + '"]');
  const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  async function wait(check, label) {
    const deadline = performance.now() + 10000;
    while (!check()) {
      if (failure || performance.now() > deadline) {
        throw Error(label + '失败。' + (failure || JSON.stringify({ hint: test('canvas-wire-hint')?.textContent,
          blocked: test('job-run-btn')?.title, diagnostics: report?.diagnostics,
          text: document.body.innerText.slice(0, 900), scope: popup?.document.body.innerText.slice(0, 500) })));
      }
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    return check();
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function value(id, number, extra = {}) {
    await click('dock-tab-project');
    (await wait(() => find('[data-component-id="' + id + '"]'), '选择 ' + id)).click();
    for (const [key, next] of Object.entries({ value: number, ...extra })) {
      const field = await wait(() => find('[data-parameter="' + key + '"]'), '参数 ' + id + '.' + key);
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, String(next));
      field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
      await draw();
    }
    await click('parameters-apply');
    await click('dialog-close');
  }
  async function run() {
    await wait(() => rendered && loaded?.document && test('schematic-canvas')?.dataset.ports, '加载工程');
    if (!reopen) {
      await click('new-model-btn');
      await click('new-circuit');
      await wait(() => test('schematic-canvas')?.dataset.ports === '[]', '空白画布');
    }
    const canvas = test('schematic-canvas');
    const pins = () => JSON.parse(canvas.dataset.ports);
    const point = ({ x, y }) => {
      const box = canvas.getBoundingClientRect();
      return { bubbles: true, pointerId: 1, clientX: box.x + x, clientY: box.y + y };
    };
    async function place(type, x, y) {
      const known = new Set(pins().map(p => p.instanceId));
      const dataTransfer = new DataTransfer();
      const tile = await wait(() => test('library-' + type), '元件库 ' + type);
      tile.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
      const data = canvas.dataset;
      const pos = { x: +data.panX + x * +data.zoom, y: +data.panY + y * +data.zoom };
      canvas.dispatchEvent(new DragEvent('drop', { ...point(pos), dataTransfer }));
      return wait(() => pins().find(p => !known.has(p.instanceId) && p.instanceId.startsWith(type + '_'))?.instanceId,
        '放置 ' + type);
    }
    async function wire(a, p, b, n) {
      for (const [id, port] of [[a, p], [b, n]]) {
        const pos = await wait(() => pins().find(pin => pin.instanceId === id && pin.portId === port), id + '.' + port);
        canvas.dispatchEvent(new PointerEvent('pointerdown', point(pos)));
        await draw();
      }
    }
    const records = [];
    async function measure(label) {
      await wait(() => report?.ok && !test('job-run-btn')?.disabled, label + '预检');
      const plan = report;
      const start = jobs.length;
      await click('job-run-btn');
      const job = await wait(() => jobs[start], label + '运行');
      const result = await wait(() => waves.find(w => w.id === job.runId), label + '载入波形');
      if (!result.simulated || result.engine !== 'circuit-l1/1' || frozen.circuitPlanDigest !== plan.planDigest ||
          job.frozenRevision !== frozen.frozenRevision || plan.frozenRevision !== frozen.frozenRevision ||
          Boolean(frozen.sourcePath) !== reopen) throw Error(label + '作业身份、计划或修订不符。');
      const wave = await wait(() => +test('scope-waveform')?.dataset.drawnTracks > 0 && test('scope-waveform'), label + '示波器绘图');
      const details = await wait(() => test('scope-details'), '示波器读数');
      if (details.getAttribute('aria-expanded') !== 'true') await click('scope-details');
      const doc = frozen.frozenDocument;
      const pairs = doc.experiment.observations.pairs;
      if (pairs.length !== 1) throw Error(label + '残留旧测量通道。');
      const key = 'V' + JSON.stringify([pairs[0].p, pairs[0].n]);
      const readings = await wait(() => {
        const row = [...wave.ownerDocument.querySelectorAll('[data-testid="scope-reading"]')].find(r => r.dataset.signalId === key);
        const values = row && [row.cells[1].textContent, row.cells[2].textContent];
        return values?.every(v => v.endsWith('V')) && values;
      }, label + '读数 ' + key);
      records.push({ label, key, readings, result, outDir: job.outDir, tracks: +wave.dataset.drawnTracks,
        planDigest: plan.planDigest, revision: job.frozenRevision, frozen: doc });
    }
    if (reopen) {
      await measure('重开');
      return records[0];
    }
    const source = await place('Voltage', 90, 180);
    const ground = await place('Ground', 90, 350);
    if (mode === 'ammeter') {
      const load = await place('R', 440, 100);
      const scope = await place('Scope', 560, 280);
      const meter = await place('Ammeter', 260, 100);
      const pin = id => pins().find(p => p.instanceId === meter && p.portId === id);
      const zoom = +canvas.dataset.zoom;
      const corner = { x: pin('n').x, y: 2 * pin('n').y - pin('out').y };
      const end = { x: corner.x + 20 * zoom, y: corner.y + 10 * zoom };
      for (const [type, pos] of [['pointerdown', corner], ['pointermove', end], ['pointerup', end]]) {
        canvas.dispatchEvent(new PointerEvent(type, point(pos)));
        await draw();
      }
      await wait(() => Math.abs(pin('n').x - end.x) < 1, '调整电流表尺寸');
      await value(source, 12);
      await value(load, 6);
      await wire(source, 'n', ground, 'gnd');
      await wire(source, 'p', meter, 'p');
      await wire(meter, 'n', load, 'p');
      await wire(load, 'n', ground, 'gnd');
      await wire(meter, 'out', scope, 'in1');
      await wait(() => report?.ok && !test('job-run-btn')?.disabled, '预检电流表');
      await click('job-run-btn');
      await wait(() => waves.length && test('scope-waveform')?.dataset.drawnTracks > 0, '电流波形');
      if (test('scope-details').getAttribute('aria-expanded') !== 'true') await click('scope-details');
      const key = 'I' + JSON.stringify([meter]);
      const row = await wait(() => find('[data-testid="scope-reading"][data-signal-id=' + JSON.stringify(key) + ']'), '电流表读数');
      const readings = [row.cells[1].textContent, row.cells[2].textContent];
      await click('save-project-btn');
      await wait(() => saved?.path && saved.path === loaded?.sourcePath, '保存并重开电流表');
      await wait(() => pin('n') && Math.abs((pin('n').x - pin('p').x) / +canvas.dataset.zoom - 72) < 1, '恢复尺寸');
      return { meter, readings, saved };
    }
    const upper = await place('R', 265, 100);
    const lower = await place('R', 465, 100);
    const meter = await place('MeasurementProbe', 650, 205);
    const scope = await place('Scope', 865, 205);
    await click('canvas-fit');
    const engineering = mode === 'engineering';
    await value(source, 12, engineering ? { modelLevel: 'engineering', internalResistance: 1 } : {});
    await value(upper, engineering ? 1 : 1000, engineering ? { powerRole: 'loss' } : {});
    await value(lower, engineering ? 4 : 2000);
    await wire(source, 'n', ground, 'gnd');
    await wire(source, 'p', upper, 'p');
    await wire(upper, 'n', lower, 'p');
    await wire(lower, 'n', ground, 'gnd');
    await wire(meter, 'out', scope, 'in1');
    const connect = async (positive, negative, pin) => {
      await wire(meter, 'p', lower, positive);
      await wire(meter, 'n', negative, pin);
    };
    const disconnect = async () => {
      await click('canvas-undo');
      await wait(() => test('job-run-btn').disabled, '断开表笔后禁止运行');
      await click('canvas-undo');
    };
    await connect('p', lower, 'n');
    await measure('正接');
    if (engineering) {
      const efficiency = await wait(() => test('power-efficiency')?.textContent, '整机效率');
      const panel = test('power-report');
      panel.querySelector('summary').click();
      await draw();
      const loss = panel.querySelector('[data-component="' + source + '"][data-power-role="loss"]');
      const trace = loss.querySelector('[data-testid="power-trace"]');
      const watts = trace.textContent;
      trace.click();
      await wait(() => find('[data-testid="scope-reading"][data-signal-id=' + JSON.stringify(trace.dataset.signalId) + ']'), '内阻损耗波形');
      await click('save-project-btn');
      await wait(() => saved?.path && saved.path === loaded?.sourcePath, '保存工程参数');
      return { efficiency, watts, source, upper, record: records[0] };
    }
    await disconnect();
    await connect('n', lower, 'p');
    await measure('反接');
    await disconnect();
    await connect('p', upper, 'n');
    await measure('同网');
    await disconnect();
    await connect('p', lower, 'n');
    await value(lower, 1000);
    await measure('调阻');
    await click('canvas-undo');
    await measure('撤销');
    await click('save-project-btn');
    await wait(() => exported && saved?.path && saved.path === loaded?.sourcePath, '另存及自动重开');
    return { records, source, ground, upper, lower, meter, scope, exported, saved };
  }
  run().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
