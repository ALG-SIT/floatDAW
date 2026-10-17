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

DEFAULT_CALL_TIMEOUT_SECONDS = 45
# The sandbox restore path is allowed 90 seconds; leave a bounded margin for
# command dispatch and project persistence around a preset restore.
PLUGIN_STATE_TIMEOUT_SECONDS = 150


def classify_realtime_capture(capture, health_before, health_after):
    """Separate audible output, host health, and real-time performance gates."""
    capture['plugin_underrun_delta'] = health_after.get('underruns', 0) - health_before.get('underruns', 0)
    capture['audio_passed'] = (capture['non_finite'] == 0 and capture['dropped_samples'] == 0
                               and capture['peak'] > 0 and capture['rms'] > 0)
    capture['performance_passed'] = capture['xrun_delta'] == 0 and capture['plugin_underrun_delta'] == 0
    capture['host_health_passed'] = health_after.get('status') == 'available'
    capture['passed'] = (capture['audio_passed'] and capture['performance_passed']
                       and capture['host_health_passed'])
    return capture


def load_requested_preset(call, instance_id, plugin_id, revision, preset_id=None,
                          preset_query=None):
    """Load an explicit preset ID directly, or search when only a query was given."""
    preset_search = None
    selected_id = preset_id
    if preset_query is not None:
        preset_search = call('agent_call', {'method': 'list_plugin_presets', 'params': {
            'plugin': plugin_id, 'query': preset_query, 'limit': 10}})
        matches = [preset for preset in preset_search.get('presets', [])
                   if preset.get('plugin_id', '').casefold() == plugin_id.casefold()]
        selected = matches[0] if matches else None
        if selected is None:
            raise RuntimeError('no existing compatible preset matched the requested query')
        selected_id = selected['preset_id']
    if selected_id is None:
        raise ValueError('preset_id or preset_query is required')
    preset_load = call('agent_call', {'method': 'load_plugin_preset', 'params': {
        'instance_id': instance_id, 'preset_id': selected_id,
        'expected_revision': revision}}, timeout=PLUGIN_STATE_TIMEOUT_SECONDS)
    return preset_search, preset_load


def save_project_after_plugin_state_change(call):
    """Save after a plug-in state transition with the sandbox restore bound."""
    return call('save_project', timeout=PLUGIN_STATE_TIMEOUT_SECONDS)


def process_descendants(parent_pid):
    """Return the PIDs in a process tree rooted at an owned launcher process."""
    rows = subprocess.check_output(
        ['ps', '-axo', 'pid=,ppid='], text=True).splitlines()
    processes = []
    for row in rows:
        fields = row.split()
        if len(fields) == 2:
            processes.append((int(fields[0]), int(fields[1])))
    descendants = {parent_pid}
    for _ in range(len(processes)):
        children = {pid for pid, ppid in processes if ppid in descendants}
        if children.issubset(descendants):
            break
        descendants.update(children)
    return sorted(descendants - {parent_pid})


def terminate_process_tree(parent_pid, grace_seconds=3):
    """Stop only descendants created by the specified failed launcher."""
    descendants = process_descendants(parent_pid)
    pids = [*descendants, parent_pid]
    for pid in [*reversed(descendants), parent_pid]:
        try:
            os.kill(pid, 15)
        except ProcessLookupError:
            pass
    deadline = time.monotonic() + grace_seconds
    remaining = list(pids)
    while remaining and time.monotonic() < deadline:
        remaining = [pid for pid in remaining if _process_is_alive(pid)]
        if remaining:
            time.sleep(0.05)
    for pid in remaining:
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass
    return pids


