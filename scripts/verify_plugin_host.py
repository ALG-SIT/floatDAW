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

    def call(method, params=None):
        result = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                                env=env, capture_output=True, text=True, timeout=45)
        if result.returncode:
            raise RuntimeError(f'{method}: {result.stderr.strip()}')
        return json.loads(result.stdout)

    def launch(new):
        command = [cli, 'launch', '--project', str(project), '--no-audio', '--http-port', '0']
        if new:
            command.append('--new-project')
        with (out / 'runtime.log').open('a') as log:
            discovery = json.loads(subprocess.check_output(command, env=env, text=True, stderr=log, timeout=60))
            return {'pid': discovery['pid']}  # Never persist the per-launch bearer token.

    def shutdown(pid):
        call('shutdown')
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.05)
        raise RuntimeError('runtime did not exit and release its session lock')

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
        if not report['health_before'] or report['health_before'][0]['status'] != 'available':
            raise RuntimeError('plugin did not instantiate; degraded playback is not a pass')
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
        (out / 'report.json').write_text(json.dumps(report, indent=2))
    print(json.dumps({'report':str(out/'report.json'),'passed':report['passed'],'error':report.get('error')}))
    if not report['passed']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
