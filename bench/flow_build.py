"""Compile a local 26.3 measurement driver with the candidate receiver budget."""
import os,sys,subprocess,shutil
from pathlib import Path
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
bench=Path(__file__).parent
work=lab/'linked'/sys.argv[1]
work.mkdir(parents=True)
src=work/'src'
shutil.copytree(Path.cwd()/'crates/horizon-bots/src',src)
if '--stock' not in sys.argv:
    far=src/'far.rs'
    text=far.read_text()
    controls=Path(sys.argv[2]) if len(sys.argv)>2 else bench/'flow.rs'
    shutil.copyfile(controls,src/'flow.rs')
    text=text.replace('struct State {','struct State {\n    pacing:crate::flow::Window,\n    slots:Vec<usize>,')
    text=text.replace('s.waiting.len() < s.in_flight && s.tokens','s.waiting.len() < s.pacing.limit(s.in_flight) && s.tokens')
    text=text.replace('s.latency_us.push(sent.elapsed().as_micros() as u64);','''s.latency_us.push(sent.elapsed().as_micros() as u64);
        let (max,in_use)=(s.in_flight,s.waiting.len()+1);
        if status==0{s.pacing.received(sent,Instant::now(),max,in_use);}
        let limit=s.pacing.limit(max);
        s.slots.push(limit);''')
    text=text.replace('"served": s.served,','''"served": s.served,
            "slots":s.slots.chunks(100).map(|w|w.iter().sum::<usize>()as f64/w.len()as f64).collect::<Vec<_>>(),''')
    assert 'pacing.received' in text and text.count('pacing.limit(')==2
    far.write_text(text)
    main=src/'main.rs'
    main.write_text(main.read_text().replace('mod far;','mod far;\nmod flow;'))
deps=lab/'target/fast/deps'
args=['rustc','--edition=2024','--crate-name','horizon_bots','-C','opt-level=2','-C','debuginfo=0','-C','codegen-units=8',
      '-Zthreads=2','-L','dependency='+str(deps)]
for name,hash in [('horizon_protocol','1b7173f1cb5b2336'),('serde_json','b02ee3401a04ff0c')]:
    args+=['--extern',name+'='+str(deps/f'lib{name}-{hash}.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
args+=['-o',str(work/'horizon-bots.exe'),str(src/'main.rs')]
subprocess.run(args,check=True,env=dict(os.environ,CARGO_PKG_VERSION='0.1.0',RUSTC_BOOTSTRAP='1'))
