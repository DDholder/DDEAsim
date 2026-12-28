import { useEffect, useId, useRef, type ButtonHTMLAttributes, type ReactNode } from 'react';

const icons = {
  new: 'M14 3H5v18h14V8z M14 3v5h5 M8 14h8m-4-4v8',
  open: 'M3 17V5h7l2 3h8v3 M3 19l3-8h16l-3 8z',
  save: 'M4 3h13l4 4v14H3V3z M7 3v6h9V3 M7 21v-8h10v8',
  undo: 'M9 5l-6 6 6 6 M3 11h11q7 0 7 8',
  redo: 'M15 5l6 6-6 6 M21 11H10q-7 0-7 8',
  project: 'M9 3h6v5H9z M12 8v5 M6 16v-3h12v3 M3 16h6v5H3z M15 16h6v5h-6z',
  library: 'M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z',
  probe: 'M2 14h5l3-10 4 16 3-10 2 4h3',
  edit: 'M3 4h13v5M3 4v16h15v-5 M9 17l1-4 9-9 3 3-9 9z M17 6l3 3',
  check: 'M10 3H4v18h16v-9 M8 10l4 4 9-10 M8 17h7',
  settings: 'M3 5h4m4 0h10 M7 3h4v4H7z M3 12h11m4 0h3 M14 10h4v4h-4z M3 19h5m4 0h9 M8 17h4v4H8z',
  run: 'M6 3l15 9-15 9z',
  trust: 'M12 2L3 6v5q0 7 9 11 9-4 9-11V6z M8 12l3 3 5-6',
  close: 'M5 5l14 14 M5 19L19 5',
  scope: 'M2 4h20v14H2z M5 12h3V8h5v5h5v-3 M9 21h6',
  graph: 'M3 3v18h18 M6 9c5 0 5-4 8 3s4 5 7 5',
  chip: 'M6 6h12v12H6z M10 2v4m4-4v4m0 12v4m-4-4v4 M2 10h4m-4 4h4m12 0h4m-4-4h4',
  batch: 'M3 6h3m4 0h11 M3 12h3m4 0h11 M3 18h3m4 0h11',
  model: 'M2 8h7v8H2z M9 12h6 M15 8h7v8h-7z',
};

export function Icon({ name }: { name: keyof typeof icons }) {
  return <svg width="20" height="20" viewBox="0 0 24 24" aria-hidden="true" fill={name === 'run' ? 'currentColor' : 'none'}
    stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"><path d={icons[name]} /></svg>;
}

export function Tool({ icon, children, title, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { icon: keyof typeof icons }) {
  return <button type="button" className={`studio-tool tool-${icon}`} title={title ?? (typeof children === 'string' ? children : undefined)} {...props}>
    <Icon name={icon} /><span>{children}</span>
  </button>;
}

export type PanelId = 'project' | 'probes' | 'diagnostics' | 'inspector' | 'simulation' | 'control' | 'template' | 'new' | 'data';

export function StudioDialog({ title, children, onClose }: { title: string; children: ReactNode; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return <dialog ref={ref} aria-labelledby={id} className="studio-dialog" data-testid="studio-dialog"
    onCancel={e => { e.preventDefault(); onClose(); }} onKeyDown={e => e.stopPropagation()}>
    <header><strong id={id}>{title}</strong>
      <button type="button" aria-label="关闭窗口" title="关闭窗口（Esc）" onClick={onClose} data-testid="dialog-close"><Icon name="close" /></button>
    </header>
    <div className="dock-body">{children}</div>
  </dialog>;
}
