// WebView2 专项桌面验收。只延迟宿主的结束回执，不替代文件选择、求解、分块、重开和导出。
(() => {
  const mode = document.currentScript.dataset.editor;
  const bridge = chrome.webview;
  const post = bridge.postMessage.bind(bridge);
  let rendered, uncaught;
  const results = [], progress = [], shots = {};
  const test = id => document.querySelector('[data-testid="' + id + '"]');
  const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  bridge.postMessage = message => {
    if (message.type === 'a3.rendered') { rendered = message; return; }
    if (message.type !== 'scope.rendered') post(message);
  };
  bridge.addEventListener('message', ({data: {type,payload}}) => {
    if (type === 'pcb.progress.v1') progress.push(payload.progress);
    if (type === 'pcb.result.v1') {
      // 不在页面内额外保留整个网格和场量。
      const {action,requestId,ok,diagnostic,data} = payload;
      results.push({action,requestId,ok,diagnostic,
        runId:data?.runId, dir:data?.dir, digest:data?.record?.inputDigest ?? data?.inputDigest,
        version:data?.board?.version, boardSha256:data?.board?.sha256, demoCase:data?.demoCase,
        comparable:data?.comparable, path:data?.path, offset:data?.offset, count:data?.cells?.length});
    }
  });
  window.addEventListener('error', event => {uncaught=event.message;});
  window.addEventListener('unhandledrejection', event => {uncaught=String(event.reason);});
  function assert(value, reason) { if (!value) throw Error(reason); }
  async function wait(fn, name) {
    const end=performance.now()+18000;
    while (!fn()) {
      if (uncaught || performance.now()>end) throw Error(name+'失败。'+(uncaught||test('pcb-error')?.textContent||document.body.innerText.slice(0,550)));
      await new Promise(resolve=>setTimeout(resolve,20));
    }
    return fn();
  }
  async function click(id) {
    const el=await wait(()=>test(id)&&!test(id).matches(':disabled')&&test(id),id);
    el.click(); await paint();
  }
  async function change(id,value) {
    const el=await wait(()=>test(id),id);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el),'value').set.call(el,value);
    el.dispatchEvent(new Event(el.tagName==='SELECT'?'change':'input',{bubbles:true}));
    await paint();
  }
  async function idle() {
    await wait(()=>test('pcb-workbench')?.dataset.busy==='false','等待作业结束');
    await paint();
    if (uncaught) throw Error(uncaught);
  }
  async function request(id,action) {
    const start=results.length;
    await click(id);
    const reply=await wait(()=>results.slice(start).find(r=>r.action===action),action);
    assert(reply.ok,JSON.stringify(reply.diagnostic));
    await idle();return reply;
  }
  async function shot(key,canvas=test('pcb-canvas')) {
    await paint();
    assert(canvas.width>30 && canvas.height>30,'画布尺寸异常');
    const rgba=canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height).data;
    const palette=new Set();
    for (let i=0;i<rgba.length;i+=28) palette.add(rgba[i]+256*(rgba[i+1]+256*rgba[i+2]));
    assert(palette.size>12,'画布为空');
    shots[key]=canvas.toDataURL('image/png').split(',')[1];
  }
  async function readField(id) {
    await click('pcb-view-'+id); await idle();
    await wait(()=>test('pcb-legend') && test('pcb-canvas').dataset.view===id,'加载场量 '+id);
  }
  async function maps() {
    const open=await request('pcb-open','open');
    assert(test('pcb-layer').options.length===4,'四层叠层识别失败');
    await click('pcb-port-inlet');
    const a=document.querySelector('[data-ref="TP1"][data-pin="1"]');
    assert(a,'顶层焊盘未映射');a.click();await paint();
    await change('pcb-layer','1');
    await click('pcb-port-outlet');
    const b=document.querySelector('[data-ref="TP2"][data-pin="1"]');
    assert(b,'内层焊盘未映射');b.click();await paint();
    await click('pcb-tab-materials');
    assert(+test('pcb-plating').value===20 && test('pcb-diameter').checked,'孔厚单位不符');
    await request('pcb-save','save');
    const preview=await request('pcb-preview','preview');
    assert(test('pcb-estimate-2')&&test('pcb-canvas').dataset.view==='mesh','缺少细档预览');
    const run=await request('pcb-run','run');
    assert(preview.digest===run.digest,'网格预览与运行输入不一致');
    assert(test('pcb-run-id').textContent===run.runId,'显示旧结果');
    const voltage=parseFloat(test('pcb-voltage').textContent);
    await click('pcb-tab-vias');await click('pcb-via-row');
    const id=test('pcb-object-id')?.textContent;
    assert(id?.endsWith('000009') && test('pcb-layer').value==='0','孔段未定位到起始层');
    await click('pcb-fit');
    for (const field of ['voltage','loss','direction','current']) await readField(field);
    await shot('v09-current');
    await click('pcb-hotspot');
    assert(test('pcb-cell-current') && test('pcb-object-id'),'峰值未关联原始铜面');
    const hotspot=parseFloat(test('pcb-cell-current').textContent);
    await click('pcb-zoom-in');
    assert(!test('pcb-stale') && Number(test('pcb-canvas').dataset.zoom)>1,'缩放导致记录失效');
    await click('pcb-fit');await click('pcb-tab-results');
    await click('pcb-section-query');
    // V09 板框为 (6,7) 到 (14,13) mm，在 x=9 mm、y=9.4..10.6 mm 处画竖截面。
    const canvas=test('pcb-canvas'), box=canvas.getBoundingClientRect();
    const scale=Math.min((canvas.clientWidth-58)/8,(canvas.clientHeight-76)/6);
    for (const y of [-0.6,0.6]) {
      for (const type of ['pointerdown','pointerup']) canvas.dispatchEvent(new PointerEvent(type,{
        bubbles:true,pointerId:1,button:0,pointerType:'mouse',
        clientX:box.left+box.width/2-scale,clientY:box.top+box.height/2+y*scale,
      }));
      await paint();
    }
    await idle();
    const mean=parseFloat((await wait(()=>test('pcb-query-result'),'截面均值')).textContent);
    await click('pcb-tab-paths');await change('pcb-current','5');
    assert(test('pcb-stale')&&!test('pcb-voltage'),'修改电流未隔离旧结果');
    await click('pcb-previous');assert(test('pcb-run-id').textContent===run.runId,'未恢复旧记录');
    await click('pcb-return-current');assert(+test('pcb-current').value===5,'丢失待编辑配置');
    await change('pcb-current','10');
    assert(!test('pcb-stale'),'恢复相同输入后数值仍失效');
    return {open,preview,run,id,voltage,hotspot,mean};
  }
  async function compare() {
    const first=await request('pcb-history','history');
    assert(test('pcb-digest')?.textContent===first.digest,'未复现 CLI 存档');
    const t01=parseFloat(test('pcb-voltage').textContent);
    await readField('voltage');
    await request('pcb-open','open');
    const second=await request('pcb-run','run');
    await click('pcb-comparison');
    const result=await request('pcb-compare','compare');
    assert(result.comparable===true,'相同工况的两版不能对照');
    const loss=test('pcb-verdict').textContent;
    await click('pcb-pair-fields');await idle();
    assert(test('pcb-canvas-a')&&test('pcb-canvas-b')&&test('pcb-legend'),'缺少两版共同色标');
    await shot('t01-pair',test('pcb-canvas-a'));await shot('v07-pair',test('pcb-canvas-b'));
    const exported=await request('pcb-export','export');
    return {first,second,t01,loss,exported};
  }
  async function demo() {
    const first=await request('pcb-demo','demo');
    assert(test('pcb-layer').options.length===4,'EKA 叠层不完整');
    await shot('eka-top');
    await change('pcb-network','GND');
    await change('pcb-pad-filter','J4.1');
    const item=await wait(()=>document.querySelector('[data-ref="J4"][data-pin="1"]'),'查找 J4.1');
    item.click();await paint();
    assert(test('pcb-object-pad').textContent==='J4.1','焊盘选择不符');
    const instance=test('pcb-object-instance').textContent;
    await change('pcb-demo-select','t04-gnd-b');
    const second=await request('pcb-demo','demo');
    await click('pcb-tab-materials');
    const variable=test('pcb-variable').value;
    assert(variable.startsWith('material.viaPlatingM.'),'缺少指定单孔变量');
    const start=results.length;
    await click('pcb-run');
    await wait(()=>progress.some(p=>p.stage==='mesh'),'网格阶段');
    const cancel=performance.now();
    await click('pcb-cancel');
    await idle();
    const stopped=results.slice(start).filter(r=>r.action==='run');
    assert(stopped.length===1 && stopped[0].diagnostic?.code==='pcb.cancelled','取消终态异常');
    return {first,second,instance,variable,cancelMs:performance.now()-cancel};
  }
  async function run() {
    await wait(()=>rendered,'电路工作台启动');
    await click('mode-btn-pcb');
    const data=mode==='pcb-eka'?await demo():mode==='pcb-compare'?await compare():await maps();
    await idle();
    return {data,progress,results,shots};
  }
  run().catch(error=>({error:String(error),stack:error.stack}))
    .then(body=>fetch('/result',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)}))
    .finally(()=>{if(rendered)post(rendered);});
})();
