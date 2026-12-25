// E01、E13 在生产包之前载入，交互、落盘和打开均经过工作台与真实宿主。
(() => {
  const mode = document.currentScript.dataset.editor;
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  let rendered, loaded, saved, failure, draft;
  webview.postMessage = message => {
    if (message.type === 'editorDraft.save.v1') draft = JSON.parse(message.payload.text).document;
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  webview.addEventListener('message', ({ data }) => {
    if (data.type === 'project.loaded') loaded = data.payload;
    if (data.type === 'project.saved') saved = data.payload;
    if (data.type === 'fixture.error') failure = JSON.stringify(data.payload);
  });
  window.addEventListener('error', event => { failure = event.message; });
  const test = id => document.querySelector(`[data-testid="${id}"]`);
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
  async function wait(predicate, label) {
    const start = performance.now();
    while (!predicate()) {
      if (failure || performance.now() - start > 5000) throw Error(label + '失败。' + (failure || '等待超时。'));
      await frame();
    }
  }

  async function catalog(kind, gesture) {
    test('new-model-btn').click();
    await wait(() => test('new-' + kind), '新建空白工程');
    test('new-' + kind).click();
    await wait(() => test(kind === 'control' ? 'library-PI' : 'library-Voltage') &&
      test('schematic-canvas')?.dataset.ports === '[]', '切换空白画布');
    const canvas = test('schematic-canvas');
    const types = Array.from(test('component-library').querySelectorAll('button[data-testid^="library-"]'),
      button => button.dataset.testid.slice('library-'.length));
    for (const [index, type] of types.entries()) {
      const tile = test('library-' + type);
      const box = canvas.getBoundingClientRect();
      const options = { bubbles: true, pointerId: 1, clientX: box.x + 60 + 110 * (index % 5),
        clientY: box.y + 60 + 90 * Math.floor(index / 5) };
      if (gesture === 'drag') {
        const dataTransfer = new DataTransfer();
        tile.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
        canvas.dispatchEvent(new DragEvent('drop', { ...options, dataTransfer }));
      } else {
        tile.click();
        await wait(() => tile.getAttribute('aria-pressed') === 'true', '选中 ' + type);
        canvas.dispatchEvent(new PointerEvent('pointerdown', options));
        canvas.dispatchEvent(new PointerEvent('pointerup', options));
      }
      await frame();
    }
    await frame();
    const ports = JSON.parse(canvas.dataset.ports).map(({instanceId, portId}) => [instanceId, portId]);
    test('dock-tab-project').click();
    await wait(() => test('export-draft-btn'), '打开草稿面板');
    test('export-draft-btn').click();
    await wait(() => draft, '收集元件参数');
    return { kind: draft.kind, types, parts: draft.components, ports };
  }

  async function run() {
    await wait(() => rendered && loaded?.document && test('schematic-canvas')?.dataset.ports && test('buck-pwm'), '加载原理图');
    await frame();
    if (mode.startsWith('catalog-')) return catalog(...mode.split('-').slice(1));
    const canvas = test('schematic-canvas');
    const data = canvas.dataset;
    const pins = () => JSON.parse(data.ports);
    const pin = (id, port) => pins().find(p => p.instanceId === id && p.portId === port);
    const added = () => pins().find(p => p.instanceId.startsWith('R_'))?.instanceId;
    const world = (x, y) => ({ x: +data.panX + x * +data.zoom, y: +data.panY + y * +data.zoom });
    const options = ({ x, y }) => {
      const rect = canvas.getBoundingClientRect();
      return { bubbles: true, pointerId: 1, clientX: rect.left + x, clientY: rect.top + y };
    };
    const press = p => canvas.dispatchEvent(new PointerEvent('pointerdown', options(p)));
    const geometry = {
      width: canvas.width, height: canvas.height, dpr: devicePixelRatio, zoom: +data.zoom,
      components: loaded.document.components.length, ports: pins().length, userAgent: navigator.userAgent,
    };
    if (mode === 'rollback') {
      if (!added() || +data.electricalTaps !== 2 || +data.wireErrors || +data.wireGaps || test('job-run-btn').disabled) {
        throw Error('回退版本未完整恢复两端接点，或无法运行。');
      }
      return { geometry, id: added(), electricalTaps: +data.electricalTaps, wireErrors: +data.wireErrors };
    }
    if (added() || +data.electricalTaps || +data.wireErrors || +data.wireGaps) throw Error('初始拓扑与预期不符。');
    const samples = { drag: [], connect: [], undo: [] };
    const memory = [];
    function sampleHeap() {
      const bytes = performance.memory?.usedJSHeapSize;
      if (Number.isFinite(bytes)) memory.push(bytes);
    }
    sampleHeap();
    // 两个版本的 draw 均在绘图开始时写 data-ports。微任务在同步绘图结束后触发，
    // 并检查目标状态，排除只更新选区、尚未完成操作的旧帧。不计 GPU 呈现时间。
    function measured(action, done, name, record) {
      return new Promise((resolve, reject) => {
        let start;
        const observer = new MutationObserver(() => {
          const elapsed = performance.now() - start;
          if (!done()) return;
          observer.disconnect();
          clearTimeout(deadline);
          if (record) samples[name].push(elapsed);
          sampleHeap();
          resolve();
        });
        const deadline = setTimeout(() => {
          observer.disconnect();
          reject(Error(`重绘等待超时（${name}）。${failure || test('canvas-wire-hint')?.textContent || ''} ${JSON.stringify(geometry)}`));
        }, 4000);
        observer.observe(canvas, { attributes: true, attributeFilter: ['data-ports'] });
        start = performance.now();
        action();
      });
    }
    const pwm = test('buck-pwm');
    const rounds = 20, warmup = 3;
    for (let i = 0; i < rounds + warmup; i++) {
      const position = pwm.getBoundingClientRect(), box = canvas.getBoundingClientRect();
      const begin = { x: position.left + position.width / 2 - box.left, y: position.top + position.height / 2 - box.top };
      const dx = (i % 2 === 0 ? 1 : -1) * 80 * +data.zoom;
      const end = { x: begin.x + dx, y: begin.y };
      const before = pin('BuckPWM', 'in').x;
      await measured(() => {
        pwm.dispatchEvent(new PointerEvent('pointerdown', options(begin)));
        pwm.dispatchEvent(new PointerEvent('pointermove', { ...options(end), buttons: 1 }));
        pwm.dispatchEvent(new PointerEvent('pointerup', options(end)));
      }, () => (pin('BuckPWM', 'in').x - before) / dx > 0.7, 'drag', i >= warmup);
    }

    const transfer = new DataTransfer();
    test('library-R').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: transfer }));
    canvas.dispatchEvent(new DragEvent('drop', { ...options(world(860, 180)), dataTransfer: transfer }));
    await wait(added, '放置测量用电阻');
    const id = added();
    async function wire(port, y, count, record) {
      press(pin(id, port));
      await wait(() => test('canvas-wire-hint'), '选择电气端子');
      await frame();
      const target = world(600, y);
      await measured(() => press(target), () => +data.electricalTaps === count, 'connect', record);
    }
    for (let i = 0; i < rounds + warmup; i++) {
      await wire('p', 100, 1, i >= warmup);
      await measured(() => test('canvas-undo').click(), () => +data.electricalTaps === 0, 'undo', i >= warmup);
    }
    // 单独的保存与回退演练不计入新旧版本的内存对照。
    const heap = { heapSamples: memory.length, heapBefore: memory[0] ?? null,
      heapPeak: memory.length ? Math.max(...memory) : null };
    if (mode === 'candidate') {
      await wire('p', 100, 1, false);
      await wire('n', 260, 2, false);
      await wait(() => !test('job-run-btn').disabled, '完成接线');
      test('save-project-btn').click();
      await wait(() => saved && !saved.viewOnly, '宿主确认保存');
    }
    if (failure) throw Error(failure);
    return { geometry, id, samples, warmup, ...heap };
  }
  run().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
