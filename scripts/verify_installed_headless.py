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
import queue
import re
import socket
import subprocess
import threading
import time
import urllib.request
import uuid


def verify_ffmpeg_resources(resource_dir, ffmpeg_binary, env):
    if not resource_dir.is_dir():
        raise RuntimeError(f'installed FFmpeg license/source resources missing: {resource_dir}')
    entries = [path for path in resource_dir.rglob('*') if path.is_file()]
    text_files = [path for path in entries if path.suffix.lower() in ('.txt', '.md', '.html', '.license')
                  or any(token in path.name.lower() for token in ('license', 'copying', 'notice'))]
    text_content = {}
    for path in text_files:
        try:
            text_content[path] = path.read_text(errors='replace').lower()
        except OSError:
            continue
    license_files = {path: content for path, content in text_content.items()
                     if any(token in path.name.lower() for token in ('license', 'copying', 'notice'))}
    license_contents = '\n'.join(license_files.values())
    if not any('ffmpeg' in path.name.lower() or 'ffmpeg' in content
               or path.name.lower().startswith('copying.lgpl')
               for path, content in license_files.items()):
        raise RuntimeError('FFmpeg license text is missing from installed resources')
    if not any('lame' in path.name.lower() or 'lame' in content for path, content in license_files.items()):
        raise RuntimeError('LAME license text is missing from installed resources')
    if 'lgpl' not in license_contents and 'lesser general public license' not in license_contents:
        raise RuntimeError('installed FFmpeg/LAME license resources do not identify LGPL terms')
    license_md = resource_dir / 'FFMPEG-LICENSE.md'
    if not license_md.is_file():
        raise RuntimeError('installed FFMPEG-LICENSE.md is missing')
    license_md_text = license_md.read_text(errors='replace').lower()
    if 'ffmpeg' not in license_md_text or 'lgpl' not in license_md_text:
        raise RuntimeError('installed FFMPEG-LICENSE.md does not describe FFmpeg and LGPL terms')

    def is_source_archive(path, project):
        name = path.name.lower()
        archive = name.endswith(('.tar.xz', '.tar.gz', '.tar.bz2', '.tgz', '.zip'))
        return archive and project in name

    source_archives = {
        project: sorted(str(path.relative_to(resource_dir)) for path in entries
                        if is_source_archive(path, project))
        for project in ('ffmpeg', 'lame')
    }
    missing_sources = [project for project, paths in source_archives.items() if not paths]
    if missing_sources:
        raise RuntimeError('installed FFmpeg source archives missing: ' + ', '.join(missing_sources))
    checksum_file = resource_dir / 'SHA256SUMS'
    if not checksum_file.is_file():
        raise RuntimeError('installed FFmpeg SHA256SUMS is missing')
    checksums = {}
    for line in checksum_file.read_text(errors='replace').splitlines():
        fields = line.split()
        if len(fields) != 2 or len(fields[0]) != 64 or any(char not in '0123456789abcdefABCDEF' for char in fields[0]):
            raise RuntimeError('installed FFmpeg SHA256SUMS contains an invalid entry')
        checksums[fields[1].lstrip('*')] = fields[0].lower()
    source_paths = [resource_dir / relative_path for paths in source_archives.values() for relative_path in paths]
    for source_path in source_paths:
        expected = checksums.get(source_path.name)
        if expected is None:
            raise RuntimeError(f'installed source archive has no SHA256SUMS entry: {source_path.name}')
        actual = hashlib.sha256(source_path.read_bytes()).hexdigest()
        if actual != expected:
            raise RuntimeError(f'installed source archive SHA-256 mismatch: {source_path.name}')
    build_instructions = [
        str(path.relative_to(resource_dir)) for path, content in text_content.items()
        if 'build' in path.name.lower() and 'ffmpeg' in content and 'lame' in content
    ]
    if not build_instructions:
        raise RuntimeError('installed FFmpeg build instructions are missing')
    buildconf_result = subprocess.run([str(ffmpeg_binary), '-hide_banner', '-buildconf'],
                                      env=env, capture_output=True, text=True, timeout=20)
    if buildconf_result.returncode:
        raise RuntimeError('installed FFmpeg --buildconf failed')
    buildconf = buildconf_result.stdout + buildconf_result.stderr
    for flag in ('--disable-gpl', '--disable-nonfree', '--disable-version3'):
        if flag not in buildconf:
            raise RuntimeError(f'installed FFmpeg build configuration is missing {flag}')
    for flag in ('--enable-gpl', '--enable-nonfree', '--enable-version3'):
        if flag in buildconf:
            raise RuntimeError(f'installed FFmpeg build configuration unexpectedly contains {flag}')
    license_result = subprocess.run([str(ffmpeg_binary), '-hide_banner', '-L'],
                                     env=env, capture_output=True, text=True, timeout=20)
    if license_result.returncode:
        raise RuntimeError('installed FFmpeg -L license query failed')
    ffmpeg_license = license_result.stdout + license_result.stderr
    if not re.search(r'lesser general public\s+license.*?version 2\.1.*?(?:any later version|or later)',
                     ffmpeg_license, re.IGNORECASE | re.DOTALL):
        raise RuntimeError('installed FFmpeg -L does not identify LGPL version 2.1 or later')
    return {
        'license_texts': sorted(str(path.relative_to(resource_dir)) for path in license_files),
        'source_archives': source_archives,
        'source_archive_sha256': {path.name: checksums[path.name] for path in source_paths},
        'build_instructions': sorted(build_instructions),
        'build_configuration': [flag for flag in ('--disable-gpl', '--disable-nonfree', '--disable-version3')],
        'runtime_license': 'LGPL version 2.1 or later',
    }


