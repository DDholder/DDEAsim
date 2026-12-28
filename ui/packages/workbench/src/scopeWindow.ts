import { useCallback, useEffect, useRef, useState } from 'react';
import type { EnvelopeSignalTrace, SignalSeries } from '@ddea/scope';

// 使用同源空白窗口作为 React 传送目标。运行记录、共享缓冲及宿主桥仍只由主窗口持有。
export function useScopeWindow() {
  // 空键留给导入文件和历史记录查看器。元件以工程内唯一 ID 为键。
  const windows = useRef(new Map<string, Window>());
  const [targets, setTargets] = useState(new Map<string, HTMLElement>());
  const sync = useCallback(() => {
    setTargets(new Map(Array.from(windows.current, ([id, win]) => [id, win.document.body])));
  }, []);
  const dismiss = useCallback((id?: string) => {
    for (const [key, win] of windows.current) {
      if (id !== undefined && key !== id) continue;
      windows.current.delete(key);
      win.close();
    }
    sync();
  }, [sync]);
  const open = useCallback((id = '') => {
    const existing = windows.current.get(id);
    if (existing && !existing.closed) {
      existing.focus();
      return true;
    }
    const popup = window.open('about:blank', '_blank', 'popup,width=1140,height=720,resizable=yes');
    if (!popup) return false;
    const doc = popup.document;
    doc.title = id ? `示波器 ${id} · DDEAsim` : '示波器 · DDEAsim';
    doc.documentElement.lang = 'zh-CN';
    // WebView2 创建的子窗口不继承虚拟主机目录映射，直接复制已加载的应用样式。
    try {
      for (const sheet of Array.from(document.styleSheets)) {
        if (sheet.href && new URL(sheet.href).origin !== location.origin) continue;
        const style = doc.createElement('style');
        style.textContent = Array.from(sheet.cssRules, rule => rule.cssText).join('\n');
        doc.head.append(style);
      }
    } catch {
      popup.close();
      return false;
    }
    windows.current.set(id, popup);
    popup.addEventListener('pagehide', () => {
      if (windows.current.get(id) !== popup) return;
      windows.current.delete(id);
      sync();
    }, { once: true });
    sync();
    return true;
  }, [sync]);
  useEffect(() => {
    const cleanup = () => {
      const openWindows = Array.from(windows.current.values());
      windows.current.clear();
      for (const win of openWindows) win.close();
    };
    window.addEventListener('pagehide', cleanup);
    return () => {
      window.removeEventListener('pagehide', cleanup);
      cleanup();
    };
  }, []);
  return { open, dismiss, targets, target: targets.get('') };
}

// 一个采样对应一个零宽包络桶，保留末点。绘图器按信号类型连接相邻桶（保持或线性）。
export function localEnvelope(signal: SignalSeries): EnvelopeSignalTrace {
  const { descriptor, samples, color } = signal;
  const bucketCount = samples.length;
  const bucketFloats = new Float64Array(bucketCount * 6);
  for (let i = 0; i < bucketCount; i++) {
    const { time, value } = samples[i];
    bucketFloats.set([time, time, value, value, value, value], 6 * i);
  }
  return { descriptor, color, bucketCount, bucketFloats, jumpCount: 0, jumpFloats: new Float64Array(0) };
}
