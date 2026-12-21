"""Prepare a frozen-input local server fixture and verify its previously absent chunks."""
import argparse, json, re, shutil, struct, subprocess, sys, os
from pathlib import Path
sys.path.insert(0,str(Path.cwd()/'tools'))
import far_bench as b
from far_edit_bench import wait_since
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("name")
p.add_argument('--bin',default='stream263')
p.add_argument('--version',default='26.3')
args=p.parse_args()
assert re.fullmatch('[a-z0-9-]+',args.name)
root=Path(os.environ['CARGO_TARGET_DIR']).parent
source=root/('world-'+args.version)
bin=root/'bin'/args.bin
b.RESOURCES=root/'resources'/args.version
target=root/'fixtures'/args.name
assert (source/'level.dat').is_file()
target.mkdir(exist_ok=False)
shutil.copytree(source,target/'world',ignore=shutil.ignore_patterns(*b.DERIVED,'session.lock'))
b.EXTRA_PROPERTIES.update({'server-ip':'127.0.0.1','view-distance':'9','simulation-distance':'4'})
server,port=b.server(bin,target,target,'prepare',{'horizon-lod-distance':'0'})
try:
    for config in ('spawn_mobs false','advance_time false','advance_weather false','random_tick_speed 0','respawn_radius 0'):
        server.console('gamerule minecraft:'+config)
    server.console('weather clear')
    server.console('forceload add -128 -128 127 127')
    name='Static'
    command=[bin/'horizon-bots.exe','--server',f'127.0.0.1:{port}','--bots','1','--behaviour','idle',
        '--view-distance','9','--seconds','34','--name',name,'--report',target/'joined.json']
    with subprocess.Popen(command,stdout=subprocess.DEVNULL) as bot:
        try:
            server.wait_for('Static0 joined the game',120)
            server.console('tp Static0 0 200 0')
            if bot.wait(timeout=150):raise RuntimeError('warmup bot failed')
        finally:
            if bot.poll() is None:
                bot.terminate();bot.wait(timeout=15)
    server.console('forceload remove all')
    cursor=server.count()
    server.console('save-all flush')
    print('flush',wait_since(server,cursor,'Saved the game',240),flush=True)
finally:
    server.stop()

chunks=set()
for f in (target/'world/dimensions/minecraft/overworld/region').glob('r.*.*.mca'):
    rx,rz=map(int,f.name.split('.')[1:3])
    with f.open('rb') as stream:hdr=stream.read(4096)
    for i,item in enumerate(struct.unpack('>1024I',hdr)):
        if item:chunks.add((rx*32+i%32,rz*32+i//32))
required={(x,z) for x in range(-8,8) for z in range(-8,8)}
print('saved',len(chunks),'missing',len(required-chunks))
assert not required-chunks
print('complete',target/'world')
