// UC31 开发回归动作。由 webview2_joint_create.py 注入现有画布驱动，不向 IPC 直接写入工程数据。
const stage = document.querySelector('script[src="/driver.js"]').dataset.editor;
const setField = async (id, value) => {
  const field = await wait(() => test(id), id);
  await input(field, value);
  if (field.value !== String(value) && Number(field.value) !== Number(value)) {
    throw Error('未能设置 ' + id + '，可选项为 ' + field.innerText);
  }
};
const expand = async id => {
  const details = await wait(() => test(id), id);
  if (!details.open) details.querySelector('summary').click();
  await frame();
};
webview.addEventListener('message', ({ data: { type, payload } }) => {
  if (type === 'control.templateExported.v1') {
    log.templates.push(payload);
    if (payload.error || payload.cancelled) fault = payload.error || '控制模板导出取消。';
  }
  if (type === 'project.error' || type === 'run.error') fault = JSON.stringify(payload);
});

async function makeTemplate() {
  await click('new-model-btn');
  await click('new-control');
  await wait(() => canvas() && !pins().length, '新建控制画布');
  const pi = await place('PI', 210, 160);
  await click('control-template-open');
  await setField('control-template-project', 'regulator');
  await setField('control-template-mode', 'continuous');
  await click('control-template-input-add');
  await click('control-template-output-add');
  const attr = (id, selector) => wait(() => find('[data-testid="control-template-' + id + '"]' + selector), '控制模板 ' + id);
  await input(await attr('port-id', '[data-index="0"]'), 'e');
  await input(await attr('port-id', '[data-index="1"]'), 'u');
  await input(await attr('source', '[data-block-id="' + pi + '"][data-port-id="in"]'), JSON.stringify(['self', 'e']));
  await input(await attr('source', '[data-block-id="self"][data-port-id="u"]'), JSON.stringify([pi, 'out']));
  await click('control-template-apply');
  await wait(() => log.templates.at(-1)?.path && !test('studio-dialog'), '导出内置控制模板');
}

async function makeCircuit() {
  await blank();
  const parts = [
    ['Voltage', 'reference', '0', 1],
    ['R', 'reference', '0', 10000],
    ['R', 'drive', '0', 10000],
    ['R', 'drive', 'output', 1000],
    ['C', 'output', '0', 0.000001],
  ];
  const ids = [], nets = { 0: [] };
  for (const [i, [type, p, n]] of parts.entries()) {
    const id = await place(type, 100 + (i % 3) * 195, 100 + Math.floor(i / 3) * 160);
    ids.push(id);
    (nets[p] ??= []).push([id, 'p']);
    (nets[n] ??= []).push([id, 'n']);
  }
  nets['0'].push([await place('Ground', 110, 425), 'gnd']);
  await click('canvas-fit');
  for (const pins of Object.values(nets)) {
    for (let i = 1; i < pins.length; i++) await wire(...pins[i - 1], ...pins[i]);
  }
  for (const [i, part] of parts.entries()) await parameters(ids[i], { value: part[3] });
  await click('dock-tab-diagnostics');
  const review = await wait(() => test('circuit-review'), '读取电路节点');
  const nodes = Array.from(review.querySelectorAll('[data-node]'), el =>
    [el.dataset.node, el.textContent.split(' · ')[1].split('、')]);
  const node = terminal => nodes.find(([, terminals]) => terminals.includes(terminal))?.[0];
  const reference = node(ids[0] + '.p'), drive = node(ids[3] + '.p'), output = node(ids[4] + '.p');
  log.nodes = { reference, drive, output };
  if (!reference || !drive || !output || new Set([reference, drive, output, '0']).size !== 4) throw Error('反馈节点未接通。');
  await click('dialog-close');

  await click('simulation-settings-btn');
  await setField('circuit-endTime', 0.001);
  await setField('circuit-samplePeriod', 0.00001);
  await setField('circuit-maxStep', 0.00001);
  await setField('simulation-display', 'drawer');
  await click('joint-create');
  await setField('joint-instance-id', 'reg');
  await setField('joint-template-path', 'pi.ddea');
  await setField('joint-template-id', 'regulator');
  await expand('joint-manual-declarations');
  await setField('joint-decl-clock', 'continuous');
  await setField('joint-decl-id', 'e');
  await click('joint-decl-add');
  await setField('joint-decl-id', 'u');
  await setField('joint-decl-direction', 'output');
  await click('joint-decl-add');
  await click('joint-instance-add');
  if (test('joint-setup-error')) throw Error(test('joint-setup-error').textContent);
  if (test('joint-port-reg-e')?.value !== 'e' || test('joint-port-reg-u')?.value !== 'u') throw Error('实例根端口未接通。');
  await expand('joint-continuous');
  await click('joint-add-continuous');
  await click('joint-remove-continuous-0');
  await click('joint-add-continuous');
  await setField('joint-continuous-id-0', 'stage');
  await setField('joint-sensePort-0', 'e');
  await setField('joint-commandPort-0', 'u');
  await setField('joint-controlP-0', reference);
  await setField('joint-controlN-0', output);
  await setField('joint-p-0', drive);
  await click('simulation-apply');
  await wait(() => pins().some(p => p.instanceId === 'reg' && p.portId === 'e'), '显示新控制实例');
  report = undefined;
  await save();
  await wait(() => report?.ok && report.controlPlan, '另存后自动重开并预检');
}

if (stage === 'reopen') {
  await wait(() => report?.ok && report.controlPlan, '新进程打开并预检联合工程');
  await click('simulation-settings-btn');
  await setField('simulation-display', 'drawer');
  await click('simulation-apply');
  await simulate();
} else {
  await makeTemplate();
  await makeCircuit();
}
