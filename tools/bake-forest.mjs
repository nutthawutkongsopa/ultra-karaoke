// The forest's layers from the page that paints them: node bake.mjs <moonlit-forest.html> <out dir>
import {spawn} from 'child_process'; import fs from 'fs'; import path from 'path';
const [,,page,out]=process.argv; let s=fs.readFileSync(page,'utf8');
const once=(a,b)=>{if(s.split(a).length!==2)throw Error('not once: '+a);s=s.replace(a,()=>b)};
// the meadow twice: with the pond, and with a hole where the pond is
once('const meadow = layer((g) => {','const meadowSeed = seed; const paintMeadow = (hole) => layer((g) => {');
once("g.lineWidth = 3; g.strokeStyle = 'rgb(214 160 232 / .35)';","if (hole) { g.globalCompositeOperation = 'destination-out'; g.fillStyle = '#000'; shore(g); g.fill(); g.globalCompositeOperation = 'source-over'; }\n g.lineWidth = 3; g.strokeStyle = 'rgb(214 160 232 / .35)';");
once('  // big trees that frame the clearing','  const meadow = paintMeadow(false); seed = meadowSeed; const holed = paintMeadow(true);\n  // big trees that frame the clearing');
once('  let last = 0;\n',`  window.__bake = { sky, clouds, far, meadow, holed, front, moon };\n  let last = 0;\n`);
s=s.replace('<script>','<script>window.wallpaperRegisterAudioListener=()=>{};');
const tmp='/var/tmp/uk-bake'; fs.mkdirSync(tmp,{recursive:true}); fs.writeFileSync(tmp+'/p.html',s); fs.mkdirSync(out,{recursive:true});
const c=spawn('google-chrome',['--headless=new','--remote-debugging-port=47998','--password-store=basic','--user-data-dir='+tmp+'/prof','file://'+tmp+'/p.html'],{stdio:'ignore'});
const z=ms=>new Promise(r=>setTimeout(r,ms)); let t; for(let i=0;i<60&&!t;i++){await z(200);try{t=(await(await fetch('http://127.0.0.1:47998/json')).json()).find(x=>x.type=='page')}catch{}}
const w=new WebSocket(t.webSocketDebuggerUrl); await new Promise(r=>w.onopen=r); let id=0;const p={};w.onmessage=e=>{const m=JSON.parse(e.data);p[m.id]?.(m.result)};
const call=(m,a={})=>new Promise(r=>{p[++id]=r;w.send(JSON.stringify({id,method:m,params:a}))});
await call('Emulation.setDeviceMetricsOverride',{width:1920,height:1080,deviceScaleFactor:1,mobile:false}); await call('Page.navigate',{url:'file://'+tmp+'/p.html'});
const ev=async x=>{const r=await call('Runtime.evaluate',{expression:x,returnByValue:true,awaitPromise:true});if(r.exceptionDetails)throw Error(JSON.stringify(r.exceptionDetails));return r.result.value};
for(let i=0;i<80;i++){if(await ev('!!window.__bake'))break;await z(250)}
// where each layer has anything
const boxes=await ev(`Object.fromEntries(Object.entries(__bake).map(([k,c])=>{const d=c.getContext('2d').getImageData(0,0,1920,1080).data;let a=1920,b=1080,e=0,f=0;for(let y=0;y<1080;y++)for(let x=0;x<1920;x++)if(d[(y*1920+x)*4+3]>2){a=Math.min(a,x);b=Math.min(b,y);e=Math.max(e,x+1);f=Math.max(f,y+1)}return[k,[a,b,e-a,f-b]]}))`);
boxes.water=[570,730,980,216];
for(const [k,[x,y,ww,h]] of Object.entries(boxes)){ if(k==='meadow')continue;
 const q=k==='sky'?.9:.86, u=await ev(`(()=>{const c=document.createElement('canvas');c.width=${ww};c.height=${h};c.getContext('2d').drawImage(__bake['${k==='water'?'meadow':k}'],-${x},-${y});return c.toDataURL('image/webp',${q})})()`);
 const b=Buffer.from(u.split(',')[1],'base64'); fs.writeFileSync(path.join(out,(k==='holed'?'meadow':k)+'.webp'),b); console.log(k,x,y,ww,h,b.length)}
// the logo alone
await ev(`document.getElementById('c').style.display='none';document.body.style.background='transparent';1`); await call('Emulation.setDefaultBackgroundColorOverride',{color:{r:0,g:0,b:0,a:0}}); await z(300);
const r=await call('Page.captureScreenshot',{format:'webp',quality:92,clip:{x:20,y:20,width:400,height:120,scale:1}}); fs.writeFileSync(path.join(out,'logo.webp'),Buffer.from(r.data,'base64')); console.log('logo 20 20 400 120',r.data.length*.75|0);
c.kill(); await z(500); fs.rmSync(tmp,{recursive:true,force:true}); process.exit();
