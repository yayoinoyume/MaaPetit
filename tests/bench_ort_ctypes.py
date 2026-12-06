"""Standalone Windows stress and accuracy gate for agent/ort_ctypes.py.

Verifies that MaaFramework's bundled maafw/onnxruntime_maa.dll runs fish_det.onnx
and coastal_seg.onnx on CPU with:
1. Numerical equivalence against cv2.dnn (box pixels, class probabilities, segmentation logits),
2. Wall-clock and process CPU-time speedup,
3. Bounded resident and private memory growth across repeated inferences (leak gate),
4. Safe automatic fallback to cv2.dnn when the DLL is absent.

Usage on Windows (from repo root or portable release directory):
    python tests/bench_ort_ctypes.py --iters 5000
    python tests/bench_ort_ctypes.py --iters 500 --frame docs/images/fishing-coastal.png
"""
from __future__ import annotations

import argparse
import ctypes
from ctypes import c_size_t, c_uint32, c_void_p
import gc
import os
from pathlib import Path
import sys
import time
from unittest.mock import patch

import cv2
import numpy as np

ROOT = Path(__file__).resolve().parents[1]
AGENT_DIR = ROOT / "agent"
if str(AGENT_DIR) not in sys.path:
    sys.path.insert(0, str(AGENT_DIR))

import coastal_ai as ai_mod  # noqa: E402
from ort_ctypes import find_onnxruntime_dll, load_ort_session  # noqa: E402


def _memory_usage_mib() -> tuple[float, float]:
    """Return (working set, private bytes) in MiB for Windows; Linux private is 0."""
    if os.name == "nt":
        class _PROCESS_MEMORY_COUNTERS(ctypes.Structure):
            _fields_ = [
                ("cb", c_uint32),
                ("PageFaultCount", c_uint32),
                ("PeakWorkingSetSize", c_size_t),
                ("WorkingSetSize", c_size_t),
                ("QuotaPeakPagedPoolUsage", c_size_t),
                ("QuotaPagedPoolUsage", c_size_t),
                ("QuotaPeakNonPagedPoolUsage", c_size_t),
                ("QuotaNonPagedPoolUsage", c_size_t),
                ("PagefileUsage", c_size_t),
                ("PeakPagefileUsage", c_size_t),
            ]

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.GetCurrentProcess.argtypes = []
        kernel32.GetCurrentProcess.restype = c_void_p

        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        psapi.GetProcessMemoryInfo.argtypes = [c_void_p, c_void_p, c_uint32]
        psapi.GetProcessMemoryInfo.restype = ctypes.c_int

        counters = _PROCESS_MEMORY_COUNTERS()
        counters.cb = ctypes.sizeof(counters)
        handle = kernel32.GetCurrentProcess()
        if psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
            return (
                counters.WorkingSetSize / (1024.0 * 1024.0),
                counters.PagefileUsage / (1024.0 * 1024.0),
            )
        return (0.0, 0.0)

    status_path = Path("/proc/self/status")
    if status_path.is_file():
        for line in status_path.read_text(encoding="utf-8", errors="ignore").splitlines():
            if line.startswith("VmRSS:"):
                parts = line.split()
                if len(parts) >= 2:
                    return (int(parts[1]) / 1024.0, 0.0)
    return (0.0, 0.0)


def _bench_net(net, blob: np.ndarray, iters: int) -> tuple[float, float, np.ndarray]:
    out = None
    t0 = time.perf_counter()
    c0 = time.process_time()
    for _ in range(iters):
        net.setInput(blob)
        out = net.forward()
    wall_ms = (time.perf_counter() - t0) * 1000.0 / iters
    cpu_ms = (time.process_time() - c0) * 1000.0 / iters
    if out is None:
        raise RuntimeError("forward() returned no output")
    return wall_ms, cpu_ms, out


