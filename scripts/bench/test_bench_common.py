"""Small, deterministic contracts for benchmark accounting."""
import unittest
from unittest.mock import patch
from types import SimpleNamespace
from bench_common import median_cells, counter_delta
from engine_bench import Runtime


class AccountingTests(unittest.TestCase):
    def test_medians_keep_bad_runs(self):
        rows = [dict(buffer=256, children=8, host_p99_ns=x, sandbox_underruns=u)
                for x, u in [(10, 0), (20, 10), (900, 100)]]
        cell = median_cells(rows)[0]
        self.assertEqual(cell['host_p99_ns'], 20)
        self.assertEqual(cell['sandbox_underruns'], 10)
        self.assertEqual(cell['runs'], 3)

    def test_engine_rejects_wrong_sample_rate(self):
        runtime = Runtime.__new__(Runtime)
        runtime.args = SimpleNamespace(sample_rate=48000, tracks=8)
        runtime.pid = 123
        snap = dict(metrics=dict(engine=dict(callback_median_ns=10, callback_p99_ns=20,
                                             callback_worst_ns=30, xrun_count=0),
                                 backend=dict(actual_buffer_size=256, actual_sample_rate=44100)),
                    transport=dict(position_sample=0, playing=True), sandbox_underruns=0, plugin_health=[])
        runtime.snapshot = lambda: snap
        with patch('engine_bench.sample_window', return_value=dict(user_cores=0, sys_cores=0)):
            with self.assertRaisesRegex(RuntimeError, 'sample rate mismatch'):
                runtime.window('playing', 1, 256)

    def test_stalled_transport_is_not_ok(self):
        runtime = Runtime.__new__(Runtime)
        runtime.args = SimpleNamespace(sample_rate=48000, tracks=8)
        runtime.pid = 123
        snap = dict(metrics=dict(engine=dict(callback_median_ns=10, callback_p99_ns=20,
                                             callback_worst_ns=30, xrun_count=0),
                                 backend=dict(actual_buffer_size=256, actual_sample_rate=48000)),
                    transport=dict(position_sample=0, playing=True), sandbox_underruns=0, plugin_health=[])
        runtime.snapshot = lambda: snap
        with patch('engine_bench.sample_window', return_value=dict(user_cores=0, sys_cores=0)):
            self.assertEqual(runtime.window('playing', 1, 256)['status'], 'stalled')

    def test_counter_reset_is_not_a_negative_success(self):
        with self.assertRaises(ValueError):
            counter_delta(10, 2)


if __name__ == '__main__':
    unittest.main()
