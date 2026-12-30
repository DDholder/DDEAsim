// 仅针对独立启动的 WebView2 冒烟进程使用浏览器输入协议，不连接用户浏览器、不操作系统光标。
// 执行 node crates/desktop/tests/webview2_route_pointer.mjs，需 Node 22.4 以上及已构建的宿主与工作台。
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const root = resolve(import.meta.dirname, '../../..');
const host = resolve(process.env.DDEA_DESKTOP_HOST || join(root, 'target/release/desktop_host.exe'));
const ui = basename(host).toLowerCase() === 'ddeasim.exe' ? join(dirname(host), 'ui') : join(root, 'ui/packages/workbench/dist');
const parent = resolve(process.env.DDEA_ROUTE_REPORT || join(root, 'target/reports/routes-current'));
mkdirSync(parent, {recursive: true});
const output = mkdtempSync(join(parent, 'pointer-'));
console.log('指针捕获专项输出目录', output);
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const report = {host, hostSha256: sha(host), ui, input: 'WebView2 浏览器输入协议，未操作物理鼠标', snapshots: {}};
const source = join(root, 'examples/Buck闭环负载阶跃');
const files = ['buck_coupled.ddec', 'buck-model.json'];
const hashes = dir => Object.fromEntries(files.map(file => [file, sha(join(dir, file))]));
report.original = hashes(source);
for (const file of files) copyFileSync(join(source, file), join(output, file));

// 本函数只在本次测试页运行。记录浏览器实际派发的事件，不替换捕获 API 或画布处理函数。
function observe() {
  const view = window.chrome.webview, send = view.postMessage.bind(view), log = [];
  const el = id => document.querySelector('[data-testid="' + id + '"]');
  const frame = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  let rendered, failure, canvas, pointer, draws = 0;
  view.postMessage = msg => {
    if (msg.type === 'a3.rendered') rendered = msg;
    else if (msg.type !== 'scope.rendered') send(msg);
  };
  view.addEventListener('message', ({data}) => {
    if (['fixture.error', 'error'].includes(data.type)) failure = JSON.stringify(data.payload);
  });
  window.addEventListener('error', e => { failure = e.message; });
  for (const type of ['gotpointercapture', 'lostpointercapture', 'pointermove', 'pointerdown', 'pointerup', 'keydown']) {
    window.addEventListener(type, e => {
      if (!canvas || e.target !== canvas && type !== 'keydown') return;
      if (type === 'pointerdown') pointer = e.pointerId;
      const box = canvas.getBoundingClientRect();
      log.push({type, trusted: e.isTrusted, pointer: e.pointerId, key: e.key, shift: e.shiftKey, ctrl: e.ctrlKey,
        x: e.clientX, y: e.clientY, captured: pointer != null && canvas.hasPointerCapture(pointer),
        outside: e.clientY < box.top || e.clientY >= box.bottom || e.clientX < box.left || e.clientX >= box.right});
    }, true);
  }
  window.routeTest = {
    finish: () => setTimeout(() => send(rendered), 50), release: () => canvas.releasePointerCapture(pointer),
    undo: () => el('canvas-undo').click(),
    async ready() {
      if (failure) throw Error(failure);
      if (!rendered || !el('schematic-canvas')?.dataset.ports || !el('canvas-zoom-out')) return false;
      canvas = el('schematic-canvas');
      // 每次生产绘制都会写入 data-zoom。单独计数，区分已过动画帧和画布实际重绘。
      new MutationObserver(() => { draws++; }).observe(canvas, {attributes: true, attributeFilter: ['data-zoom']});
      canvas.dataset.inspectWires = '1';
      el('canvas-zoom-out').click();
      await frame();
      const box = canvas.getBoundingClientRect(), zoom = Number(canvas.dataset.zoom);
      const x = box.left + Number(canvas.dataset.panX) + 890 * zoom;
      const y = box.top + Number(canvas.dataset.panY) + 410 * zoom;
      if (document.elementFromPoint(x, y) !== canvas || box.top < 8) throw Error('反馈线抓取点不在画布可操作区域');
      return {x, y, zoom, outsideY: box.top - 6, userAgent: navigator.userAgent};
    },
    async snapshot(afterDraw) {
      const deadline = performance.now() + 500;
      while (afterDraw !== undefined && draws <= afterDraw && performance.now() < deadline) await frame();
      await frame();
      if (failure) throw Error(failure);
      const wire = JSON.parse(canvas.dataset.wires).find(w =>
        w.from.instanceId === 'Uout' && w.from.portId === 'out' && w.to.instanceId === 'Error' && w.to.portId === 'in2');
      if (!wire) throw Error('反馈线缺失');
      return {path: wire.path, draws, timeMs: performance.now(), dirty: el('active-project').dataset.layoutDirty, hint: el('canvas-wire-hint')?.textContent,
        captured: pointer != null && canvas.hasPointerCapture(pointer), events: log.splice(0)};
    },
  };
}