def _mp3_frame_info(data):
    offset = 0
    if data.startswith(b'ID3') and len(data) >= 10:
        tag_size = sum((data[6 + index] & 0x7f) << (21 - 7 * index) for index in range(4))
        offset = 10 + tag_size
    frames = 0
    samples = 0
    while offset + 4 <= len(data):
        first, second, third = data[offset], data[offset + 1], data[offset + 2]
        if first != 0xff or second & 0xe0 != 0xe0:
            break
        version = (second >> 3) & 0x03
        layer = (second >> 1) & 0x03
        bitrate_index = third >> 4
        sample_rate_index = (third >> 2) & 0x03
        if version == 1 or layer != 1 or bitrate_index in (0, 15) or sample_rate_index == 3:
            break
        mpeg1_bitrates = (0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320)
        mpeg2_bitrates = (0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160)
        base_rates = (44100, 48000, 32000)
        sample_rate = base_rates[sample_rate_index] // (1 if version == 3 else 2 if version == 2 else 4)
        bitrate = (mpeg1_bitrates if version == 3 else mpeg2_bitrates)[bitrate_index] * 1000
        padding = (third >> 1) & 1
        frame_size = (144 if version == 3 else 72) * bitrate // sample_rate + padding
        if frame_size < 24 or offset + frame_size > len(data):
            break
        frames += 1
        samples += 1152 if version == 3 else 576
        offset += frame_size
    return {'frames': frames, 'samples': samples}


def _aac_frame_info(data):
    sample_rates = (96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050,
                    16000, 12000, 11025, 8000, 7350)
    offset = 0
    frames = 0
    samples = 0
    sample_rate = None
    while offset + 7 <= len(data):
        first, second, third, fourth, fifth, sixth = data[offset:offset + 6]
        if first != 0xff or second & 0xf6 != 0xf0:
            break
        rate_index = (third >> 2) & 0x0f
        if rate_index >= len(sample_rates):
            break
        frame_length = ((fourth & 0x03) << 11) | (fifth << 3) | (sixth >> 5)
        header_length = 7 if second & 1 else 9
        if frame_length <= header_length or offset + frame_length > len(data):
            break
        frames += 1
        samples += 1024
        sample_rate = sample_rates[rate_index]
        offset += frame_length
    return {'frames': frames, 'samples': samples, 'sample_rate': sample_rate}


