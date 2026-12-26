import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { Triangle, Vector3, type BufferGeometry } from 'three';
import { describe, expect, it, vi } from 'vitest';
import { artwork, coordinates, modelKey, modelsFor, sourceFor, substrate } from '../src/boardGeometry3d.js';
import type { Board, Hole, Point } from '../src/model.js';

// 刻意让板框原点、尺寸、厚度均不取默认值。以下试件尺寸以 mm 给出。
const p = (x:number, y:number):Point => [(17+x)/1000, (y-6)/1000];
const rect = (x:number,y:number,w:number,h:number) => [p(x,y),p(x+w,y),p(x+w,y+h),p(x,y+h)];
const board:Board = {
  version:'20241229', sha256:'b'.repeat(64), thicknessM:0.00225, footprints:0, zones:0,
  layers:['F.Cu','In1.Cu','In2.Cu','B.Cu'].map(name=>({name, zM:null, thicknessM:35e-6})),
  outline:[rect(0,0,20,12)], holes:[], copper:[], diagnostics:[], ties:[],
};
const drill = (id:string,x:number,y:number,d:number,layers:Hole['layers']=[0,3],plated=true):Hole =>
  ({id,center:p(x,y),diameterM:d/1000,layers,plated,net:plated?'GND':''});

// 依据实际绘制的三角形检查覆盖、面积与方向，不依赖顶点或三角形的排列顺序。
function triangles(g:BufferGeometry, start=0, count=g.index?.count ?? g.attributes.position.count) {
  const vertex = (i:number)=>new Vector3().fromBufferAttribute(g.attributes.position,g.index?.getX(i) ?? i);
  const out:Triangle[]=[];
  for(let i=start;i<start+count;i+=3) out.push(new Triangle(vertex(i),vertex(i+1),vertex(i+2)));
  return out;
}
const area = (mesh:Triangle[]) => mesh.reduce((sum,t)=>sum+t.getArea(),0);
const covers = (mesh:Triangle[],x:number,y:number) => mesh.some(t=>t.containsPoint(new Vector3(x-10,6-y,0)));
const sides = (body:BufferGeometry) => body.groups.flatMap(g=>triangles(body,g.start,g.count));

