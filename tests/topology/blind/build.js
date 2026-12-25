const setup = async parts => {
  await blank();
  const ids = [], nodes = {};
  const add = (node, id, port) => (nodes[node] ??= []).push([id, port]);
  for (const [i, [type, p, n]] of parts.entries()) {
    const id = await place(type, 100 + (i % 4) * 180, 110 + Math.floor(i / 4) * 155);
    ids.push(id);
    add(p, id, 'p');
    add(n, id, 'n');
  }
  if (!spec.ungrounded) add('0', await place('Ground', 110, 400), 'gnd');
  await click('canvas-fit');
  for (const ends of Object.values(nodes)) {
    for (let i = 1; i < ends.length; i++) await wire(...ends[i - 1], ...ends[i]);
  }
  for (const [i, part] of parts.entries()) {
    if (part.length === 4) await parameters(ids[i], { value: part[3] });
  }
  return ids;
};
async function nets() {
  await click('dock-tab-diagnostics');
  const review = await wait(() => test('circuit-review'), '电路诊断');
  return Object.fromEntries(Array.from(review.querySelectorAll('[data-node]'), element =>
    [element.dataset.node, element.textContent.split(' · ')[1].split('、')]));
}
async function project() {
  await click('dock-tab-project');
  if (test('dialog-close') && !test('circuit-hierarchy')) await click('dialog-close');
}
if (spec.child) {
  const child = await setup(spec.child.split(',').map(row => row.split(' ')));
  const network = await nets();
  const node = Object.keys(network).find(k => network[k].includes(child[0] + '.p'));
  await project();
  await hierarchy(true, { projectId: 'leg', bindings: 'top=' + node + ', ref=0', parameters: '' });
}
const ids = log.ids = await setup(spec.parts);
log.nodes = await nets();
if (test('dialog-close')) await click('dialog-close');
if (spec.valid) {
  await click('simulation-settings-btn');
  await input(test('circuit-endTime'), 40e-6);
  await input(test('circuit-samplePeriod'), 0.5e-6);
  await input(test('circuit-maxStep'), 0.5e-6);
  await input(test('simulation-display'), 'drawer');
  if (spec.step) {
    test('circuit-sources').querySelector('summary').click();
    await click('source-add');
    await input(test('source-id-0'), ids[spec.step[0]]);
    await input(test('source-time-0'), spec.step[1]);
    await input(test('source-value-0'), spec.step[2]);
  }
  if (spec.sense != null) {
    test('circuit-controls').querySelector('summary').click();
    for (const i of [0, 1]) {
      await click('control-add');
      await input(test('control-type-' + i), 'Gain');
      await input(test('control-input-' + i + '-0'), i ? 'ctrl1' : 'I' + JSON.stringify([ids[spec.sense]]));
      await input(test('control-period-' + i), i ? 5e-6 : 2e-6);
      await input(test('control-gain-' + i), i ? 1 : -0.2);
      if (!i) await input(test('control-bias-0'), 0.6);
    }
  }
  if (spec.drives) {
    test('circuit-drives').querySelector('summary').click();
    for (const [i, [index, frequency, duty]] of spec.drives.entries()) {
      await click('drive-add');
      await input(test('drive-frequency-' + i), frequency);
      await input(test((typeof duty === 'string' ? 'drive-control-' : 'drive-duty-') + i), duty);
      await input(test('switch-drive-' + ids[index]), 'gate' + (i + 1));
    }
  }
  await click('simulation-apply');
  await save();
  if (spec.child) {
    const node = Object.keys(log.nodes).find(k => log.nodes[k].includes(ids[2] + '.p'));
    await project();
    await hierarchy(false, { projectId: 'leg', instanceId: 'legA', file: 'part.ddec',
      bindings: 'top=' + node + ', ref=0', parameters: '' });
    if (test('dialog-close')) await click('dialog-close');
    await save();
  }
} else {
  await click('dock-tab-diagnostics');
  await frame();
  log.blocked = test('job-run-btn')?.disabled;
  log.diagnostics = Array.from(document.querySelectorAll('.diag-cards .signal-card'), card => ({
    text: card.innerText, code: card.querySelector('code')?.textContent,
    target: card.querySelector('[data-component-id]')?.dataset.componentId,
    message: card.querySelector('.diag-msg-cell')?.textContent,
    suggestions: Array.from(card.querySelectorAll('.empty-hint'), p => p.textContent),
  }));
  const locator = find('[data-testid="locate-diagnostic"][data-code="' + spec.bad[0] + '"]')
    ?? find('[data-testid="locate-diagnostic"][data-component-id="' + ids[spec.bad[1]] + '"]');
  if (locator) {
    locator.click();
    await frame();
    log.selection = JSON.parse(find('[data-selected-ids]').dataset.selectedIds);
  }
}
