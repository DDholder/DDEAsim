// Loaded before the production React bundle by webview2_g2.py. Hold only smoke
// completion receipts; all editor commands and replies use the real bridge.
(() => {
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const replies = [];
  let rendered;
  let failure;
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') post(message);
  };
  webview.addEventListener('message', ({ data }) => {
    const { type, payload } = data;
    if (type === 'job.status' && payload.status === 'failed') failure = JSON.stringify(payload);
    if (type === 'run.loaded') {
      // Do not retain the full event history for every preview.
      replies.push({ type, payload: { runId: payload.runId, D: payload.verifiedPrefixD,
        signals: payload.signals.map(s => [s.id, s.rawSampleCount]) } });
    } else replies.push(data);
  });
  window.addEventListener('error', e => { failure = e.message; });
  const find = selector => document.querySelector(selector);
  const test = name => find(`[data-testid="${name}"]`);
  const until = async (get, label) => {
    const deadline = performance.now() + 25000;
    while (!get()) {
      if (failure || performance.now() > deadline) {
        throw Error(`${label}: ${failure || document.body.innerText.slice(0, 1200)}`);
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    }
    return get();
  };
  const reply = (type, start = 0, accept = () => true) => until(() =>
    replies.slice(start).find(m => m.type === type && accept(m.payload))?.payload, type);
  const click = async name => {
    const button = await until(() => !test(name)?.disabled && test(name), name);
    button.click();
  };
  const setInput = (element, value) => {
    // Invoke the native setter, not React's tracker, then deliver the DOM event.
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, value);
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  };
  const send = (path, data) => fetch(path, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data),
  });

  async function diagram(name) {
    const canvas = await until(() => test('schematic-canvas'), name);
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const {width, height} = canvas.getBoundingClientRect();
    const info = { ...canvas.dataset, width, height, project: test('active-project').textContent,
      diagnostics: test('dock-tab-diagnostics').textContent, viewport: [innerWidth, innerHeight] };
    await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
    return info;
  }

  async function checkScope() {
    const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    async function capture(name, count) {
      const canvas = await until(() => {
        const c = test('scope-waveform');
        return c?.dataset.envelope === 'true' && Number(c.dataset.trackCount) === count &&
          Number(c.dataset.eventCount) === 12001 && c;
      }, name);
      await until(() => Math.abs(canvas.width / devicePixelRatio - canvas.clientWidth) <= 1 &&
        Math.abs(canvas.height / devicePixelRatio - canvas.clientHeight) <= 1, '画布适应视口');
      await frame();
      const { width, height } = canvas.getBoundingClientRect();
      const info = { ...canvas.dataset, width, height, channels: [...document.querySelectorAll('[data-testid="scope-solo"]')].map(b => b.dataset.signalId) };
      if (+info.pitch < 60 || height > test('scope-tracks').clientHeight + 1) throw Error('波形轨高不足或被裁切');
      const dpr = canvas.width / width;
      const pixels = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
      const start = Math.ceil((Number(info.plotLeft) + 5) * dpr);
      let yellow = 0;
      for (let y = Math.ceil(30 * dpr); y < canvas.height - 28 * dpr; y++) {
        for (let x = start; x < canvas.width; x++) {
          const i = (y * canvas.width + x) * 4;
          if (pixels[i] > 140 && pixels[i + 1] > 115 && pixels[i + 2] < 65) yellow++;
        }
      }
      info.yellowRatio = yellow / ((canvas.width - start) * (canvas.height - 58 * dpr));
      if (info.yellowRatio > 0.08) throw Error('事件标记覆盖了波形');
      await send('/diagram', { name, info, png: canvas.toDataURL('image/png').split(',')[1] });
      return canvas;
    }
    await capture('scope-drawer', 9);
    if (find('[data-testid="scope-solo"]').dataset.signalId !== 'vout') throw Error('未优先展示输出电压');
    const drawer = test('scope-tracks');
    drawer.scrollTop = drawer.scrollHeight;
    await frame();
    if (!drawer.scrollTop) throw Error('无法滚动到末轨');
    await click('scope-expand');
    await until(() => test('scope-details'), '独立示波器');
    const chart = await capture('scope', 9);
    const box = chart.getBoundingClientRect();
    for (let i = 0; i < 5; i++) {
      chart.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true,
        deltaY: -100, clientX: box.left + Number(chart.dataset.plotLeft) + (box.width - Number(chart.dataset.plotLeft) - 16) / 6 }));
      await frame();
    }
    await capture('scope-zoom', 9);
    find('[data-testid="scope-solo"][data-signal-id="vout"]').click();
    await capture('scope-solo', 1);
    await click('scope-show-all');
    await click('scope-details');
    await until(() => test('scope-details').ariaExpanded === 'true', '展开事件及读数');
    await capture('scope-expanded', 9);
  }

  async function run() {
    if (new URLSearchParams(location.search).get('surface') === 'control') {
      const edit = async (component, key, value) => {
        (await until(() => find(`[data-component-id="${component}"]`), component)).click();
        setInput(await until(() => find(`[data-parameter="${key}"]`), key), value);
        await until(() => test('active-project').textContent.includes('*'), '示例草稿');
      };
      await edit('PI1', 'kp', '0.023');
      await click('mode-btn-circuit');
      await edit('Vin', 'value', '30');
      await click('mode-btn-control');
      const control = (await until(() => find('[data-parameter="kp"]'), '恢复控制参数')).value;
      await click('mode-btn-scope');
      await until(() => !test('active-project'), '查看波形');
      await click('mode-btn-circuit');
      const circuit = (await until(() => find('[data-parameter="value"]'), '恢复输入电压')).value;
      const drawing = await diagram('demo');
      await send('/result', {control, circuit, drawing});
      return;
    }
    const loaded = await reply('project.loaded');
    const receipt = await until(() => rendered?.payload, 'React render');
    const evidence = { receipt, plan: loaded.normalizedPlan };
    const circuit = loaded.document.kind === 'circuit';
    if (circuit) {
      const card = await until(() => find('[data-instance-id="ctrl_pi"]'), 'PI instance');
      evidence.circuit = await diagram('circuit');
      card.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
      evidence.peer = await reply('editor.peerOpened');
      const child = await reply('project.loaded', 0, p => p.document?.projectId === 'buck-pi');
      const childReceipt = await until(() => rendered?.payload?.projectId === 'buck-pi' && rendered.payload, '控制算法回执');
      await send('/peer', { sourcePath: child.sourcePath, receipt: childReceipt });
      evidence.control = await diagram('control');
      if (!test('implicit-pi') || !test('job-run-btn').disabled) throw Error('PI 模板视图或运行状态错误');
      find('[data-component-id="PI1"]').click();
      const kp = await until(() => find('[data-parameter="kp"]'), 'PI 比例系数');
      setInput(kp, '0.018');
      await until(() => test('active-project').textContent.includes('*'), '控制草稿');
      await click('mode-btn-circuit');
      await click('stay-btn');
      if (kp.value !== '0.018' || !kp.isConnected) throw Error('取消切换丢失 PI 草稿');
      await click('mode-btn-circuit');
      const from = replies.length;
      await click('discard-btn');
      await reply('project.loaded', from, p => p.sourcePath === loaded.sourcePath);
      await until(() => find('[data-instance-id="ctrl_pi"]') && !test('project-back-btn'), '返回电路');
      await click('mode-btn-control');
      await until(() => test('implicit-pi'), '顶部入口进入子工程');
      await click('project-back-btn');
      await until(() => find('[data-instance-id="ctrl_pi"]') && !test('project-back-btn'), '再次返回电路');
    }

    const bp = test('job-breakpoint-input');
    setInput(bp, '50');
    await click('job-run-btn');
    evidence.pause = await reply('job.status', 0, p => p.status === 'paused');
    evidence.preview = await reply('run.loaded', 0, p => p.D === 50);
    await until(() => test('job-status-badge')?.textContent.includes('已暂停'), 'paused UI');
    if (!test('mode-btn-control').disabled) throw Error('暂停期间仍允许切换工程');
    test('dock-tab-probes').click();
    const row = await until(() => find('[data-probe-key="p_vout"]'), 'root probe');
    row.querySelector('button').click();
    const input = await until(() => row.querySelector('input[type=text]'), 'rename field');
    setInput(input, 'Measured voltage');
    row.querySelector('button').click();
    await until(() => row.querySelector('.probe-display-name')?.textContent === 'Measured voltage', 'rename');
    evidence.selected = row.querySelector('input[type=checkbox]').checked;
    await click('save-project-btn');
    evidence.saved = await reply('project.saved');
    evidence.pausedAfterSave = test('job-status-badge').textContent;
    await click('job-resume-btn');
    evidence.baseline = await reply('job.status', 0, p => p.status === 'completed');
    evidence.channels = await reply('run.loaded', 0, p => p.D === 2001);
    if (circuit) await checkScope();

    if (!circuit) {
      await click('tab-tuning');
      const source = await until(() => test('tuning-source'), 'tuning panel');
      const analyze = async preset => {
        setInput(source, preset);
        const from = replies.length;
        await click('tuning-analyze-btn');
        const result = await reply('tuning.result', from);
        if (!result.ok) throw Error(JSON.stringify(result.diagnostics));
        return result;
      };
      await analyze('buck_c3');
      const displayed = await until(() => test('tuning-c3-result')?.querySelector('pre'), 'C3 design');
      evidence.c3 = JSON.parse(displayed.textContent);
      const pi = await analyze('buck_l0');
      evidence.pi = pi.l1Pi;
      evidence.analysis = pi.buckAnalysis;
      evidence.rates = pi.multirate.rates;
      await click('tuning-apply-l1');
      evidence.validated = await reply('project.treeValidated');
      setInput(bp, '');
      const from = replies.length;
      await click('job-run-btn'); // no save: must freeze the edited in-memory root
      evidence.tuned = await reply('job.status', from, p => p.status === 'completed');
      await click('save-project-btn');
      await reply('project.saved', from);
    }
    await send('/result', evidence);
  }
  run().catch(e => send('/result', { error: String(e), stack: e.stack }))
    .finally(() => { if (rendered) post(rendered); });
})();
