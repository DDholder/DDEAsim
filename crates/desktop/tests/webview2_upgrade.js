// UC30 在实际双入口上操作正式工作台，保留真实预检、作业与记录回执。
(() => {
  const webview = window.chrome.webview, post = webview.postMessage.bind(webview);
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, loaded, compiled, failure;
  const jobs = [], runs = [], frozen = [], upgrades = [];
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen.push(message.payload);
    post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'circuit.compiled.v1') compiled = payload;
    if (type === 'project.upgraded.v1') {
      upgrades.push(payload);
      if (payload.error) failure = payload.error;
    }
    if (type === 'job.status') jobs.push(payload);
    if (type === 'run.loaded') runs.push({
      id: payload.runId, complete: payload.isComplete, D: payload.verifiedPrefixD, engine: payload.engine,
    });
    if (['fixture.error', 'project.error', 'run.error'].includes(type) ||
      (type === 'job.status' && payload.status === 'failed')) failure = JSON.stringify(payload);
  });
  window.addEventListener('error', e => { failure = e.message; });
  async function wait(check, label) {
    const deadline = performance.now() + 18000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(done => setTimeout(done, 35));
    }
    throw Error(label + '失败。' + (failure || JSON.stringify({
      reason: test('job-run-btn')?.title, diagnostics: compiled?.diagnostics,
      status: jobs.at(-1), current: loaded?.sourcePath, run: runs.at(-1), upgrade: upgrades.at(-1),
      text: document.body.innerText.slice(0, 1024),
    })));
  }
  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }
  async function change(field, value) {
    if (!field || field.disabled) throw Error('输入不可编辑。');
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await draw();
    if (field.value !== value) throw Error('设置未生效 ' + field.dataset.testid);
  }
  const status = (start, name, seq) => wait(() => jobs.slice(start)
    .find(j => j.status === name && (seq === undefined || j.S === seq)), '作业 ' + name);
  async function copy() {
    const before = loaded;
    await click('upgrade-preview');
    const diff = (await wait(() => test('upgrade-diff'), '副本预览')).textContent;
    if (loaded !== before || !diff.includes(before.sourcePath)) throw Error('预览意外切换了工程或遗漏入口。');
    const expected = upgrades.at(-1).token;
    compiled = undefined;
    await click('upgrade-confirm');
    await wait(() => loaded !== before && upgrades.at(-1).path === loaded.sourcePath &&
      compiled?.ok && compiled.controlPlan && test('upgrade-revert'), '打开独立副本');
    if (upgrades.at(-1).token !== expected || loaded.trustGranted) throw Error('副本预览不一致或错误继承授权。');
    return { entry: loaded.sourcePath, root: loaded.tree.rootPath, plan: compiled.planDigest, diff };
  }
  async function exercise() {
    await wait(() => loaded && rendered && test('schematic-canvas'), '双入口工程加载');
    const original = loaded.sourcePath;
    await click('upgrade-preview');
    await wait(() => test('upgrade-diff'), '首次预览');
    await click('upgrade-dismiss');
    if (loaded.sourcePath !== original || upgrades.length !== 1 || upgrades[0].path) throw Error('取消预览仍生成副本。');
    const upgraded = await copy();
    const saved = await copy();
    await click('simulation-settings-btn');
    await change(test('job-breakpoint-input'), '2');
    await change(test('simulation-display'), 'drawer');
    await click('simulation-apply');
    await click('job-run-btn');
    const paused = await status(0, 'paused', 2);
    await wait(() => runs.some(r => r.id === paused.runId && r.D === 2), '已提交前缀');
    await click('dock-tab-project');
    (await wait(() => document.querySelector('[data-instance-id="ctrl_pi"]'), '控制实例')).click();
    await draw();
    await click('dialog-close');
    await click('dock-tab-inspector');
    await change(await wait(() => document.querySelector('[data-testid="instance-override"][data-parameter="kp"]'), '实例 Kp'), '0.012');
    await click('dialog-close');
    const start = jobs.length;
    await click('circuit-step-btn');
    const stepped = await status(start, 'paused', 3);
    await click('job-resume-btn');
    const completed = await status(start, 'completed');
    await wait(() => runs.some(r => r.id === completed.runId && r.complete && r.D === 2001), '原冻结版本完成');
    const stale = (await wait(() => test('circuit-result-stale'), '旧版本提示')).textContent;
    const again = jobs.length;
    await click('job-run-btn');
    const second = await status(again, 'paused', 2);
    await click('job-cancel-btn');
    const stopped = await status(again, 'cancelled');
    await wait(() => runs.at(-1)?.id === completed.runId && runs.at(-1).complete, '取消后恢复上次结果');
    await click('upgrade-revert');
    await click('discard-btn');
    await wait(() => loaded.sourcePath === original && test('upgrade-preview'), '退回原入口');
    return {
      original, upgraded, saved, paused, stepped, completed, second, stopped, stale,
      restored: loaded.sourcePath, restoredWorkload: loaded.rootDocument.experiment.workload,
      frozen: frozen.map(f => ({ plan: f.circuitPlanDigest, source: f.sourcePath,
        kp: f.frozenDocument.instances[0].overrides.kp, breakpoints: f.breakpoints })),
      requests: upgrades.map(u => ({ token: u.token, path: u.path, files: u.files })),
    };
  }
  exercise().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