def _equivalence_failure(label: str, out_ort: np.ndarray, out_cv: np.ndarray) -> str | None:
    if out_ort.shape != out_cv.shape:
        return "shape %s vs %s" % (out_ort.shape, out_cv.shape)
    diff = np.abs(out_ort.astype(np.float64) - out_cv.astype(np.float64))
    if label.startswith("fish"):
        # ORT and cv2 use different convolution kernels, so raw box coordinates can
        # differ by a few millipixels. Gate the decision-relevant channels instead of
        # applying one blanket 1e-3 threshold to pixel-space coordinates.
        if diff.ndim == 3:
            box_diff = float(diff[:, :4, :].max())
            class_diff = float(diff[:, 4:, :].max())
        else:
            box_diff = float(diff[:, :4].max())
            class_diff = float(diff[:, 4:].max())
        if box_diff > 0.01 or class_diff > 1e-4:
            return "box_max=%.2e px class_max=%.2e (limits 1.00e-02 / 1.00e-04)" % (
                box_diff,
                class_diff,
            )
        return None
    max_diff = float(diff.max())
    if max_diff > 1e-3:
        return "max_abs_diff=%.2e (limit 1.00e-03)" % max_diff
    return None


def _make_fish_blob(frame: np.ndarray) -> np.ndarray:
    det = ai_mod.FishDetectorAI(model_path=ai_mod.FISH_MODEL_PATH.with_name("__missing__.onnx"))
    canvas, _, _, _ = det._letterbox(frame)
    return cv2.dnn.blobFromImage(
        canvas, 1.0 / 255.0, (det.input_w, det.input_h), swapRB=True, crop=False
    )


def _make_seg_blob(frame: np.ndarray) -> np.ndarray:
    small = cv2.resize(
        frame, (ai_mod._SEG_INPUT_W, ai_mod._SEG_INPUT_H), interpolation=cv2.INTER_AREA
    )
    return cv2.dnn.blobFromImage(
        small, 1.0 / 255.0, (ai_mod._SEG_INPUT_W, ai_mod._SEG_INPUT_H), swapRB=True, crop=False
    )