const entry = '/?test=' + randomUUID();
const html = readFileSync(join(ui, 'index.html'), 'utf8').replace('<head>', '<head><script src="/driver.js"></script>');
const assets = new Map(readdirSync(join(ui, 'assets')).map(file => ['/assets/' + file, join(ui, 'assets', file)]));
report.assets = Object.fromEntries([...assets].filter(([name]) => name.endsWith('.js')).map(([name, path]) => [name, sha(path)]));
const server = createServer((req, res) => {
  const kind = req.url === entry ? 'text/html' : req.url.endsWith('.css') ? 'text/css' : 'text/javascript';
  if (req.method !== 'GET' || !(assets.has(req.url) || req.url === entry || req.url === '/driver.js')) return res.writeHead(404).end();
  res.writeHead(200, {'Content-Type': kind + '; charset=utf-8'});
  res.end(req.url === entry ? html : req.url === '/driver.js' ? '(' + observe + ')()' : readFileSync(assets.get(req.url)));
});

const profile = mkdtempSync(join(tmpdir(), 'ddea-route-webview-'));
let child, socket, sequence = 0;
async function waitFor(check, reason) {
  const deadline = Date.now() + 15000;
  while (child.exitCode == null && Date.now() < deadline) {
    const value = await check();
    if (value) return value;
    await delay(100);
  }
  throw Error(reason);
}
async function connect(url) {
  // 仅信任空白临时配置目录内的调试端口、随机测试网址和回环页面端点。
  const port = await waitFor(() => {
    for (const file of [join(profile, 'EBWebView/DevToolsActivePort'), join(profile, 'DevToolsActivePort')]) {
      if (existsSync(file)) return Number(readFileSync(file, 'utf8').split('\n')[0]);
    }
  }, '本次启动的 WebView2 未提供独立调试端口');
  assert(Number.isInteger(port) && port > 0 && port <= 65535, '本次调试端口无效');
  const address = '127.0.0.1:' + port;
  const page = await waitFor(async () => {
    const reply = await fetch('http://' + address + '/json/list', {redirect: 'error', signal: AbortSignal.timeout(3000)});
    const pages = (await reply.json()).filter(p => p.type === 'page' && p.url === url);
    assert(pages.length <= 1, '独立测试页面不唯一');
    return pages[0];
  }, '未找到本次启动的测试页面');
  const endpoint = new URL(page.webSocketDebuggerUrl);
  assert(endpoint.origin === 'ws://' + address && endpoint.pathname === '/devtools/page/' + page.id, '拒绝连接非测试页面');
  socket = new WebSocket(endpoint);
  await once(socket, 'open', {signal: AbortSignal.timeout(5000)});
}
async function call(method, params) {
  const id = ++sequence;
  const response = new Promise((done, fail) => {
    const timeout = setTimeout(() => fail(Error('输入协议超时 ' + method)), 5000);
    const onMessage = e => {
      const reply = JSON.parse(e.data);
      if (reply.id !== id) return;
      clearTimeout(timeout);
      socket.removeEventListener('message', onMessage);
      if (reply.error) fail(Error(JSON.stringify(reply.error)));
      else done(reply.result);
    };
    socket.addEventListener('message', onMessage);
  });
  socket.send(JSON.stringify({id, method, params}));
  return response;
}
async function test(expression) {
  const value = await call('Runtime.evaluate', {expression: 'window.routeTest?.' + expression, returnByValue: true, awaitPromise: true});
  if (value.exceptionDetails) throw Error(value.exceptionDetails.exception?.description || value.exceptionDetails.text);
  return value.result.value;
}
async function snapshot(label, screenshot = false, afterDraw) {
  const value = report.snapshots[label] = await test('snapshot(' + (afterDraw ?? '') + ')');
  if (screenshot) {
    const {data} = await call('Page.captureScreenshot', {format: 'png'});
    writeFileSync(join(output, label + '.png'), Buffer.from(data, 'base64'));
  }
  return value;
}

