"""Headless engine lifecycle shared by synthetic and real-project runners."""
import argparse
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import time
import uuid
import wave
from typing import Any

import psutil

from bench_common import counter_delta, provenance, sample_window, save_summary, write_json


class Runtime:
    def __init__(self, args, project):
        self.args, self.project = args, Path(project).resolve()
        self.env = dict(os.environ, FLOAT_CONFIG_DIR=str(args.config_dir.resolve()),
                        FLOAT_DESKTOP_BIN=str(args.desktop.resolve()),
                        FLOAT_PLUGIN_HOST=str(args.host.resolve()), FLOAT_DISABLE_SOUND_CAPTURE='1')
        self.pid = None
        self.process = None

    def rpc(self, method, params=None) -> Any:
        cmd = [str(self.args.floatctl.resolve()), '--project', str(self.project), method]
        if params is not None:
            cmd.append(json.dumps(params))
        out = subprocess.run(cmd, env=self.env, capture_output=True, text=True, timeout=120)
        if out.returncode:
            raise RuntimeError(f'{method}: {out.stderr.strip()}')
        return json.loads(out.stdout) if out.stdout.strip() else None

    def launch(self, new=False):
        if (self.project / '.floatdaw' / 'automation.json').exists():
            discovery = json.loads((self.project / '.floatdaw' / 'automation.json').read_text())
            if psutil.pid_exists(discovery['pid']):
                raise RuntimeError('project already has a runtime; will not touch it')
        cmd = [str(self.args.floatctl.resolve()), 'launch', '--project', str(self.project),
               '--no-audio', '--http-port', '0']
        if new:
            cmd.append('--new-project')
        out = subprocess.run(cmd, env=self.env, capture_output=True, text=True, timeout=120)
        if out.returncode:
            raise RuntimeError('launch: ' + out.stderr)
        discovery = json.loads(out.stdout)
        self.pid = discovery['pid']
        self.process = psutil.Process(self.pid)
        # Do not persist discovery: it contains the bearer token.
        if Path(self.process.exe()).resolve() != self.args.desktop.resolve():
            raise RuntimeError('launched desktop differs from requested binary')
        return self

    def shutdown(self):
        if self.process is None:
            return
        children = self.process.children(recursive=True) if self.process.is_running() else []
        try:
            self.rpc('shutdown')
        finally:
            # Never global pgrep/kill. Only identities captured from this owned launch.
            _, alive = psutil.wait_procs([self.process] + children, timeout=30)
            alive = [p for p in alive if p.is_running() and p.status() != psutil.STATUS_ZOMBIE]
            if alive:
                raise RuntimeError('owned runtime/children failed to shut down: ' + str([p.pid for p in alive]))
            self.process = None
            self.pid = None

    def snapshot(self) -> dict[str, Any]:
        metrics = self.rpc('runtime_metrics')
        state = self.rpc('state')
        health = [p for t in state['tracks'] for p in t.get('plugin_health', [])]
        return dict(metrics=metrics, transport=state['transport'], plugin_health=health,
                    sandbox_underruns=sum(p['underruns'] for p in health),
                    monotonic=time.monotonic())

    def window(self, label, seconds, buffer):
        before = self.snapshot()
        cpu = sample_window(self.pid, seconds)
        after = self.snapshot()
        self.last_window_evidence = dict(before=before, after=after, process_tree=cpu)
        old_health = {p['instance_id']: p['underruns'] for p in before['plugin_health']}
        new_health = {p['instance_id']: p['underruns'] for p in after['plugin_health']}
        if old_health.keys() != new_health.keys():
            raise RuntimeError('hosted plugin identities changed during window')
        underruns = sum(counter_delta(value, new_health[key]) for key, value in old_health.items())
        engine = after['metrics']['engine']
        rate = self.args.sample_rate
        actual = after['metrics']['backend']['actual_buffer_size']
        actual_rate = after['metrics']['backend']['actual_sample_rate']
        if actual_rate != rate:
            raise RuntimeError(f'sample rate mismatch {actual_rate} != {rate}')
        if actual != buffer:
            raise RuntimeError(f'buffer mismatch {actual} != {buffer}')
        advanced = after['transport']['position_sample'] - before['transport']['position_sample']
        valid = label != 'playing' or (advanced > 0 and before['transport']['playing'] and after['transport']['playing'])
        result = dict(label=label, buffer=buffer, mode=label, children=len(before['plugin_health']),
                      status='ok' if valid else 'stalled', transport_advanced_samples=advanced,
                      engine_xrun_delta=counter_delta(before['metrics']['engine']['xrun_count'], engine['xrun_count']),
                      sandbox_underruns=underruns,
                      host_p50_ns=engine['callback_median_ns'], host_p99_ns=engine['callback_p99_ns'],
                      host_max_ns=engine['callback_worst_ns'], budget_ns=buffer/rate*1e9,
                      host_p50_budget_ratio=engine['callback_median_ns']/(buffer/rate*1e9),
                      host_p99_budget_ratio=engine['callback_p99_ns']/(buffer/rate*1e9),
                      host_max_budget_ratio=engine['callback_worst_ns']/(buffer/rate*1e9),
                      user_cores=cpu['user_cores'], sys_cores=cpu['sys_cores'],
                      callback_scope='End-of-window runtime_metrics rolling ring (4096 callbacks), NOT exact window percentiles.',
                      before=before, after=after, process_tree=cpu)
        return result


