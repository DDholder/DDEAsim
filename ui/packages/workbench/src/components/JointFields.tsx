export function choice(label: string, key: string, value: string, options: [string, string][], change: (next: string) => void) {
  return <label key={key}>{label}<select className="a3-input" value={value} data-testid={key}
    onChange={event => change(event.target.value)}>
    {!options.some(([id]) => id === value) && <option value={value}>{value || '请选择'}</option>}
    {options.map(([id, name]) => <option key={id} value={id}>{name}</option>)}
  </select></label>;
}

export function number(label: string, key: string, value: number, change: (v: number) => void) {
  return <label key={key}>{label}<input type="number" className="a3-input" step="any" data-testid={key}
    value={Number.isFinite(value) ? value : ''} onChange={e => change(e.currentTarget.valueAsNumber)} /></label>;
}

export const pairs = (ids: string[]): [string, string][] => ids.map(id => [id, id]);
export const replace = <T,>(items: T[], index: number, next: T) => items.map((item, i) => i === index ? next : item);