describe('三维基板',()=>{
  it('米到毫米的坐标变换以板心为原点，Y 轴反向，拾取可逆',()=>{
    const {width,height,ox,oy,depth,toWorld,toBoard}=coordinates(board);
    expect(width).toBeCloseTo(20,12);
    expect([height,ox,oy,depth]).toEqual([12,27,0,2.25]);
    expect(toWorld(p(0,0)).toArray()).toEqual([-10,6]);
    expect(toWorld(p(20,12)).toArray()).toEqual([10,-6]);
    const sample=p(3.625,9.75);
    const world=toWorld(sample);
    expect(world.x).toBeCloseTo(-6.375);
    expect(world.y).toBeCloseTo(-3.75);
    toBoard(world.x,world.y).forEach((value,i)=>expect(value).toBeCloseTo(sample[i],12));
    expect(coordinates({...board,thicknessM:null}).depth).toBe(1.6);
    expect(coordinates({...board,thicknessM:0}).depth).toBe(1.6);
  });

  it('嵌套板框保留孔中岛和分离的板块，忽略切口内的钻孔',()=>{
    const outer=rect(0,0,20,12);
    const cut=rect(4,2,8,8);
    const island=rect(7,3,2,2);
    const other=rect(24,0,2,3);
    const {face,body,cuts}=substrate({
      ...board,outline:[cut,other.reverse(),island,outer.reverse()],
      holes:[drill('落在切口',5,6,1)],
    });
    const mesh=triangles(face);
    expect(cuts).toBe(0);
    expect(area(mesh)).toBeCloseTo(240-64+4+6,5);
    // 整体宽度变为 26 mm，与上方单板的中心相差 3 mm。
    const hit=(x:number,y:number)=>mesh.some(t=>t.containsPoint(new Vector3(x-13,6-y,0)));
    expect(hit(3,5)).toBe(true);
    expect(hit(5,6)).toBe(false);
    expect(hit(8,4)).toBe(true);
    expect(hit(22,2)).toBe(false);
    expect(hit(25,1)).toBe(true);
    expect(area(sides(body))).toBeCloseTo((64+32+8+10)*2.25,5);
  });

  it('镀孔和非镀通孔各扣一次，盲埋孔、零直径和板外钻孔不贯穿',()=>{
    const holes=[
      drill('通孔',15,8,2),drill('重合',15,8,2),drill('安装孔',5,4,1,[0,3],false),
      drill('盲孔',9,5,1,[0,1]),drill('埋孔',10,2,1,[1,2]),drill('背面盲孔',11,9,1,[2,3]),
      drill('无效孔',19,4,0),drill('板外',23,2,1),
    ];
    const {face,body,cuts}=substrate({...board,holes});
    const mesh=triangles(face);
    expect(cuts).toBe(2);
    expect(covers(mesh,15,8)).toBe(false);
    expect(covers(mesh,15.95,8)).toBe(false);
    expect(covers(mesh,16.05,8)).toBe(true);
    expect(covers(mesh,5,4)).toBe(false);
    for(const [x,y] of [[9,5],[10,2],[11,9],[19,4]]) expect(covers(mesh,x,y)).toBe(true);
    // 两个钻孔的圆弧各离散为正二十边形。按独立的周长和面积公式验算孔壁与扣除量。
    expect(area(mesh)).toBeCloseTo(240-10*Math.sin(Math.PI/10)*(1+0.5**2),4);
    expect(area(sides(body))).toBeCloseTo((64+40*Math.sin(Math.PI/20)*(1+0.5))*2.25,4);
  });

  it('侧壁覆盖板厚且不重复绘制上下表面，外框与内孔共用同一套板面 UV',()=>{
    const {face,body}=substrate({...board,holes:[drill('偏心孔',3,7,1)]});
    expect(body.groups.length).toBeGreaterThan(0);
    expect(body.groups.every(g=>g.materialIndex===0)).toBe(true);
    for(const triangle of sides(body)) {
      const z=[triangle.a.z,triangle.b.z,triangle.c.z];
      expect(Math.min(...z)).toBeCloseTo(-2.25);
      expect(Math.max(...z)).toBeCloseTo(0);
      expect(triangle.getNormal(new Vector3()).z).toBeCloseTo(0);
    }
    const {position,uv}=face.attributes;
    expect(uv.count).toBe(position.count);
    for(let i=0;i<position.count;i++) {
      expect(position.getZ(i)).toBe(0);
      expect(uv.getX(i)).toBeCloseTo((position.getX(i)+10)/20,6);
      expect(uv.getY(i)).toBeCloseTo((position.getY(i)+6)/12,6);
    }
  });

  it('缺少有效板框时明确报错，不按铜箔范围猜测板体',()=>{
    expect(()=>substrate({...board,outline:[]})).toThrow(/板框/);
    expect(()=>substrate({...board,outline:[[p(0,0),p(1,1)]]})).toThrow(/板框/);
  });
});

const raw=readFileSync(new URL('../../../../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb',import.meta.url));
const eka:Board={
  ...board,sha256:createHash('sha256').update(raw).digest('hex'),footprints:119,
  outline:[[[0.104,0.05],[0.18,0.05],[0.18,0.12425],[0.104,0.12425]]],
};

