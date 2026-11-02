#!/usr/bin/env python3
"""Opt-in destructive-on-copy VST3 project save probe; never modifies SOURCE.

Requires macOS, an SDK-enabled same-tree floatctl/desktop/helper, installed plugins,
and a reference project containing Ozone 11 Equalizer and loaded Kontakt instances.
All output, including an APFS clone, is written into a new private output directory.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

from verify_plugin_host import launch_runtime, process_descendants, terminate_process_tree


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--bin-dir', required=True, type=Path)
    p.add_argument('--source', required=True, type=Path)
    p.add_argument('--output', required=True, type=Path)
    args = p.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    project = out / 'private.floatproj'
    subprocess.run(['cp', '-cRp', str(args.source.resolve()), str(project)], check=True)
    subprocess.run(['chmod', '-R', 'u+w', str(project)], check=True)
    binaries = args.bin_dir.resolve()
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(out / 'config'),
               FLOAT_PLUGIN_HOST=str(binaries / 'float-plugin-host'), FLOAT_SANDBOX_DIAGNOSTICS='1')
    (out / 'config').mkdir()
    cli = str(binaries / 'floatctl')
    report = {'passed': False, 'steps': {}}
    pid = None
    def call(method, params=None):
        proc = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                              env=env, capture_output=True, text=True, timeout=180)
        if proc.returncode:
            raise RuntimeError(f'{method}: {proc.stderr}')
        return json.loads(proc.stdout)
    def launch():
        nonlocal pid
        with (out / 'runtime.log').open('a') as log:
            pid = launch_runtime([cli, 'launch', '--project', str(project), '--no-audio', '--http-port', '0'], env, log, 180)['pid']
    def blobs():
        found = {}
        def visit(value):
            if isinstance(value, dict):
                plugin = value.get('plugin_id')
                ref = value.get('state_ref')
                if isinstance(plugin, dict) and plugin.get('backend') == 'vst3' and isinstance(ref, dict):
                    key = ref['hash']
                    data = (project / 'blobs' / 'plugin_state' / key).read_bytes()
                    found[value['id']] = {'ref': key, 'sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data)}
                for child in value.values():
                    visit(child)
            elif isinstance(value, list):
                for child in value:
                    visit(child)
        visit(json.loads((project / 'project.json').read_text()))
        return found
    def stop():
        nonlocal pid
        assert pid is not None
        children = process_descendants(pid)
        call('shutdown')
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                pid = None
                return
            time.sleep(.1)
        raise RuntimeError(f'runtime did not exit; owned children: {children}')
    try:
        launch()
        state = call('state')
        effects = [e for t in state['tracks'] for e in t['effects']]
        report['steps']['effect_candidates'] = effects
        ozone = next((e for e in effects if 'efbe56f5-232c-4a24-b9d0-5f1ef7b4fb38' == e.get('id') or 'Ozone 11 Equalizer.vst3' in str(e)), None)
        if ozone is None:
            raise RuntimeError('Ozone instance missing from runtime track effects')
        instance = ozone['id']
        report['steps']['ozone_instance'] = instance
        report['steps']['initial_health'] = [h for t in state['tracks'] for h in t['plugin_health']]
        editor = call('get_plugin_editor_state', {'instance_id': instance})
        report['steps']['editor_before'] = editor
        parameter = next(x for x in editor['parameters'] if isinstance(x.get('value'), (int, float)) and x['maximum'] > x['minimum'])
        lo, hi = parameter['minimum'], parameter['maximum']
        value = lo + (hi - lo) * (0.37 if parameter['value'] != lo + (hi-lo)*0.37 else 0.63)
        report['steps']['parameter'] = {'id': parameter['id'], 'value': value}
        report['steps']['edit'] = call('set_plugin_editor_parameter', {'instance_id': instance, 'param_id': parameter['id'], 'value': value, 'base_revision': editor['revision']})
        report['steps']['save'] = call('save_project')
        saved = call('query_state')
        report['steps']['saved_query'] = saved
        if saved['plugin_state_capture_incomplete'] or saved['has_unsaved_changes']:
            raise RuntimeError('save incomplete or project dirty after parameter edit')
        report['steps']['blobs_before_loop'] = blobs()
        stop()
        launch()
        after = call('get_plugin_editor_state', {'instance_id': instance})
        report['steps']['editor_after'] = after
        actual = next(x['value'] for x in after['parameters'] if x['id'] == parameter['id'])
        if abs(actual - value) > 1e-5:
            raise RuntimeError(f'parameter mismatch after restart: expected {value}, got {actual}')
        report['steps']['parameter_restored'] = actual
        report['steps']['loop'] = call('transport_control', {'action': {'action': 'set_loop', 'enabled': True, 'start_sample': 0, 'end_sample': 48000}})
        call('transport_control', {'action': {'action': 'play'}})
        positions = []
        for _ in range(25):
            positions.append(call('state')['transport']['position_sample'])
            time.sleep(.1)
        report['steps']['loop_positions'] = positions
        call('transport_control', {'action': {'action': 'stop'}})
        report['steps']['blobs_before_loop_save'] = blobs()
        report['steps']['loop_save'] = call('save_project')
        report['steps']['loop_query'] = call('query_state')
        report['steps']['blobs_after_loop'] = blobs()
        wrap = next((i for i in range(1, len(positions)) if positions[i] < positions[i - 1]), None)
        if wrap is None or not any(positions[i] > positions[i - 1] for i in range(wrap + 1, len(positions))):
            raise RuntimeError(f'loop wrap and subsequent playhead advance not observed: {positions}')
        if report['steps']['loop_query']['plugin_state_capture_incomplete']:
            report['steps']['per_instance_blob_preservation'] = {key: value == report['steps']['blobs_after_loop'].get(key) for key, value in report['steps']['blobs_before_loop_save'].items()}
            report['steps']['failed_capture_dirty'] = report['steps']['loop_query']['has_unsaved_changes']
            raise RuntimeError('capture incomplete after loop; see blob-preservation and dirty evidence')
        # Projected editor values can be restored by overrides without vendor state.
        # An independent helper read of the saved blob is a separate mandatory gate.
        raise RuntimeError('loop passed; independent vendor-state read has not been performed by this script')
    except Exception as error:
        report['error'] = str(error)
    finally:
        if pid is not None:
            try:
                stop()
            except Exception as error:
                report['shutdown_error'] = str(error)
                terminate_process_tree(pid)
        (out / 'report.json').write_text(json.dumps(report, indent=2))
        print(json.dumps({'passed': report['passed'], 'error': report.get('error'), 'report': str(out / 'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
