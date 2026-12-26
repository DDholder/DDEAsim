// 离线编译经过核对的 KiCad WRL。浏览器不解释项目中的外部路径或脚本。
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { Box3, BufferGeometry, CylinderGeometry, DoubleSide, Float32BufferAttribute, Group,
  Mesh, MeshStandardMaterial, Scene, Uint8BufferAttribute, Vector3 } from 'three';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
import { VRMLLoader } from 'three/addons/loaders/VRMLLoader.js';
import { GLTFExporter } from 'three/addons/exporters/GLTFExporter.js';
import { mergeVertices } from 'three/addons/utils/BufferGeometryUtils.js';

const source = fileURLToPath(new URL('../../../../tests/pcb/models3d/', import.meta.url));
const target = fileURLToPath(new URL('../src/ekaModels.glb', import.meta.url));
const library = new Scene();
const reader = new VRMLLoader();
const material = new MeshStandardMaterial({vertexColors:true, side:DoubleSide, roughness:0.55, metalness:0.15});

// GLTFExporter 在浏览器通过 FileReader 访问 Blob。离线编译只需二进制读取。
globalThis.FileReader ??= class {
  readAsArrayBuffer(blob) {
    blob.arrayBuffer().then(data => { this.result = data; this.onloadend(); });
  }
};

function pack(object, key, origin, digest) {
  // VRML 的每个面片可能是独立网格。保留法线分界、顶点颜色及封装原点。
  object.updateMatrixWorld(true);
  const positions=[], normals=[], colors=[];
  object.traverse(child=>{
    if (!child.isMesh) return;
    const g = child.geometry.index ? child.geometry.toNonIndexed() : child.geometry.clone();
    g.applyMatrix4(child.matrixWorld);
    if (!g.attributes.normal) g.computeVertexNormals();
    const color = child.material.color.toArray().map(n=>Math.round(Math.min(1,Math.max(n,0))*255));
    const p=g.attributes.position, n=g.attributes.normal;
    const a=new Vector3(), b=new Vector3(), normal=new Vector3(), v=new Vector3();
    for(let i=0;i<p.count;i+=3) {
      a.fromBufferAttribute(p,i);
      b.fromBufferAttribute(p,i+1).sub(a);
      normal.fromBufferAttribute(p,i+2).sub(a).cross(b).negate();
      if (normal.lengthSq()<1e-16) continue;
      normal.normalize();
      for(let j=i;j<i+3;j++) {
        positions.push(p.getX(j),p.getY(j),p.getZ(j));
        v.fromBufferAttribute(n,j);
        if(v.lengthSq()<1e-16) v.copy(normal);
        v.normalize();
        normals.push(v.x,v.y,v.z);
        colors.push(...color);
      }
    }
  });
  if (!positions.length || positions.length%9 || !positions.every(Number.isFinite) || !normals.every(Number.isFinite))
    throw Error('模型没有可用三角面 '+key);
  const g = new BufferGeometry();
  g.setAttribute('position',new Float32BufferAttribute(positions,3));
  g.setAttribute('normal',new Float32BufferAttribute(normals,3));
  g.setAttribute('color',new Uint8BufferAttribute(colors,3,true));
  const mesh = new Mesh(mergeVertices(g,1e-5),material);
  const box=new Box3().setFromObject(mesh);
  if (box.max.z<=0 || box.min.z < -10 || box.max.z>30) throw Error('模型比例有误 '+key);
  mesh.name='M'+library.children.length;
  mesh.userData={key,origin,digest,triangles:positions.length/9};
  // glTF 文件使用米和 Y 向上。网格局部坐标按封装保留毫米和 Z 向上。
  mesh.scale.setScalar(0.001);
  mesh.rotation.x=-Math.PI/2;
  library.add(mesh);
}

for (const name of readdirSync(source,{recursive:true}).map(p=>p.replaceAll('\\','/')).sort()) {
  if (!name.endsWith('.wrl')) continue;
  const raw=readFileSync(join(source,name));
  const text=raw.toString('utf8');
  if (!text.startsWith('#VRML V2.0') || /\b(?:Inline|ImageTexture|Script|EXTERNPROTO)\b/.test(text))
    throw Error('模型格式不支持或含外部引用 '+name);
  const root=reader.parse(text,'');
  root.scale.setScalar(2.54);
  pack(root,name,name.startsWith('Crystal.')?'STEP 转换':'KiCad WRL',createHash('sha256').update(raw).digest('hex'));
}

function part(group,g,x,y,z,color) {
  const mesh=new Mesh(g,new MeshStandardMaterial({color}));
  mesh.position.set(x,y,z);group.add(mesh);
  return mesh;
}
function block(group,x,y,z,w,d,h,color,radius=0.035) {
  return part(group,new RoundedBoxGeometry(w,d,h,2,radius),x,y,z,color);
}
// AON6144 与 AONS66406 采用 DFN5x6-8L，原板未设置模型。焊脚对齐板上 1.27 mm 间距。
const mosfet=new Group();
block(mosfet,0,0,0.52,5.55,5.2,0.86,0x24272e,0.12);
block(mosfet,0.65,0,0.083,4.33,3.72,0.16,0xb7bfc4);
for (const x of [-2.65,2.65]) for (const y of [-1.905,-0.635,0.635,1.905])
  block(mosfet,x,y,0.11,0.72,0.46,0.22,0xceced0);
part(mosfet,new CylinderGeometry(0.19,0.19,0.012,20),-2.12,1.91,0.952,0xa9afb1).rotation.x=Math.PI/2;
pack(mosfet,'DFN5x6-8L','尺寸建模');

// 两个独立 3517 弹簧夹与 5 × 20 mm 管，四个引脚跨距按 F1 焊盘实测的设计坐标。
const fuse = new Group();
for (const cx of [3.38,19.73]) {
  for (const dx of [-3.38,3.38]) block(fuse,cx+dx,0,-1.55,0.4,1.24,3.9,0xbbbfc6);
  block(fuse,cx,0,0.36,7.16,3.44,0.36,0xb6bec7);
  for(const side of [-1,1]) {
    // 用弧形弹片包住管帽。沿 X 轴布置，顶部保留装配开口。
    const path=[[1.56,0.35],[1.68,1.84],[2.44,2.92],[2.8,3.98],[2.56,5.03],[2.04,5.83],[2.75,6.52]];
    for (let i=1;i<path.length;i++) {
      const [y0,z0]=path[i-1], [y1,z1]=path[i];
      block(fuse,cx,side*(y0+y1)/2,(z0+z1)/2,4.3,Math.hypot(y1-y0,z1-z0)+0.13,0.32,0xd5d8dc)
        .rotation.x=side*Math.atan2(z1-z0,y1-y0);
    }
  }
}
for (const [x,len,r,color] of [[11.555,10.4,2.36,0xdde6e8],[3.955,4.8,2.5,0xbfc8cf],[19.155,4.8,2.5,0xbfc8cf]])
  part(fuse,new CylinderGeometry(r,r,len,44),x,0,3.98,color).rotation.z=Math.PI/2;
if (!library.children.some(c=>c.userData.key.startsWith('Fuse.')))
  pack(fuse,'Keystone-3517','尺寸建模');

const bytes=Buffer.from(await new GLTFExporter().parseAsync(library,{binary:true}));
if(process.argv.includes('--check')) {
  if (!readFileSync(target).equals(bytes)) throw Error('三维模型包过期，请重新生成');
} else writeFileSync(target,bytes);
console.log('已核对 '+library.children.length+' 种模型及 '+library.children.reduce((s,m)=>s+m.userData.triangles,0)+' 个三角面，'+bytes.length+' B。');
