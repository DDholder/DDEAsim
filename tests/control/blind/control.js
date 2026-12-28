const mode = '__ACTION__';
const scenario = '__CASE__';
const continuous = scenario === 'turquoise';
const slow = scenario === 'maple';
const trip = scenario === 'mountain';
const twin = scenario === 'cedar';
const invalid = scenario === 'copper';
const all = id => Array.from(document.querySelectorAll('[data-testid="' + id + '"]'));
const set = async (id, v, i = 0) => {
  const target = all(id)[i];
  if (!target) throw Error('缺少控件 ' + id);
  if (target.tagName === 'SELECT' && !Array.from(target.options).some(o => o.value === String(v))) throw Error(id + ' 缺少选项 ' + v);
  target.scrollIntoView({ block: 'nearest' });
  await input(target, v);
};
function capture(name) {
  log[name] = {
    screen: document.body.innerText.slice(0, 4200),
    ids: Array.from(document.querySelectorAll('[data-testid]'), el => el.dataset.testid),
    fields: Array.from(document.querySelectorAll('input,select,textarea'), el => [el.dataset.testid ?? el.dataset.parameter, el.value, el.tagName === 'SELECT' ? Array.from(el.options, o => [o.value, o.text]) : el.placeholder]),
    pins: pins()
  };
}
async function expand(element) {
  const panel = element.closest('details');
  if (panel && !panel.open) { panel.querySelector('summary').click(); await frame(); }
}
async function openControl() {
  await click('new-model-btn');
  await click('new-control');
  await wait(() => canvas()?.dataset.ports && pins().length === 0, '空白控制画布');
}
async function template() {
  await openControl();
  const linear = continuous || twin;
  const gain = await place(linear ? 'PI' : 'Gain', 180, 160);
  await parameters(gain, linear ? { kp: twin ? 1.6 : 0.7, ki: 0 } : { gain: slow ? -0.0875 : trip ? 0 : 1.6 });
  let sum, constant;
  if (slow || trip) {
    sum = await place('Sum', 420, 160);
    constant = await place('Constant', 180, 300);
    await parameters(constant, { value: slow ? 0.675 : 0.8 });
    await wire(gain, 'out', sum, 'in1');
    await wire(constant, 'out', sum, 'in2');
  }
  await click('control-template-open');
  await set('control-template-project', 'unit');
  if (linear) await set('control-template-mode', 'continuous');
  else await set('control-template-clock-period', slow ? 0.000026 : trip ? 0.0005 : 0.00001);
  if (slow) {
    await click('control-template-clock-add');
    await set('control-template-clock-id', 'slow', 1);
    await set('control-template-clock-period', 0.000078, 1);
    await set('control-template-clock-microstep', 1, 1);
    await set('control-template-block-clock', 'slow', 1);
    await set('control-template-block-clock', 'slow', 2);
  }
  await click('control-template-input-add');
  await click('control-template-output-add');
  await set('control-template-port-id', 'sense');
  await set('control-template-port-id', 'drive', 1);
  await set('control-template-port-unit', 'V');
  await set('control-template-port-unit', slow || trip ? '1' : 'V', 1);
  if (invalid) await set('control-template-block-unit', 'V');
  await set('control-template-source', JSON.stringify(['self', 'sense']));
  await set('control-template-source', JSON.stringify([sum || gain, 'out']), all('control-template-source').length - 1);
  capture('ready');
  if (test('control-template-apply').disabled) throw Error('模板预检阻断');
  await click('control-template-apply');
  await new Promise(r => setTimeout(r, 550));
  capture('done');
}
async function addInstance(id, prefix) {
  await expand(test('joint-template-file'));
  const file = new File([__FILE__], 'unit.ddea', { type: 'application/json' });
  const data = new DataTransfer();
  data.items.add(file);
  const selector = test('joint-template-file');
  selector.files = data.files;
  selector.dispatchEvent(new Event('change', { bubbles: true }));
  log.actions.push(['预读模板', file.name]);
  await wait(() => test('joint-template-path').value === 'unit.ddea', '预读模板接口', 1500);
  await frame();
  await set('joint-instance-id', id);
  if (prefix) await set('joint-root-prefix', prefix);
  capture('beforeInstance');
  if (test('joint-instance-add').disabled) throw Error('无法添加实例');
  await click('joint-instance-add');
  capture('instance');
}
async function circuit() {
  await blank();
  let sw;
  if (twin) {
    const ground = await place('Ground', 340, 360);
    for (let i = 0; i < 2; i++) {
      const x = 90 + i * 340;
      const src = await place('Voltage', x, 185);
      const top = await place('R', x + 100, 100);
      const low = await place('R', x + 190, 205);
      await wire(src, 'p', top, 'p');
      await wire(top, 'n', low, 'p');
      await wire(low, 'n', ground, 'gnd');
      await wire(src, 'n', ground, 'gnd');
      await parameters(src, { value: i ? 3.75 : 1.25 });
    }
  } else {
    const v = await place('Voltage', 100, 170);
    const r = await place('R', 320, 100);
    const c = await place('C', 510, 170);
    const g = await place('Ground', 280, 345);
    const aux = continuous ? await place('R', 110, 275) : null;
    if (slow || trip) sw = await place('Switch', trip ? 305 : 195, trip ? 265 : 100);
    if (slow) {
      await wire(v, 'p', sw, 'p');
      await wire(sw, 'n', r, 'p');
    } else await wire(v, 'p', r, 'p');
    await wire(r, 'n', c, 'p');
    if (aux) {
      await wire(v, 'n', aux, 'p');
      await wire(aux, 'n', g, 'gnd');
    } else await wire(v, 'n', g, 'gnd');
    await wire(c, 'n', g, 'gnd');
    if (slow || trip) {
      const load = await place('R', 650, 210);
      if (trip) {
        await wire(v, 'p', sw, 'p');
        await wire(sw, 'n', load, 'p');
      } else await wire(c, 'p', load, 'p');
      await wire(load, 'n', g, 'gnd');
      if (slow) await parameters(load, { value: 13 });
    }
    await parameters(v, { value: slow ? 4 : trip ? 4.8 : 3.4 });
    await parameters(r, { value: slow ? 13 : trip ? 31 : 17 });
    await parameters(c, { value: slow ? 0.000040 : trip ? 0.000011 : 0.000023 });
  }
  await click('simulation-settings-btn');
  await set('circuit-endTime', 0.000624);
  await set('circuit-samplePeriod', 1e-6);
  await set('simulation-display', 'drawer');
  await click('joint-create');
  await addInstance('pilot', twin ? 'first' : '');
  if (twin) await addInstance('partner', 'second');
  if (continuous || twin) {
    await expand(test('joint-add-continuous'));
    for (let i = 0; i < (twin ? 2 : 1); i++) {
      await click('joint-add-continuous');
      const prefix = twin ? (i ? 'second' : 'first') : '';
      const fields = {        
sensePort: prefix + 'sense', commandPort: prefix + 'drive',
        controlP: continuous ? 'node_2' : i ? 'node_3' : 'node_1', p: continuous ? '0' : i ? 'node_4' : 'node_2', n: continuous ? 'node_3' : '0'      
};
      for (const [key, value] of Object.entries(fields)) await set('joint-' + key + '-' + i, value);
    }
  } else if (slow || trip) {
    await click('joint-add-measurement');
    await set('joint-measurement-0', 'sense');
    await set('joint-kind-0', 'voltage');
    await set('joint-positive-0', trip ? 'node_2' : 'node_3');
    await expand(test('joint-add-driver'));
    await click('joint-add-driver');
    await set('joint-duty-0', 'drive');
    await set('joint-gate-' + sw, 'gate1');
    await set('joint-initial-duty-0', trip ? 0.8 : 0.675);
    if (slow) await set('joint-frequency-0', 1 / 78e-6);
    if (trip) {
      await set('joint-frequency-0', 2000);
      await set('joint-mode-0', 'hardware');
      await set('hardware-adc-port-0', 'sense');
      await expand(test('hardware-protection-kind-0'));
      await set('hardware-protection-kind-0', 'voltage');
      await set('hardware-protection-positive-0', 'node_2');
      await set('hardware-protection-negative-0', '0');
      await set('hardware-protection-threshold-0', 1.7);
      if (!test('hardware-protection-latched-0').checked) await click('hardware-protection-latched-0');
    }
  } else {
    for (let i = 0; i < (twin ? 2 : 1); i++) {
      await click('joint-add-measurement');
      const id = i ? 'partner' : 'pilot';
      await set('joint-measurement-' + i, test('joint-port-' + id + '-sense').value);
      await set('joint-initial-' + i, i ? 3.75 : 1.25);
    }
    if (invalid) await set('joint-port-pilot-sense', '');
  }
  capture('ready');
  if (test('simulation-apply').disabled) {
    if (invalid) { log.blocked = true; return; }
    throw Error('联合表单阻断');
  }
  await click('simulation-apply');
  await new Promise(r => setTimeout(r, 550));
  capture('applied');
  await click('save-project-btn');
  await new Promise(r => setTimeout(r, 750));
  capture('saved');
}
try {
  if (mode === 'blank') {
    await openControl();
    const anchorClick = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function() {
      if (this.download) {
        fetch(this.href).then(response => response.text()).then(content => { log.blank = content; });
        return;
      }
      return anchorClick.call(this);
    };
    await click('save-project-btn');
    await wait(() => log.blank, '导出空白模板', 1600);
  } else if (mode === 'template') await template();
  else if (mode === 'circuit') await circuit();
  else if (mode === 'reopen') {
    await new Promise(r => setTimeout(r, 600));
    capture('reopened');
    if (!test('job-run-btn').disabled) await simulate();
    else if (!invalid) throw Error('重开后运行被阻断');
    else log.blocked = true;
    capture('done');
  }
} catch (e) { capture('errorView'); throw e; }