def _process_is_alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def launch_runtime(command, env, stderr, timeout=PLUGIN_STATE_TIMEOUT_SECONDS,
                   cleanup_descendants=terminate_process_tree):
    """Launch floatctl and clean up any detached runtime if startup fails."""
    process = subprocess.Popen(
        command, env=env, stdout=subprocess.PIPE, stderr=stderr, text=True)
    stdout = ''
    try:
        stdout, _ = process.communicate(timeout=timeout)
        if process.returncode:
            raise RuntimeError(f'floatctl launch exited with status {process.returncode}')
        discovery = json.loads(stdout)
        if not isinstance(discovery.get('pid'), int):
            raise RuntimeError('runtime launch did not return a process ID')
        return discovery
    except BaseException as error:
        # floatctl normally remains the runtime's parent until it prints the
        # discovery record. If it exits abnormally after detaching, clean up
        # the reported runtime PID directly as well as the launcher tree.
        partial_stdout = getattr(error, 'output', None) or stdout
        if isinstance(partial_stdout, bytes):
            partial_stdout = partial_stdout.decode(errors='replace')
        cleanup_pids = {process.pid}
        try:
            discovery = json.loads(partial_stdout)
            runtime_pid = discovery.get('pid') if isinstance(discovery, dict) else None
            if isinstance(runtime_pid, int):
                cleanup_pids.add(runtime_pid)
        except (TypeError, ValueError):
            pass
        for pid in cleanup_pids:
            try:
                cleanup_descendants(pid)
            except Exception:
                pass
        if process.poll() is None:
            process.kill()
        try:
            process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin-id', required=True)
    parser.add_argument('--role', choices=['instrument', 'effect'], required=True)
    parser.add_argument('--parameter', help='Optional parameter ID=value to verify via CommandBus and reload')
    parser.add_argument('--scan-seconds', type=int, default=180,
                        help='Bounded catalog scan budget before instantiation')
    parser.add_argument('--config-dir', type=Path,
                        help='Reuse a dedicated audit config directory and its scanner cache')
    presets = parser.add_mutually_exclusive_group()
    presets.add_argument('--preset-id', help='Load an existing preset_id returned by list_plugin_presets')
    presets.add_argument('--preset-query', help='Find and load the first existing preset matching these words')
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    config = args.config_dir.resolve() if args.config_dir else out / 'config'
    config.mkdir(parents=True, exist_ok=True)
    project = out / 'verification.floatproj'
    binaries = args.bin_dir.resolve()
    cli = str(binaries / 'floatctl')
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(config), FLOAT_PLUGIN_HOST=str(binaries / 'float-plugin-host'),
               FLOAT_DISABLE_SOUND_CAPTURE='1')
    report = {'plugin_id': args.plugin_id, 'role': args.role, 'backend': 'NullBackend',
              'binary_sha256': hashlib.sha256((binaries / 'float-desktop').read_bytes()).hexdigest(),
              'sample_rate': 48000, 'passed': False,
              'host_binary_sha256': hashlib.sha256((binaries / 'float-plugin-host').read_bytes()).hexdigest(),
              'scanner_binary_sha256': hashlib.sha256((binaries / 'float-vst3-scanner').read_bytes()).hexdigest()}
    launched = False
    owned_runtime_pids = set()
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

    def call(method, params=None, timeout=DEFAULT_CALL_TIMEOUT_SECONDS):
        if active_runtime_pid is not None:
            observed_child_pids.update(plugin_host_descendants(active_runtime_pid))
        result = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                                env=env, capture_output=True, text=True, timeout=timeout)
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
            discovery = launch_runtime(
                command,
                env,
                log,
                PLUGIN_STATE_TIMEOUT_SECONDS,
                terminate_process_tree,
            )
            active_runtime_pid = discovery['pid']
            owned_runtime_pids.add(discovery['pid'])
            return {'pid': discovery['pid']}  # Never persist the per-launch bearer token.

    def shutdown(pid):
        nonlocal active_runtime_pid
        owned_children = process_descendants(pid)
        owned_runtime_pids.update(owned_children)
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
        owned_remaining = [owned_pid for owned_pid in owned_children
                           if _process_is_alive(owned_pid)]
        report['lifecycle'][-1]['owned_processes_after_shutdown'] = owned_remaining
        if remaining or owned_remaining:
            raise RuntimeError(
                f'sandbox processes remained after shutdown: {sorted(set(remaining + owned_remaining))}'
            )
        for owned_pid in (pid, *owned_children, *process_descendants(pid)):
            owned_runtime_pids.discard(owned_pid)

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
        health_before = call('state')
        before_health = next((h for t in health_before['tracks'] for h in t['plugin_health']
                              if h['instance_id'] == instance), {})
        transport_before = health_before.get('transport')
        call('capture_start', {'path': str(out / f'{name}-rt.wav')})
        capture_started = time.monotonic()
        try:
            call('transport_control', {'action': {'action': 'play'}})
            time.sleep(2)
        finally:
            call('transport_control', {'action': {'action': 'stop'}})
            capture = call('capture_stop')
        capture['wall_seconds'] = time.monotonic() - capture_started
        after = call('runtime_metrics')
        capture['xrun_delta'] = after['engine']['xrun_count'] - before['engine']['xrun_count']
        capture['runtime_metrics'] = after
        state = call('state')
        capture['transport_before'] = transport_before
        capture['transport_after'] = state.get('transport')
        capture['captured_frames'] = capture.get('frames', capture.get('sample_frames'))
        capture['plugin_health'] = [h for t in state['tracks'] for h in t['plugin_health'] if h['instance_id'] == instance]
        after_health = capture['plugin_health'][0] if capture['plugin_health'] else {}
        return classify_realtime_capture(capture, before_health, after_health)

    try:
        report['launch'] = launch(True)
        launched = True
        # Plugin IDs are only meaningful after the host's own scanner has
        # discovered them. A caller-provided ID alone is not evidence that the
        # DAW can load the installed bundle.
        cached_catalog = call('get_plugin_catalog') if args.config_dir else None
        if cached_catalog and cached_catalog.get('status', {}).get('phase') == 'ready':
            report['catalog'] = cached_catalog
            report['catalog_source'] = 'shared_ready_cache'
        else:
            report['catalog'] = json.loads(subprocess.check_output(
                [cli, '--project', str(project), 'scan-plugins', '--seconds', str(args.scan_seconds)],
                env=env, text=True, stderr=subprocess.STDOUT, timeout=args.scan_seconds + 30))
            report['catalog_source'] = 'runtime_scan'
        candidate = next((plugin for plugin in report['catalog'].get('plugins', [])
                          if plugin.get('id') == args.plugin_id), None)
        report['catalog_plugin'] = candidate
        if candidate is None or not candidate.get('available') or not candidate.get('enabled'):
            raise RuntimeError('requested plugin is absent, unavailable, or disabled in the scanned catalog')
        if args.role == 'instrument' and candidate.get('role') != 'instrument':
            raise RuntimeError(f"requested instrument has catalog role {candidate.get('role')!r}")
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
        if args.preset_id or args.preset_query:
            state_before_preset = call('state')
            report['preset_search'], report['preset_load'] = load_requested_preset(
                call, instance, args.plugin_id, state_before_preset['revision'],
                preset_id=args.preset_id, preset_query=args.preset_query)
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
        save_project_after_plugin_state_change(call)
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
            problems = []
            if not report['health_after'] or report['health_after'][0].get('status') != 'available':
                problems.append('plugin health degraded after save/reload')
            if not report['rt_before']['audio_passed'] or not report['rt_after']['audio_passed']:
                problems.append('real-time audio was silent, non-finite, or dropped samples')
            if not report['rt_before']['performance_passed'] or not report['rt_after']['performance_passed']:
                problems.append('real-time xrun or plugin underrun increased')
            if not all(report[key]['finite'] and report[key]['peak'] > 0 and report[key]['rms'] > 0
                       for key in ('before', 'after')):
                problems.append('offline render was silent or non-finite')
            report['error'] = '; '.join(problems) or 'plugin lifecycle acceptance failed'
    except Exception as error:
        report['error'] = str(error)
    finally:
        if launched:
            try:
                shutdown(report.get('reload', report['launch'])['pid'])
            except Exception as error:
                report['shutdown_error'] = str(error)
                report['passed'] = False
                for pid in tuple(owned_runtime_pids):
                    try:
                        terminate_process_tree(pid)
                    except Exception:
                        pass
                    owned_runtime_pids.discard(pid)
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
