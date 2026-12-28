// 真实工作台保持打开。每轮启动一份独立求解和记录，收到本轮记录后等待实际绘制。
(() => {
  const view = window.chrome.webview, post = view.postMessage.bind(view);
  const open = window.open.bind(window);
  let ready, loaded, failure, popup;
  window.open = (...args) => (popup = open(...args));
  const find = id => document.querySelector('[data-testid="' + id + '"]')
    ?? (popup && !popup.closed && popup.document.querySelector('[data-testid="' + id + '"]'));
  view.postMessage = message => {
    if (message.type === 'a3.rendered') { ready = message; return; }
    if (message.type === 'scope.rendered') return;
    post(message);
  };
  view.addEventListener('message', ({data: {type, payload}}) => {
    if (type === 'run.loaded') loaded = payload;
    if (['run.error', 'project.error', 'fixture.error'].includes(type)) failure = JSON.stringify(payload);
  });
  window.addEventListener('error', event => { failure = event.message; });
  const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  async function wait(check) {
    const start = performance.now();
    while (performance.now() - start < 12000) {
      if (failure) throw Error(failure);
      if (check()) return;
      await new Promise(resolve => setTimeout(resolve, 10));
    }
    throw Error('等待工作台渲染超时 ' + JSON.stringify({run:loaded?.runId,
      details:find('study-details-open')?.dataset?.caseId, tracks:find('scope-waveform')?.dataset?.drawnTracks}));
  }
  async function exercise() {
    await wait(() => ready && find('mode-btn-scope'));
    find('mode-btn-scope').click();
    await wait(() => find('scope-data-btn'));
    const rows = [];
    for (let i = 0; i < perf.count; i++) {
      const start = performance.now();
      const record = await (await fetch('/measure/' + perf.key, {method: 'POST'})).json();
      if (record.error) throw Error(record.error);
      const load = performance.now();
      loaded = undefined;
      post({protocolVersion: '1.0', type: 'run.loadPath', id: 'perf-' + i, payload: {path: record.path}});
      await wait(() => loaded?.isComplete && loaded.runId === record.id &&
        find('study-details-open')?.dataset?.caseId === record.name &&
        Number(find('scope-waveform')?.dataset?.drawnTracks) === 17);
      await draw();
      const canvas = find('scope-waveform');
      const end = performance.now();
      rows.push({displayedRun: loaded.runId, displayedFrames: loaded.verifiedPrefixD,
        drawnTracks: Number(canvas.dataset.drawnTracks), drawnWindow: canvas.dataset.drawnWindow,
        displayMs: end - load, totalMs: end - start});
    }
    popup?.close();
    return {rows};
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (ready) post(ready); });
})();
