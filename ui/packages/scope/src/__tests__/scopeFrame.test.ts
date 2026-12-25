import { describe, expect, it, vi } from 'vitest';
import { scheduleScopeFrame } from '../scopeFrame.js';

function fixture() {
  const draw = vi.fn();
  let frame!: () => void, tick!: () => void;
  const host = {
    closed: false,
    requestAnimationFrame: vi.fn((run: () => void) => { frame = run; return 5; }),
    cancelAnimationFrame: vi.fn(),
  };
  const main = {
    setTimeout: vi.fn((run: () => void) => { tick = run; return 6; }),
    clearTimeout: vi.fn(),
  };
  const cancel = scheduleScopeFrame(host as unknown as Window, draw, main as unknown as Window);
  return { host, main, draw, cancel, frame, tick };
}

describe('示波器跨窗口重绘', () => {
  it('独立窗口暂停动画帧时由主窗口补绘，迟到动画帧不重复画', () => {
    const { host, draw, tick, frame } = fixture();
    tick();
    expect(host.cancelAnimationFrame).toHaveBeenCalledWith(5);
    frame();
    expect(draw).toHaveBeenCalledTimes(1);
  });

  it('正常绘制后清除补绘计时器', () => {
    const { main, draw, tick, frame } = fixture();
    frame();
    expect(main.clearTimeout).toHaveBeenCalledWith(6);
    tick();
    expect(draw).toHaveBeenCalledTimes(1);
  });

  it('停靠卸载和关闭窗口后均丢弃两路回调', () => {
    for (const closed of [false, true]) {
      const { host, draw, cancel, tick, frame } = fixture();
      if (closed) host.closed = true;
      else cancel();
      tick();
      frame();
      expect(draw).not.toHaveBeenCalled();
    }
  });
});
