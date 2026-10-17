#!/usr/bin/env python3
"""Verify automatic sound learning, local semantic retrieval, and fenced recall.

Uses a new isolated project/config and an installed MIDI instrument. A matching
local EmbeddingGemma runtime must already be configured. Never uses user music.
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
import traceback
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--seed-config', type=Path)
    parser.add_argument('--embedding-config', type=Path, required=True)
    parser.add_argument('--plugin-id', default='vst3:56535456697461766974616C00000000')
    parser.add_argument('--query', default='bright electronic synthesizer lead')
    parser.add_argument('--state-file', type=Path,
                        help='Opaque VST3 state captured after loading a UI-only instrument')
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    config = out / 'config'
    config.mkdir()
    (config / 'sound-library').mkdir()
    shutil.copy2(args.embedding_config, config / 'sound-library/embedding-runtime.json')
    source_state = args.state_file.read_bytes() if args.state_file else None
    if source_state is not None:
        class_id = args.plugin_id.removeprefix('vst3:')
        if not args.plugin_id.startswith('vst3:') or len(class_id) != 32:
            parser.error('--state-file requires a VST3 class ID')
        folder = config / 'sound-library/Acceptance'
        folder.mkdir()
        # Standard VST3 preset container, wrapping the captured opaque component.
        preset = (b'VST3' + struct.pack('<i', 1) + class_id.upper().encode('ascii')
                  + struct.pack('<q', 48 + len(source_state)) + source_state
                  + b'List' + struct.pack('<i', 1) + b'Comp'
                  + struct.pack('<qq', 48, len(source_state)))
        (folder / 'Imported sound acceptance.vstpreset').write_bytes(preset)
    if args.seed_config:
        for name in ('plugin-catalog.json', 'float-vst3-scan-cache.json'):
            source = args.seed_config / name
            if source.is_file():
                shutil.copy2(source, config / name)
    bins = args.bin_dir.resolve()
    cli = str(bins / 'floatctl')
    project = out / 'project'
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(config), FLOAT_PLUGIN_HOST=str(bins / 'float-plugin-host'))
    env.pop('FLOAT_DISABLE_SOUND_CAPTURE', None)
    report = {'passed': False, 'plugin_id': args.plugin_id,
              'binaries': {name: hashlib.sha256((bins / name).read_bytes()).hexdigest()
                           for name in ('floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner')}}
    launched = False

    def call(method, params=None, allow_failure=False):
        result = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                                env=env, text=True, capture_output=True, timeout=240)
        if result.returncode:
            if allow_failure:
                return {'rejected': True, 'error': result.stderr.strip()}
            raise RuntimeError(f'{method}: {result.stderr.strip()}')
        return json.loads(result.stdout)

    def agent(method, params=None):
        return call('agent_call', {'method': method, 'params': params or {}})

    def idle():
        deadline = time.monotonic() + 240
        while time.monotonic() < deadline:
            status = agent('get_plugin_sound_capture_status')
            if status.get('enabled') and not status.get('active') and status.get('pending') == 0:
                return status
            time.sleep(0.25)
        raise RuntimeError('sound registration did not finish within its acceptance deadline')

    try:
        launch = subprocess.run([cli, 'launch', '--project', str(project), '--new-project', '--no-audio', '--http-port', '0'],
                                env=env, text=True, capture_output=True, timeout=90, check=True)
        report['pid'] = json.loads(launch.stdout)['pid']  # No discovery token in report.
        launched = True
        catalog = call('get_plugin_catalog')
        if not any(p.get('id') == args.plugin_id for p in catalog['plugins']):
            scan = subprocess.run([cli, '--project', str(project), 'scan-plugins', '--seconds', '240'],
                                  env=env, text=True, capture_output=True, timeout=270, check=True)
            catalog = json.loads(scan.stdout)
        candidate = next(p for p in catalog['plugins'] if p['id'] == args.plugin_id)
        assert candidate['available'] and candidate['enabled'] and candidate['role'] == 'instrument'
        track, instance = str(uuid.uuid4()), str(uuid.uuid4())
        committed = call('apply_batch', {'batch': {'label': 'Sound learning acceptance', 'commands': [
            {'kind': 'add_track', 'payload': {'id': track, 'kind': 'midi', 'name': 'Source instrument'}},
            {'kind': 'insert_effect', 'payload': {'track': track, 'instance': instance, 'plugin_id': args.plugin_id, 'at': 0}},
        ]}})
        if source_state is not None:
            presets = agent('list_plugin_presets', {'plugin': args.plugin_id,
                'query': 'Imported sound acceptance', 'limit': 5})
            assert presets['presets'], 'captured UI state was not discovered'
            report['imported_state_load'] = agent('load_plugin_preset', {'instance_id': instance,
                'preset_id': presets['presets'][0]['preset_id'], 'expected_revision': committed['revision']})
            assert report['imported_state_load']['outcome'] == 'committed', report['imported_state_load']
        # A complete save captures the current vendor state; the subsequent
        # audio/model work must not mutate the live project.
        call('save_project')
        saved_revision = call('state')['revision']
        assert saved_revision >= committed['revision']
        report['registration'] = idle()
        state = call('state')
        assert state['revision'] == saved_revision, 'learning mutated the live project'
        assert len(state['tracks']) == 1, 'learning created a project track'
        manifests = list((config / 'sound-library/captured').glob('*/manifest.json'))
        assert manifests, 'first instrument state was not automatically registered'
        selected = next((p for p in manifests if source_state is None
                         or (p.parent / 'state.bin').read_bytes() == source_state), None)
        assert selected, 'the exact imported UI state was not retained'
        manifest = json.loads(selected.read_text())
        if source_state is not None:
            assert manifest['name'] == 'Imported sound acceptance', (
                'imported preset name was not retained by the captured sound',
                manifest['name'],
            )
            report['imported_state_name'] = manifest['name']
        assert manifest['status'] == 'ready', manifest['probe']
        assert manifest['frames'] == 576_000 and manifest['channels'] == 2
        assert manifest['analysis']['peak'] > 0 and manifest['analysis']['rms'] > 0
        assert manifest['embedding'] and len(manifest['embedding']['vector']) == 768
        report['sound'] = agent('get_plugin_sound', {'sound_id': manifest['sound_id']})
        report['search'] = agent('search_plugin_sounds', {'query': args.query, 'limit': 5})
        assert report['search']['search']['semantic'] is True
        assert any(sound['sound_id'] == manifest['sound_id'] for sound in report['search']['sounds'])
        report['numeric_filter'] = agent('search_plugin_sounds', {
            'query': args.query, 'numeric_filters': {'rms': {'max': 1e-10}}})
        assert report['numeric_filter']['returned'] == 0, 'numeric constraints were ignored'
        report['stale_load'] = call('agent_call', {'method': 'load_plugin_sound', 'params': {
            'instance_id': instance, 'sound_id': manifest['sound_id'], 'expected_revision': state['revision'] - 1}}, True)
        assert report['stale_load'].get('rejected'), 'stale sound recall was accepted'
        assert call('state')['revision'] == state['revision']
        report['recall'] = agent('load_plugin_sound', {'instance_id': instance,
            'sound_id': manifest['sound_id'], 'expected_revision': state['revision']})
        assert report['recall']['outcome'] == 'committed', report['recall']
        assert report['recall']['revision'] == call('state')['revision'], 'recall returned a stale revision'
        report['recall_registration'] = idle()
        # Vendor serialization may include changing internal counters; only
        # byte-identical state is deduplicated, not perceptually similar sounds.
        assert selected.is_file(), 'recall removed the original captured sound'
        # Recall into another real instance, without opening its editor.
        second_track, second_instance = str(uuid.uuid4()), str(uuid.uuid4())
        second = call('apply_batch', {'batch': {'label': 'Recall into another instance', 'commands': [
            {'kind': 'add_track', 'payload': {'id': second_track, 'kind': 'midi', 'name': 'Headless recall'}},
            {'kind': 'insert_effect', 'payload': {'track': second_track, 'instance': second_instance,
                                                'plugin_id': args.plugin_id, 'at': 0}},
            {'kind': 'add_clip', 'payload': {'track': second_track, 'clip': str(uuid.uuid4()),
                'placement': {'type': 'musical', 'start': 0}, 'extent': {'type': 'musical', 'len': 1920000},
                'content': {'type': 'midi', 'value': {'notes': [
                    {'start': 0, 'len': 960000, 'key': 60, 'velocity': 80}],
                    'events': [], 'local_start': 0, 'local_len': 1920000}}}},
        ]}})
        report['fresh_instance_recall'] = agent('load_plugin_sound', {'instance_id': second_instance,
            'sound_id': manifest['sound_id'], 'expected_revision': second['revision']})
        assert report['fresh_instance_recall']['outcome'] == 'committed', report['fresh_instance_recall']
        assert report['fresh_instance_recall']['revision'] == call('state')['revision']
        rendered = call('render_preview', {'range': {'start_sample': 0, 'end_sample': 96000}})
        audio = rendered.pop('audio')
        report['fresh_instance_audio'] = {'peak': max(map(abs, audio), default=0),
            'rms': math.sqrt(sum(v * v for v in audio) / max(1, len(audio))),
            'finite': all(math.isfinite(v) for v in audio), 'samples': len(audio)}
        assert report['fresh_instance_audio']['finite'] and report['fresh_instance_audio']['rms'] > 0
        report['fresh_instance_registration'] = idle()
        call('save_project')
        report['passed'] = True
    except Exception as error:
        report['error'] = f'{type(error).__name__}: {error}'
        report['failure_traceback'] = traceback.format_exc()
    finally:
        if launched:
            try:
                call('shutdown')
            except Exception as error:
                report['shutdown_error'] = str(error)
                report['passed'] = False
        (out / 'report.json').write_text(json.dumps(report, indent=2, ensure_ascii=False))
    print(json.dumps({'passed': report['passed'], 'report': str(out / 'report.json'), 'error': report.get('error')}, ensure_ascii=False))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
