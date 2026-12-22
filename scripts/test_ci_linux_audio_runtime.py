"""Linux audio acceptance process matching does not need a sound server."""
import signal
import unittest
from pathlib import Path
from unittest.mock import patch

import verify_linux_audio as audio


class RuntimeProcessTests(unittest.TestCase):
    def test_project_and_exact_runtime_name_are_required_before_signalling(self):
        project = Path('/tmp/one project')
        for name, argument, expected in [
            ('float-desktop', project, True), ('float-headless', project, True),
            ('float-headless', '/tmp/another', False), ('floatctl', project, False),
            ('float-headless-helper', project, False),
        ]:
            with self.subTest(name=name, argument=argument):
                cmd = f'/opt/{name}\0--project\0{argument}\0'.encode()
                with patch.object(Path, 'read_bytes', return_value=cmd), patch.object(audio.os, 'kill') as kill, \
                        patch.object(audio, '_wait_pid_exit', return_value=True):
                    audio._terminate_pid(123, project)
                    if expected:
                        kill.assert_called_once_with(123, signal.SIGTERM)
                    else:
                        kill.assert_not_called()
