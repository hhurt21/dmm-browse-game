import http from 'node:http'; import {spawn,execFileSync} from 'node:child_process'; import path from 'node:path'; import fs from 'node:fs';
const exes={base:process.argv[2],head:process.argv[3]}; const on={};
const srv=http.createServer((q,s)=>{if(q.url.startsWith('/ready'))on.ready?.();else if(q.url==='/')on.first?.();s.writeHead(200,{'content-type':'text/html'});s.end("<!doctype html><title>t</title><canvas width=960 height=640></canvas><script>fetch('/ready')</script>")}).listen(8099,'127.0.0.1');
const sleep=ms=>new Promise(r=>setTimeout(r,ms)); const wait=(k,ms)=>new Promise((r,j)=>{const t=setTimeout(()=>j(new Error('timeout '+k)),ms);on[k]=()=>{clearTimeout(t);r(performance.now())}});
const all={base:[],head:[]};
for(let i=0;i<12;i++)for(const n of (i%2?['head','base']:['base','head'])){
 const lad=path.join(process.env.RUNNER_TEMP,'lad-'+n), out=path.join(process.env.RUNNER_TEMP,`b-${n}.jsonl`); fs.rmSync(out,{force:true});
 const f=wait('first',40000),r=wait('ready',40000); f.catch(()=>{});r.catch(()=>{});
 const t0=performance.now(); const p=spawn(path.resolve(exes[n]),['--game=http://127.0.0.1:8099/','--no-boost','--bench','--bench-out='+out],{env:{...process.env,LOCALAPPDATA:lad},stdio:'ignore'});
 try{const a=await f,b=await r; await sleep(800); let m={}; try{m=JSON.parse(fs.readFileSync(out,'utf8').trim().split('\n').pop()).marks_ms}catch{}
  m.request=Math.round(a-t0); m.ready=Math.round(b-t0); console.log('RUN',n,i,JSON.stringify(m)); if(i>=2)all[n].push(m)}catch(e){console.log('RUN',n,i,'FAILED',e.message)}
 try{execFileSync('taskkill',['/PID',String(p.pid),'/T','/F'],{stdio:'ignore'})}catch{} await sleep(1500);
}
const keys=[...new Set(Object.values(all).flat().flatMap(o=>Object.keys(o)))];
for(const k of keys){const med=n=>{const v=all[n].map(o=>o[k]).filter(x=>x!=null).sort((a,b)=>a-b);return v.length?v[v.length>>1]:'-'};console.log('MEDIAN',k,'base',med('base'),'head',med('head'))}
process.exit(0);