def _load_frame(path: Path) -> np.ndarray | None:
    frame = cv2.imdecode(np.fromfile(str(path), dtype=np.uint8), cv2.IMREAD_COLOR)
    if frame is None:
        return None
    if frame.shape[:2] != (720, 1280):
        frame = cv2.resize(frame, (1280, 720), interpolation=cv2.INTER_AREA)
    return frame


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify ort_ctypes CPU speed, accuracy, and memory stability."
    )
    parser.add_argument("--dll", type=Path, default=None, help="Explicit path to onnxruntime_maa.dll")
    parser.add_argument("--iters", type=int, default=500, help="Stress iterations per model (use 5000 for release gate)")
    parser.add_argument("--warmup", type=int, default=10, help="Warmup iterations before timing and memory baseline")
    parser.add_argument("--cv2-iters", type=int, default=20, help="Baseline cv2.dnn timing iterations")
    parser.add_argument("--max-rss-delta-mib", type=float, default=32.0, help="Fail if working set or private bytes grow above this MiB")
    parser.add_argument("--frame", type=Path, default=None, help="Optional real 1280x720 screenshot (default: deterministic synthetic noise)")
    args = parser.parse_args()

    dll_path = args.dll if args.dll is not None else find_onnxruntime_dll()
    if dll_path is None or not dll_path.is_file():
        print("ERROR: onnxruntime_maa.dll not found. Pass --dll <path> or run from a prepared runtime.")
        return 2

    print("DLL: %s" % dll_path)
    if load_ort_session(b"invalid", dll_path=dll_path.with_name("__missing__.dll")) is not None:
        print("FAIL: missing DLL did not return None")
        return 1
    if load_ort_session(b"not-a-valid-onnx-model", dll_path=dll_path) is not None:
        print("FAIL: invalid model bytes did not return None")
        return 1

    with patch.object(ai_mod, "load_ort_session", return_value=None):
        fallback_net = ai_mod._load_onnx_net(ai_mod.COASTAL_SEG_MODEL_PATH)
        if fallback_net is None or getattr(fallback_net, "backend_name", "cv2_dnn") != "cv2_dnn":
            print("FAIL: coastal_ai did not fall back to cv2.dnn when ORT is unavailable")
            return 1
    print("Fallback check (missing DLL / invalid bytes / cv2.dnn fallback): PASS")

    if args.frame is not None:
        frame = _load_frame(args.frame)
        if frame is None:
            print("ERROR: cannot read frame %s" % args.frame)
            return 2
        print("Frame: %s" % args.frame)
    else:
        rng = np.random.default_rng(42)
        frame = rng.integers(0, 256, (720, 1280, 3), dtype=np.uint8)
        print("Frame: deterministic synthetic noise (seed 42)")

    models = [
        ("fish_det.onnx", ai_mod.FISH_MODEL_PATH, _make_fish_blob(frame)),
        ("coastal_seg.onnx", ai_mod.COASTAL_SEG_MODEL_PATH, _make_seg_blob(frame)),
    ]

    tested = 0
    warmup_n = max(1, args.warmup)
    iters_n = max(1, args.iters)
    cv2_iters_n = max(1, args.cv2_iters)

    for label, model_path, blob in models:
        if not model_path.is_file():
            print("SKIP: %s missing" % model_path)
            continue
        tested += 1
        ort_net = load_ort_session(model_path.read_bytes(), dll_path=dll_path)
        if ort_net is None:
            print("ERROR: failed to create OrtSessionNet for %s" % label)
            return 1

        with patch.object(ai_mod, "load_ort_session", return_value=None):
            cv_net = ai_mod._load_onnx_net(model_path)
        if cv_net is None:
            ort_net.close()
            print("ERROR: failed to load cv2.dnn baseline for %s" % label)
            return 1

        try:
            out_ort = None
            for _ in range(warmup_n):
                ort_net.setInput(blob)
                out_ort = ort_net.forward()
            out_cv = None
            for _ in range(min(3, warmup_n)):
                cv_net.setInput(blob)
                out_cv = cv_net.forward()
            if out_ort is None or out_cv is None:
                print("FAIL [%s]: no output during warmup" % label)
                return 1

            reason = _equivalence_failure(label, out_ort, out_cv)
            total_max = float(np.max(np.abs(out_ort - out_cv)))
            if reason is not None:
                print("FAIL [%s]: %s total_max=%.2e" % (label, reason, total_max))
                return 1

            cv_wall, cv_cpu, _ = _bench_net(cv_net, blob, cv2_iters_n)

            gc.collect()
            rss_start, private_start = _memory_usage_mib()
            ort_wall, ort_cpu, _ = _bench_net(ort_net, blob, iters_n)
            gc.collect()
            rss_end, private_end = _memory_usage_mib()
            rss_delta = rss_end - rss_start
            private_delta = private_end - private_start

            if rss_delta > args.max_rss_delta_mib or private_delta > args.max_rss_delta_mib:
                print(
                    "FAIL [%s]: memory grew by working set %+.1f MiB / private %+.1f MiB > limit %.1f MiB"
                    % (label, rss_delta, private_delta, args.max_rss_delta_mib)
                )
                return 1

            print(
                "PASS [%s] shape=%s total_max=%.2e | "
                "cv2=%.2fms (cpu %.2fms) -> ort=%.2fms (cpu %.2fms, %.2fx) | "
                "WorkingSet %.1f -> %.1f MiB (delta %+.1f) Private %.1f -> %.1f MiB (delta %+.1f) over %d iters"
                % (
                    label,
                    out_ort.shape,
                    total_max,
                    cv_wall,
                    cv_cpu,
                    ort_wall,
                    ort_cpu,
                    cv_wall / max(ort_wall, 1e-6),
                    rss_start,
                    rss_end,
                    rss_delta,
                    private_start,
                    private_end,
                    private_delta,
                    iters_n,
                )
            )
        finally:
            ort_net.close()

    if tested == 0:
        print("ERROR: no ONNX models found to verify")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
