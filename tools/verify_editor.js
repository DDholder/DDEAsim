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
    if (data.type === 'project.saved' || data.type === 'circuit.saved.v1') {
      saved = data.payload;
      if (saved.error) failure = saved.error;
    }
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
    // 正式器件与编辑仪表分开保存，按本次放置顺序合并后核对，保留重复项供断言。
    const parts = [...draft.components, ...(draft.view?.instruments?.components ?? [])];
    parts.sort((a, b) => types.indexOf(a.type) - types.indexOf(b.type));
    return { kind: draft.kind, types, parts, ports };
  }

  async function run() {
    await wait(() => rendered && loaded?.document && test('schematic-canvas')?.dataset.ports, '加载原理图');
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
    const portContract = pins().map(({ instanceId, portId }) => [instanceId, portId]);
    if (+data.wireErrors !== 0 || +data.wireGaps !== 0) throw Error('原理图有错误接线、断口或缺少接线诊断。');
    // 旧格式的已编辑文件仍可用 rollback 单独核对。迁移后由新版重开编辑副本，旧版重开原件。
    if (mode === 'rollback' || mode === 'reopen') {
      await wait(() => !test('job-run-btn').disabled, '重开后恢复可运行状态');
      if (!added() || +data.electricalTaps !== 2) throw Error('重开编辑文件未完整恢复两端接点。');
      return { geometry, portContract, id: added(), electricalTaps: +data.electricalTaps, wireErrors: +data.wireErrors };
    }
    if (added() || +data.electricalTaps !== 0) throw Error('初始拓扑与预期不符。');
    if (mode === 'rollback-original') {
      if (!test('buck-pwm') || test('job-run-btn').disabled) throw Error('旧版无法恢复原件的驱动或运行状态。');
      return { geometry, portContract, electricalTaps: +data.electricalTaps, wireErrors: +data.wireErrors };
    }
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
    const legacy = mode === 'baseline';
    const pwmId = legacy ? 'BuckPWM' : 'PWM_1';
    const pwm = legacy ? test('buck-pwm') : canvas;
    if (!pwm || !['in', 'out', 'ref'].every(key => pin(pwmId, key))) throw Error('未找到本次对照所需的 PWM 和三端引脚。');
    function center() {
      if (legacy) {
        const position = pwm.getBoundingClientRect(), box = canvas.getBoundingClientRect();
        return { x: position.left + position.width / 2 - box.left, y: position.top + position.height / 2 - box.top };
      }
      // 普通 PWM 直接在画布上拖动。输入与输出两极中点的中点即器件中心，旋转后也适用。
      const input = pin(pwmId, 'in'), positive = pin(pwmId, 'out'), negative = pin(pwmId, 'ref');
      return { x: (2 * input.x + positive.x + negative.x) / 4, y: (2 * input.y + positive.y + negative.y) / 4 };
    }
    const rounds = 20, warmup = 3;
    for (let i = 0; i < rounds + warmup; i++) {
      const begin = center();
      const dx = (i % 2 === 0 ? 1 : -1) * 80 * +data.zoom;
      const end = { x: begin.x + dx, y: begin.y };
      const before = pin(pwmId, 'in').x;
      await measured(() => {
        pwm.dispatchEvent(new PointerEvent('pointerdown', options(begin)));
        pwm.dispatchEvent(new PointerEvent('pointermove', { ...options(end), buttons: 1 }));
        pwm.dispatchEvent(new PointerEvent('pointerup', options(end)));
      }, () => (pin(pwmId, 'in').x - before) / dx > 0.7, 'drag', i >= warmup);
    }

    const transfer = new DataTransfer();
    test('library-R').dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: transfer }));
    // 避开阶跃源、表笔和附加支路，两个版本使用相同的空白落点。
    canvas.dispatchEvent(new DragEvent('drop', { ...options(world(1040, 360)), dataTransfer: transfer }));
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
      await wait(() => saved?.path && !saved.viewOnly && loaded?.sourcePath === saved.path, '宿主确认另存并重开');
    }
    if (failure) throw Error(failure);
    return { geometry, portContract, id, samples, warmup, ...heap, savedPath: saved?.path };
  }
  run().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
