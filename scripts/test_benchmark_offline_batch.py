"""Reject missing/invalid measurement output; these are parser fixtures, not measurements."""
import unittest
from benchmark_offline_batch import extract_record


class MeasurementParserTests(unittest.TestCase):
    def test_zero_executed_tests_are_not_measurements(self):
        with self.assertRaises(ValueError):
            extract_record("running 0 tests\ntest result: ok. 0 passed\n")

    def test_multiple_records_are_rejected(self):
        with self.assertRaises(ValueError):
            extract_record('OFFLINE_BENCH {}\nOFFLINE_BENCH {}\n')

    def test_nonpositive_time_is_rejected(self):
        with self.assertRaises(ValueError):
            extract_record('OFFLINE_BENCH {"seconds":0,"peak_active_items":1,"workers":2}')

    def test_capacity_is_not_substituted_for_actual_concurrency(self):
        with self.assertRaises(ValueError):
            extract_record('OFFLINE_BENCH {"seconds":1,"peak_active_items":3,"workers":2}')


if __name__ == "__main__":
    unittest.main()