describe('EKA 实际装配与离线模型库',()=>{
  it('只认原始板文件的完整摘要，尺寸、封装数和版本相同也不能套用到另一块板',()=>{
    const changed=eka.sha256.slice(0,-1)+(eka.sha256.endsWith('0')?'1':'0');
    expect(modelsFor({...eka,sha256:changed})).toEqual([]);
    expect(modelsFor({...eka,sha256:''})).toEqual([]);
    expect(modelsFor(eka)).toHaveLength(105);
  });

  it('前后丝印分层，背面位号镜像，关掉标签或换板后不会残留 EKA 位号',()=>{
    const ctx={
      fillText:vi.fn(),scale:vi.fn(),stroke:vi.fn(),translate:vi.fn(),fillRect:vi.fn(),
      rotate:vi.fn(),save:vi.fn(),restore:vi.fn(),beginPath:vi.fn(),moveTo:vi.fn(),
      lineTo:vi.fn(),arc:vi.fn(),closePath:vi.fn(),fill:vi.fn(),
    };
    vi.stubGlobal('document',{createElement:()=>({getContext:()=>ctx})});
    try {
      artwork(eka,true,true);
      expect(ctx.fillText.mock.calls.map(([name])=>name).sort()).toEqual(['C102','C202','R24']);
      expect(ctx.scale.mock.calls.filter(([x,y])=>x===-1&&y===1)).toHaveLength(3);
      ctx.fillText.mockClear();
      artwork(eka,false,true);
      const front=ctx.fillText.mock.calls.map(([name])=>name);
      expect(front).toContain('J4');
      expect(front).not.toContain('C102');
      ctx.fillText.mockClear();
      ctx.stroke.mockClear();
      artwork(eka,false,false);
      expect(ctx.fillText).not.toHaveBeenCalled();
      expect(ctx.stroke).toHaveBeenCalled();
      ctx.stroke.mockClear();
      artwork({...eka,sha256:board.sha256},false,true);
      expect(ctx.fillText).not.toHaveBeenCalled();
      expect(ctx.stroke).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('逐件核对原板位号、位置、面向和角度，所有显式模型都满足单位变换前提',()=>{
    const parts=modelsFor(eka);
    const original=raw.toString('utf8').split('\n\t(footprint ').slice(1);
    expect(original).toHaveLength(119);
    const byRef=new Map(parts.map(p=>[p.ref,p]));
    expect(byRef.size).toBe(105);
    let models=0;
    for(const item of original) {
      const ref=item.match(/\(property "Reference" "([^"]+)"/)![1];
      const paths=Array.from(item.matchAll(/\(model "\$\{KICAD[69]_3DMODEL_DIR\}\/([^"]+)"/g),m=>m[1]);
      const part=byRef.get(ref);
      if(!paths.length&&!item.startsWith('"PCM_Package_SON_AKL:Infineon_PG-TDSON-8"')) {
        expect(part).toBeUndefined();
        continue;
      }
      const [,x,y,angle]=item.match(/\n\t\t\(at ([\d.-]+) ([\d.-]+)(?: ([\d.-]+))?\)/)!;
      expect(part,ref).toMatchObject({x:Number(x),y:Number(y),angle:Number(angle??0),back:item.includes('\n\t\t(layer "B.Cu")')});
      expect(part!.models.map(m=>m.path)).toEqual(paths);
      expect(paths.length).toBeLessThanOrEqual(1);
      for(const model of part!.models) {
        expect(model).toMatchObject({offset:[0,0,0],rotate:[0,0,0],scale:[1,1,1]});
        models++;
      }
    }
    expect(models).toBe(101);
    expect(parts.filter(p=>p.back).map(p=>p.ref).sort()).toEqual(['C102','C202','R24']);
    // J4 在顶层旋转 90°，第二脚相对第一脚沿世界 Y 轴正向偏移 5 mm。
    const j4=byRef.get('J4')!;
    const {toWorld}=coordinates(eka);
    const origin=toWorld([j4.x/1000,j4.y/1000]);
    expect(j4.angle).toBe(90);
    expect(origin.x).toBeCloseTo(31.3);
    expect(origin.y+5).toBeCloseTo(11.875);
  });

  it('105 个实例对应 GLB 的 24 个唯一键，原件、转换件和尺寸建模分别溯源',()=>{
    const parts=modelsFor(eka);
    expect(parts.filter(p=>sourceFor(p)==='KiCad WRL')).toHaveLength(99);
    expect(parts.filter(p=>sourceFor(p)==='STEP 转换').map(p=>p.ref)).toEqual(['Y1']);
    expect(parts.filter(p=>sourceFor(p)==='尺寸建模').map(p=>p.ref).sort())
      .toEqual(['F1','Q101','Q102','Q201','Q202']);
    expect(parts.filter(p=>modelKey(p)==='Keystone-3517').map(p=>p.ref)).toEqual(['F1']);
    expect(parts.filter(p=>modelKey(p)==='DFN5x6-8L').map(p=>p.ref).sort()).toEqual(['Q101','Q102','Q201','Q202']);
    const keys=new Set(parts.map(modelKey));
    expect(keys.size).toBe(24);
    const glb=readFileSync(new URL('../src/ekaModels.glb',import.meta.url));
    expect(glb.toString('ascii',0,4)).toBe('glTF');
    expect(glb.toString('ascii',16,20)).toBe('JSON');
    const data=JSON.parse(glb.toString('utf8',20,20+glb.readUInt32LE(12))) as {
      nodes:{mesh?:number;extras:{key:string;origin:string;triangles:number}}[];
    };
    const meshes=data.nodes.filter(n=>n.mesh!==undefined).map(n=>n.extras);
    expect(meshes).toHaveLength(24);
    expect(new Set(meshes.map(m=>m.key))).toEqual(keys);
    for(const part of parts) {
      const model=meshes.find(m=>m.key===modelKey(part))!;
      expect(model.origin).toBe(sourceFor(part));
      expect(model.triangles).toBeGreaterThan(0);
    }
  });
});
