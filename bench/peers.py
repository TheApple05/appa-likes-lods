"""Local comparison for the 26.3 developer driver. Never changes a player's install."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(os.environ.get('APPA_HORIZON',r'C:\Users\Main\.codex\worktrees\appa-lods-263\horizon'))
LAB = Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
sys.path.insert(0, str(ROOT/'tools'))
import perf_bench as bench
import runtime
import lab

bench.VANILLA = lab.GAME = Path(os.environ['APPDATA']) / 'horizon/.local/minecraft/26.3'
bench.WORK = LAB / 'peer-driver'
runtime.CACHE = LAB / 'runtime'
MODS=LAB/'peers'
WORLDS=Path(os.environ.get('APPA_WORLDS',LAB/'peer-runs'))
peers = {'vanilla':[], 'sodium':['sodium'], 'voxy':['sodium','voxy'],
         'voxygen':['sodium','voxy','voxy-worldgen'], 'dh':['sodium','distanthorizons']}

def checked(path, expected, algo='sha512'):
    if hashlib.new(algo,path.read_bytes()).hexdigest() != expected:
        raise RuntimeError(f'wrong {algo} for {path}')
    return path

def observer(jars,dh=True,at_join=False,voxy=False):
    """Build an isolated timing driver. DH's separate depth attachment needs its API observer."""
    import zipfile
    src=ROOT/'mods/horizon/src/bench'
    overlay=bench.WORK/(('voxy-observer' if voxy else 'observer' if dh else 'camera')+('-at-join' if at_join else ''))
    overlay.mkdir(exist_ok=True,parents=True)
    base=src/'java/dev/horizonlab/bench/VanillaBench.java'
    text=base.read_text(encoding='utf-8')
    replacements=[
        ('    private float[] pendingDepth;', '''    private float[] pendingDepth;
    static String requestedDepth() { return bench == null ? null : bench.pendingCapture; }'''),
        ('        bench.event("init");','        BenchDh.register();\n        bench.event("init");'),
        ('        bench.pendingCapture = null;', '        var dhWrite = BenchDh.take(path);\n        bench.pendingCapture = null;'),
        ('                image.writeToFile(path);','                image.writeToFile(path);\n                dhWrite.run();')]
    if voxy:
        assert not dh
        replacements=[(a,b.replace('BenchDh','BenchVoxy')) for a,b in replacements if 'register()' not in b]
    elif not dh: replacements=[]
    if at_join:
        before='                event("playable");'
        after=before+"""
                if (phase != Phase.WORLD || scene != -1 || !script.get("reopen").getAsBoolean()) {
                    throw new IllegalStateException("in-place capture needs a new process at an existing save");
                }
                var initialScene = scenes.get(0);
                var initialPosition = vec(initialScene.getAsJsonArray("from"));
                var arriving = mc.player.position();
                JsonObject start = named(initialScene);
                start.addProperty("x", arriving.x);
                start.addProperty("y", arriving.y);
                start.addProperty("z", arriving.z);
                start.addProperty("yaw", mc.player.getYRot());
                start.addProperty("pitch", mc.player.getXRot());
                event("initial", start);
                if (arriving.distanceToSqr(initialPosition) > 0.0001) {
                    throw new IllegalStateException("initial position differs from the test scene");
                }
                mc.player.connection.sendCommand("weather clear");
                mc.player.connection.sendCommand("gamerule minecraft:advance_time false");
                mc.player.connection.sendCommand("gamerule minecraft:advance_weather false");
                mc.player.connection.sendCommand("time set 6000");
                scene = 0;
                place(mc, initialScene, 0);
                enter(Phase.LOAD, now);
                elapsed = 0;
                """
        replacements.append((before,after))
    replacements.extend([
        ('    private void step(Minecraft mc) {', '''    private void step(Minecraft mc) {
        boolean measuring = script.has("probe") && script.get("probe").getAsBoolean() && phase != Phase.DONE;
        if (measuring) BenchSparse.prepare(out.getParent());'''),
        ('                    pendingCapture = file;\n                }',
         '''                    pendingCapture = file;
                }
                if (measuring && beganScene) BenchSparse.begin(now, pendingCapture != null);'''),
        ('    public static void worldDrawn(Minecraft mc) {', '''    public static void worldDrawn(Minecraft mc) {
        BenchSparse.main(mc);'''),
        ('    public static void present(Minecraft mc) {', '''    public static void present(Minecraft mc) {
        BenchSparse.end();'''),
        ('    private void finish(Minecraft mc) {', '''    private void finish(Minecraft mc) {
        BenchSparse.close();''')])
    for before,after in replacements:
        assert text.count(before)==1,before
        text=text.replace(before,after)
    path=overlay/base.name
    path.write_text(text,encoding='utf-8')
    sources=[str(p) for p in (src/'java').rglob('*.java') if p!=base]
    sources.append(str(Path(__file__).with_name('BenchSparse.java')))
    if voxy:
        sources.extend(str(Path(__file__).with_name(n+'.java')) for n in ('BenchVoxy','VoxyCaptureMixin'))
    classes=overlay/str(time.time_ns())
    classes.mkdir()
    subprocess.run([Path(os.environ["JAVA_HOME"])/"bin/javac","--release","25","-proc:none","-encoding","UTF-8",
                    "-d",classes,"-classpath",os.pathsep.join(map(str,jars)),*sources,path,
                    *([Path(__file__).with_name('BenchDh.java')] if dh else [])],check=True)
    driver=overlay/'horizon-bench.jar'
    with zipfile.ZipFile(driver,'w',compression=zipfile.ZIP_DEFLATED) as z:
        for folder in (classes,src/'resources'):
            for file in folder.rglob('*'):
                if not file.is_file():continue
                name=file.relative_to(folder).as_posix()
                if voxy and name=='horizon_bench.mixins.json':
                    config=json.loads(file.read_text())
                    config['client'].append('VoxyCaptureMixin')
                    z.writestr(name,json.dumps(config))
                else:z.write(file,name)
    return driver

