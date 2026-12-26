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
    const end=performance.now()+(mode==='pcb-schematic'?6000:52000);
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
  function checkPlot(id) {
    const el=test('pcb-plot-'+id);
    assert(el&&el.querySelector('svg path[fill=none]'),'缺少曲线 '+id);
    const d=el.querySelector('svg path[fill=none]').getAttribute('d');
    assert(d.length>15&&!d.includes('NaN')&&!d.includes('Infinity'),'无效曲线 '+id);
    return (d.match(/[ML]/g)||[]).length;
  }
  async function lab(group) {
    const preset=group==='resume'?'feedback':group;
    const resume=group==='resume';
    if (resume||group==='feedback') group='thermal';
    if (group==='closed-loop') group='buck';
    if (group.endsWith('-quick')) group=group.slice(0,-6);
    await click('pcb-page-'+group);
    if (test('pcb-lab-preset').value!==preset) await change('pcb-lab-preset',preset);
    const plan=await request('pcb-lab-demo',group==='replay'?'experimentWindow':'experimentPlan');
    assert(test('pcb-lab-preview'),'预检结果未显示');
    if (resume) {
      await click('pcb-lab-checkpoint');
      await change('pcb-lab-stopS','60');
    }
    const run=(['parasitics','pdn','dpt'].includes(group)&&!preset.endsWith('-quick')||preset==='feedback'&&!resume)?
      await request('pcb-lab-open','experimentHistory'):await request('pcb-lab-run','experimentRun');
    assert(test('pcb-lab-record').dataset.id===run.runId,'当前记录未绑定');
    const metrics={};
    for (const el of document.querySelectorAll('[data-metric]')) {
      metrics[el.dataset.metric]=parseFloat(el.querySelector('b').textContent);
    }
    assert(Object.keys(metrics).length>0,'缺少指标');
    const counts={};
    let selected,second;
    if (resume) {
      assert(test('pcb-lab-paused'),'未显示暂停状态');
      second=await request('pcb-lab-resume','experimentRun');
      assert(!test('pcb-lab-paused'),'未继续到终点');
      counts.time=checkPlot('thermal-time');
    } else if (group==='load') {
      counts.voltage=checkPlot('load-voltage');
      counts.efficiency=checkPlot('load-efficiency');
      await click('pcb-load-held');
      counts.held=checkPlot('load-voltage');
      selected=Array.from(document.querySelectorAll('[data-testid="pcb-load-row"]'),row=>+row.dataset.row);
    } else if (group==='replay') {
      assert(test('pcb-replay-label').textContent==='开环重放（不向 L1 反馈）','缺少固定重放提示');
      selected=test('pcb-replay-source').textContent;
      await request('pcb-replay-read','experimentPart');
      counts.wave=checkPlot('replay');
    } else if (group==='buck') {
      counts.means=checkPlot('buck-means');
      if (preset==='closed-loop') assert(test('pcb-buck-line'),'缺少闭环线路模型');
      await request('pcb-buck-read','experimentPart');
      counts.cycle=checkPlot('buck-currents');
      await change('pcb-buck-cycle','0');
      await change('pcb-buck-phase','1');
      counts.all=checkPlot('buck-active');
      counts.adc=document.querySelectorAll('[data-testid="pcb-buck-adc"]').length;
    } else if (group==='thermal') {
      await request('pcb-heat-read','experimentPart');
      await change('pcb-heat-layer','1');
      await click('pcb-heat-peak');
      selected=parseFloat(test('pcb-heat-value').textContent);
      await change('pcb-heat-limit','30');
      const area=parseFloat(test('pcb-hot-area').textContent);
      assert(area>0,'超温面积未更新');
      await change('pcb-heat-layer','0');
      await shot('eka-'+preset,test('pcb-heat-map'));
      if (preset==='feedback') {
        counts.time=checkPlot('thermal-time');
        counts.power=checkPlot('power-time');
        const peak=test('pcb-thermal-time-peak').textContent,intervals=test('pcb-thermal-ranges').textContent;
        await click('pcb-thermal-zoom-peak');
        assert(checkPlot('thermal-time')<counts.time&&test('pcb-thermal-time-peak').textContent===peak,'放大后窄峰或时刻改变');
        assert(test('pcb-thermal-ranges').textContent===intervals,'缩放改变了越限区间');
        await click('pcb-thermal-zoom-all');
        await change('pcb-heat-frame','1');
        await request('pcb-heat-frame-read','experimentPart');
        await click('pcb-heat-peak');
        assert(test('pcb-heat-quantity').disabled&&test('pcb-heat-value'),'瞬态帧未切换');
      }
      await click('pcb-heat-device');
      await click('pcb-heat-locate');
      assert(test('pcb-object-pad').textContent.startsWith('Q101.'),'热源无法定位原焊盘');
      await click('pcb-page-thermal');
      await change('pcb-lab-ambientC','26');
      assert(test('pcb-lab-stale'),'工况修改未标记过期');
      await request('pcb-lab-plan','experimentPlan');
    } else if (group==='parasitics') {
      counts.magnitude=checkPlot('parasitic-magnitude');
      counts.phase=checkPlot('parasitic-phase');
      counts.s=checkPlot('scattering');
      await change('pcb-response-port','1');
      await click('pcb-reduced');
      assert(test('pcb-quality').textContent.includes('通过'),'缺少质量数据');
      await click('pcb-port-map');
      assert(test('pcb-object-pad'),'提取端口未定位');
    } else if (group==='pdn') {
      counts.magnitude=checkPlot('pdn-magnitude');counts.step=checkPlot('pdn-step');counts.load=checkPlot('pdn-load');
      await change('pcb-drive-port','1');
      await click('pcb-lab-c106');
      assert(test('pcb-lab-stale'),'未标记去耦设置修改');
    } else if (group==='emi') {
      await click('pcb-channel-differential');
      counts.receiver=checkPlot('readings');
      await request('pcb-read-spectrum','experimentPart');
      counts.spectrum=checkPlot('spectrum');
      await request('pcb-read-source','experimentPart');
      counts.source=checkPlot('source');
      await change('pcb-lab-preset','emi-filtered');
      await request('pcb-lab-load','experimentPlan');
      second=await request('pcb-lab-run','experimentRun');
      assert(test('pcb-lab-matched')&&!test('pcb-lab-stale'),'两版传导工况未对齐');
      assert(test('pcb-plot-readings').querySelectorAll('svg path[fill=none]').length>=3,'接收机对照未叠加');
      await request('pcb-lab-check-pair','experimentCompare');
      assert(test('pcb-lab-verdict').dataset.comparable==='true','宿主未判定为有效对照');
      await request('pcb-lab-export','experimentExport');
      await change('pcb-lab-current',run.runId);
      assert(test('pcb-lab-record').dataset.id===run.runId,'未切换回原始记录');
    } else if (group==='dpt') {
      assert(test('pcb-dpt-measured').textContent==='待验证','实测状态不符');
      await request('pcb-read-waves','experimentPart');
      counts.overview=checkPlot('dpt');
      await request('pcb-dpt-detail','experimentPart');
      counts.on=checkPlot('dpt');
      assert(counts.on>counts.overview,'双脉冲原始点未还原');
      await click('pcb-dpt-linked');
      assert(checkPlot('dpt-gate')===counts.on&&checkPlot('dpt-channel')===counts.on,'门极时序与沟道波形未对齐');
      await click('pcb-dpt-off');await change('pcb-dpt-channel','idsA');
      counts.off=checkPlot('dpt');
      assert(test('pcb-plot-dpt').querySelectorAll('svg path[fill=none]').length===3,'双脉冲分组不全');
    }
    return {group,preset,plan,run,metrics,counts,selected,second};
  }
  async function driven() {
    await click('pcb-page-buck');
    await request('pcb-lab-demo','experimentPlan');
    const upstream=await request('pcb-lab-run','experimentRun');
    await click('pcb-page-emi');
    await request('pcb-lab-load','experimentPlan');
    await change('pcb-emi-source',upstream.runId);
    await request('pcb-lab-plan','experimentPlan');
    const run=await request('pcb-lab-run','experimentRun');
    assert(test('pcb-lab-metric-frequencyStepHz'),'未显示接收机分辨率');
    await request('pcb-read-source','experimentPart');
    const samples=checkPlot('source');
    await click('pcb-emi-pad-0');
    assert(test('pcb-object-pad').textContent==='J1.1','激励端无法返回原焊盘');
    return {upstream,run,samples};
  }
  async function hot() {
    await click('pcb-page-thermal');
    await request('pcb-lab-demo','experimentPlan');
    const source=await request('pcb-lab-run','experimentRun');
    await click('pcb-page-pdn');
    assert(test('pcb-lab-preset').value==='pdn-quick','默认未选择输出快速工况');
    await request('pcb-lab-load','experimentPlan');
    const cold=await request('pcb-lab-run','experimentRun');
    await change('pcb-pdn-temperature',source.runId);
    assert(test('pcb-lab-stale'),'切换温度未标记数据过期');
    await request('pcb-lab-plan','experimentPlan');
    const warm=await request('pcb-lab-run','experimentRun');
    assert(test('pcb-pdn-hot-state').textContent.includes(source.runId),'热态未标记运行来源');
    await request('pcb-lab-check-pair','experimentCompare');
    assert(test('pcb-lab-verdict').dataset.comparable==='true','相同装配冷热状态未对照');
    const mean=parseFloat(test('pcb-lab-metric-meanC').textContent);
    await click('pcb-pdn-pad');
    assert(test('pcb-object-pad').textContent.startsWith('J4.'),'输出端无法返回原板焊盘');
    return {source,cold,warm,mean};
  }
  async function history() {
    await click('pcb-page-thermal');
    const opened=await request('pcb-lab-open','experimentHistory');
    const peak=parseFloat(test('pcb-lab-metric-maxC').textContent);
    assert(test('pcb-lab-record').dataset.id===opened.runId,'未匹配归档编号');
    await request('pcb-heat-read','experimentPart');
    await click('pcb-heat-peak');
    assert(parseFloat(test('pcb-heat-value').textContent)>25,'历史温度场未读取');
    return {opened,peak};
  }
  async function schematic() {
    const first=await request('pcb-demo','demo');
    const refs=['Q101','Q102','Q201','Q202','L101','L201','C106','C10','C206','C103','C203','R103','R203','J1','J4'];
    const checks=[];
    for (const [i,source] of refs.entries()) {
      await change('pcb-pad-filter',source+'.');
      const pad=await wait(()=>document.querySelector('[data-ref="'+source+'"][data-pin]'),'查找 '+source);
      pad.click();await paint();
      const path=test('pcb-object-instance')?.textContent;
      assert(path&&path!=='未提供',source+' 缺少原理图路径');
      await click('pcb-to-schematic');
      const selected=()=>test('inspector-component')?.querySelector('strong')?.textContent;
      await click('dock-tab-inspector');
      await wait(()=>selected()===source,'原理图选中 '+source);
      await click('dialog-close');
      // 从画布选择不同元件再返回，以排除选中状态未改变的假阳性。
      const target=refs[(i+1)%refs.length];
      const canvas=await wait(()=>test('schematic-canvas')?.dataset.ports&&test('schematic-canvas'),'电路端口');
      const pins=JSON.parse(canvas.dataset.ports).filter(p=>p.instanceId===target&&['p','n'].includes(p.portId));
      assert(pins.length===2,target+' 端口缺失');
      const rect=canvas.getBoundingClientRect();
      const pos={bubbles:true,pointerId:1,
        clientX:rect.left+(pins[0].x+pins[1].x)/2,clientY:rect.top+(pins[0].y+pins[1].y)/2};
      canvas.dispatchEvent(new PointerEvent('pointerdown',pos));
      canvas.dispatchEvent(new PointerEvent('pointerup',pos));
      await click('dock-tab-inspector');
      await wait(()=>selected()===target,'画布选择 '+target);
      await click('dialog-close');
      await click('mode-btn-pcb');
      await wait(()=>test('pcb-from-schematic')?.textContent.includes(target),'返回电路选择 '+target);
      await click('pcb-from-schematic');
      const back=test('pcb-object-pad')?.textContent;
      assert(back?.startsWith(target+'.'),target+' 未定位至原始焊盘');
      checks.push({source,path,target,back});
    }
    return {first,checks};
  }
  async function threeReady(layer) {
    const root=await wait(()=>{
      const el=test('pcb-3d');
      return el?.dataset.ready==='true'&&(layer===undefined||+el.dataset.layer===layer)&&el;
    },'三维场景加载');
    await paint();
    return root;
  }
  async function webglShot(key,layer) {
    await threeReady(layer);
    const canvas=test('pcb-3d-canvas'),gl=canvas.getContext('webgl2');
    assert(gl&&!gl.isContextLost()&&gl.getContextAttributes().preserveDrawingBuffer,'无法读取三维场景');
    const w=gl.drawingBufferWidth,h=gl.drawingBufferHeight;
    assert(w>80&&h>80,'三维画布尺寸异常');
    const pixels=new Uint8Array(w*h*4);
    gl.readPixels(0,0,w,h,gl.RGBA,gl.UNSIGNED_BYTE,pixels);
    const colors=new Set();
    let opaque=0,signature=0;
    for (let i=0;i<pixels.length;i+=28) {
      if (pixels[i+3]<200) continue;
      const rgb=(pixels[i]<<16)|(pixels[i+1]<<8)|pixels[i+2];
      colors.add(rgb);opaque++;signature=(Math.imul(signature,31)+rgb)>>>0;
    }
    assert(colors.size>24&&opaque>w*h/700,'三维板面为空或没有实际渲染');
    const i=4*(Math.floor(h/2)*w+Math.floor(w/2));
    if (key) shots[key]=canvas.toDataURL('image/png').split(',')[1];
    return {w,h,colors:colors.size,opaque,signature,center:Array.from(pixels.slice(i,i+4))};
  }
  async function board3d() {
    const demo=await request('pcb-demo','demo');
    await click('pcb-page-3d');
    const root=await threeReady();
    const count=Number(root.dataset.count);
    assert(count===105,'EKA 三维元件数不完整');
    await click('pcb-3d-top');
    const top=await webglShot();
    await click('pcb-3d-components');
    const hidden=await webglShot();
    assert(top.signature!==hidden.signature,'切换元件可见性没有改变画面');
    await click('pcb-3d-components');
    await click('pcb-3d-back');
    const back=await webglShot('eka-3d-back');
    await click('pcb-3d-iso');
    await click('pcb-3d-fit');
    const iso=await webglShot('eka-3d');
    assert(new Set([top,back,iso].map(v=>v.signature)).size===3,'正面、背面和轴测视图未区分');
    await change('pcb-3d-search','Q101');
    await click('pcb-3d-part-Q101');
    const selected=await wait(()=>test('pcb-3d')?.dataset.selected==='Q101'&&'Q101','定位 Q101');
    const detail=await webglShot('eka-3d-part');
    assert(detail.signature!==iso.signature,'选择 Q101 后没有定位或高亮');
    return {demo,count,top,hidden,back,iso,selected,detail};
  }
  async function thermal3d() {
    await request('pcb-demo','demo');
    await click('pcb-page-thermal');
    const opened=await request('pcb-lab-open','experimentHistory');
    assert(test('pcb-heat-2d')?.getAttribute('aria-pressed')==='true','热场没有默认使用二维');
    await request('pcb-heat-read','experimentPart');
    if (test('pcb-heat-copper').checked) await click('pcb-heat-copper');
    const reading=id=>parseFloat(test('pcb-'+id).textContent);
    const limits=()=>({min:reading('heat-min'),max:reading('heat-max')});
    async function verifyField(layer,limit,key) {
      await change('pcb-heat-limit',String(limit));
      const map=test('pcb-heat-map');
      assert(+map.dataset.layer===layer,'二维热场层号错误');
      const flat=Array.from(map.getContext('2d').getImageData(Math.floor(map.width/2),Math.floor(map.height/2),1,1).data);
      const range=limits(),area=reading('hot-area');
      await click('pcb-heat-3d');
      await threeReady(layer);
      await click('pcb-3d-top');
      const shot=await webglShot(key,layer);
      assert(shot.center[3]>240&&flat.slice(0,3).every((v,j)=>Math.abs(v-shot.center[j])<=20),
        '三维与二维板中心色阶不一致 '+JSON.stringify([shot.center,flat]));
      const canvas=test('pcb-3d-canvas'),box=canvas.getBoundingClientRect();
      const event={bubbles:true,pointerId:1,clientX:box.left+box.width/2,clientY:box.top+box.height/2};
      for (const type of ['pointerdown','pointerup','click']) canvas.dispatchEvent(new PointerEvent(type,event));
      await wait(()=>test('pcb-heat-value'),'点选三维板面');
      const point=reading('heat-value');
      const value=()=>parseFloat(test('pcb-3d-reading')?.querySelector('strong')?.textContent);
      assert(Math.abs(value()-point)<1e-5,'三维选点浮窗与热单元读数不一致');
      await click('pcb-3d-expand');
      const scale=test('pcb-3d-scale')?.textContent;
      assert(test('pcb-3d-expand').getAttribute('aria-pressed')==='true'&&scale?.includes('℃')&&
        scale.includes(String(range.min))&&scale.includes(String(range.max)),'大图没有保留当前场量色标');
      assert(Math.abs(value()-point)<1e-5,'大图丢失选点读数');
      await click('pcb-3d-expand');
      await click('pcb-heat-peak');
      const peak=reading('heat-value');
      assert(Number.isFinite(peak)&&peak>=point&&area===reading('hot-area'),'三维热点或超温面积异常');
      await click('pcb-heat-2d');
      assert(test('pcb-heat-map')&&reading('heat-value')===peak&&reading('hot-area')===area,'二维与三维选点不一致');
      assert(range.min===limits().min&&range.max===limits().max,'切换视图改变了色标');
      return {layer,limit,range,area,flat,shot,point,peak};
    }
    const steady=await verifyField(0,55,'eka-thermal-3d');
    await change('pcb-heat-layer','1');
    await change('pcb-heat-frame','1');
    await request('pcb-heat-frame-read','experimentPart');
    assert(test('pcb-heat-quantity').disabled,'瞬态热场允许显示未存储的场量');
    const transient=await verifyField(1,26,'eka-frame-3d');
    await click('pcb-heat-3d');
    await threeReady(1);
    await click('pcb-heat-stack');
    assert(test('pcb-heat-stage').dataset.slices==='4','分层展开未包含四个铜层');
    const range=limits();
    await click('pcb-3d-iso');
    const stack=await webglShot('eka-stack-3d',1);
    await change('pcb-heat-layer','3');
    await threeReady(3);
    assert(limits().min===range.min&&limits().max===range.max,'分层展开切换选中层时改变色标');
    await click('pcb-heat-peak');
    const bottom=reading('heat-value');
    await click('pcb-page-dc');
    await click('pcb-page-thermal');
    await threeReady(3);
    assert(test('pcb-heat-3d').getAttribute('aria-pressed')==='true'&&
      test('pcb-heat-stack').getAttribute('aria-pressed')==='true'&&test('pcb-heat-stage').dataset.slices==='4',
      '切回热场后丢失三维分层显示');
    assert(reading('heat-value')===bottom&&test('pcb-heat-frame').value==='1'&&limits().max===range.max,
      '切回热场后图层、色标、瞬态帧或选点被重置');
    await click('pcb-heat-stack');
    assert(reading('heat-value')===bottom&&test('pcb-heat-frame').value==='1','折叠图层后丢失瞬态帧或峰值');
    return {opened,steady,transient,stack,range,bottom};
  }
  async function boardOverlay() {
    // 在同一个工作台中保留真实反馈记录和刚完成的传导运行，避免用终端曲线替代空间场。
    await click('pcb-page-thermal');
    const thermal=await request('pcb-lab-open','experimentHistory');
    await click('pcb-page-emi');
    if (test('pcb-lab-preset').value!=='emi') await change('pcb-lab-preset','emi');
    await request('pcb-lab-demo','experimentPlan');
    const emi=await request('pcb-lab-run','experimentRun');
    assert(test('pcb-lab-record').dataset.id===emi.runId,'传导记录未绑定');
    await click('pcb-lab-3d');
    await ready('emi','H',250000,3);
    const directPeak=raw('nf-peak');

    async function ready(overlay,quantity,frequency,height) {
      await wait(()=>{
        const d=test('pcb-3d')?.dataset;
        return d?.ready==='true'&&d.overlay===overlay&&
          (!['emi','both'].includes(overlay)||d.fieldReady==='true')&&
          (!['heat','both'].includes(overlay)||d.heatReady==='true')&&
          (!quantity||d.quantity===quantity)&&(!frequency||+d.frequency===frequency)&&(!height||+d.height===height);
      },'等待整板叠加 '+overlay);
      await idle();
    }
    // 直接取 WebGL 中央四分之一区域，归一化为 24×24 采样点。忽略工具栏和文字。
    function region() {
      const gl=test('pcb-3d-canvas').getContext('webgl2');
      const w=gl.drawingBufferWidth,h=gl.drawingBufferHeight;
      const dx=Math.floor(w/2),dy=Math.floor(h/2);
      const pixels=new Uint8Array(dx*dy*4);
      gl.readPixels(Math.floor(w/4),Math.floor(h/4),dx,dy,gl.RGBA,gl.UNSIGNED_BYTE,pixels);
      const points=[];
      for (let y=0;y<24;y++) for (let x=0;x<24;x++) {
        const i=4*(Math.floor((y+0.5)*dy/24)*dx+Math.floor((x+0.5)*dx/24));
        points.push([pixels[i],pixels[i+1],pixels[i+2]]);
      }
      return points;
    }
    function changed(a,b,label) {
      const count=a.filter((rgb,i)=>rgb.some((c,j)=>Math.abs(c-b[i][j])>8)).length;
      assert(count>8,label+' 未改变板面中心像素');
      return count;
    }
    function raw(id) {
      const value=test('pcb-'+id)?.dataset.value;
      assert(value!==undefined&&value!==''&&Number.isFinite(+value),id+' 缺少原始场量读数');
      return +value;
    }
    async function centerPick() {
      const canvas=test('pcb-3d-canvas'),box=canvas.getBoundingClientRect();
      const event={bubbles:true,pointerId:1,clientX:box.left+box.width/2,clientY:box.top+box.height/2};
      for (const type of ['pointerdown','pointerup','click']) canvas.dispatchEvent(new PointerEvent(type,event));
      await paint();
    }
    async function hotspot(unit) {
      const peak=raw('nf-peak');
      await click('pcb-nf-hot-0');
      const point=raw('nf-point');
      assert(test('pcb-nf-point').textContent.includes(unit),'近场读数单位错误');
      assert(peak>0&&Math.abs(peak-point)<=1e-6*peak,'第一近场热点与峰值不符');
      const profile=await wait(()=>test('pcb-nf-profile'),'热点高度扫描');
      const points=profile.querySelector('polyline')?.points;
      const marker=profile.querySelector('circle'),height=+test('pcb-nf-height').value;
      assert(points?.numberOfItems===20&&marker,'高度扫描缺少 1 至 20 mm 的采样或高度标记');
      const current=points.getItem(height-1);
      assert(Math.abs(marker.cx.baseVal.value-current.x)<0.001&&Math.abs(marker.cy.baseVal.value-current.y)<0.001,
        '高度扫描标记与当前切面不符');
      assert(profile.querySelector('b').textContent.trim()===test('pcb-nf-point').textContent.trim(),
        '高度扫描当前点与板面热点读数不同');
      return {peak,point,height,samples:points.numberOfItems};
    }
    async function heatPeak() {
      await ready('heat');
      await click('pcb-board-heat-peak');
      const peak=raw('board-heat-peak');
      assert(Math.abs(peak-raw('board-heat-point'))<1e-6,'热峰值与选点读数不符');
      return peak;
    }
    await click('pcb-overlay-plain');
    await ready('plain');
    await click('pcb-3d-iso');
    const plain=region();
    await click('pcb-overlay-emi');
    await ready('emi','H',250000,3);
    assert(test('pcb-nf-mode').value==='cloud','近场初始模式应同时显示云与切片');
    // 相机、频率、场量、高度和不透明度保持不变，只切换近场绘制方式。
    await click('pcb-3d-iso');
    async function viewMode(value) {
      await change('pcb-nf-mode',value);
      await ready('emi','H',250000,3);
      assert(test('pcb-nf-mode').value===value&&test('pcb-3d-iso').getAttribute('aria-pressed')==='true',
        '近场显示模式或轴测视角错误');
      return region();
    }
    const volumePixels=await viewMode('volume');
    const volume=await webglShot('eka-overlay-volume');
    const slicePixels=await viewMode('slice');
    const cloudPixels=await viewMode('cloud');
    const cloud=await webglShot('eka-overlay-cloud');
    const changes={
      cloud:changed(plain,cloudPixels,'磁场云'),
      volumeSlice:changed(volumePixels,slicePixels,'磁场体云与切面'),
      volumeCloud:changed(volumePixels,cloudPixels,'磁场体云与叠加图'),
      sliceCloud:changed(slicePixels,cloudPixels,'磁场切面与叠加图'),
    };
    const magnetic=await hotspot('A/m');
    assert(magnetic.peak===directPeak,'从传导页直达和手动切换近场的峰值不一致');
    await change('pcb-nf-quantity','E');
    await ready('emi','E',250000,3);
    await change('pcb-nf-frequency','500000');
    await ready('emi','E',500000,3);
    await change('pcb-nf-height','6');
    await ready('emi','E',500000,6);
    await change('pcb-nf-mode','slice');
    await ready('emi','E',500000,6);
    changes.slice=changed(cloudPixels,region(),'电场切片');
    await click('pcb-3d-top');
    const slice=await webglShot('eka-overlay-slice');
    const electric=await hotspot('V/m');
    assert(electric.peak!==magnetic.peak,'切换电磁场与频率后沿用旧读数');

    await click('pcb-overlay-heat');
    await ready('heat');
    assert(test('pcb-board-heat-frame').value==='-1'&&test('pcb-board-heat-quantity').value==='temperature',
      '整板未默认加载稳态温度');
    await click('pcb-3d-top');
    const heat=await webglShot('eka-overlay-heat');
    await centerPick();
    const center=raw('board-heat-point');
    await change('pcb-board-heat-threshold','55');
    const area=raw('board-heat-area');
    const steady=await heatPeak();
    await change('pcb-board-heat-quantity','rise');
    const rise=await heatPeak();
    await change('pcb-board-heat-quantity','temperature');
    await change('pcb-board-heat-layer','1');
    await change('pcb-board-heat-frame','1');
    const transient=await heatPeak();
    await change('pcb-board-heat-frame','-1');
    await ready('heat');
    await change('pcb-board-heat-layer','0');
    await ready('heat');
    await click('pcb-3d-iso');
    const heatPixels=region();
    changes.heat=changed(plain,heatPixels,'温度场');
    await click('pcb-overlay-both');
    await ready('both');
    if (test('pcb-nf-mode').value!=='cloud') await change('pcb-nf-mode','cloud');
    await ready('both');
    await click('pcb-3d-iso');
    const both=await webglShot('eka-overlay-both');
    changes.both=changed(heatPixels,region(),'热场与电磁场叠加');
    assert(raw('nf-peak')>0&&Math.abs(raw('board-heat-peak')-steady)<1e-6,'联合显示丢失场量');
    await click('pcb-3d-top');
    await centerPick();
    const pair={field:raw('nf-point'),heat:raw('board-heat-point')};
    await click('pcb-overlay-plain');
    await ready('plain');
    return {thermal,emi,directPeak,magnetic,electric,steady,rise,area,center,transient,pair,changes,volume,cloud,slice,heat,both};
  }
  async function run() {
    await wait(()=>rendered,'电路工作台启动');
    if (mode==='pcb-schematic') {
      await click('canvas-fit');
      await shot('eka-schematic',test('schematic-canvas'));
    }
    await click('mode-btn-pcb');
    const data=mode==='pcb-overlay'?await boardOverlay():mode==='pcb-board3d'?await board3d():mode==='pcb-thermal3d'?await thermal3d():
      mode==='pcb-schematic'?await schematic():mode==='pcb-driven'?await driven():mode==='pcb-hot'?await hot():mode==='pcb-history'?await history():mode.startsWith('pcb-lab-')?await lab(mode.slice(8)):mode==='pcb-eka'?await demo():mode==='pcb-compare'?await compare():await maps();
    await idle();
    return {data,progress,results,shots};
  }
  run().catch(error=>({error:String(error),stack:error.stack}))
    .then(body=>fetch('/result',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)}))
    .finally(()=>{if(rendered)post(rendered);});
})();
