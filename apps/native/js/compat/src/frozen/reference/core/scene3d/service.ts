// @ts-nocheck: v1 reference source, maintained here
import * as THREE from 'three';
import { world3D,parent3D,depthOrderedLayers } from '../../legacy/core/space-3d';
import { SceneRuntime } from './runtime';
import { compositionScene, layer3DRole,isModelGroup } from './layers';

const runtimes = new WeakMap<object,Map<string,SceneRuntime>>();
const compositionCache=new WeakMap<SceneRuntime,{comp:any;time:number;revision:number;assets:any;references:Map<string,any>}>();
type AssetReference = {id:string;asset:any;scan:number};
type ReferenceScan = {busy:boolean;generation:number;ids:string[];local:string[];byId:Map<string,AssetReference>;records:AssetReference[];size:number};
const referenceScans=new WeakMap<SceneRuntime,ReferenceScan>();
const newReferenceScan=():ReferenceScan=>({busy:false,generation:0,ids:[],local:[],byId:new Map(),records:[],size:0});

function scanReferences(PM:any,comp:any,scan:ReferenceScan):void {
  let count=0,localCount=0,maxLocalCount=0;
  const append=(id:string)=>{
    if(!id)return;
    for(let i=0;i<localCount;i++)if(scan.local[i]===id)return;
    scan.local[localCount++]=id;scan.ids[count++]=id;
  };
  // Collect every source before calling the asset getter. A getter may mutate
  // a later layer; preserve the same snapshot/order as the previous flatMap.
  const layers=comp.layers;
  for(let i=0,length=layers.length;i<length;i++){
    if(!(i in layers))continue; // flatMap snapshots length and skips sparse holes.
    const layer=layers[i];
    localCount=0;
    const node=layer?.d?.data?.object;if(!node)continue;
    append(node.source?.assetId);
    const maps=node.material?.maps;
    // Object.values snapshots keys and rechecks enumerability as getters run.
    // A for..in fast path would miss maps whose later descriptors change.
    if(maps)for(const id of Object.values<string>(maps))append(id);
    maxLocalCount=Math.max(maxLocalCount,localCount);
  }
  scan.ids.length=count;scan.local.length=maxLocalCount;
  if(scan.generation===Number.MAX_SAFE_INTEGER){for(const entry of scan.records)entry.scan=0;scan.generation=0;}
  const generation=++scan.generation;scan.size=0;
  for(let i=0;i<count;i++){
    const id=scan.ids[i]!,asset=PM.assets?.get?.(id);
    let entry=scan.byId.get(id);
    if(!entry){entry={id,asset:undefined,scan:0};scan.byId.set(id,entry);scan.records.push(entry);}
    if(entry.scan!==generation){entry.scan=generation;scan.size++;}
    // Different layers can share an ID. Resolve every occurrence and retain
    // the last result, as Map construction did, rather than skipping getters.
    entry.asset=asset;
  }
}

function releaseReferenceScan(scan:ReferenceScan,complete:boolean):void {
  let count=0;
  for(const entry of scan.records){
    entry.asset=undefined;
    if(complete&&entry.scan===scan.generation)scan.records[count++]=entry;
    else scan.byId.delete(entry.id);
  }
  scan.records.length=count;
  if(!complete){scan.ids.length=0;scan.local.length=0;}
  scan.busy=false;
}

