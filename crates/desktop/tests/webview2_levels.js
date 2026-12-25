// 在真实工作台之前安装观察器。只暂存冒烟结束回执，不伪造命令、求解结果或画布。
(() => {
  const { missing, capture } = document.currentScript.dataset;
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const events = [];
  let rendered, failure;
  webview.postMessage = message => {
    if (message.type === 'a3.rendered') rendered = message;
    else if (message.type !== 'scope.rendered') {
      if (['job.run', 'tuning.analyze', 'l2.solve'].includes(message.type)) events.push(message);
      post(message);
    }
  };
  webview.addEventListener('message', ({ data }) => {
    const { type, payload } = data;
    if (type === 'job.status' && ['failed', 'cancelled'].includes(payload.status)) {
      failure = JSON.stringify(payload.diagnostics);
    }
    if (type === 'run.loaded') {
      const signals = Object.fromEntries(payload.signals.map(s =>
        [s.id ?? s.descriptor.id, s.rawSampleCount ?? s.samples.length]));
      events.push({ type, payload: { runId: payload.runId, D: payload.verifiedPrefixD, signals } });
    } else if (['project.loaded', 'trust.status', 'job.status', 'tuning.result', 'l2.result'].includes(type)) {
      events.push(data);
    }
  });
  window.addEventListener('error', e => { failure = e.message; });
  window.addEventListener('unhandledrejection', e => { failure = String(e.reason); });

  const openScope = window.open.bind(window);
  let scopeWindow;
  window.open = (...args) => (scopeWindow = openScope(...args));
  const test = name => document.querySelector(`[data-testid="${name}"]`) ??
    (!scopeWindow?.closed && scopeWindow?.document.querySelector(`[data-testid="${name}"]`));
  const check = (ok, reason) => { if (!ok) throw Error(reason); };
  const frames = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const visible = element => element?.getBoundingClientRect().width > 0 &&
    element.getBoundingClientRect().height > 0 && getComputedStyle(element).visibility === 'visible';
  async function until(get, label) {
    const deadline = performance.now() + 45000;
    for (;;) {
      check(!failure, `${label}：${failure}`);
      const value = get();
      if (value) return value;
      if (performance.now() > deadline) {
        const last = events.slice(-8).map(e => `${e.type}:${e.payload.status ?? ''}`);
        throw Error(`${label} 超时，最近消息：${last}；${document.body.innerText.slice(0, 1000)}`);
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    }
  }
  const event = (from, type, match = () => true) => until(() => events.slice(from)
    .find(e => e.type === type && match(e.payload))?.payload, type);
  async function click(name) {
    const button = await until(() => visible(test(name)) && !test(name).disabled && test(name), name);
    const from = events.length;
    button.click();
    return from;
  }
  async function change(name, value) {
    await click('simulation-settings-btn');
    const element = await until(() => visible(test(name)) && !test(name).disabled && test(name), name);
    // 通过原生 setter 与 DOM 事件触发 React，而非直接改工作台状态。
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, value);
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    await frames();
    check(test(name)?.value === value, `${name} 无法切换到 ${value}`);
    await click('simulation-apply');
    await until(() => !test('studio-dialog'), '应用仿真设置');
  }

  async function analyze() {
    await change('simulation-level', 'L0');
    const from = await click('job-run-btn');
    const { request } = await event(from, 'tuning.analyze');
    const result = await event(from, 'tuning.result');
    check(result.ok, `L0 分析失败：${JSON.stringify(result.diagnostics)}`);
    const expected = { vin: 24, l: 0.0001, c: 0.00022, rLoad: 12, switchingHz: 100000, duty: 0.5 };
    check(request.plant?.kind === 'buckAverage' && request.ts === 1e-5 && request.method?.kind === 'zoh' &&
      Object.entries(expected).every(([key, value]) => request.plant[key] === value &&
        result.buckOperatingPoint?.[key] === value), 'L0 没有使用当前工程的 Buck 工作点');
    const points = result.continuous.points.filter(p => p.valid && Number.isFinite(p.gainDb) &&
      Number.isFinite(p.phaseDeg) && p.omegaRadS > 0);
    check(points.length > 2, 'L0 缺少有效幅相数据');
    await until(() => {
      const charts = test('tuning-bode-panel')?.querySelectorAll('svg.bode-svg');
      return test('tuning-source')?.value === 'circuit' && visible(test('tuning-buck-point')) &&
        charts?.length === 2 && [...charts].every(svg => visible(svg) && svg.querySelector('path')?.getTotalLength() > 0);
    }, '自动显示幅频和相频曲线');
    return points.length;
  }

  async function completed(from) {
    await event(from, 'job.run');
    const job = await event(from, 'job.status', p => p.status === 'completed');
    check(job.isComplete && job.S === 2001 && job.D === 2001, 'L1 提交或记录不完整');
    const run = await event(from, 'run.loaded', p => p.runId === job.runId && p.D === 2001);
    check(run.signals.p_vout === 2001 && run.signals['ctrl_pi/p_duty'] === 2001,
      'L1 输出电压或控制占空比的采样点数错误');
    return job;
  }

  const requests = new Set();
  async function solve(from, kind, job, invalid = false) {
    const request = await event(from, 'l2.solve');
    const { requestId } = request;
    check(request.kind === kind && typeof requestId === 'string' && requestId.trim() && !requests.has(requestId),
      'L2 请求类型错误或请求标识无效');
    requests.add(requestId);
    if (job) {
      const sequence = events.slice(from).map(e => e.payload);
      check(sequence.indexOf(job) < sequence.indexOf(request), 'L1 未完成就开始了短窗求解');
    }
    const result = await event(from, 'l2.result', p => p.requestId === requestId);
    if (invalid) {
      check(request.cardPath === missing && result.kind === kind && result.status === 'failed' && result.ok === false &&
        result.diagnostics?.some(d => d.message) && !result.dataset?.signals?.length,
        '无效卡未被拒绝、缺少诊断或返回了残留波形');
      await frames();
      await until(() => !test('l2-direct-result')?.querySelector('canvas'), '失败后清除上一轮波形');
      return;
    }
    const { evidence, dataset, runId, recordPath, metrics } = result;
    check(result.kind === kind && result.source === 'p4' && result.status === 'completed' && result.ok &&
      result.convergenceStatus === 'converged' && evidence?.ok === true && evidence.status === 'completed' &&
      evidence.runId === runId && dataset?.fixtureId === runId && recordPath,
      `${kind} 缺少已收敛的 P4 求解记录：${JSON.stringify(result.diagnostics)}`);
    if (job) {
      check(request.runId === job.runId && result.openLoopReplay && evidence.replay?.source?.runId === job.runId,
        '短窗没有关联此次自动运行的 L1 记录');
    } else {
      check(!result.openLoopReplay && !evidence.replay, '双脉冲误用了开环重放记录');
    }
    const { solver, process, samples, model } = evidence;
    check(!request.cardPath && model?.subcircuit === 'CSD18543Q3A' && model.origin === 'TI SLPM286' &&
      model.adapter && model.calibration === 'unverified', `${kind} 未使用默认 TI 原厂转换模型或校准状态不符`);
    check(evidence.diff?.probes?.Vsw === 'SW-0', `${kind} 未将 Vsw 探针接到开关节点与地之间`);
    check(evidence.diff.drive.resistanceOhm === (request.fastDrive ? 5 : 47) &&
      evidence.diff.parasitics.drainL.valueH === (request.fastDrive ? 5e-9 : 1e-9), '预设工况未传入模型');
    const ids = job ? ['vdsV', 'idsA', 'vgsV', 'iLA', 'voutV', 'vswV'] : ['vdsV', 'idsA', 'vgsV', 'vswV'];
    const sw = dataset.signals.at(-1)?.descriptor;
    check(dataset.signals.length === ids.length && ids.every((id, i) => dataset.signals[i].descriptor.id === id) &&
      sw.name === 'Vsw' && sw.unit === 'V', `${kind} 通道顺序或 Vsw 标识错误`);
    const waves = { timeS: dataset.signals[0].samples.map(s => s.time) };
    for (const signal of dataset.signals) {
      const id = signal.descriptor.id;
      check(signal.samples.length === samples && signal.samples.every((s, i) =>
        Number.isFinite(s.value) && Number.isFinite(s.time) && s.time === waves.timeS[i] &&
        (!i || s.time > waves.timeS[i - 1])), `${kind} 的 ${id} 采样无效`);
      waves[id] = signal.samples.map(s => s.value);
    }
    const panel = await until(() => {
      const view = test('l2-direct-result');
      const canvas = view?.querySelector('canvas');
      return visible(canvas) && +canvas.dataset.trackCount === dataset.signals.length &&
        Math.abs(canvas.width / devicePixelRatio - canvas.clientWidth) <= 1 && view;
    }, `${kind} 自动显示求解画布`);
    await frames();
    const source = test('l2-direct-source')?.dataset;
    check(source?.source === 'p4' && source.status === 'completed' && visible(test('l2-direct-metrics')),
      '缺少本次 P4 结果来源或指标');
    const label = test('l2-direct-source-model');
    check(visible(label) && [model.subcircuit, model.origin, 'ngspice 兼容转换', '未经实物校准']
      .every(text => label.innerText.includes(text)) && !label.innerText.includes('演示模型'),
      `${kind} 未正确标注模型来源与校准状态`);
    const tracks = panel.querySelector('[data-testid="scope-tracks"]');
    check(tracks.scrollHeight <= tracks.clientHeight + 1, `${kind} 画布未完整显示所有通道`);
    check(test('l2-direct-metrics').innerText.includes('开关节点对地电压'), '未说明 Vsw 的测量参考点');
    for (const [key, compare] of [['peak', Math.max], ['valley', Math.min]]) {
      const value = waves.vswV.reduce((prev, next) => compare(prev, next));
      const shown = test(`l2-direct-metrics-vsw-${key}`);
      check(visible(shown) && shown.innerText === `${value.toFixed(3)} V`, `${kind} 的 Vsw 峰值或谷值与采样不符`);
    }
    if (job) check(panel.innerText.includes('开环重放（不向 L1 反馈）'), '缺少开环重放永久标签');
    const canvas = panel.querySelector('canvas');
    const { width, height } = canvas;
    const pixels = canvas.getContext('2d').getImageData(0, 0, width, height).data;
    const colors = new Uint32Array(pixels.buffer);
    check(colors.some(c => c !== colors[0]), `${kind} 画布为空`);
    const png = canvas.toDataURL('image/png').split(',')[1];
    await click('l2-edge-0');
    await frames();
    check(canvas.toDataURL('image/png').split(',')[1] !== png, '换流窗口没有放大显示');
    check(Boolean(test('l2-direct-overlay')) === Boolean(job), '只有本次 L1 的开环短窗可叠加');
    return { runId, recordPath, solver, process, samples, model, metrics, waves, png,
      canvas: { width, height, ...canvas.dataset } };
  }

  async function run() {
    const loaded = await event(0, 'project.loaded');
    await until(() => rendered?.payload.projectId === 'buck-coupled', '打开 Buck 组合工程');
    const points = await analyze();
    await change('simulation-level', 'L1');
    const manual = await completed(await click('job-run-btn'));
    await until(() => visible(test('scope-waveform')) && +test('scope-waveform').dataset.trackCount > 0,
      '自动显示 L1 示波器');

    await change('simulation-level', 'L2');
    check(test('job-run-btn')?.disabled && test('grant-trust-btn'), '未授信时 L2 可运行');
    await event(await click('grant-trust-btn'), 'trust.status', p => p.trustGranted);
    const from = await click('job-run-btn');
    const auto = await completed(from);
    check(auto.runId !== manual.runId, '没有重新运行 L1');
    const shortWindow = await solve(from, 'shortWindow', auto);
    check(!test('l2-overvoltage'), '慢驱动工况意外过压');
    await click('l2-direct-overlay');
    await until(() => visible(test('scope-clear-l2-overlay-btn')), '叠加 L2 短窗');
    await click('scope-clear-l2-overlay-btn');
    await click('tab-l2');
    await change('l2-commutation', 'fast');
    const fast = await click('job-run-btn');
    const stress = await solve(fast, 'shortWindow', await completed(fast));
    check(stress.png !== shortWindow.png && visible(test('l2-overvoltage')), '未显示对照工况对管过压');
    await change('l2-commutation', 'slow');
    await change('l2-kind', 'dpt');
    const dpt = await solve(await click('job-run-btn'), 'dpt');
    check(dpt.runId !== shortWindow.runId && dpt.png !== shortWindow.png, '双脉冲复用了上一轮短窗结果');
    if (capture !== '1') { delete shortWindow.png; delete dpt.png; }
    await change('l2-card-path', missing);
    await solve(await click('job-run-btn'), 'dpt', null, true);
    return { ok: true, project: loaded.sourcePath, points, autoRunId: auto.runId, shortWindow, dpt };
  }

  run().catch(e => ({ error: String(e), stack: e.stack }))
    .then(body => fetch('/result', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
    })).finally(() => { if (rendered) post(rendered); });
})();
