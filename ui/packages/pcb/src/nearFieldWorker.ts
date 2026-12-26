import { solveField, type FieldJob } from './nearField.js';

// 每次重算使用独立工作线程，切换谐波或关闭页面时可立即终止。
self.onmessage=({data}:MessageEvent<FieldJob>)=>{
  try {
    const grid=solveField(data);
    self.postMessage({grid},{transfer:[grid.values.buffer]});
  } catch(error) {
    self.postMessage({error:error instanceof Error?error.message:'近场计算失败'});
  }
};
