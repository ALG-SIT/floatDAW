#!/usr/bin/env python3
"""Exercise a real ACP agent against an already isolated Float project.

Records observed tool events, model selection and before/after state. Prompts are
inputs to an agent, not assertions of musical quality. No permission is approved
by this runner. Authentication remains owned by the agent adapter.
"""
from __future__ import annotations

import argparse
import hashlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import time


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--bin-dir', type=Path, default=Path('target/debug'))
    parser.add_argument('--agent', choices=['claude', 'codex'], default='claude')
    parser.add_argument('--model', default='Haiku 5.5')
    parser.add_argument('--prompt', type=Path, action='append', required=True)
    parser.add_argument('--timeout', type=int, default=1860)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    cli = str((args.bin_dir / 'floatctl').resolve())
    project = str(args.project.resolve())

    def rpc(method: str, params: dict | None = None, timeout: int = 60):
        reply = subprocess.run([cli, '--project', project, method,
                                json.dumps(params or {}, ensure_ascii=False)],
                               capture_output=True, text=True, timeout=timeout)
        if reply.returncode:
            raise RuntimeError(f'{method}: {reply.stderr.strip()}')
        return json.loads(reply.stdout)

    def acp(action: str, **params):
        return rpc('acp_request', {'request': {'action': action, **params}}, args.timeout)

    def fingerprint(path: Path) -> str:
        digest = hashlib.sha256()
        with path.open('rb') as source:
            for chunk in iter(lambda: source.read(1024 * 1024), b''):
                digest.update(chunk)
        return digest.hexdigest()

    report: dict = {'agent': args.agent, 'requested_model': args.model, 'phases': [],
                    'binaries': {name: fingerprint(args.bin_dir / name) for name in
                                 ('floatctl', 'float-desktop', 'float-plugin-host', 'float-vst3-scanner')}}
    connection = None
    try:
        connected = acp('connect', agent=args.agent, cloud_consent=True)
        connection = connected['connection']
        if connected.get('session_error'):
            raise RuntimeError('Agent authentication required; authenticate in Float before this run.')
        options = connected['session'].get('configOptions', [])
        model = next((option for option in options if option.get('category') == 'model'), None)
        if model is None:
            raise RuntimeError('Agent did not advertise selectable models.')
        choices = []
        for option in model.get('options', []):
            choices.extend(option.get('options', [option]))
        choice = next((option for option in choices
                       if option.get('name') == args.model or option.get('value') == args.model), None)
        if choice is None:
            raise RuntimeError(f'Requested model is unavailable: {args.model}')
        selected = acp('set_model', connection=connection, config_id=model['id'], value=choice['value'])
        report['model_choice'] = choice
        report['selected_config'] = selected.get('configOptions', selected)
        print(f'Model: {choice["name"]} ({choice["value"]})', flush=True)
        with ThreadPoolExecutor(max_workers=1) as executor:
            for number, prompt in enumerate(args.prompt, 1):
                phase: dict = {'phase': number, 'prompt_file': prompt.name, 'before': rpc('query_state'),
                               'tool_errors': [], 'completed_tools': 0}
                report['phases'].append(phase)
                started = time.monotonic()
                future = executor.submit(acp, 'prompt', connection=connection, text=prompt.read_text())
                path = args.out / f'phase-{number}-events.jsonl'
                with path.open('w') as sink:
                    os.chmod(path, 0o600)
                    while True:
                        polled = acp('poll', connection=connection)
                        for event in polled.get('events', []):
                            if event.get('type') in ('login_output', 'auth_status', 'permission'):
                                if event.get('type') == 'permission':
                                    phase['permission_requested'] = True
                                    print('Agent requested permission; review in Float.', flush=True)
                                continue
                            sink.write(json.dumps(event, ensure_ascii=False) + '\n')
                            if event.get('type') == 'float_tool':
                                status = event.get('status')
                                if status == 'failed':
                                    phase['tool_errors'].append(event)
                                if status in ('failed', 'completed'):
                                    phase['completed_tools'] += status == 'completed'
                                    print(f'Phase {number}: {event.get("method")} {status}', flush=True)
                        sink.flush()
                        if future.done():
                            # One final poll is sufficient after prompt returns: the host emits
                            # turn_end and all synchronous tool results before that response.
                            tail = acp('poll', connection=connection)
                            for event in tail.get('events', []):
                                if event.get('type') not in ('login_output', 'auth_status', 'permission'):
                                    sink.write(json.dumps(event, ensure_ascii=False) + '\n')
                                    if event.get('type') == 'float_tool':
                                        if event.get('status') == 'failed':
                                            phase['tool_errors'].append(event)
                                        phase['completed_tools'] += event.get('status') == 'completed'
                            break
                        if time.monotonic() - started > args.timeout:
                            acp('cancel', connection=connection)
                            raise TimeoutError('ACP acceptance phase exceeded its deadline.')
                        time.sleep(0.5)
                phase['result'] = future.result()
                phase['seconds'] = round(time.monotonic() - started, 3)
                phase['after'] = rpc('query_state')
                print(f'Phase {number} finished: {phase["completed_tools"]} completed, '
                      f'{len(phase["tool_errors"])} failed, {phase["seconds"]} s', flush=True)
        report['finished'] = True
    finally:
        (args.out / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2))
        if connection:
            try:
                acp('disconnect', connection=connection)
            except (RuntimeError, subprocess.TimeoutExpired):
                pass


if __name__ == '__main__':
    main()
