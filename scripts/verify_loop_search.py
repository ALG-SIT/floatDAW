#!/usr/bin/env python3
"""Exercise local loop indexing, shared Agent retrieval, import, and Undo.

Uses generated WAVs and an isolated config/project. Requires an existing local
EmbeddingGemma runtime. Saves a small report without automation credentials.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import random
import shutil
import struct
import subprocess
import time
import uuid
import wave


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--embedding-config', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--verify-automatic-retry', action='store_true',
                        help='Repair a missing runtime and verify the five-minute background retry without a search request')
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    config, library, project = out / 'config', out / 'loops', out / 'project'
    (config / 'sound-library').mkdir(parents=True)
    library.mkdir()
    runtime_path = config / 'sound-library/embedding-runtime.json'
    shutil.copyfile(args.embedding_config, runtime_path)
    runtime_config = runtime_path.read_text()
    if args.verify_automatic_retry:
        unavailable_config = json.loads(runtime_config)
        unavailable_config['model_dir'] = str(config / 'missing-model')
        runtime_path.write_text(json.dumps(unavailable_config))
    (config / 'settings.json').write_text(json.dumps({'general': {'language': 'en'}, 'audio': {'metronome_volume': 1.0}, 'library': {'loop_folders': [str(library)]}}))
    rate = 16000
    rng = random.Random(20261018)
    for name, frequency in [('bass', 65.4), ('keys', 523.25), ('drums', 120.0)]:
        samples = []
        for frame in range(rate * 4):
            t = frame / rate
            phase = t % 0.5
            envelope = math.exp(-phase * (18 if name == 'drums' else 7))
            signal = math.sin(2 * math.pi * frequency * t)
            if name == 'drums':
                signal = signal * math.exp(-phase * 40) + rng.uniform(-0.5, 0.5)
            samples.append(int(max(-1, min(1, signal * envelope * 0.4)) * 32767))
        with wave.open(str(library / f'{name}.wav'), 'wb') as wav:
            wav.setparams((1, 2, rate, len(samples), 'NONE', 'not compressed'))
            wav.writeframes(struct.pack('<' + 'h' * len(samples), *samples))
    (library / 'broken.wav').write_bytes(b'not a wave')
    outside = out / 'outside-library'
    outside.mkdir()
    shutil.copyfile(library / 'keys.wav', outside / 'outside-only.wav')
    if os.name != 'nt':
        (library / 'outside-link').symlink_to(outside, target_is_directory=True)
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(config), FLOAT_DISABLE_SOUND_CAPTURE='1')
    cli = str(args.bin_dir.resolve() / 'floatctl')
    report = {'passed': False, 'sample_rate': rate, 'loop_seconds': 4, 'valid_files': 3, 'invalid_files': 1}
    launched = False

    def call(method, params=None):
        start = time.monotonic()
        result = subprocess.run([cli, '--project', str(project), method, json.dumps(params or {})],
                                text=True, capture_output=True, env=env, timeout=240)
        if result.returncode:
            raise RuntimeError(f'{method}: {result.stderr.strip()}')
        response = json.loads(result.stdout)
        report.setdefault('call_seconds', {}).setdefault(method, []).append(round(time.monotonic() - start, 3))
        return response

    def agent(method, params=None):
        return call('agent_call', {'method': method, 'params': params or {}})

    index_path = config / 'sound-library/loop-index.json'

    def wait_index(expected=3, timeout=240):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                index = json.loads(index_path.read_text())
                if sum(item.get('embedding') is not None for item in index['entries']) == expected:
                    return index
            except (FileNotFoundError, json.JSONDecodeError):
                pass
            time.sleep(0.25)
        raise RuntimeError('loop indexing deadline exceeded')

    try:
        start = time.monotonic()
        launched_response = subprocess.run([cli, 'launch', '--project', str(project), '--new-project', '--no-audio', '--http-port', '0'],
                                          text=True, capture_output=True, env=env, timeout=90, check=True)
        report['pid'] = json.loads(launched_response.stdout)['pid']
        launched = True
        discovery = call('describe')
        for method, parameters in {
            'search_loop_library': ['query', 'limit?'],
            'inspect_loop_library_item': ['id'],
            'get_loop_library_index_status': [],
            'refresh_loop_library_index': [],
            'add_loop_folder': ['folder'],
            'remove_loop_folder': ['folder'],
        }.items():
            assert discovery['params'][method] == parameters, (method, discovery['params'].get(method))
        report['loop_rpc_parameters_discoverable'] = True
        if args.verify_automatic_retry:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                try:
                    failed = json.loads(index_path.read_text())
                    if (failed.get('last_error') or '').startswith('not_available:'):
                        break
                except (FileNotFoundError, json.JSONDecodeError):
                    pass
                time.sleep(0.25)
            else:
                raise RuntimeError('missing runtime did not report not_available')
            repaired_at = time.monotonic()
            runtime_path.write_text(runtime_config)
            index = wait_index(timeout=360)
            report['automatic_retry_after_repair_seconds'] = round(time.monotonic() - repaired_at, 3)
            report['automatic_retry_without_requests'] = True
        else:
            index = wait_index()
        report['initial_index_seconds'] = round(time.monotonic() - start, 3)
        report['indexed'] = sum(item.get('embedding') is not None for item in index['entries'])
        listed = call('list_loop_library')
        assert len(listed) == 4, listed
        assert not any('outside-only' in item['name'] for item in listed), listed
        report['list_excludes_outside_symlink'] = os.name != 'nt'
        before = call('state')
        refreshed = agent('refresh_loop_library_index')
        assert refreshed['queued'] is True, refreshed
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            progress = agent('get_loop_library_index_status')
            assert progress['total'] >= 3 and progress['embedded'] == 3, progress
            if not progress['indexing'] and not progress['retry_pending']:
                break
            time.sleep(0.25)
        else:
            raise RuntimeError('read-only index progress did not reach idle')
        report['index_status'] = progress
        unchanged_index_stamp = index_path.stat().st_mtime_ns
        assert len(call('add_loop_folder', {'folder': str(library)})) == 4
        time.sleep(1.25)
        assert not agent('get_loop_library_index_status')['indexing']
        assert index_path.stat().st_mtime_ns == unchanged_index_stamp, 'duplicate folder registration refreshed the index'
        report['duplicate_folder_does_not_refresh'] = True
        assert call('state')['revision'] == before['revision']
        report['forced_refresh'] = refreshed
        results = agent('search_loop_library', {'query': 'deep bass sound', 'limit': 3})
        assert results['semantic_available'] and results['results'], results
        assert not results['index']['indexing'], 'search queued an unchanged library refresh'
        assert not results['index']['retry_pending'], results
        assert any(item['semantic'] for item in results['results']), results
        chosen = next(item for item in results['results'] if item['semantic'])
        details = agent('inspect_loop_library_item', {'id': chosen['id']})
        assert details['analysis']['analysis']['spectrum'] is not None, details
        assert details['analysis']['analysis']['loudness'] is not None, details
        assert call('state')['revision'] == before['revision']
        chosen_path = Path(chosen['path'])
        replacement = next(path for path in (library / 'keys.wav', library / 'bass.wav') if path != chosen_path)
        shutil.copyfile(replacement, chosen_path)
        try:
            agent('inspect_loop_library_item', {'id': chosen['id']})
        except RuntimeError:
            pass
        else:
            raise RuntimeError('inspection accepted stale audio metadata')
        expected_stamp = chosen_path.stat()
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            refreshed_index = json.loads(index_path.read_text())
            refreshed_item = next(item for item in refreshed_index['entries'] if item['entry']['id'] == chosen['id'])
            if (refreshed_item['size'] == expected_stamp.st_size
                    and refreshed_item['modified_ns'] == expected_stamp.st_mtime_ns
                    and refreshed_item.get('embedding') is not None):
                break
            time.sleep(0.25)
        else:
            raise RuntimeError('inspection did not queue changed audio for reindexing')
        details = agent('inspect_loop_library_item', {'id': chosen['id']})
        report['changed_inspection_queues_refresh_without_search'] = True
        report['retrieved'] = [{'name': item['name'], 'score': item['score'], 'semantic': item['semantic']} for item in results['results']]
        report['analysis'] = details['analysis']
        job = str(uuid.uuid4())
        imported = agent('import_media_new_track', {'path': chosen['path'], 'start_sample': 0, 'job_id': job, 'expected_revision': before['revision']})
        assert imported['job_id'] == job, imported
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            status = agent('get_import_status', {'job_id': job})
            if status['status'] in ('completed', 'succeeded', 'committed', 'ready', 'failed', 'cancelled'):
                break
            time.sleep(0.1)
        after = call('state')
        assert len(after['tracks']) == len(before['tracks']) + 1, status
        assert after['revision'] > before['revision']
        assert any(track['clips'] for track in after['tracks'])
        report['import_status'] = status
        report['revision_after_import'] = after['revision']
        call('transport_control', {'action': {'action': 'play'}})
        capture = subprocess.run([cli, '--project', str(project), 'capture', str(out / 'capture.wav'), '--seconds', '1'],
                                 text=True, capture_output=True, env=env, timeout=30, check=True)
        call('transport_control', {'action': {'action': 'stop'}})
        captured = json.loads(capture.stdout)
        assert captured['peak'] > 0.01, captured
        assert captured['dropped_samples'] == 0, captured
        report['capture'] = captured
        call('undo', {'approve': True, 'expected_revision': after['revision']})
        undone = call('state')
        assert len(undone['tracks']) == len(before['tracks'])
        report['undo_revision'] = undone['revision']
        healthy_runtime = runtime_path.read_text()
        unavailable_query_runtime = json.loads(healthy_runtime)
        unavailable_query_runtime['model_dir'] = str(config / 'missing-query-model')
        runtime_path.write_text(json.dumps(unavailable_query_runtime))
        # Query vectors are cached per model revision, so use a query the
        # healthy runtime never embedded to reach the broken interpreter.
        failed_query = agent('search_loop_library', {'query': 'uncached deep sub rumble', 'limit': 3})
        assert not failed_query['semantic_available'], failed_query
        assert failed_query['degrade_code'] == 'not_available', failed_query
        assert failed_query['index']['retry_pending'], failed_query
        runtime_path.write_text(healthy_runtime)
        agent('refresh_loop_library_index')
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            progress = agent('get_loop_library_index_status')
            if not progress['indexing'] and not progress['retry_pending']:
                break
            time.sleep(0.25)
        else:
            raise RuntimeError('repaired query runtime did not clear retry after explicit refresh')
        report['query_runtime_failure_exposes_retry'] = True
        call('shutdown')
        launched = False
        exit_deadline = time.monotonic() + 10
        while time.monotonic() < exit_deadline:
            try:
                os.kill(report['pid'], 0)
            except ProcessLookupError:
                break
            time.sleep(0.05)
        saved_runtime = json.loads((config / 'sound-library/embedding-runtime.json').read_text())
        disabled_runtime = dict(saved_runtime, python=str(config / 'nonexistent-python'))
        (config / 'sound-library/embedding-runtime.json').write_text(json.dumps(disabled_runtime))
        cached = json.loads(index_path.read_text())
        def vector_hash(index):
            vectors = {item['entry']['id']: item['embedding'] for item in index['entries'] if item.get('embedding')}
            return hashlib.sha256(json.dumps(vectors, sort_keys=True).encode()).hexdigest()
        expected_hash = vector_hash(cached)
        previous_mtime = index_path.stat().st_mtime_ns
        warm_start = time.monotonic()
        warm_launch = subprocess.run([cli, 'launch', '--project', str(project), '--no-audio', '--http-port', '0'],
                                     text=True, capture_output=True, env=env, timeout=90, check=True)
        launched = True
        deadline = time.monotonic() + 30
        while index_path.stat().st_mtime_ns == previous_mtime and time.monotonic() < deadline:
            time.sleep(0.05)
        assert index_path.stat().st_mtime_ns != previous_mtime, 'startup index refresh did not run'
        assert vector_hash(json.loads(index_path.read_text())) == expected_hash, 'unchanged vectors were not reused'
        report['warm_restart_seconds'] = round(time.monotonic() - warm_start, 3)
        report['cached_vectors_reused_without_python'] = True
        (config / 'sound-library/embedding-runtime.json').write_text(json.dumps(saved_runtime))
        assert call('remove_loop_folder', {'folder': str(library)}) == []
        assert call('get_app_settings')['library']['loop_folders'] == []
        assert len(list(library.glob('*.wav'))) == 4, 'unregistering deleted source audio'
        call('shutdown')
        launched = False
        warm_pid = json.loads(warm_launch.stdout)['pid']
        exit_deadline = time.monotonic() + 10
        while time.monotonic() < exit_deadline:
            try:
                os.kill(warm_pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.05)
        subprocess.run([cli, 'launch', '--project', str(project), '--no-audio', '--http-port', '0'],
                       text=True, capture_output=True, env=env, timeout=90, check=True)
        launched = True
        assert call('get_app_settings')['library']['loop_folders'] == []
        assert call('list_loop_library') == []
        assert len(list(library.glob('*.wav'))) == 4
        report['folder_removal_persisted_after_restart'] = True
        report['source_audio_preserved_after_unregister'] = True
        report['passed'] = True
    finally:
        if launched:
            try:
                call('shutdown')
            except Exception:
                pass
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({'passed': report['passed'], 'report': str(out / 'report.json')}))


if __name__ == '__main__':
    main()
