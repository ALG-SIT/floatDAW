"""Shared out-of-process measurement and provenance (requires psutil)."""
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time
from typing import Any

import psutil

ROOT = Path(__file__).resolve().parents[2]


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')


def command_text(args, cwd=None):
    try:
        return subprocess.check_output(args, cwd=cwd or ROOT, text=True, stderr=subprocess.STDOUT).strip()
    except (OSError, subprocess.CalledProcessError) as exc:
        return 'unavailable: ' + str(exc)


def provenance(binaries) -> dict[str, Any]:
    # Interval CPU, not lifetime CPU: prime all visible processes together.
    procs = list(psutil.process_iter())
    for p in procs:
        try:
            p.cpu_percent()
        except psutil.Error:
            pass
    time.sleep(0.25)
    load = []
    for p in procs:
        try:
            load.append(dict(pid=p.pid, name=p.name(), cpu_percent=p.cpu_percent()))
        except psutil.Error:
            pass
    cpu = platform.processor()
    if platform.system() == 'Darwin':
        cpu = command_text(['sysctl', '-n', 'machdep.cpu.brand_string'])
    elif platform.system() == 'Windows':
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r'HARDWARE\DESCRIPTION\System\CentralProcessor\0') as key:
            cpu = winreg.QueryValueEx(key, 'ProcessorNameString')[0].strip()
    hashes = {}
    for name, path in binaries.items():
        path = Path(path).resolve(strict=True)
        h = hashlib.sha256()
        with path.open('rb') as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b''):
                h.update(chunk)
        hashes[name] = dict(path=str(path), sha256=h.hexdigest())
    # The measured source is the checkout that produced the binaries, which may
    # differ from the checkout holding this runner (e.g. stage comparisons).
    source = Path(next(iter(hashes.values()))['path']).parent if hashes else ROOT
    status = command_text(['git', 'status', '--porcelain'], cwd=source)
    runner_status = command_text(['git', 'status', '--porcelain'])
    return dict(git_commit=command_text(['git', 'rev-parse', 'HEAD'], cwd=source),
                git_status_porcelain=status, git_clean=status == '',
                source_toplevel=command_text(['git', 'rev-parse', '--show-toplevel'], cwd=source),
                runner_git_commit=command_text(['git', 'rev-parse', 'HEAD']),
                runner_git_clean=runner_status == '', binaries=hashes,
                platform=platform.platform(), os_version=platform.version(), cpu_model=cpu,
                logical_cores=psutil.cpu_count(), rustc=command_text(['rustc', '--version']),
                python=platform.python_version(), psutil=psutil.__version__, argv=sys.argv,
                top_cpu_processes=sorted(load, key=lambda r: -r['cpu_percent'])[:12],
                environment={k: v for k, v in os.environ.items() if k in (
                    'FLOAT_PLUGIN_HOST', 'FLOAT_DESKTOP_BIN', 'FLOAT_CONFIG_DIR',
                    'FLOAT_DISABLE_SOUND_CAPTURE', 'FLOAT_DISABLED_PLUGIN_BACKENDS')})


def counter_delta(before, after):
    if after < before:
        raise ValueError('counter reset during window')
    return after - before


class TreeSampler:
    """Poll process identities; retain exited processes and disclose missing samples."""
    def __init__(self, pid):
        self.root = psutil.Process(pid)
        self.first = {}
        self.last = {}
        self.errors = set()
        self.started = time.monotonic()
        self.poll()

    def poll(self):
        try:
            procs = [self.root] + self.root.children(recursive=True)
        except psutil.Error as exc:
            self.errors.add(str(exc))
            return
        for p in procs:
            try:
                with p.oneshot():
                    identity = (p.pid, p.create_time())
                    ct = p.cpu_times()
                    try:
                        ctx = p.num_ctx_switches()
                        switches = ctx.voluntary + ctx.involuntary
                    except (psutil.Error, AttributeError, NotImplementedError):
                        switches = None
                    row = dict(pid=p.pid, name=p.name(), user_seconds=ct.user,
                               sys_seconds=ct.system, context_switches=switches)
                self.first.setdefault(identity, row)
                self.last[identity] = row
            except psutil.Error as exc:
                self.errors.add(str(exc))

    def finish(self) -> dict[str, Any]:
        self.poll()
        elapsed = time.monotonic() - self.started
        rows = []
        for key, last in self.last.items():
            first = self.first[key]
            row = dict(pid=last['pid'], name=last['name'])
            for field in ('user_seconds', 'sys_seconds', 'context_switches'):
                if first[field] is None or last[field] is None:
                    row[field] = None
                elif field == 'context_switches' and last[field] < first[field]:
                    # Windows reports the sum over live threads only, so a thread
                    # exit lowers it. Disclose as unavailable instead of failing.
                    row[field] = None
                    self.errors.add(f"context switches decreased for pid {last['pid']}")
                else:
                    row[field] = counter_delta(first[field], last[field])
            rows.append(row)
        totals = {field: (sum(r[field] for r in rows) if all(r[field] is not None for r in rows) else None)
                  for field in ('user_seconds', 'sys_seconds', 'context_switches')}
        return dict(window_seconds=elapsed, processes=rows, **totals,
                    user_cores=totals['user_seconds'] / elapsed,
                    sys_cores=totals['sys_seconds'] / elapsed, sampling_errors=sorted(self.errors),
                    caveat='New/exited processes counted only between first/last observations; OS-unavailable context switches are null, never zero.')


def sample_window(pid, seconds):
    sampler = TreeSampler(pid)
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        time.sleep(min(0.1, max(0, deadline - time.monotonic())))
        sampler.poll()
    return sampler.finish()


def median_cells(rows):
    groups = {}
    for row in rows:
        groups.setdefault((row['buffer'], row.get('children', 0), row.get('mode', 'paced')), []).append(row)
    result = []
    for (buffer, children, mode), runs in sorted(groups.items()):
        cell = dict(buffer=buffer, children=children, mode=mode, runs=len(runs),
                    invalid_runs=sum(r.get('valid') is False or r.get('status', 'ok') != 'ok' or r.get('run_status', 'ok') != 'ok' for r in runs))
        for field in runs[0]:
            if field not in cell and all(type(r.get(field)) in (int, float) for r in runs):
                cell[field] = statistics.median(r[field] for r in runs)
        result.append(cell)
    return result


def save_summary(out, rows):
    cells = median_cells(rows)
    write_json(Path(out) / 'summary.json', cells)
    columns = [('buffer', 1), ('children', 1), ('mode', None), ('runs', 1), ('invalid_runs', 1),
               ('host_p50_ns', 1e6), ('host_p99_ns', 1e6), ('host_max_ns', 1e6),
               ('host_p99_budget_ratio', 1), ('user_cores', 1), ('sys_cores', 1),
               ('context_switches', 1), ('engine_xrun_delta', 1), ('sandbox_underruns', 1),
               ('deadline_overruns', 1), ('submission_failures', 1)]
    labels = [key.replace('_ns', '_ms') for key, _ in columns]
    lines = ['| ' + ' | '.join(labels) + ' |', '| ' + ' | '.join(['---'] * len(labels)) + ' |']
    for c in cells:
        values = []
        for key, scale in columns:
            value = c.get(key)
            values.append('—' if value is None else str(value) if scale is None else f'{value/scale:g}')
        lines.append('| ' + ' | '.join(values) + ' |')
    (Path(out) / 'summary.md').write_text('\n'.join(lines) + '\n', encoding='utf-8')
