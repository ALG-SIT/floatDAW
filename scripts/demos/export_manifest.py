"""Converts a finished Float project into a factory-demo manifest (ADR-0099).

The manifest is an ordered list of CommandBus batches plus the media files they
reference. The factory builder replays it into a fresh project, so a demo goes
through the same validation, diff and history path as any edit.

usage: export_manifest.py PROJECT.floatproj OUT_DIR --id ID --title TITLE
       [--stem-dir DIR]   original stem files to copy (matched by content hash)
"""
import argparse
import json
import shutil
from pathlib import Path

try:
    import blake3
except ImportError:  # pragma: no cover - documented tool dependency
    blake3 = None

FACTORY = Path(__file__).resolve().parents[2] / 'apps/desktop/src-tauri/factory'


def factory_index():
    if blake3 is None:
        raise SystemExit('pip install blake3')
    out = {}
    for sub in ('instruments', 'drums'):
        for f in sorted((FACTORY / sub).glob('*.flac')):
            out[blake3.blake3(f.read_bytes()).hexdigest()] = f'{sub}/{f.name}'
    return out


def plugin_ref(pid):
    prefix = {'built_in': 'builtin', 'au': 'au', 'vst3': 'vst3', 'clap': 'clap'}[pid['backend']]
    return f'{prefix}:{pid["id"]}'


def cmd(_kind, **payload):
    return {'kind': _kind, 'payload': payload}


def clip_commands(track_id, clip):
    """Emit commands preserving the editable state of one serialized clip."""
    commands = [cmd('add_clip', track=track_id, clip=clip['id'],
                    placement=clip['placement'], extent=clip['extent'],
                    content=clip['content'])]
    if clip.get('gain'):
        commands.append(cmd('set_clip_gain', clip=clip['id'], gain=float(clip['gain'])))
    if clip.get('muted'):
        commands.append(cmd('set_clip_muted', clip_id=clip['id'], muted=True))
    if clip.get('color') is not None:
        commands.append(cmd('set_clip_color', clip_id=clip['id'], color=clip['color']))
    if clip.get('reversed'):
        commands.append(cmd('set_clip_reversed', clip_id=clip['id'], reversed=True))
    fades = clip.get('fades') or {}
    for field, edge in (('fade_in', 'start'), ('fade_out', 'end')):
        fade = fades.get(field)
        if fade is not None:
            commands.append(cmd('set_fade', clip=clip['id'], edge=edge, fade=fade))
    return commands


