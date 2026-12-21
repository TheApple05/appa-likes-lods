#!/usr/bin/env python3
"""Verify an edit on a local generation server, including both restarts.
Always run on a throwaway copy. The template has spawn near x=0 z=0.
"""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

import far_bench as bench


def wait_since(server, cursor, pattern, timeout):
    start = time.monotonic()
    while time.monotonic() - start < timeout:
        for line in server.since(cursor):
            if re.search(pattern, line):
                return time.monotonic() - start
        if server.process.poll() is not None:
            raise RuntimeError(f'server exited while waiting for {pattern}')
        time.sleep(.1)
    raise TimeoutError(pattern)


def edit(server, bots, port, add, out):
    label = 'build' if add else 'demolish'
    name = 'Builder' if add else 'Remover'
    cursor = server.count()
    command = [bots, '--server', f'127.0.0.1:{port}', '--bots', '1', '--behaviour', 'idle',
               '--name', name, '--seconds', '22', '--view-distance', '4',
               '--report', out / f'{label}.json']
    with subprocess.Popen(command, stdout=subprocess.DEVNULL) as bot:
        try:
            wait_since(server, cursor, f'{name}0 joined the game', 90)
            # The template spawns within ten blocks of 0,0. This chunk is
            # already in the normal simulation range before either edit.
            block = 'gold_block' if add else 'air replace minecraft:gold_block'
            cursor = server.count()
            server.console(f'fill 32 70 32 47 190 47 minecraft:{block}')
            wait_since(server, cursor, 'Successfully filled 30976 block', 30)
            cursor = server.count()
            server.console('save-all flush')
            elapsed = wait_since(server, cursor, 'Saved the game', 120)
            if bot.wait(timeout=90):
                raise RuntimeError(f'{label} player failed')
            return elapsed
        finally:
            if bot.poll() is None:
                bot.kill()


def tower_columns(tiles, names):
    """Count the actual gold tops in the one-chunk aligned test footprint."""
    key = (32, 32, 1)
    if key not in tiles:
        raise ValueError('plan missed the edit footprint')
    columns = bench.columns(tiles[key])
    if len(columns) != 256:
        raise ValueError('incomplete edit footprint')
    return sum(bool(t and t[0] == 191 and names[t[1]] == 'minecraft:gold_block')
               for t in map(bench.top, columns))


def observe(bots, port, phase, seconds, out, names, expected):
    dump = out / phase
    dump.mkdir()
    report = out / (phase + '.json')
    command = [bots, '--server', f'127.0.0.1:{port}', '--bots', '1', '--behaviour', 'idle',
               '--brand', 'horizon', '--far', '16', '--far-after', '3', '--seconds', str(seconds),
               '--view-distance', '4', '--name', 'Observer', '--far-dump', dump, '--report', report]
    code = subprocess.run(command, stdout=subprocess.DEVNULL, timeout=seconds + 180).returncode
    tiles = bench.single_dump(report, dump, code)
    count = tower_columns(tiles, names)
    observed = json.loads(report.read_text())['per_bot'][0]['far']
    result = dict(phase=phase, gold=count, expected=expected, planned=observed['planned'],
                  served=observed['served'], seconds=observed['seconds'], lost=observed['lost'])
    print(json.dumps(result), flush=True)
    if count != expected:
        raise ValueError(f'{phase} saw {count} gold columns, expected {expected}')
    return result


def run(bin_dir, template, out, seconds):
    bots = bin_dir / ('horizon-bots' + bench.EXE)
    names = bench.block_names()
    bench.EXTRA_PROPERTIES['server-ip'] = '127.0.0.1'
    out.mkdir(parents=True, exist_ok=False)
    history = []
    stages = [('before', 0, True, 'built', 256), ('reopened', 256, False, 'removed', 0),
              ('reopened-empty', 0, None, None, None)]
    with tempfile.TemporaryDirectory(prefix='far-edit-') as temp:
        folder = Path(temp)
        shutil.copytree(template, folder / 'world', ignore=shutil.ignore_patterns('session.lock'))
        for index, (phase, expected, action, after, new) in enumerate(stages):
            server, port = bench.server(bin_dir, folder, out, f'server-{index}',
                                        {'horizon-lod-distance': '16'})
            try:
                history.append(observe(bots, port, phase, seconds, out, names, expected))
                if action is not None:
                    history.append(dict(build=action, flush_seconds=edit(server, bots, port, action, out)))
                    history.append(observe(bots, port, after, seconds, out, names, new))
            finally:
                at = time.monotonic()
                server.stop()
                history.append(dict(closed=index, exit=server.process.returncode,
                                    shutdown_seconds=time.monotonic()-at,
                                    stores=bench.disk_use(folder / 'world')))
                (out / 'cycle.json').write_text(json.dumps(history, indent=2))
            if server.process.returncode:
                raise RuntimeError(f'unclean stop on pass {index}')


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for arg in ('bin-dir', 'template', 'out', 'resources'):
        p.add_argument('--' + arg, type=Path, required=True)
    p.add_argument('--seconds', type=int, default=40)
    args = p.parse_args()
    bench.RESOURCES = args.resources.resolve()
    run(args.bin_dir.resolve(), args.template.resolve(), args.out.resolve(), args.seconds)