def inspect_encoded_audio(path, extension):
    if not path.is_file():
        raise RuntimeError(f'{extension} export file is missing')
    data = path.read_bytes()
    if len(data) < 256:
        raise RuntimeError(f'{extension} export is unexpectedly small ({len(data)} bytes)')
    result = {'path': str(path), 'bytes': len(data)}
    if extension == 'flac':
        if not data.startswith(b'fLaC'):
            raise RuntimeError('FLAC export has invalid container magic')
        offset = 4
        total_samples = None
        while offset + 4 <= len(data):
            header = data[offset]
            block_length = int.from_bytes(data[offset + 1:offset + 4], 'big')
            block_start = offset + 4
            block_end = block_start + block_length
            if block_end > len(data):
                break
            if header & 0x7f == 0 and block_length == 34:
                packed = int.from_bytes(data[block_start + 10:block_start + 18], 'big')
                total_samples = packed & ((1 << 36) - 1)
            offset = block_end
            if header & 0x80:
                break
        if not total_samples or not any(data[index] == 0xff and data[index + 1] & 0xfc == 0xf8
                                        for index in range(offset, min(len(data) - 1, offset + 64))):
            raise RuntimeError('FLAC export does not contain a valid audio stream')
        result['samples'] = total_samples
    elif extension == 'mp3':
        if not (data.startswith(b'ID3') or (data[0] == 0xff and data[1] & 0xe0 == 0xe0)):
            raise RuntimeError('MP3 export has invalid frame/container magic')
        frame_info = _mp3_frame_info(data)
        if frame_info['frames'] < 2 or frame_info['samples'] <= 0:
            raise RuntimeError('MP3 export does not contain audio frames')
        result.update(frame_info)
    elif extension == 'm4a':
        if len(data) < 16 or data[4:8] != b'ftyp':
            raise RuntimeError('M4A export has invalid ISO-BMFF container magic')
        mdat = data.find(b'mdat')
        if mdat < 4 or int.from_bytes(data[mdat - 4:mdat], 'big') <= 8 or b'soun' not in data:
            raise RuntimeError('M4A export does not contain an audio track payload')
        result['audio_payload_bytes'] = int.from_bytes(data[mdat - 4:mdat], 'big') - 8
    elif extension == 'aac':
        frame_info = _aac_frame_info(data)
        if frame_info['frames'] < 2 or frame_info['samples'] <= 0:
            raise RuntimeError('AAC export has invalid ADTS magic or no audio frames')
        result.update(frame_info)
    else:
        raise RuntimeError(f'unsupported acceptance format: {extension}')
    return result


