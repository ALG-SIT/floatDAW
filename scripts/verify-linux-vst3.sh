#!/usr/bin/env bash
# Run against an SDK-enabled directory containing floatctl and its sidecars.
set -euo pipefail
bin=$(realpath "${1:-target/release}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache"
export FLOAT_VST3_SEARCH_PATHS="$work/plugins"
unset DISPLAY WAYLAND_DISPLAY PYTHONOPTIMIZE
cmake -S "${STEINBERG_VST3_SDK_DIR:?}" -B "$work/build" -DCMAKE_BUILD_TYPE=Release \
    -DSMTG_ENABLE_VSTGUI_SUPPORT=OFF -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
    -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON -DSMTG_CREATE_PLUGIN_LINK=OFF \
    -DSMTG_RUN_VST_VALIDATOR=OFF
cmake --build "$work/build" --target adelay -j 4
mkdir "$FLOAT_VST3_SEARCH_PATHS"
cp -R "$work/build/VST3/Release/adelay.vst3" "$FLOAT_VST3_SEARCH_PATHS/"
python3 -u - "$bin" "$work" <<'PY'
import fcntl, json, math, os, resource, subprocess, sys, time, uuid, wave
from contextlib import contextmanager
from pathlib import Path

bin_dir, root = map(Path, sys.argv[1:])
project = root / 'delay.floatproj'
cli = bin_dir / 'floatctl'

scanner = bin_dir / 'float-vst3-scanner'
bundle = root / 'plugins/adelay.vst3'
module = bundle / 'Contents' / (os.uname().machine + '-linux') / 'adelay.so'
assert module.is_file(), module
caps = json.loads(subprocess.check_output([scanner, '--capabilities']))
assert caps['vst3_sdk_bridge'], caps
result = json.loads(subprocess.check_output([scanner], input=json.dumps({'paths': [str(bundle)]}).encode()))
print(module, caps, result)
assert not result['failures']
[delay] = result['plugins']
assert delay['name'] == 'ADelay' and delay['capability'] == 'effect' and len(delay['id']) == 32

def run(*args):
    return json.loads(subprocess.check_output([cli, *args], timeout=90))

def call(op, **params):
    return run('--project', project, op, json.dumps(params))

def children(pid):
    for f in Path(f'/proc/{pid}/task').glob('*/children'):
        try:
            for child in f.read_text().split():
                # Under emulation /proc/.../exe can refer to the interpreter.
                yield child, Path(f'/proc/{child}/cmdline').read_bytes().split(b'\0')
        except FileNotFoundError:
            continue  # a short-lived thread or child exited

def diagnose(pid):
    print('RLIMIT_MEMLOCK (bytes)', resource.getrlimit(resource.RLIMIT_MEMLOCK))
    for log in root.glob('floatctl-runtime-*.log'):
        print('runtime stderr', log, log.read_text(errors='replace').splitlines()[-40:])
    if pid is None:
        return
    print('runtime children', [(child, argv[:2]) for child, argv in children(pid)])
    print('sandbox mapping sizes (bytes)', [p.stat().st_size for d in (Path('/dev/shm'), root)
                                             for p in d.glob(f'float-sandbox-{pid}-*.shm')])
    state = call('state')
    print('warnings', state.get('warnings', []))
    print('track state', next((t for t in state['tracks'] if t['track_id'] == track), None))

@contextmanager
def runtime(*args):
    pid = None
    try:
        pid = run('launch', '--project', project, '--no-audio', '--http-port', '0', *args)['pid']
        yield pid
    except Exception:
        try:
            diagnose(pid)
        except Exception as error:
            print('diagnostics failed:', error)
        raise
    finally:
        if pid is not None:
            call('shutdown')

def command(kind, **payload):
    return {'kind': kind, 'payload': payload}

def agent(kind, **payload):
    batch = {'label': kind, 'commands': [command(kind, **payload)]}
    rev = call('state')['revision']
    print('agent_call execute_commands', rev, batch)
    call('agent_call', method='execute_commands', params={'expected_revision': rev, 'batch': batch})

def onset(audio):
    return next(i for i, x in enumerate(audio) if abs(x) > 0.0001) // 2  # interleaved stereo

def current_track():
    return next(t for t in call('state')['tracks'] if t['track_id'] == track)

def render(label):
    audio = call('render_preview', range={'start_sample': 0, 'end_sample': 72000})['audio']
    peak = max(map(abs, audio))
    rms = math.sqrt(sum(x*x for x in audio)/len(audio))
    print(label, 'revision', call('state')['revision'], 'peak', peak, 'rms', rms, 'onset', onset(audio))
    return audio

# Keep floatctl's runtime stderr logs inside this isolated test directory.
os.environ['TMPDIR'] = str(root)
track, instance, clip, effect = (str(uuid.uuid4()) for _ in range(4))
with runtime('--new-project') as pid:
    catalog = run('--project', project, 'scan-plugins', '--seconds', '60')
    plugin = next(p for p in catalog['plugins'] if p['id'] == 'vst3:' + delay['id'])
    assert plugin['available'] and plugin['enabled'] and plugin['role'] == 'effect'
    call('apply_batch', batch={'label': 'ADelay input', 'commands': [
        {'kind': 'add_track', 'payload': {'id': track, 'kind': 'midi', 'name': 'Installed acceptance'}},
        {'kind': 'insert_effect', 'payload': {'track': track, 'instance': instance, 'plugin_id': 'builtin:float.synth', 'at': 0}},
        {'kind': 'add_clip', 'payload': {'track': track, 'clip': clip,
            'placement': {'type': 'musical', 'start': 0}, 'extent': {'type': 'musical', 'len': 3840000},
            'content': {'type': 'midi', 'value': {'notes': [
                {'start': i*960000, 'len': 720000, 'key': note, 'velocity': 80}
                for i, note in enumerate([60, 64, 67, 72])], 'events': [], 'local_start': 0, 'local_len': 3840000}}}}
    ]})
    dry = render('dry')
    agent('insert_effect', track=track, instance=effect, plugin_id=plugin['id'], at=1)
    initial = render('insert')
    agent('set_effect_param', instance=effect, param_id='vst3:100', value=0.125)
    wet = render('delay')
    # The sandbox adds a fixed block; the change from 1 s to 125 ms removes 42000 frames.
    health = next(h for h in current_track()['plugin_health'] if h['instance_id'] == effect)
    print(health)
    assert health['status'] == 'available'
    assert onset(initial) - onset(wet) == 42000 and onset(wet) > onset(dry)
    hosts = [child for child, argv in children(pid)
             if os.fsencode(bin_dir / 'float-plugin-host') in argv and os.fsencode(bundle) in argv]
    print('float-plugin-host', hosts)
    assert hosts
    call('undo')
    assert render('undo parameter') == initial
    call('undo')
    assert len(current_track()['effects']) == 1 and render('undo insert') == dry
    call('redo')
    call('redo')
    assert render('redo') == wet
    call('save_project')
    saved = next(t for t in json.loads((project / 'project.json').read_text())['tracks'] if t['id'] == track)['chain'][1]
    blob = project / 'blobs/plugin_state' / saved['state_ref']['hash']
    print('state blob bytes', blob.stat().st_size)
    assert blob.stat().st_size > 0

# Discovery disappears before the old runtime releases the project lock.
with (project / 'recovery/session.lock').open('rb') as lock:
    for _ in range(100):
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except BlockingIOError:
            time.sleep(0.05)
    else:
        raise RuntimeError('runtime did not release the session lock')
with runtime():
    restored = current_track()['effects'][1]
    assert restored['id'] == effect and restored['plugin_id']['id'] == delay['id']
    assert restored['params']['vst3:100'] == 0.125 and restored['state_ref'] == saved['state_ref']
    assert render('reload') == wet
    output = root / 'delay.wav'
    call('export_audio', wait=True, config={'output_path': str(output), 'target_hz': 48000,
         'bits_per_sample': 16, 'range_kind': 'all', 'is_stem': False, 'tail_seconds': 0.5})
    with wave.open(str(output)) as wav:
        assert wav.getsampwidth() == 2
        samples = memoryview(wav.readframes(wav.getnframes())).cast('h')
        peak = max(map(abs, samples)) / 32768
        print('export_audio wait=true', wav.getnframes(), 'frames, peak', peak)
        assert peak > 0.001
PY
