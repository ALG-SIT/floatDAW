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
import socket
import subprocess
import sys
import threading
import time
import urllib.request
import uuid
import wave


LAME_SOURCE_SHA256 = 'ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e'


def installed_layout(install):
    """Returns (binary_dir, resource_dir) for macOS, Windows, and Linux installs.

    macOS keeps both inside the .app. Windows installs resources next to the exe.
    Linux .deb/.rpm installs binaries in <prefix>/bin and Tauri resources in
    <prefix>/lib/<productName>; a portable directory keeps them side by side.
    """
    if install.suffix == '.app':
        return install / 'Contents/MacOS', install / 'Contents/Resources'
    linux_resources = install.parent / 'lib' / 'Float DAW'
    if not (install / 'third-party').is_dir() and linux_resources.is_dir():
        return install, linux_resources
    return install, install


def verify_lame_resources(resource_dir):
    """Checks the LGPL notices and corresponding source shipped for float-mp3-encoder."""
    if not resource_dir.is_dir():
        raise RuntimeError(f'installed LAME license/source resources missing: {resource_dir}')
    license_files = {}
    for name in ('COPYING.LGPLv2.1', 'LAME-COPYING', 'LAME-LICENSE'):
        path = resource_dir / name
        if not path.is_file():
            raise RuntimeError(f'installed LAME resource is missing: {name}')
        license_files[name] = path.read_text(encoding='utf-8', errors='replace').lower()
    if 'lesser general public license' not in license_files['COPYING.LGPLv2.1']:
        raise RuntimeError('installed COPYING.LGPLv2.1 does not contain the LGPL text')
    if 'library general public license' not in license_files['LAME-COPYING']:
        raise RuntimeError('installed LAME-COPYING does not contain the LAME license text')
    source = resource_dir / 'float-mp3-encoder'
    required_sources = ('Cargo.toml', 'build.rs', 'csrc/config.h', 'src/main.rs', 'src/lib.rs',
                        'vendor/lame-3.100/include/lame.h', 'vendor/lame-3.100/libmp3lame/lame.c')
    missing = [name for name in required_sources if not (source / name).is_file()]
    if missing:
        raise RuntimeError('installed float-mp3-encoder source is incomplete: ' + ', '.join(missing))
    manifest = (source / 'Cargo.toml').read_text(encoding='utf-8')
    if '[workspace]' not in manifest or 'workspace = true' in manifest:
        raise RuntimeError('installed float-mp3-encoder source does not build on its own')
    building = resource_dir / 'BUILDING.txt'
    if not building.is_file():
        raise RuntimeError('installed LAME build instructions are missing')
    instructions = building.read_text(encoding='utf-8')
    if LAME_SOURCE_SHA256 not in instructions or 'cargo build --release' not in instructions:
        raise RuntimeError('installed LAME build instructions do not identify the source and build steps')
    return {
        'license_texts': sorted(license_files),
        'encoder_source': [str(Path('float-mp3-encoder') / name) for name in required_sources],
        'lame_source_sha256': LAME_SOURCE_SHA256,
        'runtime_license': 'LGPL',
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
        # MPEG-1 Layer III at 320 kbit/s, starting with the LAME tag frame.
        if not (data[0] == 0xff and data[1] & 0xfe == 0xfa and data[2] >> 4 == 14):
            raise RuntimeError('MP3 export is not a 320 kbit/s MPEG-1 Layer III stream')
        if b'Info' not in data[:1024] or b'LAME' not in data[:1024]:
            raise RuntimeError('MP3 export lacks the LAME tag that records encoder delay')
        frame_info = _mp3_frame_info(data)
        if frame_info['frames'] < 2 or frame_info['samples'] <= 0:
            raise RuntimeError('MP3 export does not contain audio frames')
        result.update(frame_info)
    elif extension == 'm4a':
        if len(data) < 16 or data[4:8] != b'ftyp':
            raise RuntimeError('M4A export has invalid ISO-BMFF container magic')
        mdat = data.find(b'mdat')
        if mdat < 4 or b'soun' not in data:
            raise RuntimeError('M4A export does not contain an audio track payload')
        size = int.from_bytes(data[mdat - 4:mdat], 'big')
        payload = int.from_bytes(data[mdat + 4:mdat + 12], 'big') - 16 if size == 1 else size - 8
        if payload <= 0:
            raise RuntimeError('M4A export does not contain an audio track payload')
        # The stsd sample entry and its codec configuration box are both 'alac'.
        if data.count(b'alac') < 2:
            raise RuntimeError('M4A export is not Apple Lossless (ALAC)')
        result['audio_payload_bytes'] = payload
        result['codec'] = 'alac'
    elif extension == 'wav':
        if data[:4] != b'RIFF' or data[8:12] != b'WAVE':
            raise RuntimeError('WAV export has invalid RIFF/WAVE magic')
        try:
            with wave.open(str(path), 'rb') as reader:
                result.update(channels=reader.getnchannels(), sample_rate=reader.getframerate(),
                              bits_per_sample=reader.getsampwidth() * 8, samples=reader.getnframes())
        except wave.Error as error:
            raise RuntimeError(f'WAV export is not readable PCM: {error}') from error
        if result['samples'] <= 0 or result['channels'] < 1:
            raise RuntimeError('WAV export does not contain audio frames')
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


def apply_midi_fixture(call, plugin_id):
    """Create a track, instrument and four notes through one CommandBus batch."""
    track, instance, clip = (str(uuid.uuid4()) for _ in range(3))
    call('apply_batch', {'batch': {'label': 'Installed headless acceptance', 'commands': [
        {'kind': 'add_track', 'payload': {'id': track, 'kind': 'midi', 'name': 'Installed acceptance'}},
        {'kind': 'insert_effect', 'payload': {'track': track, 'instance': instance, 'plugin_id': plugin_id, 'at': 0}},
        {'kind': 'add_clip', 'payload': {'track': track, 'clip': clip,
            'placement': {'type': 'musical', 'start': 0}, 'extent': {'type': 'musical', 'len': 3840000},
            'content': {'type': 'midi', 'value': {'notes': [
                {'start': i*960000, 'len': 720000, 'key': note, 'velocity': 80}
                for i, note in enumerate([60, 64, 67, 72])], 'events': [], 'local_start': 0, 'local_len': 3840000}}}}
    ]}})
    return track, instance


def process_executable(pid):
    if sys.platform == 'linux':
        return Path(f'/proc/{pid}/exe')
    if os.name == 'nt':
        command = ['powershell.exe', '-NoProfile', '-Command',
                   f'(Get-Process -Id {int(pid)} -ErrorAction SilentlyContinue).Path']
    else:
        command = ['ps', '-o', 'comm=', '-p', str(pid)]
    result = subprocess.run(command, capture_output=True, text=True, timeout=10)
    return Path(result.stdout.strip()) if result.stdout.strip() else None


def verify_runtime(pid, expected):
    actual = process_executable(pid)
    if not actual or not actual.exists():
        raise RuntimeError(f'runtime unverified: pid {pid}')
    if not expected.is_file() or not os.path.samefile(actual, expected):
        raise RuntimeError(f'runtime mismatch: expected {expected.name}, got {actual.resolve().name}')
    return str(actual.resolve())


def runtime_alive(pid):
    if sys.platform == 'linux':
        return Path(f'/proc/{pid}').exists()
    return process_executable(pid) is not None


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--install-root', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--plugin-id', default='builtin:float.synth')
    parser.add_argument('--headless-smoke', action='store_true', help='test editing and WAV with only the CLI and runtime')
    parser.add_argument('--expect-runtime', choices=('float-headless', 'float-desktop'))
    args = parser.parse_args(argv)
    if not args.headless_smoke and args.expect_runtime == 'float-desktop':
        parser.error('explicit float-desktop is only supported with --headless-smoke')
    if args.headless_smoke and not args.expect_runtime:
        args.expect_runtime = 'float-headless'
    return args


