// 在真实 WebView2 工作台中发送 DOM 指针事件，核查路由、预览、撤销和保存。
(() => {
  const mode = document.currentScript.dataset.editor;
  const view = window.chrome.webview, post = view.postMessage.bind(view), replies = [];
  let rendered, failure, draftText, saveRequest;
  view.postMessage = message => {
    if (message.type === 'editorDraft.save.v1') draftText = message.payload.text;
    if (message.type === 'project.save') saveRequest = message;
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  view.addEventListener('message', ({ data }) => {
    replies.push(data);
    if (['error', 'fixture.error'].includes(data.type)) failure = JSON.stringify(data.payload);
  });
  window.addEventListener('error', e => { failure = e.message; });
  const el = id => document.querySelector(`[data-testid="${id}"]`);
  const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const wait = async (read, label) => {
    const deadline = performance.now() + 12000;
    while (true) {
      const result = read();
      if (result) return result;
      if (failure || performance.now() > deadline) throw Error(`${label}失败：${failure ?? el('canvas-wire-hint')?.textContent ?? ''}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const assert = (condition, label) => { if (!condition) throw Error(label); };
  const near = (a, b) => Math.abs(a - b) < 1e-5;
  const dirty = () => el('active-project')?.dataset.layoutDirty;
  const click = async id => { (await wait(() => !el(id)?.disabled && el(id), `点击 ${id}`)).click(); await frame(); };
  const save = async viewOnly => {
    const start = replies.length;
    if (viewOnly) await click('dock-tab-project');
    await click(viewOnly ? 'save-view-btn' : 'save-project-btn');
    const saved = await wait(() => replies.slice(start).find(m => m.type === 'project.saved')?.payload, '保存布局');
    assert(saved.viewOnly === viewOnly && saveRequest?.payload.viewOnly === viewOnly, '保存通道不符');
    await wait(() => dirty() === 'false', '保存后清除布局修改提示');
    if (viewOnly) await click('dialog-close');
    return saved.sourcePath;
  };
  const saveCopy = async () => {
    // 已打开的工程工具栏只提供普通保存。将同一份提交内容送到正式的另存入口。
    const requestId = crypto.randomUUID();
    post({ protocolVersion: saveRequest.protocolVersion, type: 'circuit.saveAs.v1', id: crypto.randomUUID(),
      payload: { requestId, document: saveRequest.payload.document } });
    const reply = await wait(() => replies.find(m => m.type === 'circuit.saved.v1' && m.payload.requestId === requestId)?.payload,
      '另存独立电路');
    assert(reply.path && !reply.error, reply.error || '宿主未写入副本');
    return reply.path;
  };
  const exportDraft = async () => {
    // 冒烟模式禁用原生文件对话框，沿用工作台导出的草稿内容，经文件输入控件恢复。
    const start = replies.length;
    await click('dock-tab-project');
    await click('export-draft-btn');
    const reply = await wait(() => replies.slice(start).find(m => m.type === 'editorDraft.result.v1')?.payload, '取得草稿');
    assert(reply.error && draftText, '未取得冒烟模式的草稿内容');
    await click('dialog-close');
  };
  const restoreDraft = async () => {
    const files = new DataTransfer(), input = el('draft-file-input');
    files.items.add(new File([draftText], '布线草稿.ddraft', { type: 'application/json' }));
    input.files = files.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
    await frame();
  };
  async function run() {
    await wait(() => replies.find(m => m.type === 'project.loaded'), '加载工程');
    const canvas = await wait(() => el('schematic-canvas')?.dataset.ports && el('schematic-canvas'), '读取画布');
    canvas.dataset.inspectWires = '1';
    await click('canvas-zoom-out');
    await wait(() => canvas.dataset.routeGraphs, '读取路由图');
    if (mode !== 'buck-timing') assert(dirty() === 'false', '缩放触发了布局未保存提示');
    // 合成 DOM 指针没有系统指针句柄；只替换捕获 API，所有编辑和绘制仍走生产代码。
    canvas.setPointerCapture = () => {};
    canvas.releasePointerCapture = () => {};
    const graphs = () => JSON.parse(canvas.dataset.routeGraphs);
    const graph = () => graphs().find(g => g.key === (mode.startsWith('buck-') ? 'electrical:in' : 'electrical:out'));
    const snapshot = () => JSON.parse(JSON.stringify(graph()));
    const world = point => ({ x: (point.x - Number(canvas.dataset.panX)) / Number(canvas.dataset.zoom),
      y: (point.y - Number(canvas.dataset.panY)) / Number(canvas.dataset.zoom) });
    const pin = (id, port) => world(JSON.parse(canvas.dataset.ports).find(p => p.instanceId === id && p.portId === port));
    const dispatch = (type, point, buttons = 1) => {
      const box = canvas.getBoundingClientRect(), zoom = Number(canvas.dataset.zoom);
      canvas.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 17, pointerType: 'mouse', button: 0, buttons,
        clientX: box.left + Number(canvas.dataset.panX) + point.x * zoom,
        clientY: box.top + Number(canvas.dataset.panY) + point.y * zoom }));
    };
    const pointer = async (...args) => { dispatch(...args); await frame(); };
    const diagram = async name => fetch('/diagram', { method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name, png: canvas.toDataURL('image/png').split(',')[1], info: '原理图路由专项：' + name }) });
    assert(graph(), '目标网络缺少路由图');
    assert(canvas.dataset.wireErrors === '0', '工程存在接线错误');
    if (mode.startsWith('buck-')) {
      const feedback = () => {
        const wire = JSON.parse(canvas.dataset.wires).find(w => w.from.instanceId === 'Uout' && w.from.portId === 'out' &&
          w.to.instanceId === 'Error' && w.to.portId === 'in2');
        assert(wire, '未找到 Uout.out 到 Error.in2 的反馈线');
        return wire.path.map(world);
      };
      const initial = snapshot(), before = feedback();
      assert(before.some(p => near(p.y, 517.04)), '反馈线的小数折点在打开时发生改变');
      if (mode === 'buck-timing') {
        // 生产 draw() 在 requestAnimationFrame 中写入 data-zoom。观察写入可等到本次绘制回调完成，
        // 避免把空闲帧当成有效样本。这个值不包含 WebView2 合成和显示器扫描时间。
        const grab = { x: 890, y: 410 }, offsets = [10, 20, 30, 40, 30, 20];
        const position = i => ({ x: grab.x + offsets[i % offsets.length], y: grab.y });
        const begin = async () => {
          await pointer('pointerdown', grab);
          await pointer('pointerup', grab, 0);
          await pointer('pointerdown', grab);
        };
        const cancel = async () => {
          canvas.dataset.inspectWires = '1';
          await pointer('pointercancel', grab, 0);
          assert(JSON.stringify(feedback()) === JSON.stringify(before), '取消性能轨迹后反馈线漂移');
        };
        await begin();
        for (let i = 0; i < 24; i++) await pointer('pointermove', position(i));
        assert(JSON.stringify(feedback()) !== JSON.stringify(before), '预热未实际拖动反馈线');
        await cancel();
        const rounds = [];
        for (let round = 0; round < 5; round++) {
          await begin();
          delete canvas.dataset.inspectWires;
          const elapsedMs = [];
          let rejected = 0;
          for (let i = 0; i < 200; i++) {
            const duration = await new Promise((resolve, reject) => {
              const observer = new MutationObserver(() => {
                const elapsed = performance.now() - start;
                observer.disconnect();
                clearTimeout(timeout);
                resolve(elapsed);
              });
              observer.observe(canvas, { attributes: true, attributeFilter: ['data-zoom'] });
              const timeout = setTimeout(() => {
                observer.disconnect();
                reject(Error(`第 ${round + 1} 轮第 ${i + 1} 次输入后画布未重绘`));
              }, 1500);
              const start = performance.now();
              dispatch('pointermove', position(i));
            });
            if (el('canvas-wire-hint')) rejected++;
            elapsedMs.push(duration);
          }
          await cancel();
          rounds.push({ rejected, elapsedMs });
        }
        return { rounds, grab, offsets, warmup: 24, userAgent: navigator.userAgent, zoom: Number(canvas.dataset.zoom),
          size: [canvas.width, canvas.height], pixelRatio: devicePixelRatio, cancelled: true };
      }
      if (mode === 'buck-verify') return { graph: initial, feedback: before };
      const viewOnly = mode === 'buck-edit';
      await diagram(viewOnly ? 'segment-selected' : 'segment-open');
      const a = pin('Vin', 'p'), b = pin('Vin', 'n');
      const center = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      const target = { x: center.x + (viewOnly ? -40 : 40), y: center.y };
      await pointer('pointerdown', center);
      await pointer('pointermove', target);
      const preview = snapshot();
      await pointer('pointerup', target, 0);
      await wait(() => Math.abs(pin('Vin', 'p').x - a.x) >= 20 && dirty() === 'true', '按原网格移动输入电压源');
      const moved = snapshot(), after = feedback();
      assert(JSON.stringify(moved) === JSON.stringify(preview), '输入电压源的预览与提交不一致');
      assert(before.length === after.length && before.every((p, i) => near(p.x, after[i].x) && near(p.y, after[i].y)),
        '远端移动重排了反馈线');
      await click('open-project-btn');
      await wait(() => el('navigation-guard'), '切换工程前保护手调布局');
      await click('stay-btn');
      assert(dirty() === 'true' && JSON.stringify(moved) === JSON.stringify(snapshot()), '取消切换时已丢失手调布局');
      const path = await save(viewOnly);
      if (!viewOnly) {
        await diagram('circuit');
        await exportDraft();
        await click('canvas-undo');
        await wait(() => dirty() === 'true' && near(pin('Vin', 'p').x, a.x), '撤销已保存的远端移动');
        await restoreDraft();
        await wait(() => JSON.stringify(moved) === JSON.stringify(snapshot()) && dirty() === 'false', '恢复已保存的走线草稿');
        await click('canvas-undo');
        await wait(() => near(pin('Vin', 'p').x, a.x), '一次撤销恢复草稿前布局');
      }
      return { path, initial, graph: moved, feedback: after, previewMatches: true, navigationProtected: true,
        viewOnly, draftRestored: !viewOnly };
    }
    if (mode === 'reopen') return { reopened: true, graph: snapshot() };
    await diagram('segment-selected');
    const original = snapshot(), cp = pin('C1', 'p');
    const pinNode = original.nodes.find(n => n.pins.includes('term:C1.p'));
    const linked = [], pending = [pinNode.id], visited = new Set();
    while (pending.length) {
      const id = pending.pop();
      if (visited.has(id)) continue;
      visited.add(id);
      const node = original.nodes.find(n => n.id === id);
      if (id !== pinNode.id && (node.pins.length || node.locked)) continue;
      if (!node.pins.length) linked.push(node);
      for (const edge of original.edges.filter(e => e.from === id || e.to === id)) {
        if (edge.path.every(p => near(p.x, cp.x))) pending.push(edge.from === id ? edge.to : edge.from);
      }
    }
    assert(linked.length, '测试布局未形成电容到母线的自由接点链');
    const moves = [], originalCount = original.edges.length;
    for (const dx of [40, 80, 0, 40, 0]) {
      const before = pin('C1', 'p'), minus = pin('C1', 'n');
      const center = { x: (before.x + minus.x) / 2, y: (before.y + minus.y) / 2 };
      const target = { x: center.x + cp.x + dx - before.x, y: center.y };
      await pointer('pointerdown', center);
      await pointer('pointermove', target);
      await pointer('pointerup', target, 0);
      await wait(() => near(pin('C1', 'p').x, cp.x + dx), '移动电容');
      const next = snapshot();
      for (const node of linked) assert(near(next.nodes.find(n => n.id === node.id)?.point.x, node.point.x + dx), '接点没有沿直线链联动');
      assert(next.edges.length <= originalCount, '元件往返移动增加了路由边');
      moves.push({ dx, edges: next.edges.length, points: next.edges.reduce((n, e) => n + e.path.length, 0) });
    }
    const beforeDrag = snapshot(), nodes = new Map(beforeDrag.nodes.map(n => [n.id, n]));
    const edge = beforeDrag.edges.filter(e => (!nodes.get(e.from).pins.length || !nodes.get(e.to).pins.length) &&
      e.path.length === 2 && near(e.path[0].y, 100) && near(e.path[1].y, 100))
      .sort((a, b) => Math.abs(b.path[0].x - b.path[1].x) - Math.abs(a.path[0].x - a.path[1].x))[0];
    assert(edge, '未找到带自由接点的水平母线');
    const grab = { x: (edge.path[0].x + edge.path[1].x) / 2, y: edge.path[0].y };
    await pointer('pointerdown', grab); await pointer('pointerup', grab, 0);
    await pointer('pointerdown', grab);
    await pointer('pointermove', { x: grab.x, y: grab.y + 30 });
    const preview = snapshot();
    await pointer('pointerup', { x: grab.x, y: grab.y + 30 }, 0);
    const dragged = snapshot();
    assert(JSON.stringify(dragged) === JSON.stringify(preview), '拖动预览和提交不一致');
    for (const id of [edge.from, edge.to]) {
      const old = nodes.get(id), next = dragged.nodes.find(n => n.id === id);
      assert(near(next.point.y, old.point.y + (old.pins.length ? 0 : 30)), '母线接点或固定引脚的移动规则不正确');
    }
    // 共段拆分后，目标路径可能对应多条几何边，以来源和抓取位置确认手势。
    const sharesSource = e => e.id === edge.id || e.owners?.some(o =>
      edge.owners?.some(previous => previous.id === o.id && previous.wireId === o.wireId));
    const nextGrab = { x: grab.x, y: grab.y + 30 };
    const movedEdge = dragged.edges.find(e => sharesSource(e) && e.path.slice(1).some((p, i) =>
      near(p.y, nextGrab.y) && near(e.path[i].y, nextGrab.y) && (p.x - grab.x) * (e.path[i].x - grab.x) <= 0));
    assert(movedEdge && movedEdge.path.length <= 4, '抓取位置缺少来源一致的母线，或产生了多余折弯');
    await pointer('pointerdown', nextGrab);
    await pointer('pointermove', { x: nextGrab.x, y: nextGrab.y + 20 });
    await pointer('pointercancel', nextGrab, 0);
    assert(JSON.stringify(snapshot()) === JSON.stringify(dragged), '取消拖动没有恢复布局');
    await click('canvas-undo');
    assert(JSON.stringify(snapshot()) === JSON.stringify(beforeDrag), '一次撤销没有恢复整个路由事务');
    await click('canvas-redo');
    assert(JSON.stringify(snapshot()) === JSON.stringify(dragged), '重做结果与原提交不一致');
    // 对同一份已手调的图分别执行四种预览。比较全图，避免遗漏未选中网络或显式线的变化。
    const reviews = [];
    const scene = () => ({
      graphs: Object.fromEntries(graphs().sort((a, b) => a.key.localeCompare(b.key)).map(g => [g.key, JSON.stringify(g)])),
      wires: canvas.dataset.wires,
    });
    const baseline = scene(), baselineDirty = dirty();
    const sameScene = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    const requireOriginal = label => {
      assert(!el('canvas-route-preview') && sameScene(scene(), baseline) && dirty() === baselineDirty, label);
    };
    for (const [action, button] of [['tidy', 'canvas-tidy-routes'], ['reroute', 'canvas-reroute']]) {
      for (const scope of ['sheet', 'network']) {
        const label = (action === 'tidy' ? '整理' : '重布') + (scope === 'sheet' ? '全图' : '选中网络');
        const blank = { x: 36, y: 36 };
        await pointer('pointerdown', blank);
        await pointer('pointerup', blank, 0);
        if (scope === 'network') {
          await pointer('pointerdown', nextGrab);
          await pointer('pointerup', nextGrab, 0);
          await wait(() => el('canvas-delete-wire'), '选中母线');
        }
        requireOriginal(label + '前选择操作改变了几何');
        const open = async () => {
          await click(button);
          const select = await wait(() => el('canvas-route-scope'), label + '显示范围');
          const options = Object.fromEntries([...select.options].map(o => [o.value, o.disabled]));
          const initial = scope === 'sheet' ? 'sheet' : action === 'tidy' ? 'wire' : 'network';
          assert(select.value === initial && options.sheet === false && options.wire === (scope === 'sheet') &&
            options.network === (scope === 'sheet'), label + '默认范围或选网开关错误');
          if (select.value !== scope) {
            select.value = scope;
            select.dispatchEvent(new Event('change', { bubbles: true }));
            await frame();
          }
          assert(el('canvas-route-scope').value === scope, label + '未切换到目标范围');
          const summary = el('canvas-route-summary').textContent.trim(), preview = scene();
          const changed = Object.keys(baseline.graphs).filter(key => preview.graphs[key] !== baseline.graphs[key]);
          assert(summary && dirty() === baselineDirty && canvas.dataset.wireErrors === '0', label + '缺少摘要或预览修改了接线');
          assert(Object.keys(preview.graphs).join() === Object.keys(baseline.graphs).join(), label + '改变了网络集合');
          if (scope === 'network') assert(changed.every(key => key === 'electrical:out'), label + '改变了其他网络');
          const applicable = !el('canvas-route-apply').disabled;
          assert(applicable === !sameScene(baseline, preview), label + '应用按钮与实际几何变化不一致');
          return { preview, summary, changed, applicable, initial };
        };
        const { preview, summary, changed, applicable, initial } = await open();
        await click('canvas-route-cancel');
        requireOriginal(label + '取消后未恢复原图');
        if (applicable) {
          const repeat = await open();
          assert(sameScene(repeat.preview, preview) && repeat.summary === summary, label + '重复预览不一致');
          await click('canvas-route-apply');
          assert(!el('canvas-route-preview') && sameScene(scene(), preview), label + '提交与预览不一致');
          await click('canvas-undo');
          requireOriginal(label + '一次撤销没有恢复完整原图');
        }
        reviews.push({ action, scope, initial, summary, changed, cancelled: true, applied: applicable, undone: applicable });
      }
    }
    await diagram('circuit');
    const path = await save(false), copyPath = await saveCopy();
    return { path, copyPath, linkedNodes: linked.length, moves, reviews, previewMatches: true,
      cancelled: true, undoRedo: true, graph: dragged };
  }
  setTimeout(async () => {
    try {
      const result = await run();
      await fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(result) });
    } catch (error) {
      await fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ error: String(error), stack: error.stack }) });
    } finally { if (rendered) post(rendered); }
  }, 0);
})();
