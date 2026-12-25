#!/usr/bin/env python3
"""Installs an old test-feed build and updates it to a new one through the app itself.

Needs two packages built with FLOAT_UPDATE_TEST_FEED=1 and signed with
`release_update.mjs sign-test` for http://127.0.0.1:<port>/ALG-SIT/floatDAW
(docs/app_updates.md). The feed directory contains v<old>/ and v<new>/, each with its
packages and latest.json.

The project keeps an unsaved edit throughout. Rejected updates must leave the old version
running with that edit; the accepted one must save it and reopen it in the new version.
"""

import argparse
import copy
import hashlib
import http.server
import json
import os
import shutil
import subprocess
import tarfile
import tempfile
import threading
import time
from pathlib import Path

RELEASES = '/ALG-SIT/floatDAW/releases/'
EXE = '.exe' if os.name == 'nt' else ''
NAMES = {
    'darwin-aarch64': 'Float.DAW_{}_aarch64.app.tar.gz',
    'windows-x86_64': 'Float.DAW_{}_x64-setup.exe',
    'linux-x86_64-deb': 'Float.DAW_{}_amd64.deb',
    'linux-x86_64-portable': 'float-daw-{}-linux-amd64.tar.gz',
}


class Feed:
    """Serves one manifest and one package under the published URLs."""

    def __init__(self, port):
        self.files = {}
        feed = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = feed.files.get(self.path)
                self.send_response(200 if body else 404)
                self.send_header('Content-Length', str(len(body or b'')))
                self.end_headers()
                if body:
                    self.wfile.write(body)

            def log_message(self, *_):
                pass

        server = http.server.ThreadingHTTPServer(('127.0.0.1', port), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.endpoint = f'http://127.0.0.1:{port}{RELEASES}latest/download/latest.json'

    def offer(self, manifest, name, package):
        self.files = {
            RELEASES + 'latest/download/latest.json': json.dumps(manifest).encode(),
            f"{RELEASES}download/v{manifest['version']}/{name}": package,
        }


def install(target, package, work):
    """Installs `package` and returns the directory that holds the executables."""
    if target == 'windows-x86_64':
        subprocess.run([str(package), '/S', '/CurrentUser', '/NS'], check=True, timeout=300)
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                            r'Software\Microsoft\Windows\CurrentVersion\Uninstall\Float DAW') as key:
            return Path(winreg.QueryValueEx(key, 'InstallLocation')[0].strip('"'))
    if target == 'linux-x86_64-deb':
        subprocess.run(['pkexec', 'apt-get', 'install', '-y', '--allow-downgrades', str(package)],
                       check=True, stdout=subprocess.DEVNULL, timeout=600)
        return Path('/usr/bin')
    root = work / 'Applications'
    root.mkdir()
    with tarfile.open(package) as archive:
        archive.extractall(root, filter='tar')
    installed = next(root.iterdir())
    return installed / 'Contents' / 'MacOS' if target.startswith('darwin') else installed


def user_environment(values):
    """Sets or removes (None) persistent user variables, and tells the shell about it.

    The Windows installer starts the new version through Explorer, so it does not inherit
    the environment of the old one.
    """
    if os.name != 'nt':
        return
    for name, value in values.items():
        argument = '$null' if value is None else '$env:FLOAT_VALUE'
        subprocess.run(['powershell', '-NoProfile', '-Command',
                        f"[Environment]::SetEnvironmentVariable('{name}', {argument}, 'User')"],
                       env=dict(os.environ, FLOAT_VALUE=value or ''), check=True, timeout=60)


