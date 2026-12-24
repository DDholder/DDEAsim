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

  async function run() {
    const loaded = await reply('project.loaded');
    const receipt = await until(() => rendered?.payload, 'React render');
    if (loaded.document.projectId === 'buck-pi') {
      await until(() => find('.comp-chip-list')?.textContent.includes('PI1'), 'child editor PI1');
      await send('/peer', { sourcePath: loaded.sourcePath, receipt });
      return;
    }
    const evidence = { receipt, plan: loaded.normalizedPlan };
    const circuit = loaded.document.kind === 'circuit';
    if (circuit) {
      const card = await until(() => find('[data-instance-id="ctrl_pi"]'), 'PI instance');
      card.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
      evidence.peer = await reply('editor.peerOpened');
    }

    const bp = find('input[placeholder="BP tick"]');
    setInput(bp, '50');
    await click('job-run-btn');
    evidence.pause = await reply('job.status', 0, p => p.status === 'paused');
    evidence.preview = await reply('run.loaded', 0, p => p.D === 50);
    await until(() => test('job-status-badge')?.textContent.includes('PAUSED'), 'paused UI');
    [...document.querySelectorAll('.dock-tab')].find(b => b.textContent.startsWith('Probes')).click();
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