def export(project_dir, out_dir, demo_id, title, stem_dirs):
    project_dir, out_dir = Path(project_dir), Path(out_dir)
    p = json.loads((project_dir / 'project.json').read_text())
    findex = factory_index()
    stems = {}
    if stem_dirs and blake3 is None:
        raise SystemExit('pip install blake3')
    for d in stem_dirs:
        for f in Path(d).glob('*'):
            if f.is_file():
                stems[blake3.blake3(f.read_bytes()).hexdigest()] = f
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / 'stems').mkdir(exist_ok=True)
    media = []
    used_ids = set()
    for asset in p['pool']:
        h = asset['hash']
        if h in findex:
            media.append({'id': asset['id'], 'factory': findex[h], 'name': asset.get('display_name')})
        elif h in stems:
            dst = out_dir / 'stems' / stems[h].name
            shutil.copy(stems[h], dst)
            media.append({'id': asset['id'], 'file': f'stems/{stems[h].name}',
                          'name': asset.get('display_name')})
        else:
            raise SystemExit(f'unmatched media asset {asset.get("display_name")} {h}')
        used_ids.add(asset['id'])

    batches = []
    song_map = []
    segs = p['tempo_map']['segments']
    song_map.append(cmd('set_tempo', bpm=segs[0]['bpm'], at=None))
    for s in segs[1:]:
        song_map.append(cmd('add_tempo_change', id=s['id'], position=s['start_beat'], bpm=s['bpm']))
    msegs = p['meter_map']['segments']
    ts = msegs[0]['time_signature']
    song_map.append(cmd('set_time_signature', numerator=ts['numerator'], denominator=ts['denominator']))
    for s in msegs[1:]:
        song_map.append(cmd('add_meter_change', id=s['id'], position=s['start_beat'],
                            numerator=s['time_signature']['numerator'],
                            denominator=s['time_signature']['denominator']))
    for m in p['markers']:
        song_map.append(cmd('add_marker', marker_id=m['id'], name=m['name'], position=m['position']))
    batches.append({'label': 'Song map', 'commands': song_map})

    # Master first so every chain and send has its destination.
    tracks = sorted(p['tracks'], key=lambda t: t['kind'] != 'master')
    for t in tracks:
        cmds = [cmd('add_track', id=t['id'], kind=t['kind'], name=t['name'])]
        for at, e in enumerate(t['chain']):
            if e['plugin_id']['backend'] != 'built_in':
                raise SystemExit(f'{t["name"]}: non-built-in plug-in {plugin_ref(e["plugin_id"])}')
            cmds.append(cmd('insert_effect', track=t['id'], instance=e['id'],
                            plugin_id=plugin_ref(e['plugin_id']), at=at))
            for slot, m in enumerate(e.get('media_slots') or []):
                if m is not None:
                    cmds.append(cmd('set_plugin_media', instance=e['id'], slot=slot, media=m))
            for k, v in sorted(e['params'].items()):
                cmds.append(cmd('set_effect_param', instance=e['id'], param_id=k, value=float(v)))
            if not e['enabled']:
                cmds.append(cmd('set_effect_enabled', instance=e['id'], enabled=False))
        for typ in ('volume', 'pan', 'mute', 'solo'):
            v = t[typ]
            if typ in ('mute', 'solo') and not v:
                continue
            cmds.append(cmd('set_track_param', track=t['id'],
                            value={'type': typ, 'value': v if typ in ('mute', 'solo') else float(v)}))
        batches.append({'label': f'Track {t["name"]}', 'commands': cmds})

    if any(a['id'] not in used_ids for a in p['pool']):
        raise SystemExit('pool mismatch')

    for t in tracks:
        cmds = []
        for c in t.get('clips', []):
            cmds.extend(clip_commands(t['id'], c))
        for i in range(0, len(cmds), 24):
            batches.append({'label': f'Write {t["name"]} part', 'commands': cmds[i:i + 24]})

    sends = [cmd('upsert_send', **s) for s in p['mixer']['sends']]
    if sends:
        batches.append({'label': 'Sends', 'commands': sends})

    auto = []
    for t in tracks:
        for lane in t.get('automation', []):
            tg = lane['target']
            if tg['kind'] == 'plugin':
                target = f'{tg["instance_id"]}:{tg["param_id"]}'
            elif tg['kind'] == 'track_fader':
                target = f'track:{tg["track"]}:fader'
            elif tg['kind'] == 'track_pan':
                target = f'track:{tg["track"]}:pan'
            else:
                raise SystemExit(f'unknown automation target {tg}')
            for pt in lane['points']:
                curve = pt.get('curve', {'curve': 'linear'})
                c = cmd('add_automation_point', target=target, at=pt['at'], value=float(pt['value']))
                if curve.get('curve') != 'linear':
                    c['payload']['curve'] = curve
                auto.append(c)
    for i in range(0, len(auto), 200):
        batches.append({'label': 'Automation', 'commands': auto[i:i + 200]})

    manifest = {'format': 1, 'id': demo_id, 'title': title, 'sample_rate': p['sample_rate'],
                'media': media, 'batches': batches}
    text = json.dumps(manifest, ensure_ascii=False, separators=(',', ':'))
    (out_dir / 'demo.json').write_text(text)
    n = sum(len(b['commands']) for b in batches)
    print(f'{demo_id}: {len(batches)} batches, {n} commands, {len(media)} media, '
          f'{len(text) / 1e6:.2f} MB manifest')


if __name__ == '__main__':
    ap = argparse.ArgumentParser()
    ap.add_argument('project')
    ap.add_argument('out')
    ap.add_argument('--id', required=True)
    ap.add_argument('--title', required=True)
    ap.add_argument('--stem-dir', action='append', default=[])
    a = ap.parse_args()
    export(a.project, a.out, a.id, a.title, a.stem_dir)
