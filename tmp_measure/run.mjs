import http from 'node:http'; import crypto from 'node:crypto'; import {spawn,execFileSync} from 'node:child_process'; import path from 'node:path';
const [,, baseExe, headExe]=process.argv; const MB=1<<20,N=90,SZ=2*MB;
const bodies=Array.from({length:N},()=>crypto.randomBytes(SZ));
const page=`<!doctype html><meta charset=utf-8><title>t</title><body><canvas id=c width=1280 height=720></canvas><script>
fetch('/ready?t='+performance.now());
async function go(){for(let i=0;i<${N};i++){await new Promise(r=>{const x=new XMLHttpRequest();x.open('GET','/a/'+i);x.responseType='arraybuffer';x.onload=()=>{window.last=x.response.byteLength;r()};x.send()})}
fetch('/done')} go()</script>`;
let on={}; const srv=http.createServer((q,s)=>{const m=/^\/a\/(\d+)/.exec(q.url);
 if(m){s.writeHead(200,{'content-type':'application/octet-stream','cache-control':'no-store','content-length':SZ});return s.end(bodies[+m[1]])}
 if(q.url.startsWith('/ready')){on.ready?.();s.end('ok');return} if(q.url==='/done'){on.done?.();s.end('ok');return}
 if(q.url==='/'){on.first?.()} s.writeHead(200,{'content-type':'text/html'});s.end(page)}).listen(8099,'127.0.0.1');
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
const wait=(k,ms)=>new Promise((r,j)=>{const t=setTimeout(()=>j(new Error('timeout '+k)),ms);on[k]=()=>{clearTimeout(t);r(performance.now())}});
function mem(pid){return execFileSync('pwsh',['-NoProfile','-File','tmp_measure/mem.ps1','-AppPid',String(pid)],{encoding:'utf8'}).trim()}
async function one(name,exe,extra,i){
 const lad=path.join(process.env.RUNNER_TEMP,'lad-'+name); on={};
 const f=wait('first',40000),rd=wait('ready',45000),d=wait('done',70000); f.catch(()=>{});rd.catch(()=>{});d.catch(()=>{});
 const t0=performance.now();
 const p=spawn(exe,['--game=http://127.0.0.1:8099/','--no-boost'],{env:{...process.env,LOCALAPPDATA:lad,PLAY_COCKPIT_EXTRA_ARGS:extra},stdio:'ignore'});
 try{const a=await f,b=await rd,c=await d; await sleep(7000);
  console.log(`RESULT ${name} #${i} request ${(a-t0).toFixed(0)}ms script ${(b-t0).toFixed(0)}ms load ${(c-b).toFixed(0)}ms | ${mem(p.pid)}`);
 }catch(e){console.log(`RESULT ${name} #${i} FAILED ${e.message}`)}
 try{execFileSync('taskkill',['/PID',String(p.pid),'/T','/F'],{stdio:'ignore'})}catch{} await sleep(2500);
}
const V=[['base',baseExe,''],['head',headExe,''],['headnav',headExe,'--enable-features=msWebView2CancelInitialNavigation']];
for(let i=0;i<4;i++)for(const [n,e,x] of V)await one(n,path.resolve(e),x,i);
{const p=spawn(path.resolve(headExe),['--game=http://127.0.0.1:8099/'],{env:{...process.env,LOCALAPPDATA:path.join(process.env.RUNNER_TEMP,'lad-mon')},stdio:'ignore'}); await sleep(12000);
try{console.log(execFileSync('pwsh',['-NoProfile','-File','tools/bench_monitor.ps1','-AppPid',String(p.pid),'-IntervalSec','25','-DurationMin','1','-Out',path.join(process.env.RUNNER_TEMP,'m.csv')],{encoding:'utf8'}).split(/\r?\n/).map(l=>'MONITOR '+l).join('\n'))}catch(e){console.log('MONITOR FAILED',e.message,e.stdout,e.stderr)}}
process.exit(0);