def wait_for_export_completion(event_lines, reader, timeout, cancel_export):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            line = event_lines.get(timeout=min(0.5, max(0.01, deadline - time.monotonic())))
        except queue.Empty:
            if not reader.is_alive():
                raise RuntimeError('export event stream closed before completion')
            continue
        if line is None:
            raise RuntimeError('export event stream closed before completion')
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if event.get('event') != 'float://export-progress':
            continue
        payload = event.get('payload') or {}
        if payload.get('done'):
            if payload.get('error'):
                raise RuntimeError('audio export failed: ' + str(payload['error']))
            return payload
    try:
        cancel_export()
    except Exception:
        pass
    raise RuntimeError(f'audio export did not finish within {timeout} seconds')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--install-root', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin-id', default='builtin:float.synth')
    args = parser.parse_args()
    install = args.install_root.resolve()
    binaries = install / 'Contents/MacOS' if install.suffix == '.app' else install
    resources = install / 'Contents/Resources' if install.suffix == '.app' else install
    suffix = '.exe' if os.name == 'nt' else ''
    cli = binaries / ('floatctl' + suffix)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    project = out / 'installed-verification.floatproj'
    isolated_path = out / 'empty-system-path'
    isolated_path.mkdir()
    env = dict(os.environ)
    for key in ('FLOAT_DESKTOP_BIN', 'FLOAT_PLUGIN_HOST', 'FLOAT_PLUGIN_HOST_PATH',
                'FLOAT_VST3_SCANNER', 'FLOAT_DISABLED_PLUGIN_BACKENDS', 'FLOAT_VST3_SEARCH_PATHS',
                'FLOAT_FFMPEG_PATH'):
        env.pop(key, None)
    env.update(FLOAT_CONFIG_DIR=str(out / 'config'), FLOAT_VST3_CACHE_DIR=str(out / 'scan-cache'),
               PATH=str(isolated_path))
    report = {'install_root': str(install), 'installed_cli': str(cli), 'plugin_id': args.plugin_id, 'passed': False,
              'sample_rate': 48000, 'backend': 'NullBackend', 'system_path_isolated': True,
              'isolated_path_directory': str(isolated_path)}
    active_pid = None

    def invoke(arguments, timeout=60):
        result = subprocess.run([str(cli), *arguments], cwd=out, env=env,
                                capture_output=True, text=True, timeout=timeout)
        if result.returncode:
            raise RuntimeError(f'{arguments[0]}: {result.stderr.strip()}')
        return result.stdout

    def call(method, params=None):
        return json.loads(invoke(['--project', str(project), method, json.dumps(params or {})]))

    def subscribe_export_events():
        discovery_path = project / '.floatdaw/automation.json'
        discovery = json.loads(discovery_path.read_text())
        event_lines = queue.Queue()
        if os.name == 'nt':
            url = discovery['http_url'].rstrip('/') + '/events'
            request = urllib.request.Request(url, headers={
                'Authorization': 'Bearer ' + discovery['token'],
                'Accept': 'text/event-stream',
            })
            stream = urllib.request.urlopen(request, timeout=30)
            if stream.status != 200:
                stream.close()
                raise RuntimeError('export event subscription returned a non-success status')

            def read_events():
                try:
                    for line in stream:
                        line = line.strip()
                        if line.startswith(b'data: '):
                            event_lines.put(line[6:].decode('utf-8', errors='replace'))
                finally:
                    event_lines.put(None)

            closer = stream.close
        else:
            stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            stream.settimeout(15)
            stream.connect(discovery['socket_path'])
            reader = stream.makefile('r', encoding='utf-8')
            request_id = str(uuid.uuid4())
            request = json.dumps({'id': request_id, 'token': discovery['token'],
                                  'method': 'subscribe', 'params': {}})
            stream.sendall((request + '\n').encode('utf-8'))
            subscribed = False
            while not subscribed:
                line = reader.readline()
                if not line:
                    raise RuntimeError('export event subscription closed before acknowledgement')
                event = json.loads(line)
                if event.get('event'):
                    event_lines.put(line)
                    continue
                if event.get('id') != request_id:
                    continue
                if event.get('error'):
                    raise RuntimeError('export event subscription was rejected')
                subscribed = True
            stream.settimeout(None)

            def read_events():
                try:
                    for line in reader:
                        if line.strip():
                            event_lines.put(line)
                finally:
                    event_lines.put(None)

            def closer():
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                reader.close()
                stream.close()

        thread = threading.Thread(target=read_events, daemon=True)
        thread.start()
        return event_lines, closer, thread

    def export_audio_wait(config, timeout=180):
        # Export runs on a background worker. Subscribe before starting it so the
        # terminal progress event carries both completion and asynchronous errors.
        event_lines, close_events, reader = subscribe_export_events()
        try:
            call('export_audio', {'config': config})
            return wait_for_export_completion(event_lines, reader, timeout,
                                              lambda: call('cancel_export'))
        finally:
            close_events()
            reader.join(timeout=1)

    def launch(new=False):
        nonlocal active_pid
        arguments = ['launch', '--project', str(project), '--no-audio', '--http-port', '0']
        if new:
            arguments.append('--new-project')
        # A failing launch may still have created a usable backend discovery file.
        # Mark it pending so finally attempts cleanup if that happened.
        active_pid = -1
        try:
            discovery = json.loads(invoke(arguments))
        except Exception:
            if not (project / '.floatdaw/automation.json').exists():
                active_pid = None
            raise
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

    def preview(end_sample=48000):
        rendered = call('render_preview', {'range': {'start_sample': 0, 'end_sample': end_sample}})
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
        ffmpeg_name = 'ffmpeg' + suffix
        ffmpeg = binaries / ffmpeg_name
        if not ffmpeg.is_file() or (os.name != 'nt' and not os.access(ffmpeg, os.X_OK)):
            raise RuntimeError(f'installed bundled FFmpeg is missing or not executable: {ffmpeg}')
        ffmpeg_resources = resources / 'third-party' / 'ffmpeg'
        report['bundled_ffmpeg'] = str(ffmpeg)
        report['ffmpeg_resource_dir'] = str(ffmpeg_resources)
        report['bundled_ffmpeg_sha256'] = hashlib.sha256(ffmpeg.read_bytes()).hexdigest()
        report['ffmpeg_resource_validation'] = verify_ffmpeg_resources(ffmpeg_resources, ffmpeg, env)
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

        formats = ('flac', 'mp3', 'm4a', 'aac')
        report['audio_exports'] = {}
        export_dir = out / 'audio-exports'
        export_dir.mkdir()
        for extension in formats:
            output_path = export_dir / f'acceptance.{extension}'
            export_status = export_audio_wait({
                'output_path': str(output_path),
                'target_hz': report['sample_rate'],
                'bits_per_sample': 24,
                'range_kind': 'all',
                'is_stem': False,
                'tail_seconds': 0.5,
            })
            report['audio_exports'][extension] = inspect_encoded_audio(output_path, extension)
            report['audio_exports'][extension]['export_status'] = export_status

        # Decode each result through the installed app's media importer in a clean
        # project. The preview checks samples from that imported file, independent
        # of the MIDI/synth project that produced the export.
        shutdown()
        report['decoded_audio_exports'] = {}
        for extension in formats:
            project = out / f'decode-{extension}.floatproj'
            report['decode_projects'] = report.get('decode_projects', []) + [str(project)]
            report['decode_pid_' + extension] = launch(True)
            import_path = str(export_dir / f'acceptance.{extension}')
            job_id = str(uuid.uuid4())
            call('import_media_new_track', {
                'path': import_path,
                'start_sample': 0,
                'job_id': job_id,
            })
            deadline = time.monotonic() + 45
            imported_state = None
            while time.monotonic() < deadline:
                imported_state = call('state')
                if any(track.get('kind') == 'audio' and track.get('clips') for track in imported_state['tracks']):
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError(f'{extension} export was not decoded and imported before timeout')
            decoded = preview(192000)
            if decoded['peak'] <= 0.0001 or decoded['rms'] <= 0.00001:
                raise RuntimeError(f'{extension} export decoded to silent audio')
            report['decoded_audio_exports'][extension] = decoded
            shutdown()
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
    finally:
        if active_pid is not None:
            try:
                discovery_path = project / '.floatdaw/automation.json'
                deadline = time.monotonic() + (5 if active_pid == -1 else 0)
                while active_pid == -1 and not discovery_path.exists() and time.monotonic() < deadline:
                    time.sleep(0.1)
                if discovery_path.exists():
                    shutdown()
                else:
                    active_pid = None
            except Exception as error:
                report['shutdown_error'] = str(error)
                report['passed'] = False
        (out / 'report.json').write_text(json.dumps(report, indent=2))
    print(json.dumps({'passed': report['passed'], 'report': str(out / 'report.json'), 'error': report.get('error')}))
    if not report['passed']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
