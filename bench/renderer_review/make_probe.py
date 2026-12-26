from pathlib import Path
import sys
root = Path(__file__).resolve().parent
examples = Path(sys.argv[1]) / 'crates/horizon-client-render/examples'
scene = (examples / 'scene_replay.rs').read_text(encoding='utf-8')
# Reuse the checkout's own renderer setup, options and window lifecycle.
prefix = scene[scene.index('use horizon_client_render::{'):scene.index('    // Near sections first:')]
prefix = prefix[:prefix.index('    if AtlasCheck::of')] + prefix[prefix.index('    let one = [255u8;'):]
app = scene[scene.index('struct App;'):scene.index("/// The captured sections' keys")]
probe = (root/'review.rs').read_text(encoding='utf-8')
fixtures = (root/'fixtures.rs').read_text(encoding='utf-8')
dest = examples/'lod_review.rs'
assert not dest.exists()
dest.write_text('#![allow(unused)]\n' + prefix + probe + app + fixtures + '\n' + (root/'sample_proof.rs').read_text(encoding='utf-8'),encoding='utf-8')