def main():
    p=argparse.ArgumentParser()
    p.add_argument('kind',choices=peers)
    p.add_argument('name')
    p.add_argument('--compile', action='store_true')
    p.add_argument('--compile-only',action='store_true')
    p.add_argument('--voxy-depth',action='store_true',help='Capture Voxy native depth in a separate benchmark driver')
    p.add_argument('--seed',type=int,default=1234)
    p.add_argument('--near',type=int,default=12)
    p.add_argument('--fps-limit',type=int,choices=range(10,261,10),metavar='FPS')
    p.add_argument('--width',type=int,default=2560)
    p.add_argument('--height',type=int,default=1440)
    p.add_argument('--settle',type=float,default=12)
    p.add_argument('--seconds',type=float,default=6)
    p.add_argument('--timeout',type=int,default=180)
    p.add_argument('--threads',type=int,default=0)
    p.add_argument('--heap',default='8G')
    p.add_argument('--config',type=Path)
    p.add_argument('--copy',type=Path)
    p.add_argument('--cache',type=Path,help='Completed peer world whose derived data alone is used for a warm trial')
    p.add_argument('--reopen',action='store_true')
    p.add_argument('--scenes',type=Path)
    p.add_argument('--import-current',action='store_true')
    p.add_argument('--depth',action='store_true')
    p.add_argument('--probe',action='store_true',help='record a low-overhead depth grid from first control')
    p.add_argument('--dh-depth',action='store_true')
    p.add_argument('--at-join',action='store_true',help='Capture the first controllable frame of a fixture saved at the first camera')
    p.add_argument('--captures',type=str,default='1,5,10')
    args=p.parse_args()
    assert lab.VERSION=='26.3' and Path(args.name).name==args.name and args.name not in ('.','..')
    manifest=bench.vanilla_manifest()
    jars=bench.vanilla_classpath(manifest)
    checked(jars[0],json.loads((ROOT/'research-lock.json').read_text())['minecraft']['client_sha1'],'sha1')
    fabric=runtime.fabric_libraries()
    if args.probe and not (args.at_join and (args.voxy_depth or args.dh_depth or args.kind=='vanilla')):
        p.error('--probe needs --at-join and the native depth observer for a peer')
    if args.voxy_depth:
        assert args.kind in ('voxy','voxygen') and not args.dh_depth
        args.depth=True
        lock=json.loads((MODS/'lock.json').read_text())
        peerjars=[checked(MODS/lock[k]['file'],lock[k]['sha512']) for k in ('sodium','voxy')]
        suffix='-at-join' if args.at_join else ''
        driver=observer(jars+fabric+peerjars,False,args.at_join,True) if args.compile or args.compile_only else bench.WORK/('voxy-observer'+suffix)/'horizon-bench.jar'
    elif args.dh_depth:
        assert args.kind=='dh'
        args.depth=True
        entry=json.loads((MODS/'lock.json').read_text())['distanthorizons']
        jar=checked(MODS/entry["file"],entry["sha512"])
        suffix='-at-join' if args.at_join else ''
        driver=observer(jars+fabric+[jar],True,args.at_join) if args.compile or args.compile_only else bench.WORK/('observer'+suffix)/'horizon-bench.jar'
    elif args.at_join:
        driver=observer(jars+fabric,False,True) if args.compile or args.compile_only else bench.WORK/'camera-at-join/horizon-bench.jar'
    elif args.compile or args.compile_only:
        driver=bench.build_bench_mod(jars+fabric)
        print('built',driver, flush=True)
    else:
        driver=bench.WORK/'mod/horizon-bench.jar'
    if args.compile_only: return
    if args.at_join and not args.copy:
        raise ValueError('--at-join requires a fresh copy saved at the first scene')
    game=WORLDS/args.name
    if args.reopen:
        assert (game/'saves/PerfBench/level.dat').exists()
    else:
        game.mkdir(parents=True,exist_ok=False)
    suffix=str(time.time_ns())
    log=game/(suffix+'.log')
    # Clouds mask land in high-altitude motion and make coverage estimates unreliable.
    bench.OPTIONS['renderClouds']='"false"'
    bench.OPTIONS['fovEffectScale']='0.0'
    if args.fps_limit is not None:bench.OPTIONS['maxFps']=str(args.fps_limit)
    options=bench.write_options(game,args.near)
    mods=game/'mods'
    mods.mkdir(exist_ok=True)
    lock=json.loads((MODS/'lock.json').read_text())
    paths=[driver]
    for slug in ['fabric-api']+peers[args.kind]:
        entry=lock[slug]
        paths.append(checked(MODS/entry['file'],entry['sha512']))
    if not {f.name for f in mods.glob('*.jar')}.issubset({f.name for f in paths}):
        raise RuntimeError('unexpected jars in game directory')
    for file in paths: shutil.copyfile(file,mods/file.name)
    if args.config:
        shutil.copytree(args.config,game/'config',dirs_exist_ok=True)
    if args.copy:
        shutil.copytree(args.copy,game/'saves/PerfBench',ignore=shutil.ignore_patterns('session.lock'))
    if args.cache:
        assert args.copy and not args.reopen and not args.import_current
        dest=game/'saves/PerfBench'
        if args.kind=='dh':
            for dim in ['overworld','the_nether','the_end']:
                relative=Path('dimensions/minecraft')/dim/'data/DistantHorizons.sqlite'
                db=args.cache/relative
                if Path(str(db)+'-wal').exists(): raise RuntimeError('source DB is still open')
                if db.exists():
                    (dest/relative).parent.mkdir(parents=True,exist_ok=True)
                    assert not (dest/relative).exists()
                    shutil.copyfile(db,dest/relative)
        elif args.kind.startswith('vox'):
            shutil.copytree(args.cache/'voxy',dest/'voxy')
        else: raise ValueError('no cache expected on full-detail reference')
    natives=bench.WORK/'natives'
    bench.extract_natives(jars,natives)
    events=game/(suffix+'.events.jsonl')
    script=game/(suffix+'.script.json')
    scenes=json.loads(args.scenes.read_text()) if args.scenes else [
        dict(name='summit',**{'from':[560,280,860]},to=[752,280,860],pitch=12)]
    captures=[float(x) for x in args.captures.split(',') if x]
    script.write_text(json.dumps(dict(world='PerfBench',seed=args.seed,scenes=scenes,settle=args.settle,
          seconds=args.seconds,timeout=args.timeout,lod=True,reopen=args.reopen or bool(args.copy),captures=captures,
          captureSettled=bool(captures),depth=args.depth,probe=args.probe,onJoin=['voxy import current'] if args.import_current else [])))
    assets=Path(os.environ['APPDATA'])/'PrismLauncher/assets'
    if not (assets/'indexes'/(manifest['assetIndex']['id']+'.json')).exists():
        raise RuntimeError('missing local asset index for the pinned game')
    java=Path(os.environ['JAVA_HOME'])/'bin/java.exe'
    command=[str(java), '-Xmx'+args.heap, *bench.LAUNCHER_JVM, *runtime.conditional_client_jvm_options(manifest),
        *bench.manifest_jvm_flags(manifest),'--enable-native-access=ALL-UNNAMED',
        *([f'-XX:ActiveProcessorCount={args.threads}'] if args.threads else []),
        f'-Djava.library.path={natives}',f'-Dorg.lwjgl.system.SharedLibraryExtractPath={natives}',
        f'-Dhorizon.bench.script={script}',f'-Dhorizon.bench.out={events}', '-Dhorizon.bench.hidden=true',
        '-Dfabric.log.disableAnsi=true','-cp',os.pathsep.join(map(str,jars+fabric)),
        'net.fabricmc.loader.impl.launch.knot.KnotClient','--username',bench.BENCH_PLAYER,
        '--uuid','00000000000000000000000000000000','--accessToken','0','--offlineDeveloperMode','--version',lab.VERSION,
        '--gameDir',str(game),'--assetsDir',str(assets),'--assetIndex',manifest['assetIndex']['id'],
        '--width',str(args.width),'--height',str(args.height)]
    started=time.time()
    run={'options':options, 'args':vars(args),'jars':[f.name for f in paths], 'epoch':started}
    (game/(suffix+'.run.json')).write_text(json.dumps(run,indent=2,default=str))
    print('events',events,'log',log,flush=True)
    with log.open('w') as stream:
        proc=subprocess.Popen(command,cwd=game,stdout=stream,stderr=subprocess.STDOUT,env=dict(os.environ,ALSOFT_DRIVERS="null"),
                    creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            rc=proc.wait(timeout=args.timeout*2+120+sum(args.seconds+s.get('settle',args.settle) for s in scenes))
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=30)
    history=[json.loads(row) for row in events.read_text().splitlines()] if events.exists() else []
    for row in history:
        if 'frame_ms' in row:
            print('frame summary',len(row['frame_ms']), 'frames')
        elif row['event']!='camera': print(row)
    if rc or not history or history[-1]['event']!='done' or any(r['event']=='timeout' for r in history):
        print(log.read_text(errors='replace')[-2500:])
        raise SystemExit(rc or 1)
    if args.probe and not (game/'depth.hzsp').exists():raise RuntimeError('driver needs --compile for --probe')

if __name__=='__main__':main()
