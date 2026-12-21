#!/usr/bin/env python3
"""Measure a real client from world open or teleport through far-terrain refinement.

Use a *new* --out folder per run. --world copies an existing world into it.
--cold omits derived stores on that copy only. Reuse the saved output with
--world <out>/game/saves/LodBench for a disk-warm run. --trace and --captures
are for separate diagnostic runs. Reported pipeline counts are not pixel coverage.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import time
import zlib

import far_bench
import lab
import perf_bench


def parser():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--bin-dir', type=Path, required=True)
    p.add_argument('--resources', type=Path, default=lab.RESOURCES)
    p.add_argument('--world', type=Path)
    p.add_argument('--seed', type=int, default=1234)
    p.add_argument('--near', type=int, default=12)
    p.add_argument('--far', type=int, default=256)
    p.add_argument('--detail', choices=('full', 'reduced'), default='full')
    p.add_argument('--cold', action='store_true')
    p.add_argument('--at-join', action='store_true',
                   help='time the first scene at the current saved pose without teleporting')
    p.add_argument('--width', type=int, default=2560)
    p.add_argument('--height', type=int, default=1440)
    p.add_argument('--fps-limit', type=int, choices=range(10, 261, 10), metavar='FPS',
                   help='override maxFps for paced comparisons only')
    p.add_argument('--timeout', type=float, default=180.)
    p.add_argument('--interval', type=float, default=0.25)
    p.add_argument('--min-seconds', type=float, default=0.)
    p.add_argument('--captures', default='', help='comma-separated seconds after arrival')
    p.add_argument('--trace', action='store_true')
    p.add_argument('--depth', action='store_true', help='also read world depth at native resolution')
    p.add_argument('--probe', action='store_true', help='sample world depth on a 160 by 90 grid with the frame clock')
    p.add_argument('--scenes', type=Path, help='JSON list, as in the vanilla driver')
    p.add_argument('--no-flight', action='store_true')
    p.add_argument('--seconds', type=float, default=6.)
    p.add_argument('--fixed', action='store_true', help='stay for --timeout rather than waiting on counters')
    p.add_argument('--exit-timeout', type=float, default=180, help='seconds to allow for a clean exit')
    p.add_argument('--api', choices=['vulkan', 'dx12'])
    return p


def settings(game, args):
    game.mkdir()
    with (args.resources / 'horizon-resources.json').open(encoding='utf-8') as f:
        if json.load(f)['minecraft'] != lab.VERSION:
            raise ValueError('resource and checkout versions differ')
    # The game reads its own data version on a normal run. The vanilla driver
    # also passes it explicitly when a local vanilla jar is available.
    options = dict(perf_bench.OPTIONS, renderClouds='"false"', fovEffectScale='0.0')
    if args.fps_limit is not None:
        options['maxFps'] = str(args.fps_limit)
    jar = Path(os.environ.get('HORIZON_BENCH_JAR', lab.GAME / 'jars/client.jar'))
    if jar.is_file():
        info = lab.version_info(jar)
        if info['id'] != lab.VERSION:
            raise ValueError('client jar and checkout versions differ')
        options['version'] = info['world_version']
    else:
        del options['version']
    text = ''.join(f'{k}:{str(v).format(distance=args.near)}\n' for k, v in options.items())
    (game / 'options.txt').write_text(text)
    graphics = (f'lodDistance:{args.far}\nfarDetail:{args.detail}\n'
                'resolutionScale:100\ndynamicResolution:false\nframeGeneration:false\n')
    if args.api:
        graphics += f'graphicsApi:{args.api}\n'
    (game / 'horizon-graphics.txt').write_text(graphics)
    if args.world:
        ignore = shutil.ignore_patterns('session.lock', *(far_bench.DERIVED if args.cold else ()))
        shutil.copytree(args.world, game / 'saves/LodBench', ignore=ignore)


def process_handles(proc):
    """Open handles on Windows, open file descriptors on Linux."""
    if os.name == 'nt':
        import ctypes
        from ctypes import wintypes
        count = wintypes.DWORD()
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        read = kernel.GetProcessHandleCount
        read.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        if read(int(proc._handle), ctypes.byref(count)):
            return count.value
        return None
    try:
        return len(os.listdir(f'/proc/{proc.pid}/fd'))
    except OSError:
        return None


def pose_matches(frame, scene, yaw):
    if 'from' not in scene:
        return True
    return (math.dist(frame['player']['position'], scene['from']) < .01
            and abs((frame['yaw'] - yaw + 180) % 360 - 180) < .01
            and abs(frame['pitch'] - scene['pitch']) < .01)


def serving_distance(lod, near):
    """An accepted setting can outlive a failed source lookup after a dimension change."""
    far = lod['effective_distance']
    if not far:
        return lod['source'] == 'none' and lod['terrain_distance'] <= near and not lod.get('source_pending')
    return (lod['source'] != 'none' and not lod.get('source_pending')
            and lod['terrain_distance'] >= far and (far <= near or lod['target_tiles'] > 0))


def measure(proc, ctl, args, out, start, summary, events):
    def record(kind, **fields):
        events.write(json.dumps(dict(kind=kind, t=time.perf_counter() - start, **fields)) + '\n')
        events.flush()

    deadline = time.perf_counter() + 600
    while time.perf_counter() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f'client quit {proc.returncode} before title')
        try:
            state = ctl('status', timeout=15)
            if state.get('screen') == 'title' and state.get('renderer'):
                break
        except (OSError, ValueError, RuntimeError):
            pass
        time.sleep(.1)
    else:
        raise TimeoutError('title')
    summary['title_seconds'] = time.perf_counter() - start
    summary['renderer'] = state['renderer']
    joined = time.perf_counter()
    record('request_open')
    ctl(f'open LodBench {args.seed} creative', timeout=240)
    record('open')
    playable = None
    while time.perf_counter() < joined + 600:
        state = ctl('status', timeout=60)
        if state.get('player') and state.get('screen') == 'playing' and not state.get('terrain_loading'):
            playable = time.perf_counter()
            break
        record('joining', chunks=state.get('chunks'), screen=state.get('screen'), lod=state.get('lod'))
        time.sleep(args.interval)
    if playable is None:
        raise TimeoutError('world load')
    summary['join_seconds'] = playable - joined
    summary['spawn_lod'] = {k: v for k, v in state.get('lod', {}).items() if k != 'trace'}
    if state.get('render_distance') != args.near or state['lod']['effective_distance'] != args.far:
        raise RuntimeError(f"requested {args.near}/{args.far}, got {state['render_distance']}/{state['lod']['effective_distance']}")
    record('playable', position=state['player']['position'], lod=state.get('lod'))
    ctl('key f1 tap')
    ctl('command gamerule minecraft:advance_time false')
    ctl('command gamerule minecraft:advance_weather false')
    ctl('time 6000')
    scenes = json.loads(args.scenes.read_text()) if args.scenes else [
        {'name': 'summit', 'from': [560, 280, 860], 'to': [752, 280, 860], 'pitch': 12}]
    summary['scenes'] = []
    distance = args.far
    dimension = state.get('dimension')
    for i, scene in enumerate(scenes):
        name = scene['name']
        scene_start = time.perf_counter()
        record('scene', index=i, scene=scene)
        if 'far' in scene:
            ctl(f"lod-distance {scene['far']}")
            distance = scene['far']
        if 'dimension' in scene and scene['dimension'] != dimension:
            target = scene['dimension']
            pos = scene['from']
            # Integer arguments to the server command centre X and Z on
            # their blocks. Preserve the literal coordinates of our route.
            try:
                ctl('command execute in {} run tp @s {:.6f} {:.6f} {:.6f}'.format(target, *pos))
            except RuntimeError as exc:
                # Integrated::call leaves the task queued on a timeout.
                # Record the stall, never enqueue a duplicate teleport, and
                # still require a playable destination within the deadline.
                if 'the integrated server stopped or did not answer within 10 s' not in str(exc):
                    raise
                timeout = dict(index=i, target=target, elapsed=time.perf_counter()-scene_start)
                summary.setdefault('control_timeouts', []).append(timeout)
                record('transfer_timeout', **timeout)
            deadline = time.perf_counter() + 180
            previous = None
            while True:
                current = ctl('status', timeout=60)
                progress = (current.get('dimension'), current.get('screen'),
                            current.get('terrain_loading'), bool(current.get('player')))
                if current.get('screen') == 'dead':
                    record('actor_death', index=i, at=(current.get('player') or {}).get('position'),
                           dimension=current.get('dimension'), elapsed=time.perf_counter()-scene_start)
                    raise RuntimeError(f'benchmark player died while entering {target}')
                if previous != progress:
                    record('dimension_progress', index=i, state=progress,
                           elapsed=time.perf_counter()-scene_start)
                    # The first End exit may stop on the poem and credits.
                    if current.get('screen') == 'win':
                        ctl('key esc tap')
                    previous = progress
                if (current.get('dimension') == target and current.get('player')
                        and current['screen'] == 'playing' and not current.get('terrain_loading')):
                    dimension = target
                    record('dimension', index=i, dimension=target, elapsed=time.perf_counter()-scene_start)
                    break
                if time.perf_counter() >= deadline:
                    raise TimeoutError(f"did not finish entering {target}, state {progress}")
                time.sleep(.1)
        for line in scene.get('setup', []):
            ctl('command ' + line)
        yaw = None
        at_join = args.at_join and i == 0
        if 'from' in scene:
            pos = scene['from']
            end = scene.get('to', pos)
            pitch = scene['pitch']
            yaw = scene.get('yaw', perf_bench.yaw(pos, end))
            if at_join:
                if not pose_matches(state, scene, yaw):
                    raise ValueError(f"saved pose differs from {name}")
            else:
                ctl('tp {} {} {}'.format(*pos))
                ctl('fly {0} {1} {2} {0} {1} {2} 0.1 {3}'.format(*pos, pitch))
                ctl(f'look {yaw:.3f} {pitch}')
            if 'fov' in scene:
                ctl(f"camera pose {pos[0]} {pos[1]+1.62} {pos[2]} {yaw:.3f} {pitch} --fov {scene['fov']}")
        arrival = playable if at_join else time.perf_counter()
        record('arrival', index=i, scene_elapsed=max(0., arrival-scene_start),
               clock_start=arrival-start)
        caps = [float(x) for x in args.captures.split(',') if x]
        timeout = scene.get('timeout', args.timeout)
        first = {}
        snap = 0
        stats = {'name': name, 'position_seconds': max(0., arrival - scene_start), 'events': first}
        stable = None
        held = {}
        settle = scene.get('settle', 1.)
        while True:
            frame = ctl('status', timeout=60)
            now = time.perf_counter()
            s = now - arrival
            lod = frame['lod']
            if not frame.get('player'):
                raise RuntimeError(f"lost player during {name}: {frame.get('screen')}")
            aligned = (pose_matches(frame, scene, yaw) and lod['effective_distance'] == distance
                       and ('dimension' not in scene or frame.get('dimension') == dimension))
            if not aligned:
                held.clear()
                stable = None
                record('transition', index=i, seconds=s, dimension=frame.get('dimension'),
                       pos=frame['player']['position'], distance=lod['effective_distance'],
                       yaw=frame['yaw'], pitch=frame['pitch'])
                if s > timeout:
                    raise TimeoutError(f'{name} never reached the requested pose and distance')
                time.sleep(args.interval)
                continue
            record('status', index=i, seconds=s, lod=lod, chunks=frame['chunks'],
                   dimension=frame.get('dimension'), handles=process_handles(proc),
                   near_wait=frame['terrain_loading'], pending=frame['pending_chunks'],
                   frames=frame['frames'], ticks=frame['ticks'], fps=frame['fps'],
                   pos=frame['player']['position'], yaw=frame['yaw'], pitch=frame['pitch'],
                   stream=frame['streaming'], rss=far_bench.rss_mb(proc.pid),
                   gpu_bytes=frame['renderer'].get('gpu_allocated_bytes'))
            total = lod['target_tiles']
            done = lod['sampled_target_tiles']
            wanted = lod['detail_target_columns']
            ready = lod['refined_target_columns']
            conditions = {
                'source_ready': serving_distance(lod, args.near),
                'resident': lod['resident_quads'] > 0,
                'listed': lod.get('frustum_tiles', 0) > 0,
                'sample95': total and done >= .95 * total,
                'sample_all': total and done == total,
                'detail95': wanted and ready >= .95 * wanted and total and done == total,
                'detail_all': wanted and ready == wanted and total and done == total,
                'near': not frame['terrain_loading'] and not frame['pending_chunks'],
            }
            # A teleport can leave the previous view's statistics in place
            # for a frame, even after the camera has reached its new pose.
            # Expose only sustained counters and identify the actual first
            # visible terrain from the filmstrip, never a resident count.
            for key, ok in conditions.items():
                if not ok:
                    held.pop(key, None)
                elif frame['frames'] > 0:
                    at, frame0 = held.setdefault(key, (s, frame['frames']))
                    if s - at >= .5 and frame['frames'] > frame0:
                        first.setdefault(key, at)
            settled = conditions['source_ready'] and conditions['near'] and (not lod['effective_distance'] or
                (conditions['sample_all'] and wanted == ready and not lod.get('transitioning', False)
                 and not lod.get('unpublished') and not lod.get('upload_queue')
                 and not lod.get('pending_observations')))
            if settled:
                if stable is None:
                    stable = now
            else:
                stable = None
            if snap < len(caps) and s >= caps[snap]:
                path = out / f'scene-{i}-{snap}.png'
                ctl(f'screenshot {path}')
                record('capture', index=i, file=path.name, seconds=s, end_seconds=time.perf_counter() - arrival)
                snap += 1
            if not args.fixed and stable and now - stable >= settle and s >= args.min_seconds and snap == len(caps):
                break
            if s >= timeout:
                break
            time.sleep(max(0, args.interval - (time.perf_counter() - now)))
        stats['settled_seconds'] = stable - arrival if stable and now - stable >= settle else None
        stats['stop_reason'] = ('settled' if stats['settled_seconds'] is not None else
                                'fixed' if args.fixed else 'timeout')
        if not conditions['source_ready']:
            stats['stop_reason'] = 'source unavailable'
            summary.setdefault('source_failures', []).append(name)
        stats['last'] = {k: v for k, v in lod.items() if k != 'trace'}
        stats['dimension'] = frame.get('dimension')
        stats['handles'] = process_handles(proc)
        stats['rss_mb'] = far_bench.rss_mb(proc.pid)
        stats['gpu_bytes'] = frame['renderer'].get('gpu_allocated_bytes')
        if caps:
            path = out / (('settled' if stats['settled_seconds'] is not None else 'timeout') + f'-{i}.png')
            ctl(f'screenshot {path}')
            record('capture', index=i, file=path.name, seconds=s, end_seconds=time.perf_counter() - arrival)
        if 'fov' in scene:
            ctl('camera off')
        if not args.no_flight and 'to' in scene:
            seconds = scene.get('seconds', args.seconds)
            departed = time.perf_counter()
            result = ctl('fly {} {} {} {} {} {} {} {} raw'.format(*pos, *end, seconds, pitch),
                         timeout=seconds + 90)
            elapsed = time.perf_counter() - departed
            record('flight', index=i, result=result, elapsed=elapsed, requested=seconds)
            stats['flight_clock'] = dict(requested=seconds, control_seconds=elapsed,
                                         camera=result.get('camera_clock'), presented=result.get('seconds'))
            if not timed_flight(result, seconds):
                summary.setdefault('incomplete_timing', []).append(name)
            if coverage := result.get('lod_frames'):
                stats['lod_frames'] = coverage
                if not served_flight(coverage, distance):
                    stats['stop_reason'] = 'source changed during flight'
                    failed = summary.setdefault('source_failures', [])
                    if name not in failed:
                        failed.append(name)
            times = sorted(result['frame_ms'])
            if times:
                stats['flight'] = {
                    'count': len(times), 'max_ms': times[-1],
                    **{f'p{q}_ms': times[math.ceil(len(times) * q / 100) - 1] for q in [50, 95, 99]},
                    **{f'over_{q}': sum(t > q for t in times) for q in [33, 50, 100]}}
        for line in scene.get('cleanup', []):
            ctl('command ' + line)
        summary['scenes'].append(stats)
        print(name, json.dumps({k: v for k, v in stats.items() if k != 'last'}), flush=True)


def timed_flight(result, seconds):
    """The motion clock includes a final stall even if no frame presented it."""
    times = result['frame_ms']
    if len(times) != result['frames'] or not times or not all(0 < t < math.inf for t in times):
        return False
    if not math.isclose(sum(times) / 1000, result.get('seconds', 0), abs_tol=.001):
        return False
    if result['seconds'] < seconds - .1:
        return False
    camera = result.get('camera_clock')
    if not camera:
        return True
    return (camera['seconds'] >= seconds and 0 <= camera['last_ms'] <= camera['worst_ms']
            and camera['seconds'] - camera['last_ms'] / 1000 <= seconds)


def served_flight(coverage, distance):
    observed = coverage['observed']
    if distance:
        return observed > 0 and coverage['source'] == observed and 0 < coverage['active'] <= observed
    return observed > 0 and coverage['source'] == coverage['active'] == 0


def probe_frames(path):
    """Check a complete compressed stream. Gaps stay visible to the scorer."""
    inflate = zlib.decompressobj()
    header = b'HZSP\x01\0\0\0' + struct.pack('<II', 160, 90)
    record = struct.calcsize('<IIIQ3d16f') + 160 * 90 * 4
    total = 0
    first = bytearray()
    with path.open('rb') as stream:
        while chunk := stream.read(32768):
            data = inflate.decompress(chunk, 32 << 20)
            total += len(data)
            if len(first) < len(header):
                first.extend(data[:len(header) - len(first)])
            if inflate.unconsumed_tail or inflate.unused_data or total > len(header) + 5120 * record:
                raise ValueError('excess data in sparse depth recording')
    n, tail = divmod(total - len(header), record)
    if first != header or not inflate.eof or tail or n <= 0:
        raise ValueError('incomplete sparse depth recording')
    return n


def main():
    args = parser().parse_args()
    if args.probe:
        args.trace = True
    if args.depth and not args.captures:
        raise ValueError('--depth requires --captures')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    args.resources = args.resources.resolve()
    game = out / 'game'
    settings(game, args)
    exe = lab.binary(args.bin_dir.resolve(), 'horizon-client')
    sock = out / 'control.json' if os.name == 'nt' else perf_bench.control_path()
    cmd = [exe, '--resources', args.resources, '--control-socket', sock, '--offscreen', '--no-pause',
           '--weather', 'clear', '--time', '6000', '--width', args.width, '--height', args.height]
    env = lab.game_env(HORIZON_HOME=out / 'home', HORIZON_LAUNCHER_HOME=out / 'launcher',
                       XDG_CONFIG_HOME=out / 'config', XDG_DATA_HOME=out / 'data',
                       HORIZON_TELEMETRY_URL='off', HORIZON_LOD_TRACE=int(args.trace),
                       HORIZON_LOD_DEPTH=int(args.depth))
    if args.probe:
        env['HORIZON_LOD_PROBE'] = str(out / 'depth.hzsp')
    else:
        env.pop('HORIZON_LOD_PROBE', None)
    with exe.open('rb') as f:
        digest = hashlib.file_digest(f, 'sha256').hexdigest()
    summary = {'args': vars(args), 'version': lab.VERSION, 'binary_sha256': digest}
    ctl = perf_bench.Control(sock)
    with (out / 'client.log').open('w') as log, (out / 'events.jsonl').open('w') as events:
        start = time.perf_counter()
        proc = subprocess.Popen(list(map(str, cmd)), cwd=game, stdout=log, stderr=subprocess.STDOUT, env=env)
        try:
            measure(proc, ctl, args, out, start, summary, events)
        finally:
            closing = time.perf_counter()
            shutdown = summary['shutdown'] = {'forced': False, 'requested': proc.poll() is None}
            if proc.poll() is None:
                try:
                    ctl('quit', timeout=30)
                    shutdown['ack'] = True
                except (OSError, ValueError, RuntimeError) as exc:
                    shutdown['ack'] = False
                    shutdown['error'] = type(exc).__name__
                shutdown['command_seconds'] = time.perf_counter() - closing
                try:
                    proc.wait(timeout=args.exit_timeout)
                except subprocess.TimeoutExpired:
                    shutdown['forced'] = True
                    proc.terminate()
                    try:
                        proc.wait(timeout=20)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait(timeout=30)
            shutdown['seconds'] = time.perf_counter() - closing
            events.write(json.dumps(dict(kind='shutdown', t=time.perf_counter()-start, **shutdown)) + '\n')
            sock.unlink(missing_ok=True)
            summary['exit_code'] = proc.returncode
            summary['stores'] = far_bench.disk_use(game / 'saves/LodBench')
            (out / 'summary.json').write_text(json.dumps(summary, indent=2, default=str))
    if proc.returncode:
        raise SystemExit(proc.returncode)
    if shutdown['forced']:
        raise SystemExit('forced shutdown')
    if args.probe:
        print('sparse depth frames', probe_frames(out / 'depth.hzsp'))
    if args.depth:
        shots = list(out.glob('*.png'))
        if not shots or any(not path.with_suffix('.png.depth.z').is_file() for path in shots):
            raise SystemExit('missing depth for a diagnostic capture')
    if summary.get('source_failures'):
        raise SystemExit(f"terrain source unavailable at {summary['source_failures']}")
    if summary.get('control_timeouts'):
        raise SystemExit('delayed dimension command, see control_timeouts in summary.json')
    if summary.get('incomplete_timing'):
        raise SystemExit(f"incomplete flight times at {summary['incomplete_timing']}")


if __name__ == '__main__':
    main()
