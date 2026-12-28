// 通用驱动提供生产画布拖放、连线、参数面板与冒烟回执。消息监听器只读。
log.statuses = [];
log.prefixes = [];
log.analyses = [];
webview.addEventListener('message', ({ data: { type, payload } }) => {
  if (type === 'control.saved.v1') {
    log.saves.push(payload);
    if (payload.error || payload.cancelled) fault = payload.error || '没有保存工作台工程';
  }
  if (type === 'job.status') log.statuses.push(payload);
  if (type === 'run.loaded') log.prefixes.push(payload);
  if (type === 'tuning.result') log.analyses.push(payload);
});
async function settings() {
  await click('simulation-settings-btn');
  if (stage === 'build') {
    await input(test('simulation-stop'), 0.00006);
    await input(test('simulation-step'), 0.00001);
    await input(test('control-task-period'), 0.00001);
  }
  await input(test('job-breakpoint-input'), 2);
  await input(test('simulation-display'), 'drawer');
  await click('simulation-apply');
  await wait(() => !test('simulation-apply'), '保存仿真设置');
}
async function observe(status, count) {
  const job = await wait(() => log.statuses.find(j => j.status === status && j.D === count), '作业第 ' + count + ' 帧');
  await wait(() => log.prefixes.find(r => r.runId === job.runId && r.verifiedPrefixD === count), '已验证前缀');
  return job;
}
async function local() {
  const step = await place('Step', 80, 90);
  const value = await place('Constant', 80, 240);
  const sum = await place('Sum', 230, 160);
  const gain = await place('Gain', 370, 160);
  const delay = await place('UnitDelay', 520, 160);
  const limit = await place('Saturation', 670, 160);
  const scope = await place('Scope', 820, 240);
  log.parts = { step, value, sum, gain, delay, limit, scope };
  await wire(step, 'out', sum, 'in1');
  await wire(value, 'out', sum, 'in2');
  await wire(sum, 'out', gain, 'in');
  await wire(gain, 'out', delay, 'in');
  await wire(delay, 'out', limit, 'in');
  await wire(delay, 'out', scope, 'in1');
  await wire(limit, 'out', scope, 'in2');
  await click('control-create-experiment');
  await click('control-confirm-experiment');
  await parameters(step, { stepTime: 0.00002, initialValue: 0.25, finalValue: 1.25 });
  await parameters(value, { value: 0.5 });
  await parameters(sum, { weights: '2, -0.5' });
  await parameters(gain, { gain: 0.5 });
  await parameters(delay, { initialValue: -0.375 });
  await parameters(limit, { lowerLimit: 0, upperLimit: 0.75 });
}
async function loop() {
  await click('control-create-experiment');
  await click('control-confirm-experiment');
  const ref = await place('Constant', 80, 160);
  const outer = await place('Sum', 220, 160);
  const pi = await place('PI', 360, 160);
  const inner = await place('Sum', 500, 160);
  const pid = await place('PID', 640, 160);
  const plant = await place('TransferFn', 800, 160);
  const scope = await place('Scope', 980, 160);
  log.parts = { ref, outer, pi, inner, pid, plant, scope };
  await parameters(ref, { value: 0.7 });
  await parameters(outer, { weights: '1, -1' });
  await parameters(inner, { weights: '1, -1' });
  await parameters(pi, { realization: 'c3', kp: 0.27, ki: 35 });
  await parameters(pid, { realization: 'c3', kp: 0.18, ki: 150, kd: 0.000012, filterRadS: 4300 });
  await parameters(plant, { den: '0.000001, 0.002, 1' });
  await wire(ref, 'out', outer, 'in1');
  await wire(outer, 'out', pi, 'in');
  await wire(pi, 'out', inner, 'in1');
  await wire(inner, 'out', pid, 'in');
  await wire(pid, 'out', plant, 'in');
  await wire(plant, 'out', inner, 'in2');
  await wire(plant, 'out', outer, 'in2');
  await wire(plant, 'out', scope, 'in1');
  await wire(pid, 'out', scope, 'in2');
}
async function tune() {
  const { pi, pid, outer, inner, plant } = parts;
  const original = webview.postMessage;
  log.requests = [];
  webview.postMessage = message => {
    if (message.type === 'tuning.analyze') log.requests.push(message.payload.request);
    original(message);
  };
  await click('tab-tuning');
  await wait(() => test('tuning-cut'), '断环选择面板');
  if (test('tuning-cut').value) throw Error('多环画布自动猜测了断环点');
  await input(test('tuning-plant'), plant);
  for (const [controller, point] of [[pi, outer], [pid, inner]]) {
    await input(test('tuning-controller'), controller);
    const edge = find('[data-testid="tuning-cut"] option[data-from="' + plant + '"][data-to="' + point + '"]');
    if (!edge) throw Error('无法选择反馈接线 ' + point);
    await input(test('tuning-cut'), edge.value);
    const n = log.analyses.length;
    await click('tuning-analyze-btn');
    const result = await wait(() => log.analyses[n], '分析所选环路');
    if (!result.ok) throw Error(JSON.stringify(result.diagnostics));
  }
}
async function run() {
  await settings();
  await click('job-run-btn');
  await observe('paused', 2);
  if (stage === 'build' && scene === 'uc09') await parameters(log.parts.gain, { gain: 0.25 });
  await click('control-step-btn');
  await observe('paused', 3);
  await click('job-resume-btn');
  const completed = await observe('completed', 7);
  log.outDir = completed.outDir;
  log.tracks = await wait(() => Number(test('scope-waveform')?.dataset.drawnTracks), '显示波形');
  if (test('local-preview-origin')) throw Error('运行后出现本地预览');
  if (stage === 'build') {
    const result = await fetch('/measure/archive', { method: 'POST' });
    if (!(await result.json()).ok) throw Error('无法留存未保存作业');
  }
}
try {
  if (stage === 'build') {
    await click('new-model-btn');
    await click('new-control');
    await wait(() => test('control-create-experiment') && !pins().length, '空白控制图');
    if (scene === 'uc09') await local();
    else await loop();
  }
  await run();
  if (stage === 'build') await save();
  else if (scene === 'uc13') await tune();
} catch (err) {
  log.fields = [...document.querySelectorAll('input,select')].map(el => [el.dataset.parameter, el.dataset.testid, el.value]);
  throw err;
}
