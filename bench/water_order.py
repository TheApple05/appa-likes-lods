from pathlib import Path
import os,subprocess,sys
bench=Path(__file__).parent
test=Path(os.environ['CARGO_TARGET_DIR']).parent/(sys.argv[1]+'.rs')
lod=Path('crates/horizon-client-render/src/gfx/lod.rs').read_text()
i=lod.index('pub(super) fn emit_water')
clock=(bench/'grid_interleaved.rs').read_text()
test.write_text(clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]+lod[i:lod.index('\n}',i)+2].replace('pub(super) ','')+'\n'+(bench/'water_order.rs').read_text())
exe=test.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','-C','opt-level=3','-C','codegen-units=1',test,'-o',exe],check=True)
subprocess.run([exe],check=True)
