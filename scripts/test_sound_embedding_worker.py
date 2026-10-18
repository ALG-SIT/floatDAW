"""Fast preprocessing and protocol regression tests; no model download needed."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

try:
    import numpy as np
    import soundfile as sf
    import soxr  # noqa: F401
except ImportError:
    np = None
    sf = None

WORKER = Path(__file__).with_name("sound_embedding_worker.py")
SPEC = importlib.util.spec_from_file_location("sound_embedding_worker", WORKER)
worker = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(worker)


class WorkerPreprocessingTests(unittest.TestCase):
    @unittest.skipIf(np is None, "NumPy is not installed")
    def test_batch_invalid_model_outputs_preserve_error_code(self):
        outputs = [
            np.ones((1, worker.DIMENSIONS - 1), dtype=np.float32),
            np.full((1, worker.DIMENSIONS), np.nan, dtype=np.float32),
            np.full((1, worker.DIMENSIONS), np.inf, dtype=np.float32),
            np.zeros((1, worker.DIMENSIONS), dtype=np.float32),
        ]
        for output in outputs:
            with self.subTest(shape=output.shape, first=output.flat[0]):
                with patch.object(worker, "_audio", return_value=np.ones(1600)), patch.object(
                    worker, "_load_model"
                ) as load_model:
                    load_model.return_value = (unittest.mock.Mock(), worker.MODEL_ID, worker.DEFAULT_REVISION)
                    load_model.return_value[0].encode.return_value = output
                    with self.assertRaises(worker.WorkerError) as error:
                        worker.handle({"operation": "embed_audio_batch", "paths": ["loop.wav"]})
                self.assertEqual(error.exception.code, "invalid_model_output")

    @unittest.skipIf(np is None, "NumPy is not installed")
    def test_batch_unexpected_inference_failure_is_structured(self):
        with patch.object(worker, "_audio", return_value=np.ones(1600)), patch.object(
            worker, "_load_model"
        ) as load_model:
            load_model.return_value = (unittest.mock.Mock(), worker.MODEL_ID, worker.DEFAULT_REVISION)
            load_model.return_value[0].encode.side_effect = RuntimeError("device unavailable")
            with self.assertRaises(worker.WorkerError) as error:
                worker.handle({"operation": "embed_audio_batch", "paths": ["loop.wav"]})
        self.assertEqual(error.exception.code, "inference_failed")

    @unittest.skipIf(np is None or sf is None, "audio preprocessing dependencies are not installed")
    def test_audio_batch_loads_model_once_and_returns_one_vector_per_path(self):
        class FakeModel:
            def encode(self, payload, **kwargs):
                self.batch_size = kwargs["batch_size"]
                return np.tile(np.array([[1.0] + [0.0] * 767], dtype=np.float32), (len(payload), 1))

        with tempfile.TemporaryDirectory() as directory:
            paths = []
            for index in range(3):
                path = Path(directory) / f"loop-{index}.wav"
                tone = np.sin(2 * np.pi * (220 + index * 110) * np.arange(1600) / 16000).astype(np.float32)
                sf.write(path, tone, 16000, subtype="FLOAT")
                paths.append(str(path))
            model = FakeModel()
            with patch.object(worker, "_load_model", return_value=(model, worker.MODEL_ID, worker.DEFAULT_REVISION)) as load_model:
                response = worker.handle({"operation": "embed_audio_batch", "paths": paths})
            load_model.assert_called_once()
            self.assertEqual(len(response["embeddings"]), 3)
            self.assertEqual(model.batch_size, 2)
            self.assertTrue(all(item["vector"][0] == 1.0 for item in response["embeddings"]))

    @unittest.skipIf(np is None or sf is None, "audio preprocessing dependencies are not installed")
    def test_stereo_audio_is_downmixed_and_resampled_to_16khz(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "stereo.wav"
            t = np.arange(4800, dtype=np.float32) / 48000
            left = np.sin(2 * np.pi * 440 * t)
            right = np.sin(2 * np.pi * 880 * t)
            sf.write(path, np.column_stack((left, right)), 48000, subtype="FLOAT")
            result = worker._audio(str(path))
            self.assertEqual(result.dtype, np.float32)
            self.assertEqual(result.ndim, 1)
            self.assertEqual(len(result), 1600)
            self.assertTrue(np.isfinite(result).all())
            rms = float(np.sqrt(np.mean(np.square(result.astype(np.float64)))))
            self.assertAlmostEqual(rms, 0.1, places=3)
            self.assertLessEqual(float(np.max(np.abs(result))), 0.98)

    @unittest.skipIf(np is None or sf is None, "audio preprocessing dependencies are not installed")
    def test_phase_cancellation_falls_back_to_a_channel_and_quiet_audio_is_bounded(self):
        with tempfile.TemporaryDirectory() as directory:
            t = np.arange(16000, dtype=np.float32) / 16000
            tone = 1e-4 * np.sin(2 * np.pi * 440 * t)
            path = Path(directory) / "antiphase.wav"
            sf.write(path, np.column_stack((tone, -tone)), 16000, subtype="FLOAT")
            result = worker._audio(str(path))
            rms = float(np.sqrt(np.mean(np.square(result.astype(np.float64)))))
            self.assertGreater(rms, 0.001)
            self.assertLess(rms, 0.002)

            transient = np.zeros(16000, dtype=np.float32)
            transient[8000] = 1.0
            transient_path = Path(directory) / "transient.wav"
            sf.write(transient_path, transient, 16000, subtype="FLOAT")
            bounded = worker._audio(str(transient_path))
            self.assertAlmostEqual(float(np.max(np.abs(bounded))), 0.98, places=5)
            self.assertLess(float(np.sqrt(np.mean(np.square(bounded)))), 0.1)

            silent = Path(directory) / "silent.wav"
            sf.write(silent, np.zeros((16000, 2), dtype=np.float32), 16000)
            with self.assertRaises(worker.WorkerError) as error:
                worker._audio(str(silent))
            self.assertEqual(error.exception.code, "invalid_input")

    @unittest.skipIf(np is None or sf is None, "audio preprocessing dependencies are not installed")
    def test_empty_and_nonfinite_inputs_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            empty = Path(directory) / "empty.wav"
            sf.write(empty, np.zeros((0, 1), dtype=np.float32), 16000)
            with self.assertRaises(worker.WorkerError) as error:
                worker._audio(str(empty))
            self.assertEqual(error.exception.code, "invalid_input")

            invalid = Path(directory) / "nan.wav"
            sf.write(invalid, np.array([[np.nan], [0.0]], dtype=np.float32), 16000, subtype="FLOAT")
            with self.assertRaises(worker.WorkerError) as error:
                worker._audio(str(invalid))
            self.assertEqual(error.exception.code, "invalid_input")

    def test_protocol_reports_missing_dependencies_or_model_as_structured_error(self):
        environment = os.environ.copy()
        environment["HF_HUB_OFFLINE"] = "1"
        environment["FLOAT_EMBEDDINGGEMMA_MODEL"] = "definitely-not-a-cached-model-for-tests"
        result = subprocess.run(
            [sys.executable, str(WORKER)],
            input=json.dumps({"operation": "embed_text", "text": "soft piano"}) + "\n",
            text=True,
            capture_output=True,
            env=environment,
            check=False,
            timeout=10,
        )
        response = json.loads(result.stdout)
        self.assertFalse(response["ok"])
        self.assertIn(response["error"]["code"], {"not_available", "inference_failed"})
        self.assertIsInstance(response["error"]["message"], str)


if __name__ == "__main__":
    unittest.main()
