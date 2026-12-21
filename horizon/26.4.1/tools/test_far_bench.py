"""Regression tests for far_bench's disk accounting and static tile comparisons."""
from pathlib import Path
import json
import shutil
import struct
import tempfile
import unittest

import far_bench as bench


class FarBenchTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def test_finished_request_window_does_not_imply_served_terrain(self):
        ok = dict(seconds=3.0, planned=10, served=10, lost=0)
        refused = dict(ok, served=0, refused=10)
        self.assertFalse(bench.delivered([ok, refused], 2, 0))
        self.assertFalse(bench.delivered([ok], 2, 0))
        self.assertFalse(bench.delivered([ok], 1, 1))
        self.assertTrue(bench.delivered([ok], 1, 0))
        recovered = dict(ok, lost=1, refused=1, follow=dict(covered_now=10, planned_now=10))
        self.assertTrue(bench.delivered([recovered], 1, 0))
        recovered['follow']['covered_now'] -= 1
        self.assertFalse(bench.delivered([recovered], 1, 0))

    def test_cold_copy_preserves_source_and_world(self):
        source = self.root / 'original'
        for sub in ['horizon_lod', 'data/horizon_far_terrain', 'data/horizon_far_summaries',
                    'data/horizon_far_footprints', 'region']:
            d = source / 'dimensions/minecraft/overworld' / sub
            d.mkdir(parents=True)
            (d / 'sample').write_bytes(b'contents')
        sizes = bench.disk_use(source)
        self.assertEqual(len(sizes), 4)
        summary = sizes['dimensions/minecraft/overworld/data/horizon_far_summaries']
        self.assertEqual((summary['files'], summary['bytes']), (1, 8))
        clone = self.root / 'cold'
        shutil.copytree(source, clone, ignore=shutil.ignore_patterns(*bench.DERIVED))
        self.assertEqual(bench.disk_use(clone), {})
        self.assertEqual((clone / 'dimensions/minecraft/overworld/region/sample').read_bytes(), b'contents')
        self.assertEqual(bench.disk_use(source), sizes)

    def result(self, name, records, planned=2):
        folder = self.root / name
        folder.mkdir()
        data = b''.join(struct.pack('<iiii', x, -16, 1, len(body)) + body for x, body in records)
        (folder / f'{name}0.tiles').write_bytes(data)
        return dict(binary='a', layout='together', bots=1, distance=256, tiles=str(folder), dump_failed=False,
                    complete=True, planned=planned, served=len(records))

    def test_tower_does_not_accept_bot_failure_or_partial_dumps(self):
        report = self.root / 'bot.json'
        folder = self.root / 'dump'
        with self.assertRaisesRegex(RuntimeError, 'exit code 1'):
            bench.single_dump(report, folder, 1)
        with self.assertRaisesRegex(RuntimeError, '0 dumps'):
            bench.single_dump(report, folder, 0)
        self.result('dump', [(0, b'abc')])
        def write(n):
            report.write_text(json.dumps(dict(per_bot=[dict(far=dict(
                seconds=1, planned=n, served=n, lost=0))])))
        write(2)
        with self.assertRaisesRegex(RuntimeError, 'incomplete tile dump'):
            bench.single_dump(report, folder, 0)
        write(1)
        self.assertEqual(bench.single_dump(report, folder, 0), {(0, -16, 1): b'abc'})

    def test_static_plan_compares_coverage_and_bytes(self):
        cold = self.result('Bot', [(0, b'a'), (16, b'b')])
        warm = self.result('Mem', [(16, b'b'), (0, b'a')])
        self.assertIsNone(bench.compare([cold, warm])['first_difference'])
        changed = self.result('Rst', [(0, b'a'), (16, b'c')])
        shifted = self.result('Fre', [(0, b'a'), (32, b'b')])
        for other in (changed, shifted, dict(warm, complete=False), dict(warm, planned=3), dict(warm, bots=2)):
            self.assertIsNotNone(bench.compare([cold, other])['first_difference'])

    def test_malformed_or_duplicate_dump_fails(self):
        path = self.root / 'Bot0.tiles'
        record = struct.pack('<iiii', 0, 0, 1, 2) + b'ab'
        for data in (record[:-1], record + b'bad', record * 2, struct.pack('<iiii', 0, 0, 1, -16)):
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                bench.read_tiles(path)


if __name__ == '__main__':
    unittest.main()
