#!/usr/bin/env python3
"""Exercise one installed plug-in through real headless hosting, save and reload.

Keeps unavailable/demo/empty instruments distinguishable from successful audio.
Each run owns its config and project; never edits a user's project or library.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import time
import subprocess
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin-id', required=True)
    parser.add_argument('--role', choices=['instrument', 'effect'], required=True)
    parser.add_argument('--parameter', help='Optional parameter ID=value to verify via CommandBus and reload')
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    config = out / 'config'
    config.mkdir()
    project = out / 'verification.floatproj'
    binaries = args.bin_dir.resolve()
    cli = str(binaries / 'floatctl')
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(config), FLOAT_PLUGIN_HOST=str(binaries / 'float-plugin-host'))
    report = {'plugin_id': args.plugin_id, 'role': args.role, 'backend': 'NullBackend',
              'binary_sha256': hashlib.sha256((binaries / 'float-desktop').read_bytes()).hexdigest(),
              'sample_rate': 48000, 'passed': False,
              'host_binary_sha256': hashlib.sha256((binaries / 'float-plugin-host').read_bytes()).hexdigest(),
              'scanner_binary_sha256': hashlib.sha256((binaries / 'float-vst3-scanner').read_bytes()).hexdigest()}
    launched = False
    report['lifecycle'] = []
    observed_child_pids = set()
    active_runtime_pid = None
    started_at = time.time()

    def sandbox_crash_reports():
        """Correlate macOS crash reports with children observed during this run."""
        if not hasattr(os, 'uname') or os.uname().sysname != 'Darwin':
            return []
        child_pids = observed_child_pids
        if not child_pids:
            return []
        crash_dir = Path.home() / 'Library/Logs/DiagnosticReports'
        crashes = []
        for path in crash_dir.glob('float-plugin-host-*.ips'):
            try:
                if path.stat().st_mtime < started_at - 1:
                    continue
                payload = json.loads(path.read_text().split('\n', 1)[1])
            except (OSError, ValueError, IndexError):
                continue
            if payload.get('pid') in child_pids:
                crashes.append({'pid': payload['pid'], 'path': str(path),
                                'exception': payload.get('exception'),
                                'termination': payload.get('termination')})
        return crashes

    def plugin_host_descendants(parent_pid):
        """Find sandbox children before their parent exits and they are reparented."""
        rows = subprocess.check_output(
            ['ps', '-axo', 'pid=,ppid=,comm='], text=True).splitlines()
        processes = []
        for row in rows:
            fields = row.strip().split(maxsplit=2)
            if len(fields) == 3:
                processes.append((int(fields[0]), int(fields[1]), fields[2]))
        descendants = {parent_pid}
        for _ in range(4):
            descendants.update(pid for pid, ppid, _ in processes if ppid in descendants)
        return sorted(pid for pid, _, command in processes
                      if pid in descendants and Path(command).name == 'float-plugin-host')

    def living_plugin_hosts(pids):
        if not pids:
            return []
        rows = subprocess.run(
            ['ps', '-p', ','.join(map(str, pids)), '-o', 'pid=,comm='],
            text=True, capture_output=True, check=False).stdout.splitlines()
        return sorted(int(fields[0]) for row in rows
                      if len(fields := row.strip().split(maxsplit=1)) == 2
                      and Path(fields[1]).name == 'float-plugin-host')

    def call(method, params=None):
        if active_runtime_pid is not None:
            observed_child_pids.update(plugin_host_descendants(active_runtime_pid))
        result = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                                env=env, capture_output=True, text=True, timeout=45)
        if active_runtime_pid is not None:
            observed_child_pids.update(plugin_host_descendants(active_runtime_pid))
        if result.returncode:
            raise RuntimeError(f'{method}: {result.stderr.strip()}')
        return json.loads(result.stdout)

    def launch(new):
        nonlocal active_runtime_pid
        command = [cli, 'launch', '--project', str(project), '--no-audio', '--http-port', '0']
        if new:
            command.append('--new-project')
        with (out / 'runtime.log').open('a') as log:
            discovery = json.loads(subprocess.check_output(command, env=env, text=True, stderr=log, timeout=60))
            active_runtime_pid = discovery['pid']
            return {'pid': discovery['pid']}  # Never persist the per-launch bearer token.

    def shutdown(pid):
        nonlocal active_runtime_pid
        child_pids = plugin_host_descendants(pid)
        observed_child_pids.update(child_pids)
        shutdown_started = time.monotonic()
        call('shutdown')
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.05)
        else:
            raise RuntimeError('runtime did not exit and release its session lock')
        deadline = time.monotonic() + 10
        remaining = living_plugin_hosts(child_pids)
        while remaining and time.monotonic() < deadline:
            time.sleep(0.05)
            remaining = living_plugin_hosts(child_pids)
        report['lifecycle'].append({'sandbox_pids_before_shutdown': child_pids,
                                    'sandbox_pids_after_shutdown': remaining,
                                    'shutdown_seconds': time.monotonic() - shutdown_started})
        active_runtime_pid = None
        if remaining:
            raise RuntimeError(f'sandbox child process remained after shutdown: {remaining}')

    def render(name):
        result = call('render_preview', {'range': {'start_sample': 0, 'end_sample': 96000}})
        audio = result.pop('audio')
        finite = all(math.isfinite(value) for value in audio)
        peak = max(map(abs, audio), default=0)
        rms = math.sqrt(sum(value * value for value in audio) / max(1, len(audio)))
        result.update(peak=peak, rms=rms, finite=finite, samples=len(audio))
        data = struct.pack(f'<{len(audio)}f', *audio)
        header = struct.pack('<4sI4s4sIHHIIHH4sI', b'RIFF',36+len(data), b'WAVE',b'fmt ',16,
                             3,2,48000,48000*8,8,32,b'data',len(data))
        (out / f'{name}.wav').write_bytes(header+data)
        return result

    def capture_realtime(name):
        call('transport_control', {'action': {'action': 'stop'}})
        call('transport_control', {'action': {'action': 'seek', 'sample': 0}})
        before = call('runtime_metrics')
        call('capture_start', {'path': str(out / f'{name}-rt.wav')})
        try:
            call('transport_control', {'action': {'action': 'play'}})
            time.sleep(2)
        finally:
            call('transport_control', {'action': {'action': 'stop'}})
            capture = call('capture_stop')
        after = call('runtime_metrics')
        capture['xrun_delta'] = after['engine']['xrun_count'] - before['engine']['xrun_count']
        capture['runtime_metrics'] = after
        state = call('state')
        capture['plugin_health'] = [h for t in state['tracks'] for h in t['plugin_health'] if h['instance_id'] == instance]
        capture['passed'] = (capture['non_finite'] == 0 and capture['dropped_samples'] == 0
                             and capture['peak'] > 0 and capture['rms'] > 0
                             and len(capture['plugin_health']) == 1
                             and capture['plugin_health'][0]['status'] == 'available')
        return capture

    try:
        report['launch'] = launch(True)
        launched = True
        track, instance, clip = (str(uuid.uuid4()) for _ in range(3))
        commands = [{'kind':'add_track','payload':{'id':track,'kind':'midi','name':'Plugin verification'}}]
        if args.role == 'effect':
            synth = str(uuid.uuid4())
            commands.append({'kind':'insert_effect','payload':{'track':track,'instance':synth,'plugin_id':'builtin:float.synth','at':0}})
            commands.append({'kind':'set_effect_param','payload':{'instance':synth,'param_id':'gain_db','value':-24.0}})
        commands.append({'kind':'insert_effect','payload':{'track':track,'instance':instance,'plugin_id':args.plugin_id,'at':1 if args.role == 'effect' else 0}})
        commands.append({'kind':'add_clip','payload':{'track':track,'clip':clip,'placement':{'type':'musical','start':0},
            'extent':{'type':'musical','len':7680000},'content':{'type':'midi','value':{
                'notes':[{'start':n*960000,'len':720000,'key':60+n%3*4,'velocity':64} for n in range(8)],
                'events':[],'local_start':0,'local_len':7680000}}}})
        call('apply_batch', {'batch':{'label':'Installed plugin verification','commands':commands}})
        report['editor'] = call('get_plugin_editor_state', {'instance_id':instance})
        if args.parameter:
            parameter_id, raw_value = args.parameter.split('=', 1)
            parameter_value = float(raw_value)
            report['editor'] = call('set_plugin_editor_parameter', {
                'instance_id': instance, 'param_id': parameter_id, 'value': parameter_value,
                'base_revision': report['editor']['revision']})
            report['parameter_check'] = {'id': parameter_id, 'value': parameter_value}
        state = call('state')
        report['health_before'] = [h for t in state['tracks'] for h in t['plugin_health'] if h['instance_id']==instance]
        if not report['health_before'] or report['health_before'][0]['status'] in ('unavailable', 'crashed'):
            raise RuntimeError('plugin did not instantiate; degraded playback is not a pass')
        # A just-created sandbox can report one missed asynchronous block before
        # processing catches up. Continue the audio/state checks and require
        # available health at capture/reload, rather than calling that transient
        # an instantiation failure.
        report['initial_health_transient'] = report['health_before'][0]['status'] != 'available'
        report['before'] = render('before')
        report['rt_before'] = capture_realtime('before')
        call('save_project')
        saved = call('state')
        report['saved_effect'] = next(e for t in saved['tracks'] for e in t['effects'] if e['id']==instance)
        if report['saved_effect']['state_ref'] is None:
            raise RuntimeError('external plugin state was not captured')
        shutdown(report['launch']['pid'])
        launched = False
        report['reload'] = launch(False)
        launched = True
        restored = call('state')
        report['health_after'] = [h for t in restored['tracks'] for h in t['plugin_health'] if h['instance_id']==instance]
        report['editor_after'] = call('get_plugin_editor_state', {'instance_id': instance})
        if args.parameter:
            actual = next(p['value'] for p in report['editor_after']['parameters'] if p['id'] == parameter_id)
            if actual != parameter_value:
                raise RuntimeError('committed plugin parameter did not survive save/reload')
            report['parameter_check']['restored_value'] = actual
        report['after'] = render('after')
        report['rt_after'] = capture_realtime('after')
        report['passed'] = (report['health_after'][0]['status']=='available'
            and report['rt_before']['passed'] and report['rt_after']['passed']
            and all(report[key]['finite'] and report[key]['peak']>0 and report[key]['rms']>0 for key in ('before','after')))
        if not report['passed']:
            report['error'] = 'plugin unavailable or silent/non-finite after save/reload'
    except Exception as error:
        report['error'] = str(error)
    finally:
        if launched:
            try:
                shutdown(report.get('reload', report['launch'])['pid'])
            except Exception as error:
                report['shutdown_error'] = str(error)
                report['passed'] = False
        if report['lifecycle'] and hasattr(os, 'uname') and os.uname().sysname == 'Darwin':
            time.sleep(1)  # macOS writes child crash reports after process exit.
        report['sandbox_crashes'] = sandbox_crash_reports()
        if report['sandbox_crashes']:
            report['passed'] = False
            report['error'] = report.get('error') or 'sandbox child crashed during the run'
        (out / 'report.json').write_text(json.dumps(report, indent=2))
    print(json.dumps({'report':str(out/'report.json'),'passed':report['passed'],'error':report.get('error')}))
    if not report['passed']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
