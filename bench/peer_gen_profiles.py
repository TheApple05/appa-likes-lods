"""Controlled variants to distinguish limited worker throughput, back-pressure and rendering."""
from pathlib import Path
import os,re,json
d=Path(os.environ['CARGO_TARGET_DIR']).parent/'configs'
for mode in ('surface','mixed','chunks'):
    for policy in ('normal','open'):
        name=f'dh-{mode}-6-{policy}-256'
        cfg=(d/'dh-256/DistantHorizons.toml').read_text()
        options=dict(generatorPlan=dict(surface='SURFACE_ONLY',mixed='SURFACE_THEN_CHUNKS',chunks='CHUNKS_ONLY')[mode],
                     numberOfThreads=6,showGenerationProgress='LOG',generationProgressDisplayIntervalInSeconds=5,
                     enableAutoUpdater=False)
        if policy=='open': options.update(limitIfServerUnhealthy=False,pauseIfMovingQuickly=False)
        for k,v in options.items():
            cfg,n=re.subn(r'(?m)^([ \t]*'+k+r' = ).*$',lambda m:m[1]+json.dumps(v),cfg)
            assert n==1,k
        dst=d/name/'DistantHorizons.toml'
        if dst.exists():
            assert cfg==dst.read_text()
        else:
            dst.parent.mkdir(exist_ok=True)
            dst.write_text(cfg)
        print(name,options['generatorPlan'])
