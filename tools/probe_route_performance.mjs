/**
 * 原理图局部求解耗时。使用同一 Buck 示例及固定输入，所有采样从同一手势起点出发。
 * node tools/probe_route_performance.mjs [旧版画布构建目录] [新版画布构建目录]
 * 不带参数时仅测当前画布构建。重定向标准输出即可保存 JSON。
 */
import { readFile } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const example = new URL('../examples/Buck闭环负载阶跃/buck_coupled.ddec', import.meta.url);
const input = await readFile(example, 'utf8');
const directories = process.argv.slice(2);
if (!directories.length) directories.push('ui/packages/canvas/dist');
const samples = 200, rounds = 5, warmup = 200;
const sizes = [0, 100, 1000];
const offsets = [-15, -10, -5, 5, 10, 15, 20, 25, 30, 15];
const shiftX = [-40, -30, -20, -10, 10, 20, 30, 40];
const p = (x, y) => ({ x, y });

async function prepare(directory) {
  const load = name => import(pathToFileURL(resolve(directory, name + '.js')).href);
  const api = Object.assign({}, ...await Promise.all(
    ['routeGraph', 'routeEdit', 'geometry', 'circuitScene', 'circuitValidation'].map(load)));
  const document = JSON.parse(input);
  const ports = api.resolveAllWorldPorts(document);
  const scene = api.buildCircuitScene(document, api.validateCircuitDomain(document), ports, new Map());
  const graph = scene.routeGraphs.get('electrical:out');
  const edge = graph?.edges.find(e => e.path[0].x === 715 && e.path[0].y === 180 && e.path[1].x === 975 && e.path[1].y === 180);
  const isC1 = pin => pin.id.startsWith('term:C1.');
  const affected = [...scene.routeGraphs.values()].filter(g => g.pins.some(isC1));
  if (!edge || affected.length !== 2) throw new Error('Buck 基准的元件引脚或输出母线已变化，需复核样本。');
  const moves = shiftX.map(dx => {
    const moved = structuredClone(document);
    moved.view.components.C1.x += dx;
    const positions = new Map(affected.flatMap(g => g.pins.filter(isC1).map(pin => [pin.id,
      { ...pin, point: p(pin.point.x + dx, pin.point.y) }])));
    return { positions, obstacles: api.getDocumentObstacleRects(moved) };
  });
  const drags = offsets.map(dy => ({ kind: 'segment', index: 0, grab: p(845, 180), target: p(845, 180 + dy) }));
  const options = { disableGridSnap: true };
  const obstacles = api.getDocumentObstacleRects(document);
  const cases = [];
  const add = (name, size, run, check) => cases.push({ name, size, run, check, elapsed: [], rejected: 0 });
  const move = i => {
    const { positions, obstacles } = moves[i % moves.length];
    const result = affected.map(g => api.moveRouteGraph(g, positions, obstacles));
    return result.every(Boolean) && result;
  };
  add('Buck 移动电容的两个网络', 0, move, () => moves.every((_, i) =>
    move(i)?.every?.(g => g.pins.find(isC1)?.point.x === 715 + shiftX[i])));
  const drag = i => api.dragRouteGraph(graph, edge.id, drags[i % drags.length], options, obstacles)?.graph;
  add('Buck 拖动输出母线', 0, drag, () => drags.every((d, i) =>
    drag(i)?.nodes.some(n => n.point.x === 715 && n.point.y === d.target.y)));

  // 远端图排在目标网之前，避免遍历实现因总在首项命中而掩盖开销。
  const reference = drags.map((_, i) => JSON.stringify(drag(i)));
  for (const size of sizes) {
    const far = Array.from({ length: size }, (_, i) => {
      const id = '远端' + i, key = 'electrical:' + id;
      return [key, api.buildRouteGraph(key, id, [], [{ id, path: [p(10000, i), p(10100, i)] }])];
    });
    const context = { document, ports, paths: new Map(),
      scene: { ...scene, routeGraphs: new Map([...far, ...scene.routeGraphs]) } };
    const before = JSON.stringify(far);
    const plan = i => api.planRouteDrag(context, edge.id, edge.path, drags[i % drags.length], options)?.command;
    add('Buck 母线拖动规划与远端网络', size, plan, () => drags.every((_, i) => {
      const result = plan(i)?.apply(document).view.routeGraphs;
      return JSON.stringify(result?.[graph.key]) === reference[i] &&
        far.every(([key]) => result?.[key] === undefined);
    }) && before === JSON.stringify(far));
  }
  if (graph.version === 2) {
    const { normalizeRouteGraph, validTopology } = await load('routeTopology');
    const { planRouteAction } = await load('routeOptimize');
    const context = { document, ports, paths: new Map(), scene };
    for (const action of ['tidy', 'reroute']) {
      const run = () => planRouteAction(context, action, 'sheet');
      const initial = JSON.stringify(document);
      const plan = run();
      add(action === 'tidy' ? 'Buck 电路层整图整理' : 'Buck 电路层整图重布', 0, run, () => {
        const repeat = run();
        const after = repeat.command?.apply(document) ?? document;
        return repeat.candidates === plan.candidates && JSON.stringify(repeat.changed) === JSON.stringify(plan.changed) &&
          initial === JSON.stringify(document) && after.components === document.components &&
          after.connections === document.connections && Object.values(after.view.routeGraphs ?? {}).every(validTopology);
      });
      Object.assign(cases.at(-1), { candidates: plan.candidates, changed: plan.changed });
    }
    for (const size of sizes) {
      const paths = [{ id: '主干', path: [p(0, 0), p(100, 0), p(400 + size * 20, 0)] },
        { id: '本地支路', path: [p(100, 0), p(100, 60)] }];
      for (let i = 0; i < size; i++) {
        const x = 300 + i * 20;
        paths.push({ id: '支路' + i, path: [p(x, 0), p(x, 60)] });
      }
      const source = api.buildRouteGraph('单一网络', '远支路', [], paths);
      const normalize = () => normalizeRouteGraph(source);
      add('单网附加支路后全图规范化', size, normalize, () => {
        const result = normalize();
        return result.edges.length === 3 + 2 * size && validTopology(result) &&
          JSON.stringify(result) === JSON.stringify(source);
      });
    }
  }
  return { directory, version: graph.version, cases };
}

