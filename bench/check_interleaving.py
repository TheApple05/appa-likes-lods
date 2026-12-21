"""Run the same independent plane assertion against the controlled optimized library."""
from pathlib import Path
import os,subprocess
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
s=Path("crates/horizon-core/src/density/tests.rs").read_text()
a=s.index('#[test]\nfn sparse_linear_upscale')
t=s[a:s.index('///',a)]
src=lab/"interleave.rs"
src.write_text("use horizon_core::{geometry::Axis,density::*,noise::DensityVolume};use std::sync::Arc;\n"+t)
libs=lab/"bin/p4c"
args=['rustc','--edition=2024','--test','-L','dependency='+str(lab/'target264/fast/deps'),
      '--extern','horizon_core='+str(libs/'libhorizon_core.rlib'),str(src),'-o',str(src.with_suffix('.exe'))]
subprocess.run(args,check=True)
subprocess.run([src.with_suffix('.exe')],check=True)