def wait_for(check, what, timeout=120):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.5)
    raise RuntimeError(f'timed out: {what}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', required=True, choices=NAMES)
    parser.add_argument('--feed', required=True, type=Path)
    parser.add_argument('--old', required=True)
    parser.add_argument('--new', required=True)
    parser.add_argument('--public-key', required=True, type=Path)
    parser.add_argument('--port', required=True, type=int)
    args = parser.parse_args()

    names = {version: NAMES[args.target].format(version) for version in (args.old, args.new)}
    packages = {v: (args.feed / f'v{v}' / name).resolve() for v, name in names.items()}
    manifests = {v: json.loads((args.feed / f'v{v}' / 'latest.json').read_text('utf-8')) for v in names}
    good = manifests[args.new]
    package = packages[args.new].read_bytes()
    tampered = bytearray(package)
    tampered[len(tampered) // 2] ^= 1
    relabelled = copy.deepcopy(good)
    relabelled['platforms'][args.target]['signature'] = \
        manifests[args.old]['platforms'][args.target]['signature']
    release_key = Path(__file__).resolve().parent.parent / 'apps/desktop/src-tauri/updater.pub'

    # Not mkdtemp: from an elevated shell on Windows it creates a directory that only
    # administrators can read, but the installer starts the new version unelevated.
    work = Path(tempfile.gettempdir()).resolve() / f'float-update-acceptance-{os.getpid()}'
    work.mkdir()
    log = work / 'update.log'
    binaries = install(args.target, packages[args.old], work)
    desktop, ctl = binaries / f'float-desktop{EXE}', binaries / f'floatctl{EXE}'
    portable = args.target == 'linux-x86_64-portable'
    # The portable build is also started inside its directory, with a relative song path.
    song_dir = binaries if portable else work
    project = song_dir / 'Example Song.floatproj'
    if portable:
        (binaries / 'my notes.txt').write_text('keep', 'utf-8')
    env = dict(os.environ, FLOAT_UPDATE_TEST_LOG=str(log), FLOAT_CONFIG_DIR=str(work / 'config'),
               FLOAT_WORK_DIR=str(work / 'working'))
    for name in ('config', 'working'):
        (work / name).mkdir()

    def control(*arguments):
        result = subprocess.run([str(ctl), *arguments], env=env, capture_output=True,
                                encoding='utf-8', errors='replace', timeout=90)
        return result.stdout if result.returncode == 0 else None

    def tracks():
        state = control('--project', str(project), 'state')
        return state and [track['name'] for track in json.loads(state)['tracks']]

    def lines():
        return log.read_text('utf-8').splitlines() if log.exists() else []

    def digest():
        return hashlib.sha256(desktop.read_bytes()).hexdigest()

    def shutdown():
        control('--project', str(project), 'shutdown')
        wait_for(lambda: not list((work / 'working').rglob('.floatdaw/automation.json')), 'exit')
        time.sleep(2)

    def launch(key):
        log.unlink(missing_ok=True)
        subprocess.Popen(
            [str(desktop), project.name if portable else str(project), '--automation', '--automation-http-port', '0', '--no-audio'],
            env=dict(env, FLOAT_UPDATE_TEST_ENDPOINT=feed.endpoint, FLOAT_UPDATE_TEST_KEY=key),
            cwd=song_dir, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_for(tracks, 'project opened')

    project.write_bytes(b'')
    if control('launch', '--project', str(project), '--new-project', '--no-audio', '--http-port', '0') is None:
        raise RuntimeError('could not create the project')
    control('--project', str(project), 'add-track', 'Saved')
    control('--project', str(project), 'save_project', '{}')
    shutdown()

    feed = Feed(args.port)
    test_key = args.public_key.read_text('utf-8')
    old_digest = digest()
    persistent = {name: env[name] for name in ('FLOAT_CONFIG_DIR', 'FLOAT_WORK_DIR', 'FLOAT_UPDATE_TEST_LOG')}
    persistent.update(FLOAT_UPDATE_TEST_ENDPOINT=feed.endpoint, FLOAT_UPDATE_TEST_KEY=test_key)
    user_environment(persistent)
    try:
        for label, manifest, body, key in (
            ('tampered package', good, bytes(tampered), test_key),
            ('signed with another key', good, package, release_key.read_text('utf-8')),
            ('older signed version relabelled', relabelled, packages[args.old].read_bytes(), test_key),
        ):
            feed.offer(manifest, names[args.new], body)
            launch(key)
            control('--project', str(project), 'add-track', 'Unsaved')
            wait_for(lambda: any(line.startswith('error') for line in lines()), label)
            assert lines() == [f'started {args.old}', f'offer {args.new}', 'error SignatureFailed'], lines()
            assert digest() == old_digest, f'{label}: the installation changed'
            assert tracks() == ['Master', 'Saved', 'Unsaved'], f'{label}: {tracks()}'
            shutdown()
            print(f'ok: refused: {label}', flush=True)

        feed.offer(good, names[args.new], package)
        # Another process has its own unsaved work, which this update could not save.
        other = work / 'Other Song.floatproj'
        shutil.copyfile(project, other)
        others = {'window': [str(desktop), str(other), '--automation']}
        if args.target.startswith('linux'):
            others['headless session'] = [str(binaries / 'float-headless'), '--project', str(other)]
        for label, command in others.items():
            subprocess.Popen(
                [*command, '--automation-http-port', '0', '--no-audio'],
                env={k: v for k, v in env.items() if k != 'FLOAT_UPDATE_TEST_LOG'},
                cwd=work, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            wait_for(lambda: control('--project', str(other), 'state'), label)
            launch(test_key)
            control('--project', str(project), 'add-track', 'Unsaved')
            wait_for(lambda: any(line.startswith('error') for line in lines()), f'{label} refusal')
            assert lines()[-1] == 'error OtherInstances', lines()
            assert digest() == old_digest, f'another {label}: the installation changed'
            assert control('--project', str(other), 'state'), f'the other {label} was closed'
            control('--project', str(other), 'shutdown')
            shutdown()
            print(f'ok: refused: another {label} is open', flush=True)

        launch(test_key)
        control('--project', str(project), 'add-track', 'Unsaved')
        saved = tracks()
        assert saved[-1] == 'Unsaved', saved
        wait_for(lambda: any(line.startswith('error') or line == 'verified' for line in lines()), 'download')
        wait_for(lambda: any(line.startswith('error') for line in lines()) or digest() != old_digest,
                 'replacement', 300)
        assert not any(line.startswith('error') for line in lines()), lines()
        # Running floatctl earlier would lock it while the Windows installer replaces it.
        wait_for(lambda: f'started {args.new}' in lines(), 'the new version starts', 180)
        reopened = wait_for(tracks, 'the new version reopens the project', 180)
        assert reopened == saved, reopened
        wait_for(lambda: f'{args.new} is current' in lines(), 'the new version checks for updates')
        if portable:
            assert (binaries / 'my notes.txt').read_text('utf-8') == 'keep'
        beside = binaries.parents[2] if args.target.startswith('darwin') else binaries.parent
        leftovers = [p.name for p in beside.glob('.float-update-*')]
        assert not leftovers, leftovers
        shutdown()
        print(f'ok: updated {args.old} -> {args.new}; the unsaved edit was saved and reopened', flush=True)
    finally:
        print('\n'.join(lines()), flush=True)
        user_environment(dict.fromkeys(persistent))
        shutdown()
    shutil.rmtree(work, ignore_errors=True)


if __name__ == '__main__':
    main()
