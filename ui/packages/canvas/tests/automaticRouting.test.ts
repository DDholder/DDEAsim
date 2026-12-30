import { describe, expect, it } from 'vitest';
import { isOrthogonalPath, routeOrthogonalWire, type RouteOptions } from '../src/routing.js';

const p = (x: number, y: number) => ({ x, y });
const rect = (x: number, y: number, width: number, height: number) => ({ x, y, width, height });

function bothWays(options: RouteOptions) {
  const path = routeOrthogonalWire(options);
  expect(isOrthogonalPath(path, 0)).toBe(true);
  expect(routeOrthogonalWire({
    ...options, start: options.end, end: options.start, startSide: options.endSide, endSide: options.startSide,
    obstacles: options.obstacles?.slice().reverse(),
  })).toEqual(path.slice().reverse());
  return path;
}

describe('自动连线把引脚当作位置固定的接点', () => {
  it('电压源顶部上升 19 后直接沿电容上边接入，旧出线选项不额外造折', () => {
    const start = p(0, 119), end = p(300, 100);
    expect(bothWays({
      start, end, startSide: 'top', endSide: 'top', stubLength: 50, preservePortDirections: true,
      gridSize: 20, obstacles: [rect(-28, 119, 56, 72), rect(280, 100, 40, 70)],
    })).toEqual([start, p(0, 100), end]);
  });

  it('极近的反向引脚对齐后直连，重合接点不走回头路', () => {
    const start = p(0.25, 0.5), end = p(0.25000001, 0.5);
    expect(bothWays({ start, end, startSide: 'left', endSide: 'right' })).toEqual([start, end]);
    expect(bothWays({ start, end: start })).toEqual([start]);
  });

  it('两个同代价直角都可走时才以朝向决胜', () => {
    const start = p(0, 0), end = p(100, 50);
    expect(bothWays({ start, end, startSide: 'right', endSide: 'top' })).toEqual([start, p(100, 0), end]);
    expect(bothWays({ start, end, startSide: 'bottom', endSide: 'left' })).toEqual([start, p(0, 50), end]);
    expect(bothWays({ start, end, startSide: 'right', endSide: 'top', obstacles: [rect(50, -5, 10, 10)] }))
      .toEqual([start, p(0, 50), end]);
  });

  it('水平母线抽头优先沿竖直轴绕开负载，保留点击位置的分叉', () => {
    const start = p(605, 100), end = p(914, 165);
    const options: RouteOptions = { start, end, endSide: 'left', obstacles: [rect(634, 136, 52, 88)] };
    expect(routeOrthogonalWire(options)).toEqual([start, p(914, 100), end]);
    expect(routeOrthogonalWire({ ...options, tapExitAxis: 'y' }))
      .toEqual([start, p(605, 122), p(914, 122), end]);
  });

  it('垂直母线抽头可向任一侧离开，垂直母线两侧被堵时回退，首段不折返', () => {
    const start = p(10, 10), end = p(0, 20);
    const options: RouteOptions = { start, end, tapExitAxis: 'x', startSide: 'right', endSide: 'right' };
    expect(routeOrthogonalWire(options)).toEqual([start, p(0, 10), end]);
    const obstacles = [rect(5, 5, 5, 10), rect(10, 5, 5, 10)];
    expect(routeOrthogonalWire({ ...options, obstacles })).toEqual([start, p(10, 20), end]);
  });

  it('引脚能沿元件边界转向，禁止从元件内部抄近路', () => {
    const start = p(0, 0), end = p(50, 0);
    const path = bothWays({ start, end, startSide: 'right', obstacles: [rect(0, -10, 20, 20)] });
    expect(path).toHaveLength(4);
    const y = path[1].y;
    expect(Math.abs(y)).toBeGreaterThanOrEqual(10);
    expect(path).toEqual([start, p(0, y), p(50, y), end]);
  });

  it('窄于栅格和默认容差的真实间隙、障碍和拐角都不被取整', () => {
    const start = p(0.49e-6, 0), end = p(0.51e-6, 0);
    const path = bothWays({ start, end, obstacles: [rect(0.495e-6, -1e-8, 1e-8, 2e-8)], gridSize: 20 });
    expect(path).toHaveLength(4);
    expect(Math.abs(path[1].y)).toBeGreaterThanOrEqual(1e-8);
    expect(path).toEqual([start, p(start.x, path[1].y), p(end.x, path[1].y), end]);
  });

  it('缓冲层封闭窄缝时降低间距，实体真正封闭或端点在实体内部时拒绝穿越', () => {
    const start = p(0, 0), end = p(0, -30);
    const walls = [rect(-12, -12, 2, 24), rect(-12, 10, 24, 2), rect(10, -12, 2, 24)];
    const search = (width: number) => bothWays({
      start, end, obstacles: [...walls, rect(-12, -12, width, 2)], obstaclePadding: 2,
    });
    expect(search(21)).toEqual([start, p(9, 0), p(9, -30), end]);
    expect(search(23)).toEqual([]);
    expect(bothWays({ start, end, obstacles: [rect(-1, -1, 2, 2)] })).toEqual([]);
  });

  it('绕行必须复核端点包围盒外的障碍，远端千个元件不改变局部路径', () => {
    const start = p(0, 0), end = p(100, 0);
    const obstacles = [rect(40, -10, 20, 20), rect(60, 9, 20, 2), rect(60, -11, 20, 2)];
    const path = bothWays({ start, end, obstacles, obstaclePadding: 0 });
    expect(path).toHaveLength(4);
    expect(Math.abs(path[1].y)).toBe(11);
    const far = Array.from({ length: 1000 }, (_, i) => rect(i / 10, 4000 + 50 * i, 60, 42));
    expect(bothWays({ start, end, obstacles: [...obstacles, ...far], obstaclePadding: 0 })).toEqual(path);
  });
});
