import { useState } from 'react';
import {
  createUpdateComponentPropsCommand, isBoundaryTag,
  type CanvasCommand, type ComponentDecl, type SchematicDocument,
} from '@ddea/canvas';
import { componentLabel } from '../componentCatalog.js';

type Props = {
  document: SchematicDocument;
  part: ComponentDecl;
  readOnly?: boolean;
  execute(command: CanvasCommand): void;
};

export function NetworkTagEditor({ document, part, readOnly, execute }: Props) {
  const original = String(part.tagName ?? '');
  const [value, setValue] = useState(original);
  const name = value.trim();
  const boundary = isBoundaryTag(part.type);
  const peer = part.type === 'Goto' ? 'From' : part.type === 'From' ? 'Goto' : 'NetLabel';
  const other = document.components?.filter(c => c.id !== part.id) ?? [];
  const peers = boundary ? [] : other.filter(c => c.type === peer);
  const options = [...new Set(peers.map(c => String(c.tagName)))];
  const matched = peers.filter(c => c.tagName === name).map(c => c.id);
  const duplicate = other.some(c => c.tagName === name &&
    (boundary ? isBoundaryTag(c.type) : part.type === 'Goto' && c.type === 'Goto'));
  const issue = !name || /[\\/\p{Cc}]/u.test(name) ? '请输入有效的标签名。'
    : duplicate ? '已有同名发送端或对外端口，请换一个名称。' : undefined;
  return <div className="inspector-panel component-inspector" data-testid="inspector-component">
    <div className="parameter-heading"><strong>{part.id}</strong><span>{componentLabel(part.type)}</span></div>
    <form className="parameter-form" data-testid="network-tag-editor" onSubmit={event => {
      event.preventDefault();
      if (!readOnly && !issue && name !== original) execute(createUpdateComponentPropsCommand(part.id, { tagName: name }));
    }}>
      <label className="inspector-field">{boundary ? '上一级端口名称' : '标签名'}
        <input className="a3-input" data-testid="network-tag-name" disabled={readOnly}
          value={value} list="network-tag-options" onChange={e => setValue(e.currentTarget.value)} />
        <datalist id="network-tag-options">{options.map(option => <option key={option} value={option} />)}</datalist>
      </label>
      <div className="empty-hint">{boundary
        ? '将本图另存为模板后，上一级的每个实例都会显示该端口。端口标识保持不变，改名不会断线。'
        : part.type === 'NetLabel' ? '当前层的同名电气标签接入同一节点。改名会拆分原有连接。'
        : '在同一层级放置一个发送端和一个或多个同名接收端。不同实例互不影响。'}</div>
      {!boundary && <div data-testid="network-tag-peers">{matched.length
        ? '已配对 ' + matched.join('、') : '当前层没有配对的标签'}</div>}
      {(issue || document.view?.networkTags?.issue) && <div role="status">{issue ?? document.view?.networkTags?.issue}</div>}
      <button className="btn btn-primary" data-testid="network-tag-apply" type="submit"
        disabled={readOnly || !!issue || name === original}>应用标签</button>
    </form>
  </div>;
}
