import type { ExperimentRequests } from './experiment.js';
import type { Chunk, Comparison, Diagnostic, DocumentData, Point, Preview, Progress, Run, Study } from './model.js';

interface Target { runId: string; pathIndex: number; levelIndex: number }
interface Pair { a: string; b: string }
export interface PcbRequests extends ExperimentRequests {
  demo: [{ case: string }, DocumentData & { demoCase: string }];
  open: [undefined, DocumentData];
  history: [undefined, DocumentData & Run];
  save: [{ study: Study }, { study: Study; path: string }];
  preview: [{ study: Study }, Preview];
  run: [{ study: Study }, Run];
  level: [Target & { offset: number; limit: number }, Chunk];
  compare: [Pair, Comparison];
  export: [Pair, { path: string; comparison: Comparison }];
  section: [Target & { layer: number; start: Point; end: Point }, { meanApm2: number }];
}
export type Action = keyof PcbRequests;
type Pending = {
  action: Action; requestId: string; sequence: number;
  progress?: (p: Progress) => void;
  resolve: (data: unknown) => void; reject: (error: Error) => void;
};

export class PcbError extends Error {
  constructor(readonly diagnostic: Diagnostic) { super(diagnostic.message); }
}
let sequence = 0;
const nextId = () => 'pcb-ui-' + ++sequence;

// 桌面一次只处理一个 PCB 作业。取消回执不能替代原作业终态。
export class PcbClient {
  private pending?: Pending;
  constructor(private post: (type: 'pcb.request.v1', payload: object) => void) {}
  async request<K extends Action>(action: K, input: PcbRequests[K][0], progress?: (p: Progress) => void): Promise<PcbRequests[K][1]> {
    if (this.pending) throw new Error('请等待上一个 PCB 请求结束');
    const requestId = nextId();
    return new Promise((resolve, reject) => {
      this.pending = { action, requestId, progress, sequence: -1, reject, resolve: data => resolve(data as PcbRequests[K][1]) };
      try { this.post('pcb.request.v1', { requestId, action, ...input }); }
      catch { this.pending = undefined; reject(new Error('发送 PCB 请求失败，请检查桌面连接')); }
    });
  }
  cancel() {
    if (this.pending) this.post('pcb.request.v1', { action: 'cancel', requestId: nextId(), targetId: this.pending.requestId });
  }
  disconnect() {
    this.pending?.reject(new Error('桌面连接已断开，请重新打开运行记录'));
    this.pending = undefined;
  }
  receive(type: string, payload: unknown) {
    const job = this.pending;
    if (!job || !payload || typeof payload !== 'object') return;
    const message = payload as Partial<Pick<Pending, 'requestId' | 'action'>> & { progress?: Progress; ok?: boolean; diagnostic?: Diagnostic; data?: unknown };
    if (message.requestId !== job.requestId || message.action !== job.action) return;
    if (type === 'pcb.progress.v1') {
      const p = message.progress;
      if (p && p.sequence > job.sequence) {
        job.sequence = p.sequence;
        job.progress?.(p);
      }
    } else if (type === 'pcb.result.v1') {
      this.pending = undefined;
      if (message.ok === true && message.data && typeof message.data === 'object') job.resolve(message.data);
      else if (message.diagnostic) job.reject(new PcbError(message.diagnostic));
      else job.reject(new Error('PCB 宿主回执不完整'));
    }
  }
}