export function compositionRuntime(PM:any,time=PM.time || 0,composition?:any):SceneRuntime {
  let pool=runtimes.get(PM);if(!pool){pool=new Map();runtimes.set(PM,pool);}
  const comp=composition || PM._renderComposition3D || PM.curComp?.() || PM.proj,key=`composition:${comp.id || 'root'}`;
  let runtime=pool.get(key);if(!runtime){runtime=new SceneRuntime();pool.set(key,runtime);}
  const cached=compositionCache.get(runtime),revision=PM._scene3dRevision || 0;
  let scan=referenceScans.get(runtime);
  if(!scan){scan=newReferenceScan();referenceScans.set(runtime,scan);}
  else if(scan.busy)scan=newReferenceScan(); // Reentrant getters need a private snapshot.
  scan.busy=true;let complete=false;
  try {
  scanReferences(PM,comp,scan);
  const assetsChanged=!cached || cached.references.size!==scan.size || scan.records.some(entry=>entry.scan===scan.generation&&cached.references.get(entry.id)!==entry.asset);
  if(assetsChanged || !cached || cached.comp!==comp || cached.time!==time || cached.revision!==revision || cached.assets!==PM.proj.assets){
    const references=new Map<string,any>();
    for(const id of scan.ids)references.set(id,scan.byId.get(id)!.asset);
    const starts=new Map<string,number>(comp.layers.map((l:any)=>[l.id,l.from]));
    runtime.sync(compositionScene(PM,time,comp),(id:string)=>PM.assets?.get?.(id),prop=>prop.v,time,true,id=>time-(starts.get(id) || 0));
    const models=comp.layers.filter((l:any)=>layer3DRole(l)==='object');
    // Use exactly the native layer hierarchy, orientation and anchor matrices.
    // Flattening the evaluated world avoids applying parent transforms twice.
    for(const l of models){const object=runtime.objects.get(l.id);if(!object)continue;
      runtime.scene.add(object);object.matrixAutoUpdate=false;object.matrix.fromArray(world3D(PM,l,time));
      object.matrix.decompose(object.position,object.quaternion,object.scale);object.rotation.order='ZYX';
      object.userData.layerOpacity=PM.worldOpacity?PM.worldOpacity(l,time):1;
      object.userData.layerOccludes=!(l.masks || []).some((mask:any)=>typeof mask.on==='object'?PM.evP(l,mask.on,time,`m.${mask.id}.on`)!==false:mask.on!==false);
    }
    for(const l of comp.layers.filter((l:any)=>layer3DRole(l)==='light' || layer3DRole(l)==='camera')){
      const role=layer3DRole(l),node=role==='light'?runtime.objects.get(l.id):comp.layers.find((c:any)=>layer3DRole(c)==='camera' && PM.active(c,time))===l?runtime.camera:null;
      if(!node || !role)continue;
      node.position.setFromMatrixPosition(new THREE.Matrix4().fromArray(world3D(PM,l,time)));
      const p=l.d.data[role].p,ev=(key:string)=>PM.evP(l,p[key],time,`${role}.${key}`);
      const parent=new THREE.Matrix4().fromArray(parent3D(PM,l,time));
      const target=new THREE.Vector3(ev('targetX'),ev('targetY'),ev('targetZ')).applyMatrix4(parent);
      if(role==='camera'){node.up.set(0,1,0).transformDirection(new THREE.Matrix4().fromArray(world3D(PM,l,time)));node.lookAt(target);node.updateMatrixWorld(true);}
      else if((node as THREE.DirectionalLight).target)(node as THREE.DirectionalLight).target.position.copy(target);
    }
    runtime.scene.updateMatrixWorld(true);
    compositionCache.set(runtime,{comp,time,revision,assets:PM.proj.assets,references});
  }
  runtime.resizeCamera(comp.w,comp.h);
  complete=true;
  return runtime;
  } finally {releaseReferenceScan(scan,complete);}
}
/** 2D layers remain compositing barriers between independent model depth groups. */
export function compositionDepthIds(PM:any,layer:any,time:number):Set<string> {
  // A flattened render pass retains styled group boundaries; plain group
  // headers are organizational and must never split the shared depth buffer.
  const source=(PM._renderComposition3D || PM.curComp?.() || PM.proj).layers;
  const layers=PM._renderComposition3DPass || source.filter((l:any)=>l.type!=='group');
  const index=layers.indexOf(layer),ids=new Set<string>(),solo=source.some((l:any)=>l.solo);
  const visit=(i:number)=>{const l=layers[i];if(!l)return false;if(!PM.active(l,time))return true;
    const role=layer3DRole(l);if(!role)return false;
    if(role==='object' && (!solo || l.solo || (PM.groupAncestors?.(l,layers) || []).some((g:any)=>g.solo)) && (!PM.worldOpacity || PM.worldOpacity(l,time)>.001))ids.add(l.id);
    return true;};
  for(let i=index;i>=0 && visit(i);i--){}
  for(let i=index+1;i<layers.length && visit(i);i++){}
  return ids;
}
/** Real geometry bounds in the group's local world-unit space, not projected pixels. */
export function modelGroupBounds(PM:any,group:any,time:number):any {
  if(!isModelGroup(PM,group))return null;
  const runtime=compositionRuntime(PM,time),box=new THREE.Box3();
  const inverse=new THREE.Matrix4().fromArray(world3D(PM,group,time)).invert();
  for(const child of (PM.curComp?.() || PM.proj).layers){
    if(!(PM.groupAncestors?.(child) || []).some((g:any)=>g.id===group.id) || !PM.active(child,time))continue;
    const object=layer3DRole(child)==='object'?runtime.objects.get(child.id):null;
    if(object)box.union(new THREE.Box3().setFromObject(object).applyMatrix4(inverse));
    else if(layer3DRole(child))box.expandByPoint(new THREE.Vector3().setFromMatrixPosition(new THREE.Matrix4().fromArray(world3D(PM,child,time))).applyMatrix4(inverse));
  }
  if(box.isEmpty())return null;
  return {x0:box.min.x,y0:box.min.y,z0:box.min.z,x1:box.max.x,y1:box.max.y,z1:box.max.z,
    w:box.max.x-box.min.x,h:box.max.y-box.min.y,ax:0,ay:0};
}
/** Transparent models sort in the shared camera's depth, keeping every 2D stack boundary. */
export function compositionOrderedLayers(PM:any,layers:any[],time:number,camera?:THREE.Camera):any[] {
  if(!layers.some(layer3DRole))return depthOrderedLayers(PM,layers,time);
  const world=compositionRuntime(PM,time),result:any[]=[],position=new THREE.Vector3();
  for(let start=0;start<layers.length;){
    const modelBlock=!!layer3DRole(layers[start]);let end=start+1;
    while(end<layers.length && !!layer3DRole(layers[end])===modelBlock)end++;
    const block=layers.slice(start,end);
    if(modelBlock){
      const depth=(l:any)=>{const object=world.objects.get(l.id);return object?object.getWorldPosition(position).applyMatrix4((camera||world.camera).matrixWorldInverse).z:0;};
      block.sort((a,b)=>depth(b)-depth(a));result.push(...block);
    }else result.push(...depthOrderedLayers(PM,block,time));
    start=end;
  }
  return result;
}
