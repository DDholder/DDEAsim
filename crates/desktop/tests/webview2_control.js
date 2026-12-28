// UC09 在测试 WebView2 中观察实际桥接消息。仅延迟冒烟退出回执，运行和调试都由生产按钮触发。
(() => {
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const jobs = [], runs = [], actions = [], requests = [], replies = [];
  let rendered, loaded, frozen, failure;
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type === 'scope.rendered') return;
    if (message.type === 'job.run') frozen = message.payload;
    if (message.type === 'tuning.analyze') requests.push(message.payload.request);
    if (['control.step.v1', 'job.resume'].includes(message.type)) {
      actions.push([message.type, message.payload.runId]);
    }
    post(message);
  };
  webview.addEventListener('message', ({ data: { type, payload } }) => {
    if (type === 'project.loaded') loaded = payload;
    if (type === 'tuning.result') replies.push(payload);
    if (type === 'run.loaded') runs.push(payload);
    if (type === 'job.status') jobs.push(payload);
    if (['fixture.error', 'project.error', 'run.error'].includes(type) ||
        (type === 'job.status' && ['failed', 'cancelled'].includes(payload.status))) {
      failure = JSON.stringify(payload);
    }
  });
  window.addEventListener('error', e => { failure = e.message; });
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));

  async function wait(check, step) {
    const deadline = performance.now() + 12000;
    while (!failure && performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw Error(step + '失败。' + (failure || JSON.stringify({
      blocked: test('job-run-btn')?.title,
      job: jobs.at(-1),
      runs: runs.map(r => [r.status, r.verifiedPrefixD, r.engine, r.events?.length]),
      view: document.body.innerText.slice(0, 1200),
    })));
  }

  async function click(id) {
    (await wait(() => !test(id)?.disabled && test(id), id)).click();
    await draw();
  }

  async function change(id, value) {
    const field = await wait(() => test(id), id);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value').set.call(field, value);
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await draw();
    if (field.value !== value) throw Error('仿真设置未应用 ' + id);
  }

  async function inspect(status, count, source, sequence) {
    const job = await wait(() => jobs.find(j => j.status === status && j.D === count), '作业记录 ' + count);
    const run = await wait(() => runs.find(r => r.runId === job.runId && r.verifiedPrefixD === count),
      '载入已验证前缀 ' + count);
    if (run.engine !== 'control-unified/1' || job.frozenRevision !== frozen.frozenRevision ||
        run.status !== status || job.S !== count || run.isComplete !== (status === 'completed')) {
      throw Error('作业身份、前缀或冻结修订不一致。' + JSON.stringify(job));
    }
    const toggle = await wait(() => test('scope-details'), '显示离散事件');
    if (toggle.getAttribute('aria-expanded') !== 'true') await click('scope-details');
    const event = run.events.find(e => e.source === source && e.stateChanges?.sequence === sequence);
    if (!event) throw Error('未找到精确事件 ' + source + '，任务序号 ' + sequence);
    const row = await wait(() => {
      const rows = document.querySelectorAll('[data-testid="control-event-row"]');
      return rows.length === run.events.length && [...rows].find(r => Number(r.dataset.sequence) === event.sequence);
    }, '事件表中的 ' + source);
    if (row.cells[4].textContent !== source || Number(row.cells[1].textContent) !== event.time ||
        Number(row.cells[2].textContent) !== event.microstep ||
        Number(row.cells[5].textContent) !== event.stateChanges.right) {
      throw Error('事件表与工作进程的提交值不一致。');
    }
    row.click();
    const details = await wait(() => {
      const el = test('control-event-details');
      return el?.dataset.source === source && Number(el.dataset.sequence) === event.sequence &&
        Number(el.dataset.taskSequence) === sequence && el;
    }, '选中事件并核对状态');
    return { job, event, eventCount: run.events.length, detail: details.innerText,
      samples: run.signals.map(s => [s.id, s.rawSampleCount]), simulated: run.simulated };
  }

  async function tune() {
    await click('tab-tuning');
    await change('tuning-kp', '0.25');
    await click('tuning-analyze-btn');
    const result = await wait(() => replies[0], '实际环路分析');
    if (!result.ok) throw Error(JSON.stringify(result.diagnostics));
    const diff = await wait(() => test('tuning-diff')?.textContent, '预览参数差异');
    await change('tuning-response', 'plant');
    await change('tuning-response', 'closedLoop');
    await click('tuning-apply-controller');
    await wait(() => !test('tuning-diff'), '应用后失效');
    await click('tuning-undo');
    await click('tuning-reset');
    await wait(() => Number(test('tuning-kp')?.value) === 0.2, '恢复原始比例系数');
    await click('tuning-analyze-btn');
    const restored = await wait(() => replies[1], '恢复后的环路');
    return { diff, requests, result, restored };
  }

  async function run() {
    await wait(() => loaded && rendered && test('schematic-canvas'), '等待工程和画布');
    if (loaded.document?.projectId === 'second-order-feedback') return tune();
    await wait(() => loaded?.document?.projectId === 'unified-local-signals' &&
      rendered?.payload?.projectId === loaded.document.projectId && test('schematic-canvas'), '加载独立控制工程');
    if (rendered.payload.surfaceMode !== 'control' || loaded.document.experiment?.workload?.kind !== 'control-unified') {
      throw Error('没有进入独立控制工作台。');
    }
    await click('simulation-settings-btn');
    await change('job-breakpoint-input', '2');
    await change('simulation-display', 'drawer');
    await click('simulation-apply');
    await click('job-run-btn');
    await wait(() => frozen, '提交工作进程');
    if (frozen.breakpoints?.[0] !== 2 || frozen.frozenDocument?.projectId !== loaded.document.projectId) {
      throw Error('断点或冻结工程错误。');
    }
    const paused = await inspect('paused', 2, 'delay.out', 1);
    await click('control-step-btn');
    const stepped = await inspect('paused', 3, 'delay.out', 2);
    await click('job-resume-btn');
    const completed = await inspect('completed', 6, 'limit.out', 3);
    const tracks = await wait(() => Number(test('scope-waveform')?.dataset.drawnTracks) > 0 &&
      Number(test('scope-waveform').dataset.drawnTracks), '独立控制波形绘制');
    const revision = await wait(() => test('control-result-revision')?.textContent, '工作进程结果修订');
    if (test('local-preview-origin')) throw Error('独立控制实验错误地显示为本地预览。');
    return { sourcePath: loaded.sourcePath, revision, tracks, actions, paused, stepped, completed };
  }

  run().catch(error => ({ error: String(error), stack: error.stack }))
    .then(body => fetch('/result', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }))
    .finally(() => { if (rendered) post(rendered); });
})();