def expected_runtime(args, binaries):
    if args.expect_runtime:
        return args.expect_runtime
    if sys.platform == 'linux' and (binaries / 'float-headless').is_file():
        return 'float-headless'
    return 'float-desktop'


def package_binaries(args, binaries):
    names = ['floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner', 'float-mp3-encoder']
    if expected_runtime(args, binaries) == 'float-headless':
        names.append('float-headless')
    return names


def main():
    args = parse_args()
    install = args.install_root.resolve()
    binaries, resources = installed_layout(install)
    suffix = '.exe' if os.name == 'nt' else ''
    cli = binaries / ('floatctl' + suffix)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    project = out / ('p' if args.headless_smoke else 'installed-verification.floatproj')
    expected = binaries / (expected_runtime(args, binaries) + suffix)
    isolated_path = out / 'empty-system-path'
    isolated_path.mkdir()
    env = dict(os.environ)
    for key in ('FLOAT_DESKTOP_BIN', 'FLOAT_PLUGIN_HOST', 'FLOAT_PLUGIN_HOST_PATH',
                'FLOAT_VST3_SCANNER', 'FLOAT_DISABLED_PLUGIN_BACKENDS', 'FLOAT_VST3_SEARCH_PATHS',
                'FLOAT_MP3_ENCODER_PATH'):
        env.pop(key, None)
    env.update(FLOAT_CONFIG_DIR=str(out / 'config'), FLOAT_VST3_CACHE_DIR=str(out / 'scan-cache'),
               PATH=str(isolated_path))
    report = {'install_root': str(install), 'installed_cli': str(cli), 'plugin_id': args.plugin_id, 'passed': False,
              'sample_rate': 48000, 'backend': 'NullBackend', 'system_path_isolated': True,
              'isolated_path_directory': str(isolated_path)}
    active_pid = None

    def invoke(arguments, timeout=60):
        result = subprocess.run([str(cli), *arguments], cwd=out, env=env,
                                capture_output=True, text=True, encoding='utf-8', errors='replace',
                                timeout=timeout)
        if result.returncode:
            if args.headless_smoke:
                method = arguments[2] if arguments[0] == '--project' else arguments[0]
                raise RuntimeError(f'{method} exited {result.returncode}')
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

    def start(new):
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

    def launch(new=False, *, retry=False):
        deadline = time.monotonic() + 10
        while True:
            try:
                pid = start(new)
                break
            except RuntimeError:
                if not retry or time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
        # A wrong child is not a transient session-lock error. Check every launch,
        # including the four decoder projects and both demo launches.
        executable = verify_runtime(pid, expected)
        report.setdefault('launches', []).append({'pid': pid, 'executable': executable})
        return pid

    def shutdown():
        nonlocal active_pid
        call('shutdown')
        # Discovery removal also lets this test work on Windows, where kill(0)
        # has different behavior. Relaunch retries until the session lock is released.
        deadline = time.monotonic() + 20
        while ((project / '.floatdaw/automation.json').exists()
               or (args.headless_smoke and active_pid > 0 and runtime_alive(active_pid))):
            if time.monotonic() >= deadline:
                raise RuntimeError('installed runtime or discovery remained after shutdown')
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

    def check_package():
        names = package_binaries(args, binaries)
        report['installed_binary_presence'] = {name: (binaries / (name + suffix)).is_file()
                                               for name in names}
        missing = [name for name, present in report['installed_binary_presence'].items() if not present]
        if missing:
            raise RuntimeError('installed binaries missing: ' + ', '.join(missing))
        for name in ('LICENSE', 'NOTICE', 'third-party-notices/lucide.txt'):
            path = resources / name
            if not path.is_file() or not path.stat().st_size:
                raise RuntimeError(f'installed license notice is missing: {name}')
        lame_resources = resources / 'third-party' / 'lame'
        report['lame_resource_dir'] = str(lame_resources)
        report['lame_resource_validation'] = verify_lame_resources(lame_resources)
        alac_licenses = resources / 'third-party' / 'alac'
        for name in ('LICENSE-MIT', 'LICENSE-APACHE'):
            if not (alac_licenses / name).is_file():
                raise RuntimeError(f'installed ALAC encoder license is missing: {name}')
        report['alac_license_dir'] = str(alac_licenses)
        report['binary_sha256'] = {name: hashlib.sha256((binaries / (name + suffix)).read_bytes()).hexdigest()
                                   for name in names}
        guide = invoke(['guide'])
        if 'get_command_schema' not in guide:
            raise RuntimeError('installed CLI has no bundled production guide')
        capabilities = json.loads(subprocess.check_output(
            [str(binaries / ('float-vst3-scanner' + suffix)), '--capabilities'], cwd=out, env=env, text=True, encoding='utf-8'))
        report['scanner_capabilities'] = capabilities
        if not capabilities.get('vst3_sdk_bridge'):
            raise RuntimeError('installed VST3 scanner is an SDK-less stub')

    def check_schema_and_catalog():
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

    def check_undo_and_capture():
        # The edit must change the rendered sound, and Undo/Redo must restore it.
        call('undo')
        undone = call('render_preview', {'range': {'start_sample': 0, 'end_sample': 48000}})
        undone_peak = max(map(abs, undone['audio']), default=0)
        if undone_peak >= report['before']['peak'] * 0.01:
            raise RuntimeError('undo did not remove the edited instrument track from the rendered audio')
        call('redo')
        report['undo_redo'] = {'undone_peak': undone_peak, 'redone': preview()}
        if report['undo_redo']['redone']['peak'] != report['before']['peak']:
            raise RuntimeError('redo did not restore the edited render')
        call('play')
        try:
            capture = json.loads(invoke(['--project', str(project), 'capture', str(out / 'capture.wav'), '--seconds', '1']))
        finally:
            call('stop')
        report['capture'] = capture
        if capture['non_finite'] or capture['dropped_samples'] or capture['peak'] <= 0:
            raise RuntimeError('installed realtime capture failed')

    def verify_exports_and_demo():
        nonlocal project
        formats = ('wav', 'flac', 'mp3', 'm4a')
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

        # A bundled demo must be found in the installed factory resources and play
        # through the installed runtime, not a source checkout.
        project = out / 'demo-host.floatproj'
        launch(True)
        demo_project = out / 'demo.floatproj'
        call('create_project_from_template', {'template_id': 'factory:kaleido', 'path': str(demo_project)})
        shutdown()
        project = demo_project
        launch()
        demo_state = call('state')
        if not demo_state['tracks']:
            raise RuntimeError('installed factory demo opened without tracks')
        report['demo'] = {'template_id': 'factory:kaleido', 'tracks': len(demo_state['tracks']),
                          'preview': preview(960000)}
        shutdown()

    def identity(state):
        return [(t['track_id'], [effect['id'] for effect in t['effects']]) for t in state['tracks']]

    try:
        if not args.headless_smoke:
            check_package()
        report['first_pid'] = launch(True)
        report['first_runtime'] = report['launches'][-1]['executable']
        if args.headless_smoke:
            initial = call('state')
            report.update(initial_revision=initial['revision'], initial_tracks=len(initial['tracks']))
        else:
            check_schema_and_catalog()
        track, instance = apply_midi_fixture(call, args.plugin_id)
        report['before'] = preview()
        if not args.headless_smoke:
            check_undo_and_capture()
        call('save_project')
        saved = call('state')
        if saved['has_unsaved_changes'] or saved['plugin_state_capture_incomplete']:
            raise RuntimeError('installed project/plugin state was not fully saved')
        shutdown()
        report['second_pid'] = launch(retry=True)
        report['second_runtime'] = report['launches'][-1]['executable']
        restored = call('state')
        report['revision'] = restored['revision']
        report.update(saved_revision=saved['revision'], saved_tracks=len(saved['tracks']),
                      tracks=len(restored['tracks']))
        if not any(t['track_id'] == track and any(e['id'] == instance for e in t['effects']) for t in restored['tracks']):
            raise RuntimeError('installed saved track/plugin did not survive restart')
        report['after'] = preview()
        report['plugin_health'] = [h for t in restored['tracks'] for h in t['plugin_health']]
        if any(h['status'] != 'available' for h in report['plugin_health']):
            raise RuntimeError('installed plugin degraded after restart')

        if args.headless_smoke:
            if identity(saved) != identity(restored):
                raise RuntimeError('track or effect IDs changed after restart')
            output = out / 'acceptance.wav'
            call('export_audio', {'wait': True, 'config': {
                'output_path': str(output), 'target_hz': report['sample_rate'], 'bits_per_sample': 24,
                'range_kind': 'all', 'is_stem': False, 'tail_seconds': 0.5}})
            report['wav'] = inspect_encoded_audio(output, 'wav')
            report['wav']['sha256'] = hashlib.sha256(output.read_bytes()).hexdigest()
            shutdown()
        else:
            verify_exports_and_demo()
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
