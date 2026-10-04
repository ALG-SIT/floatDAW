#!/usr/bin/env python3
"""Verify an installed Float DAW from an unrelated working directory.

Uses only the installed CLI/runtime/helpers. Isolated project/config, CommandBus
MIDI creation, render, capture, save, restart, and no credential output.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import time
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--install-root', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin-id', default='builtin:float.synth')
    args = parser.parse_args()
    install = args.install_root.resolve()
    binaries = install / 'Contents/MacOS' if install.suffix == '.app' else install
    suffix = '.exe' if os.name == 'nt' else ''
    cli = binaries / ('floatctl' + suffix)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    project = out / 'installed-verification.floatproj'
    env = dict(os.environ)
    for key in ('FLOAT_DESKTOP_BIN', 'FLOAT_PLUGIN_HOST', 'FLOAT_PLUGIN_HOST_PATH',
                'FLOAT_VST3_SCANNER', 'FLOAT_DISABLED_PLUGIN_BACKENDS', 'FLOAT_VST3_SEARCH_PATHS'):
        env.pop(key, None)
    env.update(FLOAT_CONFIG_DIR=str(out / 'config'), FLOAT_VST3_CACHE_DIR=str(out / 'scan-cache'))
    report = {'install_root': str(install), 'installed_cli': str(cli), 'plugin_id': args.plugin_id, 'passed': False,
              'sample_rate': 48000, 'backend': 'NullBackend'}
    active_pid = None

    def invoke(arguments, timeout=60):
        result = subprocess.run([str(cli), *arguments], cwd=out, env=env,
                                capture_output=True, text=True, timeout=timeout)
        if result.returncode:
            raise RuntimeError(f'{arguments[0]}: {result.stderr.strip()}')
        return result.stdout

    def call(method, params=None):
        return json.loads(invoke(['--project', str(project), method, json.dumps(params or {})]))

    def launch(new=False):
        nonlocal active_pid
        arguments = ['launch', '--project', str(project), '--no-audio', '--http-port', '0']
        if new:
            arguments.append('--new-project')
        discovery = json.loads(invoke(arguments))
        active_pid = discovery['pid']
        # Only the pid is retained; discovery includes a bearer credential.
        return active_pid

    def shutdown():
        nonlocal active_pid
        call('shutdown')
        # Discovery removal also lets this test work on Windows, where kill(0)
        # has different behavior. Relaunch retries until the session lock is released.
        deadline = time.monotonic() + 20
        while (project / '.floatdaw/automation.json').exists():
            if time.monotonic() >= deadline:
                raise RuntimeError('installed runtime did not remove discovery on shutdown')
            time.sleep(0.05)
        active_pid = None

    def preview():
        rendered = call('render_preview', {'range': {'start_sample': 0, 'end_sample': 48000}})
        audio = rendered.pop('audio')
        rendered.update(samples=len(audio), peak=max(map(abs, audio), default=0),
                        rms=math.sqrt(sum(x*x for x in audio) / max(1, len(audio))),
                        finite=all(math.isfinite(x) for x in audio))
        if not rendered['finite'] or rendered['peak'] <= 0 or rendered['rms'] <= 0:
            raise RuntimeError('installed instrument produced non-finite or silent audio')
        return rendered

    try:
        report['installed_binary_presence'] = {name: (binaries / (name + suffix)).is_file()
                                               for name in ('floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner')}
        missing = [name for name, present in report['installed_binary_presence'].items() if not present]
        if missing:
            raise RuntimeError('installed binaries missing: ' + ', '.join(missing))
        report['binary_sha256'] = {name: hashlib.sha256((binaries / (name + suffix)).read_bytes()).hexdigest()
                                   for name in ('floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner')}
        guide = invoke(['guide'])
        if 'get_command_schema' not in guide:
            raise RuntimeError('installed CLI has no bundled production guide')
        capabilities = json.loads(subprocess.check_output(
            [str(binaries / ('float-vst3-scanner' + suffix)), '--capabilities'], cwd=out, env=env, text=True))
        report['scanner_capabilities'] = capabilities
        if not capabilities.get('vst3_sdk_bridge'):
            raise RuntimeError('installed VST3 scanner is an SDK-less stub')
        report['first_pid'] = launch(True)
        description = call('describe')
        if description.get('command_schema_method') != 'get_command_schema':
            raise RuntimeError('installed runtime cannot publish its editing schema')
        schema = call('get_command_schema', {'kind': 'add_clip'})
        report['command_schema_version'] = schema['command_schema_version']
        script = out / 'powershell-utf8.jsonl'
        script.write_bytes(('\ufeff# PowerShell UTF-8 BOM\r\n'
                            + json.dumps({'method': 'get_command_schema', 'params': {'kind': 'add_clip'}})
                            + '\r\n').encode('utf-8'))
        scripted = json.loads(invoke(['--project', str(project), 'script', str(script)]))
        if len(scripted) != 1 or scripted[0].get('result') != schema:
            raise RuntimeError('installed CLI cannot read PowerShell UTF-8 JSON-lines')
        report['powershell_utf8_script'] = True
        if not args.plugin_id.startswith('builtin:'):
            catalog = json.loads(invoke(['--project', str(project), 'scan-plugins', '--seconds', '120'], timeout=130))
            report['scan_status'] = catalog['status']
            report['scan_attempts'] = catalog['scan_attempts']
            report['catalog_count'] = len(catalog['plugins'])
            (out / 'catalog.json').write_text(json.dumps(catalog, indent=2))
            plugin = next((p for p in catalog['plugins'] if p['id'] == args.plugin_id), None)
            if plugin is None or not plugin['available'] or not plugin['enabled']:
                raise RuntimeError('requested installed plugin is unavailable')
            report['catalog_plugin'] = plugin['name']
        track, instance, clip = (str(uuid.uuid4()) for _ in range(3))
        call('apply_batch', {'batch': {'label': 'Installed headless acceptance', 'commands': [
            {'kind': 'add_track', 'payload': {'id': track, 'kind': 'midi', 'name': 'Installed acceptance'}},
            {'kind': 'insert_effect', 'payload': {'track': track, 'instance': instance, 'plugin_id': args.plugin_id, 'at': 0}},
            {'kind': 'add_clip', 'payload': {'track': track, 'clip': clip,
                'placement': {'type': 'musical', 'start': 0}, 'extent': {'type': 'musical', 'len': 3840000},
                'content': {'type': 'midi', 'value': {'notes': [
                    {'start': i*960000, 'len': 720000, 'key': note, 'velocity': 80}
                    for i, note in enumerate([60, 64, 67, 72])], 'events': [], 'local_start': 0, 'local_len': 3840000}}}}
        ]}})
        report['before'] = preview()
        call('play')
        try:
            capture = json.loads(invoke(['--project', str(project), 'capture', str(out / 'capture.wav'), '--seconds', '1']))
        finally:
            call('stop')
        report['capture'] = capture
        if capture['non_finite'] or capture['dropped_samples'] or capture['peak'] <= 0:
            raise RuntimeError('installed realtime capture failed')
        call('save_project')
        saved = call('state')
        if saved['has_unsaved_changes'] or saved['plugin_state_capture_incomplete']:
            raise RuntimeError('installed project/plugin state was not fully saved')
        shutdown()
        deadline = time.monotonic() + 10
        while True:
            try:
                report['second_pid'] = launch()
                break
            except RuntimeError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
        restored = call('state')
        report['revision'] = restored['revision']
        if not any(t['track_id'] == track and any(e['id'] == instance for e in t['effects']) for t in restored['tracks']):
            raise RuntimeError('installed saved track/plugin did not survive restart')
        report['after'] = preview()
        report['plugin_health'] = [h for t in restored['tracks'] for h in t['plugin_health']]
        if any(h['status'] != 'available' for h in report['plugin_health']):
            raise RuntimeError('installed plugin degraded after restart')
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
    finally:
        if active_pid is not None:
            try:
                shutdown()
            except Exception as error:
                report['shutdown_error'] = str(error)
                report['passed'] = False
        (out / 'report.json').write_text(json.dumps(report, indent=2))
    print(json.dumps({'passed': report['passed'], 'report': str(out / 'report.json'), 'error': report.get('error')}))
    if not report['passed']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
