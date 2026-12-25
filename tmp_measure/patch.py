import sys,re
root,kind=sys.argv[1],sys.argv[2]
p=root+'/src/main.rs'; s=open(p,encoding='utf-8',newline='').read()
def before(a,m):
    global s
    assert s.count(a)>=1,a; i=s.index(a); s=s[:i]+f'    bench_log::mark("{m}");\n'+s[i:]
def after(a,m):
    global s
    i=s.index(a)+len(a); s=s[:i]+f'    bench_log::mark("{m}");\n'+s[i:]
before('    let event_loop = EventLoopBuilder::<UserEvent>','x1_loaded')
g='    let gpu_info = upscale::detect_primary_gpu();\n'
before(g,'x2_win_ready'); after(g,'x3_gpu_known')
before('    let mut sessions: Vec<Session> = Vec::new();\n','x4_launcher_made')
s=s.replace('mod test_util;','mod test_util;\n#[cfg(test)]\nmod tmp_bench;',1)
open(p,'w',encoding='utf-8',newline='').write(s)
p=root+'/src/bench_log.rs'; b=open(p,encoding='utf-8',newline='').read()
b=b.replace('pub const LAST_MARK: &str = "s5_first_paint";','pub const LAST_MARK: &str = "s4_dom_ready";'); open(p,'w',encoding='utf-8',newline='').write(b)
sys.stdout.reconfigure(encoding='utf-8')
t=open(sys.path[0]+'/tmp_bench.rs',encoding='utf-8').read()
if kind=='base':
    t=t.replace('/*ICONS*/','').replace('/*IC*/','d').replace('/*MEDIA*/','total_media_mb').replace('/*STAT*/','for g in j { if let Some(p) = g["icon_file"].as_str().filter(|p| !p.is_empty()) { let _ = std::hint::black_box(std::fs::metadata(p).and_then(|m| m.modified())); } }')
else:
    t=t.replace('/*ICONS*/','let ix = config::IconIndex::scan(d);').replace('/*IC*/','&ix').replace('/*MEDIA*/','media_mb_now').replace('/*STAT*/','let _ = j;')
open(root+'/src/tmp_bench.rs','w',encoding='utf-8').write(t)
