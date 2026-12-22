"""Exercise floatctl and the runtime under deny_unix_sockets.py on Linux."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time
import wave

from verify_installed_headless import apply_midi_fixture, inspect_encoded_audio


def verify(root):
    project = root / 'project'
    discovery = project / '.floatdaw/automation.json'
    env = dict(os.environ, FLOAT_CONFIG_DIR=str(root / 'config'))

    def ctl(*args):
        output = subprocess.check_output(['target/debug/floatctl', *args], env=env, timeout=120)
        return json.loads(output)

    def call(method, params=None):
        return ctl('--project', project, method, json.dumps(params or {}))

    @contextmanager
    def session(*flags):
        # Discovery is removed just before shutdown releases the project lock.
        deadline = time.monotonic() + 10
        while True:
            try:
                info = ctl('launch', '--project', project, *flags, '--no-audio')
                break
            except subprocess.CalledProcessError:
                if flags or time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
        try:
            if (info['socket_path'] != '' or not info['token'] or
                    not info['http_url'].startswith('http://127.0.0.1:')):
                raise RuntimeError('expected authenticated HTTP-only discovery')
            print(f'socket_path="" http_url={info["http_url"]}', flush=True)
            yield
        finally:
            call('shutdown')
            deadline = time.monotonic() + 20
            while discovery.exists():
                if time.monotonic() >= deadline:
                    raise RuntimeError('shutdown did not remove discovery')
                time.sleep(0.05)

    with session('--new-project'):
        apply_midi_fixture(call, 'builtin:float.synth')
        call('save_project')
    output = root / 'export.wav'
    with session():
        call('export_audio', {'wait': True, 'config': {
            'output_path': str(output), 'target_hz': 48000, 'bits_per_sample': 16,
            'range_kind': 'all', 'is_stem': False, 'tail_seconds': 0.5,
        }})
    wav = inspect_encoded_audio(output, 'wav')
    if wav['bits_per_sample'] != 16:
        raise RuntimeError('expected 16-bit PCM')
    with wave.open(str(output), 'rb') as reader:
        data = reader.readframes(reader.getnframes())
    peak = max(abs(value) for value, in struct.iter_unpack('<h', data)) / 32768
    print(f'WAV frames={wav["samples"]} rate={wav["sample_rate"]} peak={peak:.8f}')
    if peak <= 1 / 32768:
        raise RuntimeError('silent export')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory:
        verify(Path(directory))
