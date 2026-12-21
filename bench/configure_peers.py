"""Rebuild isolated benchmark presets from each mod's own first-run settings."""
import json
from pathlib import Path
import os
import re

lab = Path(os.environ.get("APPA_LAB", r"D:\AppaLOD"))
smoke = lab / "peer-runs"
voxy = json.loads((smoke / "smoke-vox1/config/voxy-config.json").read_text())
generator = json.loads((smoke / "smoke-vox1/config/voxyworldgenv3.json").read_text())
dh = (smoke / "smoke-dh3/config/DistantHorizons.toml").read_text()

def write(folder, file, data):
    target = lab / "configs" / folder
    target.mkdir(exist_ok=True, parents=True)
    (target / file).write_text(data if isinstance(data, str) else json.dumps(data, indent=2))

def dh_config(**kwargs):
    s = dh
    for key, value in kwargs.items():
        s, n = re.subn(r'(?m)^([ \t]*' + key + r' = ).*$', lambda m: m[1]+json.dumps(value), s)
        assert n == 1, key
    return s

for radius in (32, 64, 128, 256, 512, 1024):
    for name, sub in [('voxy', 64), ('voxy-high', 32), ('voxygen', 64), ('voxygen-direct', 64)]:
        write(f'{name}-{radius}', 'voxy-config.json',
              dict(voxy, section_render_distance=radius/32, sub_division_size=float(sub)))
        if name.startswith('voxygen'):
            write(f'{name}-{radius}', 'voxyworldgenv3.json',
                  dict(generator, radius=radius, horizonEnabled=name.endswith('direct'),
                       horizonDistanceK=max(1, radius*16//1000), detailDistance=min(512, radius*16)))
    # The first direct preset above actually covered the whole request
    # with the pipeline. Preserve it for historical replay. Voxygen 3
    # uses chunks for the two inner rings and 1000 blocks for the outer.
    for mode, detail, decorate in [('rings',20,False),('trees',20,True),('wide',radius-12,False)]:
        folder=f'voxygen-{mode}-{radius}'
        write(folder,'voxy-config.json',dict(voxy,section_render_distance=radius/32,sub_division_size=64.0))
        write(folder,'voxyworldgenv3.json',dict(generator,radius=12,horizonEnabled=True,
              horizonDistanceK=max(1,(radius*16+999)//1000),detailDistance=min(detail,radius-12),
              detailDecorate=decorate))
    for name, options in [
        ('dh', {}), ('dh-saved', dict(chunkGeneratorMode='PRE_EXISTING_ONLY',generatorPlan='CHUNKS_ONLY')),
        ('dh-saved-high', dict(chunkGeneratorMode='PRE_EXISTING_ONLY',generatorPlan='CHUNKS_ONLY',
                               horizontalQuality='HIGH',verticalQuality='HIGH',farFogStart='0.85')),
        ('dh-saved-6', dict(chunkGeneratorMode='PRE_EXISTING_ONLY',generatorPlan='CHUNKS_ONLY',numberOfThreads=6,
                            horizontalQuality='HIGH',verticalQuality='HIGH',farFogStart='0.85')),
        ('dh-saved-clear', dict(chunkGeneratorMode='PRE_EXISTING_ONLY',generatorPlan='CHUNKS_ONLY',
                                horizontalQuality='HIGH',verticalQuality='PIXEL_ART',enableDhFog=False)),
        ('dh-high', dict(horizontalQuality='HIGH', verticalQuality='HIGH')),
        ('dh-surface', dict(generatorPlan='SURFACE_ONLY'))]:
        write(f'{name}-{radius}', 'DistantHorizons.toml',
              dh_config(lodChunkRenderDistanceRadius=radius,enableCloudRendering=False,**options))
