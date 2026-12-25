/** WebView2 可能暂时隐藏独立窗口，此时该窗口的动画帧会暂停。由主窗口提供一次性补绘，先到者取消另一路。 */
export function scheduleScopeFrame(host: Window, draw: () => void, main: Window = window): () => void {
  let active = true;
  let timer: number | undefined;
  const cancel = () => {
    if (!active) return;
    active = false;
    host.cancelAnimationFrame(frame);
    if (timer !== undefined) main.clearTimeout(timer);
  };
  const flush = () => {
    if (!active) return;
    cancel();
    if (!host.closed) draw();
  };
  const frame = host.requestAnimationFrame(flush);
  if (host !== main) timer = main.setTimeout(flush, 80);
  return cancel;
}
