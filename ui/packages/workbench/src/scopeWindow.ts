import { useCallback, useEffect, useRef, useState } from 'react';
import type { EnvelopeSignalTrace, SignalSeries } from '@ddea/scope';

// 使用同源空白窗口作为 React 传送目标。运行记录、共享缓冲及宿主桥仍只由主窗口持有。
export function useScopeWindow() {
  const current = useRef<Window | null>(null);
  const [target, setTarget] = useState<HTMLElement | null>(null);
  const dismiss = useCallback(() => {
    const popup = current.current;
    current.current = null;
    setTarget(null);
    popup?.close();
  }, []);
  const open = useCallback(() => {
    if (current.current && !current.current.closed) {
      current.current.focus();
      return true;
    }
    const popup = window.open('about:blank', '_blank', 'popup,width=1140,height=720,resizable=yes');
    if (!popup) return false;
    const doc = popup.document;
    doc.title = '示波器 · DDEAsim';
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
    current.current = popup;
    popup.addEventListener('pagehide', () => {
      if (current.current !== popup) return;
      current.current = null;
      setTarget(null);
    }, { once: true });
    setTarget(doc.body);
    return true;
  }, []);
  useEffect(() => {
    const cleanup = () => current.current?.close();
    window.addEventListener('pagehide', cleanup);
    return () => {
      window.removeEventListener('pagehide', cleanup);
      cleanup();
    };
  }, []);
  return { open, dismiss, target };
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