async function exercise() {
  const {x, y, zoom, outsideY} = report.view = await waitFor(() => test('ready()'), '工作台未完成绘制');
  const mouse = (type, dx = 0, cy = y, modifiers = 0, buttons = type === 'mouseReleased' ? 0 : 1) =>
    call('Input.dispatchMouseEvent', {type, x: x + dx * zoom, y: cy, button: buttons || type === 'mouseReleased' ? 'left' : 'none',
      buttons, modifiers, clickCount: type === 'mouseMoved' ? 0 : 1});
  const move = (dx, cy, modifiers) => mouse('mouseMoved', dx, cy, modifiers);
  const event = (value, type, check = () => true) => value.events.some(e => e.trusted && e.type === type && check(e));
  await mouse('mouseMoved', 0, y, 0, 0);
  await mouse('mousePressed');
  await mouse('mouseReleased');
  const initial = await snapshot('选中反馈线');
  assert.equal(initial.dirty, 'false');
  function restored(value) {
    assert.deepEqual(value.path, initial.path, '取消或撤销后线形漂移');
    assert.equal(value.dirty, 'false', '取消或撤销后仍显示布局已修改');
    assert(!value.captured, '指针捕获未释放');
  }

  await mouse('mousePressed');
  await move(23, y, 8);
  const preview = await snapshot('Shift预览', true);
  assert(event(preview, 'gotpointercapture') && event(preview, 'pointermove', e => e.shift && e.captured), '未收到捕获后的 Shift 拖动');
  assert.notDeepEqual(preview.path, initial.path, '未产生拖动预览');
  await move(23, outsideY, 8);
  const outside = await snapshot('拖出画布');
  assert(event(outside, 'pointermove', e => e.captured && e.outside), '指针移出画布后未继续接收移动');
  for (const type of ['rawKeyDown', 'keyUp']) await call('Input.dispatchKeyEvent', {type, key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27});
  const cancelled = await snapshot('Esc取消');
  assert(event(cancelled, 'keydown', e => e.key === 'Escape'), '未收到 Esc');
  assert.deepEqual(cancelled.path, initial.path, '按 Esc 后预览未撤回');
  await mouse('mouseReleased', 23, outsideY);
  const released = await snapshot('画布外松手');
  assert(event(released, 'lostpointercapture'), '画布外松手未释放捕获');
  restored(released);

  await mouse('mouseMoved', 0, y, 0, 0);
  await mouse('mousePressed', 0, y, 2);
  await move(30, y, 2);
  const split = await snapshot('Ctrl折弯', true);
  assert(event(split, 'pointerdown', e => e.ctrl) && split.captured && split.path.length > initial.path.length, 'Ctrl 未产生折弯');
  await test('release()'); // 主动释放浏览器持有的捕获，下一次移动应触发 lostpointercapture。
  await move(35);
  await mouse('mouseReleased', 35);
  const lost = await snapshot('丢失捕获');
  assert(event(lost, 'lostpointercapture'), '未收到浏览器的捕获丢失事件');
  assert(!lost.captured && lost.dirty === 'false', '丢失捕获时提交了布局或仍被捕获');
  const settled = await snapshot('丢失捕获后重绘', true, split.draws);
  report.captureLoss = {drawsSinceSplit: settled.draws - split.draws, extraDraws: settled.draws - lost.draws,
    restoredImmediately: JSON.stringify(lost.path) === JSON.stringify(initial.path)};
  assert(settled.draws > split.draws, '丢失捕获后画布未实际重绘');
  restored(settled);

  await mouse('mouseMoved', 0, y, 0, 0);
  await mouse('mousePressed');
  await move(30);
  const moved = await snapshot('正常预览');
  assert.notDeepEqual(moved.path, initial.path, '取消后无法再拖动');
  await mouse('mouseReleased', 30);
  const saved = await snapshot('提交拖动', true);
  assert.deepEqual(saved.path, moved.path, '提交与预览不符');
  assert.equal(saved.dirty, 'true');
  assert(!saved.captured && event(saved, 'lostpointercapture'), '正常松手未释放捕获');
  await test('undo()');
  restored(await snapshot('撤销拖动', true));
}

try {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = 'http://127.0.0.1:' + server.address().port + entry;
  const env = {...process.env, WEBVIEW2_USER_DATA_FOLDER: profile,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=0 --remote-debugging-address=127.0.0.1'};
  delete env.WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER;
  child = spawn(host, ['--smoke', '--smoke-timeout-ms', '70000', '--smoke-report', join(output, 'smoke.json'),
    '--user-data-dir', profile, '--dev-url', url, '--project', join(output, files[0])], {env, windowsHide: true, stdio: 'inherit'});
  await once(child, 'spawn');
  await connect(url);
  await exercise();
  const exited = once(child, 'exit', {signal: AbortSignal.timeout(8000)});
  await test('finish()');
  const [code] = await exited;
  assert.equal(code, 0, '测试宿主未正常退出');
  assert.deepEqual(hashes(output), report.original, '未执行保存却改变了测试副本');
  assert.deepEqual(hashes(source), report.original, '原始工程被改写');
  report.ok = true;
  console.log('浏览器指针捕获、跨画布移动、Esc 取消、Ctrl 折弯、丢失捕获及撤销通过。');
} catch (error) {
  report.ok = false;
  report.error = String(error.stack || error);
  throw error;
} finally {
  socket?.close();
  if (child?.pid && child.exitCode == null) child.kill();
  server.close();
  report.sourceUnchanged = JSON.stringify(hashes(source)) === JSON.stringify(report.original);
  writeFileSync(join(output, '专项结果.json'), JSON.stringify(report, null, 2));
}
