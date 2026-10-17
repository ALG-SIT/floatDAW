#!/usr/bin/env python3
"""Scan installed instrument plug-ins, then run isolated host lifecycle audits."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import signal
import subprocess
import sys
import time


def run(argv, *, env, timeout=240):
    result = subprocess.run(argv, env=env, text=True, capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(f"{' '.join(map(str, argv))}: {result.stderr.strip() or result.stdout.strip()}")
    return json.loads(result.stdout)


def bundle_vendor(plugin):
    bundle = Path(plugin.get('bundle_path') or '')
    plist = bundle / 'Contents' / 'Info.plist'
    try:
        data = plistlib.loads(plist.read_bytes())
    except (OSError, plistlib.InvalidFileException):
        return None
    # Keep company attribution evidence strict: display names and bundle IDs
    # identify products, not necessarily their legal manufacturer.
    for key in ('manufacturer', 'Manufacturer', 'vendor', 'Vendor'):
        value = data.get(key)
        if isinstance(value, str) and value.strip():
            return value.strip()
    return None


def process_group_exists(pgid):
    """Return whether any process remains in the verifier's private group."""
    try:
        os.killpg(pgid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def run_case(argv, *, env, timeout, termination_grace=10):
    """Run one verifier in a private process group so timeout cleanup is scoped."""
    child = subprocess.Popen(argv, env=env, text=True, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)
    try:
        stdout, stderr = child.communicate(timeout=timeout)
        return child.returncode, stdout, stderr
    except subprocess.TimeoutExpired:
        try:
            os.killpg(child.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + termination_grace
        while process_group_exists(child.pid) and time.monotonic() < deadline:
            try:
                child.communicate(timeout=min(0.05, max(0.001, deadline - time.monotonic())))
            except subprocess.TimeoutExpired:
                pass
            if process_group_exists(child.pid):
                time.sleep(0.01)
        if process_group_exists(child.pid):
            # communicate() can return as soon as the group leader exits even
            # while a descendant that closed the pipes is still alive.
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            child.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            # As a final guard, reap the direct child even if a process escaped
            # the private group while retaining one of the captured pipes.
            if child.poll() is None:
                child.kill()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            for stream in (child.stdout, child.stderr):
                if stream is not None:
                    stream.close()
        raise


def select_candidates(catalog_plugins, limit=None):
    candidates = [p for p in catalog_plugins
                  if p.get('role') == 'instrument' and p.get('backend') in ('au', 'vst3')]
    candidates.sort(key=lambda p: (p.get('backend', ''), p.get('name', '').casefold(), p.get('id', '')))
    available = [p for p in candidates if p.get('available') and p.get('enabled')]
    unavailable = [p for p in candidates if not p.get('available') or not p.get('enabled')]
    return available[:limit] if limit else available, unavailable


def matrix_passed(report):
    """A matrix is only successful after discovery completed and every case passed."""
    status = report.get('scan_status')
    scan_ready = isinstance(status, dict) and status.get('phase') == 'ready'
    summary = report.get('summary', {})
    return (scan_ready and summary.get('fail', 0) == 0 and
            summary.get('timeout', 0) == 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--output', type=Path, default=Path('/private/tmp/float-plugin-audit-20261018-matrix'))
    parser.add_argument('--limit', type=int, help='Maximum available instruments to exercise')
    parser.add_argument('--scan-seconds', type=int, default=240)
    args = parser.parse_args()
    bins = args.bin_dir.resolve()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    cli = str(bins / 'floatctl')
    env = dict(os.environ, FLOAT_PLUGIN_HOST=str(bins / 'float-plugin-host'))
    scan_dir = out / 'catalog-scan'
    scan_dir.mkdir()
    scan_env = dict(env, FLOAT_CONFIG_DIR=str(scan_dir / 'config'))
    Path(scan_env['FLOAT_CONFIG_DIR']).mkdir()
    project = scan_dir / 'scan.floatproj'
    launch = run([cli, 'launch', '--project', str(project), '--new-project', '--no-audio', '--http-port', '0'], env=scan_env)
    try:
        catalog = run([cli, '--project', str(project), 'scan-plugins', '--seconds', str(args.scan_seconds)], env=scan_env, timeout=args.scan_seconds + 30)
    finally:
        run([cli, '--project', str(project), 'shutdown'], env=scan_env, timeout=30)
    (out / 'catalog.json').write_text(json.dumps(catalog, indent=2))
    available_plugins, unavailable_plugins = select_candidates(catalog.get('plugins', []), args.limit)
    report = {'catalog_count': len(catalog.get('plugins', [])), 'instrument_count': len(available_plugins),
              'binaries': {n: hashlib.sha256((bins / n).read_bytes()).hexdigest()
                           for n in ('floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner')},
              'scan_status': catalog.get('status'), 'results': []}
    for plugin in unavailable_plugins:
        report['results'].append({'plugin_id': plugin.get('id'), 'name': plugin.get('name'),
                                  'backend': plugin.get('backend'), 'bundle_path': plugin.get('bundle_path'),
                                  'vendor': bundle_vendor(plugin), 'available': plugin.get('available'),
                                  'enabled': plugin.get('enabled'),
                                  'availability_reason': plugin.get('availability_reason'),
                                  'status': 'unavailable' if not plugin.get('available') else 'disabled'})
    for index, plugin in enumerate(available_plugins, 1):
        entry = {'index': index, 'plugin_id': plugin.get('id'), 'name': plugin.get('name'),
                 'backend': plugin.get('backend'), 'bundle_path': plugin.get('bundle_path'),
                 'vendor': bundle_vendor(plugin),
                 'available': plugin.get('available'), 'enabled': plugin.get('enabled'),
                 'availability_reason': plugin.get('availability_reason')}
        case = out / f"{index:03d}-{plugin.get('backend','plugin')}-{plugin.get('id','unknown').split(':')[-1][:12]}"
        command = [sys.executable, str(Path(__file__).with_name('verify_plugin_host.py')),
                   '--bin-dir', str(bins), '--output', str(case), '--plugin-id', plugin['id'],
                   '--role', 'instrument', '--scan-seconds', str(args.scan_seconds),
                   '--config-dir', str(scan_dir / 'config')]
        started = time.monotonic()
        try:
            returncode, stdout, stderr = run_case(command, env=env, timeout=args.scan_seconds + 900)
            detail_path = case / 'report.json'
            detail = json.loads(detail_path.read_text()) if detail_path.is_file() else None
            entry.update(status='pass' if returncode == 0 and detail and detail.get('passed') else 'fail',
                         report=str(detail_path) if detail_path.is_file() else None,
                         desktop_sha256=(detail or {}).get('binary_sha256'),
                         host_sha256=(detail or {}).get('host_binary_sha256'),
                         scanner_sha256=(detail or {}).get('scanner_binary_sha256'),
                         health_before=(detail or {}).get('health_before'),
                         health_after=(detail or {}).get('health_after'),
                         audio_summary={key: {field: (detail or {}).get(key, {}).get(field)
                                              for field in ('peak', 'rms', 'finite')}
                                        for key in ('before', 'after')},
                         realtime_summary={key: {field: (detail or {}).get(key, {}).get(field)
                                                 for field in ('peak', 'rms', 'dropped_samples', 'xrun_delta',
                                                               'plugin_underrun_delta', 'audio_passed',
                                                               'performance_passed', 'host_health_passed')}
                                           for key in ('rt_before', 'rt_after')},
                         error=(detail or {}).get('error') or ((stderr or stdout).strip() if returncode else None))
        except subprocess.TimeoutExpired:
            entry.update(status='timeout', error='lifecycle verification exceeded timeout')
        except Exception as error:
            entry.update(status='fail', error=str(error))
        entry['elapsed_seconds'] = round(time.monotonic() - started, 2)
        report['results'].append(entry)
        (out / 'matrix.json').write_text(json.dumps(report, indent=2))
        print(json.dumps({key: entry.get(key) for key in ('index', 'plugin_id', 'name', 'vendor',
                                                          'status', 'elapsed_seconds', 'error')},
                         ensure_ascii=False), flush=True)
    report['summary'] = {status: sum(1 for row in report['results'] if row['status'] == status)
                         for status in sorted({row['status'] for row in report['results']})}
    report['scan_passed'] = (isinstance(report['scan_status'], dict) and
                             report['scan_status'].get('phase') == 'ready')
    report['vendor_summary'] = {vendor: sum(1 for row in report['results'] if row.get('vendor') == vendor)
                                for vendor in sorted({row.get('vendor') for row in report['results'] if row.get('vendor')})}
    (out / 'matrix.json').write_text(json.dumps(report, indent=2))
    print(json.dumps({'matrix': str(out / 'matrix.json'), 'summary': report['summary'],
                      'scan_passed': report['scan_passed']}, ensure_ascii=False))
    return 0 if matrix_passed(report) else 1


if __name__ == '__main__':
    raise SystemExit(main())
