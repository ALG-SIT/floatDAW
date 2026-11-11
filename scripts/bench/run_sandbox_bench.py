#!/usr/bin/env python3
"""Run the synthetic IPC matrix; retain every repeat including stress/underruns."""
import argparse
import json
from pathlib import Path
import queue
import subprocess
import threading
import time
from typing import Any

from bench_common import TreeSampler, provenance, save_summary, write_json


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--bench', required=True, type=Path)
    p.add_argument('--host', required=True, type=Path)
    p.add_argument('--buffers', default='128,256,512,1024')
    p.add_argument('--children', default='8,32')
    p.add_argument('--seconds', type=float, default=20)
    p.add_argument('--warmup', type=float, default=3)
    p.add_argument('--sample-rate', type=int, default=48000)
    p.add_argument('--repeats', type=int, default=3)
    p.add_argument('--mode', choices=['paced', 'throughput'], default='paced')
    p.add_argument('--standard-host', action='store_true', help='Disable the macOS host time-constraint request')
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    if args.repeats < 1 or args.seconds <= 0 or args.warmup < 0:
        p.error('repeats/seconds must be positive and warmup nonnegative')
    if (args.out / 'summary.json').exists():
        p.error('output already contains results: use a fresh --out')
    args.out.mkdir(parents=True, exist_ok=True)
    cells = [(int(b), int(n)) for b in args.buffers.split(',') for n in args.children.split(',')]
    rows = []
    failed = False
    for repeat in range(args.repeats):
        for buffer, children in (cells if repeat % 2 == 0 else list(reversed(cells))):
            stem = args.out / f'b{buffer}-n{children}-r{repeat+1}-{args.mode}'
            raw = stem.with_suffix('.raw.json')
            meta = provenance(dict(bench=args.bench, host=args.host))
            cmd = [str(args.bench.resolve()), '--host', str(args.host.resolve()),
                   '--children', str(children), '--buffer', str(buffer), '--seconds', str(args.seconds),
                   '--warmup', str(args.warmup), '--sample-rate', str(args.sample_rate),
                   '--mode', args.mode, '--controlled', '--json', str(raw.resolve())]
            if args.standard_host:
                cmd.append('--standard-host')
            record: dict[str, Any] = dict(provenance=meta, command=cmd, repeat=repeat+1, buffer=buffer, children=children, mode=args.mode)
            proc = None
            try:
                with stem.with_suffix('.stderr.log').open('w', encoding='utf-8') as log:
                    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                            stderr=log, text=True, bufsize=1)
                    assert proc.stdin is not None and proc.stdout is not None
                    stdout = proc.stdout
                    events = queue.Queue()
                    def read_events():
                        for line in stdout:
                            events.put(line)
                        events.put(None)
                    reader = threading.Thread(target=read_events, daemon=True)
                    reader.start()
                    ready = json.loads(events.get(timeout=args.warmup + children * 10 + 30))
                    if ready.get('event') != 'ready' or len(ready['child_pids']) != children:
                        raise RuntimeError(f'not all children are alive: {ready}')
                    sampler = TreeSampler(proc.pid)
                    proc.stdin.write('start\n'); proc.stdin.flush()
                    while True:
                        try:
                            line = events.get(timeout=0.1)
                            if line is None:
                                raise RuntimeError('benchmark exited before measured event')
                            measured = json.loads(line)
                            break
                        except queue.Empty:
                            sampler.poll()
                            if time.monotonic() - sampler.started > args.seconds + 60:
                                raise TimeoutError('measurement timeout')
                    cpu = sampler.finish()
                    if measured.get('event') != 'window_end':
                        raise RuntimeError(str(measured))
                    proc.stdin.write('sampled\n'); proc.stdin.flush()
                    measured = json.loads(events.get(timeout=30))
                    if measured.get('event') != 'measured':
                        raise RuntimeError(str(measured))
                    proc.stdin.write('finish\n'); proc.stdin.flush()
                    proc.wait(timeout=30)
                    reader.join(timeout=2)
                    if proc.returncode:
                        raise RuntimeError(f'exit {proc.returncode}')
                    result = measured['result']
                    if json.loads(raw.read_text()) != result:
                        raise RuntimeError('raw file differs from control result')
                    record.update(result=result, process_tree=cpu, status='ok' if result['valid'] else 'stalled')
                    rows.append(dict(result, user_cores=cpu['user_cores'], sys_cores=cpu['sys_cores'],
                                     context_switches=cpu['context_switches']))
            except Exception as exc:
                failed = True
                record.update(status='failed', error=str(exc))
                rows.append(dict(buffer=buffer, children=children, mode=args.mode, status='failed'))
            finally:
                if proc is not None and proc.poll() is None:
                    # Only this invocation's process; its sandbox RAII normally handles children.
                    proc.terminate()
                    try:
                        proc.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        proc.kill(); proc.wait()
                write_json(stem.with_suffix('.json'), record)
                save_summary(args.out, rows)
            print(json.dumps(dict(rows[-1], path=str(stem.with_suffix('.json')), status=record['status'])), flush=True)
    if failed:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