function stats(test) {
  const { name, size, rejected, elapsed } = test;
  const sorted = elapsed.flat().sort((a, b) => a - b);
  const percentile = fraction => +sorted[Math.ceil(sorted.length * fraction) - 1].toFixed(6);
  return { name, size, count: sorted.length, rejected, checked: Boolean(test.check()),
    candidates: test.candidates, changed: test.changed,
    p50Ms: percentile(0.5), p95Ms: percentile(0.95), maxMs: percentile(1) };
}

const builds = await Promise.all(directories.map(prepare));
for (let i = 0; i < Math.max(...builds.map(b => b.cases.length)); i++) {
  const tests = builds.flatMap(b => b.cases.slice(i, i + 1));
  for (const test of tests) for (let j = 0; j < warmup; j++) test.run(j);
  for (let round = 0; round < rounds; round++) {
    for (const test of (round % 2 ? [...tests].reverse() : tests)) {
      const times = [];
      for (let j = 0; j < samples; j++) {
        const start = performance.now();
        const result = test.run(j);
        times.push(performance.now() - start);
        if (!result) test.rejected++;
      }
      test.elapsed.push(times);
    }
  }
}
const results = builds.map(({ directory, version, cases }) => ({ directory, version, cases: cases.map(stats) }));
const ok = results.every(b => b.cases.every(c => c.checked && c.rejected === 0));
console.log(JSON.stringify({ ok, node: process.version, warmup, rounds, samples, shiftX, offsets,
  description: '同一用例预热后交替测量不同构建。计时包含拒绝样本。分别测独立远端网络和单网内新增远支路。整理和重布在示例电路层执行，不含工作台展开的仪器。计时不含工程加载、预构建场景、命令提交、绘制和结果检查。',
  results }, null, 2));
process.exitCode = ok ? 0 : 1;
