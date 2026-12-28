// 由通用 WebView2 驱动注入测试动作，使用界面拖放、连线和表单，不发送工程变更消息。
const all = id => [...document.querySelectorAll('[data-testid="' + id + '"]')];
const edit = async (id, value, index = 0) => {
  const el = await wait(() => all(id)[index], '填写 ' + id);
  if (el.tagName === 'SELECT' && ![...el.options].some(o => o.value === value))
    throw Error(id + ' 未提供目标选项 ' + value);
  await input(el, value);
};
const pick = async (id, value, index = 0) => {
  const el = all(id)[index];
  if (el.checked !== value) {
    el.click();
    log.actions.push(['勾选', id, value]);
    await frame();
  }
};
const connect = async (to, from, port = 'out') => {
  const el = find('[data-testid="control-template-source"][data-block-id="' + to + '"]');
  await input(el, JSON.stringify([from, port]));
};
const capture = key => {
  log[key] = [...document.querySelectorAll('input,select,textarea,[data-testid^=joint-],button[data-testid^=hardware-]')]
    .map(el => [el.dataset.testid || el.dataset.parameter || el.name, el.value, el.checked,
      el.tagName === 'SELECT' ? [...el.options].map(o => o.value + '=' + o.label).join('|') : '',
      el.closest('label')?.innerText.slice(0, 22)].filter(x => x).join(' '));
  log[key+'Body'] = document.body.innerText.slice(0, 4400);
};
const cont = ['cap', 'dual', 'bad'].includes(scene);
async function controller() {
  await click('new-model-btn');
  await click('new-control');
  await wait(() => test('control-template-open') && pins().length === 0, '空白控制画布');
  if (cont) {
    const pi = await place('PI', 160, 160);
    await parameters(pi, { kp: 0.23, ki: 730 });
    await click('control-template-open');
    await edit('control-template-project', 'cap_pi');
    await edit('control-template-mode', 'continuous');
    await click('control-template-input-add');
    await click('control-template-output-add');
    await connect(pi, 'self', 'input1');
    await connect('self', pi);
  } else {
    const k = await place('Constant', 100, 90);
    const f = await place('Gain', 100, 230);
    const s = await place('Sum', 340, 160);
    await parameters(k, { value: scene === 'trip' ? 0.72 : 0.68 });
    await parameters(f, { gain: scene === 'trip' ? 0 : -0.04 });
    await click('control-template-open');
    await edit('control-template-project', scene === 'trip' ? 'trip_command' : 'sampled_cap');
    if (scene === 'trip') {
      await edit('control-template-clock-period', 0.00005);
    } else {
      await click('control-template-clock-add');
      await edit('control-template-clock-period', 0.00001);
      await edit('control-template-clock-period', 0.00004, 1);
      await edit('control-template-clock-microstep', 1);
    }
    await click('control-template-input-add');
    await click('control-template-output-add');
    await edit('control-template-port-unit', 'V');
    if (scene !== 'trip') await edit('control-template-block-clock', 'task1', 1);
    await connect(f, 'self', 'input1');
    await connect(s, k);
    await input(find('[data-testid="control-template-source"][data-port-id="in2"]'), JSON.stringify([f, 'out']));
    await connect('self', s);
    capture('form');
  }
  await click('control-template-apply');
  await wait(() => !test('control-template') && document.body.innerText.includes('已导出控制模板'), '导出模板');
  capture('exported');
}

async function insert(name) {
  const form = test('joint-template-file').closest('details');
  if (form && !form.open) { form.querySelector('summary').click(); await frame(); }
  const file = test('joint-template-file');
  const transfer = new DataTransfer();
  transfer.items.add(new File([raw], 'loop.ddea', { type: 'application/json' }));
  file.files = transfer.files;
  file.dispatchEvent(new Event('change', { bubbles: true }));
  log.actions.push(['预读模板', 'loop.ddea']);
  await wait(() => test('joint-template-id')?.value, '读取模板接口');
  await edit('joint-instance-id', name);
  await edit('joint-root-prefix', name + '_');
  await pick('joint-auto-roots', true);
  await click('joint-instance-add');
  if (test('joint-setup-error')?.innerText) throw Error(test('joint-setup-error').innerText);
}

