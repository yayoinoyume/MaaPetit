"""Offline tests for the zero-dependency ONNX Runtime ctypes backend."""
from __future__ import annotations

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

try:
    from tests._support import ensure_runtime_stubs
except ImportError:
    from _support import ensure_runtime_stubs

ensure_runtime_stubs()
import coastal_ai as ai_mod  # noqa: E402
import ort_ctypes as ort_mod  # noqa: E402


class TestOrtCtypesBackend(unittest.TestCase):
    @staticmethod
    def _find_test_ort_lib() -> Path | None:
        dll = ort_mod.find_onnxruntime_dll()
        if dll is not None and dll.is_file():
            return dll
        return None

    def test_find_onnxruntime_dll_prefers_maafw_binary_path_env(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dll_name = "onnxruntime_maa.dll" if os.name == "nt" else "libonnxruntime.so"
            dll = Path(tmp) / dll_name
            dll.write_bytes(b"placeholder")
            with patch.dict(os.environ, {"MAAFW_BINARY_PATH": tmp}):
                self.assertEqual(ort_mod.find_onnxruntime_dll(), dll)

    def test_load_onnx_net_falls_back_to_cv2_dnn_when_ort_unavailable(self) -> None:
        if not hasattr(ai_mod.cv2, "dnn") or not ai_mod.COASTAL_SEG_MODEL_PATH.is_file():
            self.skipTest("requires OpenCV dnn and bundled coastal_seg.onnx")
        with patch.object(ai_mod, "load_ort_session", return_value=None):
            seg = ai_mod.CoastalSegmenterAI()
            try:
                self.assertTrue(seg.ready)
                self.assertEqual(seg.backend, "cv2_dnn")
            finally:
                seg.close()

    def test_load_onnx_net_falls_back_when_no_dll_candidate_exists(self) -> None:
        if not hasattr(ai_mod.cv2, "dnn") or not ai_mod.COASTAL_SEG_MODEL_PATH.is_file():
            self.skipTest("requires OpenCV dnn and bundled coastal_seg.onnx")
        with patch.object(ort_mod, "_dll_candidates", return_value=[]):
            net = ai_mod._load_onnx_net(ai_mod.COASTAL_SEG_MODEL_PATH)
        self.assertIsNotNone(net)
        self.assertEqual(getattr(net, "backend_name", "cv2_dnn"), "cv2_dnn")

    def test_load_ort_session_returns_none_on_missing_dll_or_invalid_bytes(self) -> None:
        self.assertIsNone(ort_mod.load_ort_session(b"abc", dll_path=Path("__missing__.dll")))
        dll = self._find_test_ort_lib()
        if dll is None:
            self.skipTest("no native ONNX Runtime library present in test environment")
        ort_mod._WARNED_DLLS.clear()
        with self.assertLogs(ort_mod.__name__, level="WARNING"):
            self.assertIsNone(ort_mod.load_ort_session(b"not-a-valid-onnx-model", dll_path=dll))

    def test_ort_ctypes_matches_cv2_dnn_on_bundled_models(self) -> None:
        if not hasattr(ai_mod.cv2, "dnn"):
            self.skipTest("requires OpenCV dnn")
        dll = self._find_test_ort_lib()
        if dll is None:
            self.skipTest("no native ONNX Runtime library present in test environment")

        cases = [
            ("fish", ai_mod.FISH_MODEL_PATH, np.zeros((1, 3, 384, 640), dtype=np.float32)),
            ("seg", ai_mod.COASTAL_SEG_MODEL_PATH, np.zeros((1, 3, 192, 320), dtype=np.float32)),
        ]
        for label, model_path, blob in cases:
            if not model_path.is_file():
                continue
            ort_net = ort_mod.load_ort_session(model_path.read_bytes(), dll_path=dll)
            self.assertIsNotNone(ort_net)
            if ort_net is None:
                self.fail("ORT session unexpectedly missing")
            try:
                ort_net.setInput(blob)
                out_ort = ort_net.forward()

                with patch.object(ai_mod, "load_ort_session", return_value=None):
                    cv_net = ai_mod._load_onnx_net(model_path)
                self.assertIsNotNone(cv_net)
                if cv_net is None:
                    self.fail("cv2.dnn baseline unexpectedly missing")
                cv_net.setInput(blob)
                out_cv = cv_net.forward()

                self.assertEqual(out_ort.shape, out_cv.shape)
                diff = np.abs(out_ort - out_cv)
                if label == "fish":
                    # Box coordinates are input pixels; class channels are probabilities.
                    # Different conv kernels leave a few millipixels of box drift, so gate
                    # the decision-relevant channels rather than a blanket 1e-3 over pixels.
                    if diff.ndim == 3:
                        box_diff = diff[:, :4, :].max()
                        class_diff = diff[:, 4:, :].max()
                    else:
                        box_diff = diff[:, :4].max()
                        class_diff = diff[:, 4:].max()
                    self.assertLessEqual(float(box_diff), 0.01)
                    self.assertLessEqual(float(class_diff), 1e-4)
                else:
                    self.assertLessEqual(float(diff.max()), 1e-3)
            finally:
                ort_net.close()
                ort_net.close()

    def test_close_releases_runtime_reference(self) -> None:
        dll = self._find_test_ort_lib()
        if dll is None or not ai_mod.COASTAL_SEG_MODEL_PATH.is_file():
            self.skipTest("no native ONNX Runtime library present in test environment")
        net = ort_mod.load_ort_session(ai_mod.COASTAL_SEG_MODEL_PATH.read_bytes(), dll_path=dll)
        self.assertIsNotNone(net)
        if net is None:
            self.fail("ORT session unexpectedly missing")
        key = str(dll.resolve())
        runtime = ort_mod._CACHED_RUNTIMES.get(key)
        self.assertIsNotNone(runtime)
        if runtime is None:
            self.fail("cached runtime unexpectedly missing")
        refs_before = runtime.refs
        net.close()
        self.assertEqual(runtime.refs, refs_before - 1)
        if refs_before == 1:
            self.assertNotIn(key, ort_mod._CACHED_RUNTIMES)


if __name__ == "__main__":
    unittest.main()
