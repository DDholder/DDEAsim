import { hasControlVoltage, type ComponentDecl, type SchematicDocument } from '@ddea/canvas';

/** 只列求解器拥有独立支路电流未知量的器件，方向从 p 指向 n。 */
export function referenceChoices(parts: readonly ComponentDecl[], part: ComponentDecl) {
  return parts.filter(c => c !== part && (part.type === 'Mutual' ? c.type === 'L'
    : ['Voltage', 'Ammeter', 'L', 'VCVS', 'CCVS'].includes(c.type) || (c.type === 'StateSpace' && hasControlVoltage(c))));
}

export function referenceIssue(doc: SchematicDocument, part: ComponentDecl) {
  if (hasControlVoltage(part)) {
    for (const pin of ['p', 'n', 'controlP', 'controlN']) {
      if (!part[pin]) return `元件 ${part.id} 的 ${pin} 端尚未连接，请完成接线或另存草稿。`;
    }
  }
  if (!['Mutual', 'CCVS', 'CCCS'].includes(part.type)) return;
  const choices = referenceChoices(doc.components ?? [], part);
  if (part.type !== 'Mutual') {
    if (!choices.some(c => c.id === part.controlBranch)) return `请为 ${part.id} 选择有效的控制支路。`;
    return;
  }
  const first = choices.find(c => c.id === part.p), second = choices.find(c => c.id === part.n);
  if (!first || !second || first === second) return `请为互感 ${part.id} 选择两条不同的电感支路。`;
  if (Math.abs(Number(part.value)) >= Math.sqrt(Number(first.value) * Number(second.value))) {
    return `互感 ${part.id} 的绝对值必须小于两电感值乘积的平方根。`;
  }
}