async function circuit() {
  await blank();
  if (scene === 'dual') {
    const g = await place('Ground', 340, 360);
    for (const [y, value, load] of [[80, 2.7, 43], [240, -1.4, 53]]) {
      const v = await place('Voltage', 80, y);
      const sense = await place('R', 230, y);
      const a = await place('R', 420, y);
      const b = await place('R', 600, y);
      await parameters(v, { value });
      await parameters(sense, { value: 100 });
      await parameters(a, { value: 2 * load });
      await parameters(b, { value: 2 * load });
      await wire(v, 'n', g, 'gnd');
      await wire(v, 'p', sense, 'p');
      await wire(sense, 'n', g, 'gnd');
      await wire(a, 'p', b, 'p');
      await wire(a, 'n', g, 'gnd');
      await wire(b, 'n', g, 'gnd');
    }
  } else {
    const v = await place('Voltage', 80, 180);
    const r = await place('R', 300, 80);
    const c = await place('C', 440, 180);
    const g = await place('Ground', 300, 300);
    await parameters(v, { value: cont ? 7 : scene === 'trip' ? 9 : 11 });
    await parameters(r, { value: cont ? 17 : scene === 'trip' ? 31 : 13 });
    await parameters(c, { value: cont ? 3e-6 : scene === 'trip' ? 1e-6 : 2e-6 });
    await wire(v, 'n', g, 'gnd');
    await wire(r, 'n', c, 'p');
    await wire(c, 'n', g, 'gnd');
    if (cont) {
      await wire(v, 'p', r, 'p');
      const rf = await place('R', 580, 80);
      const u = await place('R', 680, 180);
      await parameters(rf, { value: 29 });
      await parameters(u, { value: 47 });
      await wire(rf, 'p', c, 'p');
      await wire(rf, 'n', u, 'p');
      await wire(u, 'n', g, 'gnd');
    } else {
      const sw = await place('Switch', 180, 80);
      await wire(v, 'p', sw, 'p');
      await wire(sw, 'n', r, 'p');
      if (scene === 'rate') {
        const load = await place('R', 580, 180);
        await parameters(load, { value: 44 });
        await wire(load, 'p', c, 'p');
        await wire(load, 'n', g, 'gnd');
      }
    }
  }
  await click('simulation-settings-btn');
  await edit('circuit-endTime', 0.00024);
  await edit('circuit-samplePeriod', 0.000001);
  await edit('circuit-maxStep', 0.0000001);
  await edit('simulation-display', 'drawer');
  await click('joint-create');
  await insert('branch');
  if (scene === 'dual') await insert('other');
  capture('imported');
  async function expand(id) {
    const details = test(id)?.closest('details');
    if (details && !details.open) { details.querySelector('summary').click(); await frame(); }
  }
  if (cont) {
    await expand('joint-add-continuous');
    await click('joint-add-continuous');
    await edit('joint-sensePort-0', 'branch_input1');
    await edit('joint-commandPort-0', 'branch_output1');
    await edit('joint-controlP-0', 'node_1');
    await edit('joint-p-0', scene === 'dual' ? 'node_2' : 'node_3');
    if (scene === 'dual') {
      await click('joint-add-continuous');
      await edit('joint-sensePort-1', 'other_input1');
      await edit('joint-commandPort-1', 'other_output1');
      await edit('joint-controlP-1', 'node_3');
      await edit('joint-p-1', 'node_4');
    }
  } else {
    await click('joint-add-measurement');
    await edit('joint-measurement-0', 'branch_input1');
    await edit('joint-kind-0', 'voltage');
    await edit('joint-positive-0', 'node_1');
    await expand('joint-add-driver');
    await click('joint-add-driver');
    await edit('joint-duty-0', 'branch_output1');
    await edit('joint-mode-0', scene === 'trip' ? 'hardware' : 'ideal');
    await edit('joint-frequency-0', scene === 'trip' ? 20000 : 100000);
    await edit('joint-initial-duty-0', scene === 'trip' ? 0.72 : 0.68);
    await edit('joint-gate-Switch_5', 'gate1');
    if (scene === 'trip') {
      await edit('hardware-adc-port-0', 'branch_input1');
      await expand('hardware-protection-kind-0');
      await edit('hardware-protection-kind-0', 'voltage');
      await edit('hardware-protection-positive-0', 'node_1');
      await edit('hardware-protection-negative-0', '0');
      await edit('hardware-protection-threshold-0', 3.2);
      await edit('hardware-protection-release-0', 2.6);
      await pick('hardware-protection-latched-0', true);
    }
  }
  capture('bound');
  if (scene === 'bad') await edit('joint-port-branch-input1', '');
  await click('simulation-apply');
  await wait(() => !test('simulation-apply'), '应用设置');
  capture('after');
  await save();
}
if (step === 'controller') await controller();
if (step === 'circuit') await circuit();
if (step === 'reopen') {
  await wait(() => test('circuit-compile-status') && !test('circuit-compile-status').innerText.includes('正在'), '重开后检查');
  await simulate();
}