def parser(description, synthetic):
    p = argparse.ArgumentParser(description=description)
    for name in ('floatctl', 'desktop', 'host', 'config-dir', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--buffers', default='128,256,512,1024')
    p.add_argument('--repeats', type=int, default=3)
    p.add_argument('--sample-rate', type=int, default=48000)
    p.add_argument('--start-sample', type=int, default=0)
    p.add_argument('--window', type=float, default=20)
    p.add_argument('--stopped-window', type=float, default=10)
    p.add_argument('--warmup', type=float, default=5)
    if synthetic:
        p.add_argument('--tracks', type=int, default=32)
    else:
        p.add_argument('--project', type=Path, required=True, help='Disposable COPY; never pass an original')
        p.add_argument('--project-is-copy', action='store_true', required=True)
        p.set_defaults(tracks=0)
    return p


def prepare_config(args):
    config = args.config_dir.resolve()
    marker = config / '.float-benchmark-owned'
    if config.exists() and any(config.iterdir()) and not marker.exists():
        raise ValueError('config-dir must be empty or previously created by this benchmark')
    config.mkdir(parents=True, exist_ok=True)
    marker.touch()
    args.out.mkdir(parents=True, exist_ok=True)


def configure_stopped(runtime, buffer, sample_rate):
    # Edit only our isolated settings while no runtime is using them; never runtime buffer switch.
    path = runtime.args.config_dir / 'settings.json'
    settings = json.loads(path.read_text(encoding='utf-8'))
    settings['audio']['buffer_size'] = buffer
    settings['audio']['sample_rate'] = sample_rate
    write_json(path, settings)


def make_audio(path, seconds, sample_rate):
    with wave.open(str(path), 'wb') as out:
        out.setnchannels(2); out.setsampwidth(2); out.setframerate(sample_rate)
        chunk = b''.join(struct.pack('<hh', int(2000*math.sin(2*math.pi*220*i/sample_rate)),
                                    int(2000*math.sin(2*math.pi*220*i/sample_rate)))
                         for i in range(sample_rate))
        for _ in range(math.ceil(seconds)):
            out.writeframesraw(chunk)


def populate(runtime, args):
    # Deterministic gain is an effect, not an instrument. self-CLAP executes in-process.
    # Use an actual audio clip; do not claim this fixture qualifies hosted MIDI instruments.
    source = args.out.resolve() / 'deterministic-input.wav'
    make_audio(source, args.window + args.warmup + args.start_sample/args.sample_rate + 10, args.sample_rate)
    for i in range(args.tracks):
        old = {t['track_id'] for t in runtime.rpc('state')['tracks']}
        job = f'bench-import-{i}'
        runtime.rpc('import_media_new_track', dict(path=str(source), start_sample=0, job_id=job))
        deadline = time.monotonic() + 120
        while True:
            tracks = runtime.rpc('state')['tracks']
            added = [t for t in tracks if t['track_id'] not in old]
            if len(added) == 1 and added[0].get('clips'):
                track = added[0]['track_id']
                break
            if time.monotonic() > deadline:
                raise TimeoutError('audio import did not produce a clip')
            time.sleep(0.1)
        runtime.rpc('apply_batch', {'batch': {'label': 'Benchmark sandbox effect', 'commands': [
            {'kind': 'insert_effect', 'payload': dict(track=track, instance=str(uuid.uuid4()),
                plugin_id='vst3:dev.floatdaw.sandbox-gain-test', at=0)}]}})
    runtime.rpc('save_project')
    state = runtime.rpc('state')
    health = [h for t in state['tracks'] for h in t.get('plugin_health', [])]
    if len(health) != args.tracks:
        raise RuntimeError(f'expected {args.tracks} hosted effects, got {len(health)}')


def run(args, synthetic):
    if args.repeats < 1 or min(args.window, args.stopped_window) <= 0 or args.warmup < 0 or (synthetic and args.tracks < 1):
        raise ValueError('invalid repeat/window/warmup')
    if (args.out / 'summary.json').exists():
        raise ValueError('output already contains results: use a fresh --out')
    prepare_config(args)
    project = args.out.resolve() / 'synthetic.floatproj' if synthetic else args.project.resolve()
    if synthetic and project.exists():
        raise ValueError('synthetic output project already exists: use a fresh --out')
    if not synthetic and not project.exists():
        raise ValueError('project copy does not exist')
    runtime = Runtime(args, project)
    try:
        runtime.launch(new=synthetic)
        # Ensure the real project and null backend use the requested rate.
        settings = runtime.rpc('get_app_settings')
        if runtime.rpc('state')['sample_rate'] != args.sample_rate:
            raise RuntimeError('project sample rate differs from --sample-rate')
        if synthetic:
            populate(runtime, args)
    finally:
        runtime.shutdown()
    write_json(args.config_dir / 'settings.json', settings)
    buffers = [int(b) for b in args.buffers.split(',')]
    rows = []
    failed = False
    for repeat in range(args.repeats):
        for buffer in (buffers if repeat % 2 == 0 else list(reversed(buffers))):
            configure_stopped(runtime, buffer, args.sample_rate)
            stem = args.out / f'b{buffer}-r{repeat+1}'
            record: dict[str, Any] = dict(buffer=buffer, repeat=repeat+1,
                          provenance=provenance(dict(floatctl=args.floatctl, desktop=args.desktop, host=args.host)), windows=[])
            try:
                runtime.last_window_evidence = None
                runtime.launch()
                runtime.rpc('transport_control', {'action': {'action': 'stop'}})
                time.sleep(args.warmup)
                if synthetic:
                    assert runtime.process is not None
                    hosts = [p for p in runtime.process.children(recursive=True) if 'float-plugin-host' in p.name()]
                    if len(hosts) != args.tracks:
                        raise RuntimeError(f'expected {args.tracks} actual child processes, got {len(hosts)}')
                stopped = runtime.window('stopped', args.stopped_window, buffer)
                record['windows'].append(stopped)
                rows.append(stopped)
                runtime.rpc('transport_control', {'action': {'action': 'seek', 'sample': args.start_sample}})
                runtime.rpc('transport_control', {'action': {'action': 'play'}})
                time.sleep(args.warmup)
                playing = runtime.window('playing', args.window, buffer)
                record['windows'].append(playing)
                rows.append(playing)
                if playing['status'] != 'ok':
                    raise RuntimeError('stalled transport: rejected, evidence retained')
                if synthetic:
                    capture_cmd = [str(args.floatctl.resolve()), '--project', str(project),
                                   'capture', str(stem.with_suffix('.wav').resolve()), '--seconds', '0.25']
                    capture = subprocess.run(capture_cmd, env=runtime.env, capture_output=True, text=True, timeout=30)
                    if capture.returncode:
                        raise RuntimeError('capture validation failed: ' + capture.stderr)
                    record['audio_validation'] = json.loads(capture.stdout)
                    if record['audio_validation']['peak'] <= 0:
                        raise RuntimeError('synthetic audio is silent: rejected')
                record['status'] = 'ok'
            except Exception as exc:
                failed = True
                record.update(status='failed', error=str(exc))
                if hasattr(runtime, 'last_window_evidence'):
                    record['last_window_evidence'] = runtime.last_window_evidence
                for window in record['windows']:
                    window['run_status'] = 'failed'
                if not record['windows']:
                    rows.append(dict(buffer=buffer, children=args.tracks, mode='setup', status='failed'))
            finally:
                write_json(stem.with_suffix('.json'), record)
                save_summary(args.out, rows)
                runtime.shutdown()
            print(json.dumps(dict(path=str(stem.with_suffix('.json')), status=record['status'])), flush=True)
    if failed:
        raise SystemExit(1)
