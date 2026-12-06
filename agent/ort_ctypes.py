"""Zero-dependency ctypes binding for MaaFramework's bundled `onnxruntime_maa.dll`.

Calls ONNX Runtime's ABI-stable C API (`OrtGetApiBase`, API v17) directly so
`FishDetectorAI` and `CoastalSegmenterAI` can run on ONNX Runtime CPU with zero
extra Python packages and zero increase to the Windows release archive size.

Falls back cleanly (returning `None`) whenever the native library is absent or
initialization fails so callers can keep `cv2.dnn` as a safe fallback.
"""
from __future__ import annotations

import ctypes
from ctypes import POINTER, c_char_p, c_int, c_int64, c_size_t, c_uint32, c_void_p
from dataclasses import dataclass
import importlib.util
import logging
import os
from pathlib import Path
import threading

import numpy as np

from daily.runtime import ROOT


_ORT_API_VERSION = 17
_ORT_LOGGING_LEVEL_ERROR = 3
_ORT_SEQUENTIAL = 0
_ORT_ENABLE_ALL = 99
_ORT_ARENA_ALLOCATOR = 1
_ORT_MEM_TYPE_DEFAULT = 0
_ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT = 1

# Exact 0-based function pointer slot indices in `struct OrtApi` (ORT API v17).
# The C API table is append-only, so these slots stay fixed for every 1.x runtime
# that supports OrtApi v17; they were checked against the 1.19.2 header.
_SLOT_GET_ERROR_MESSAGE = 2
_SLOT_CREATE_ENV = 3
_SLOT_CREATE_SESSION_FROM_ARRAY = 8
_SLOT_RUN = 9
_SLOT_CREATE_SESSION_OPTIONS = 10
_SLOT_SET_SESSION_EXECUTION_MODE = 13
_SLOT_SET_SESSION_GRAPH_OPT_LEVEL = 23
_SLOT_SET_INTRA_OP_NUM_THREADS = 24
_SLOT_SET_INTER_OP_NUM_THREADS = 25
_SLOT_SESSION_GET_INPUT_COUNT = 30
_SLOT_SESSION_GET_OUTPUT_COUNT = 31
_SLOT_SESSION_GET_INPUT_NAME = 36
_SLOT_SESSION_GET_OUTPUT_NAME = 37
_SLOT_CREATE_TENSOR_WITH_DATA = 49
_SLOT_GET_TENSOR_MUTABLE_DATA = 51
_SLOT_GET_TENSOR_ELEMENT_TYPE = 60
_SLOT_GET_DIMENSIONS_COUNT = 61
_SLOT_GET_DIMENSIONS = 62
_SLOT_GET_TENSOR_TYPE_AND_SHAPE = 65
_SLOT_CREATE_CPU_MEMORY_INFO = 69
_SLOT_ALLOCATOR_FREE = 76
_SLOT_GET_ALLOCATOR_DEFAULT = 78
_SLOT_RELEASE_ENV = 92
_SLOT_RELEASE_STATUS = 93
_SLOT_RELEASE_MEMORY_INFO = 94
_SLOT_RELEASE_SESSION = 95
_SLOT_RELEASE_VALUE = 96
_SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO = 99
_SLOT_RELEASE_SESSION_OPTIONS = 100
_SLOT_ADD_SESSION_CONFIG_ENTRY = 130

_FUNCTYPE = ctypes.WINFUNCTYPE if os.name == "nt" else ctypes.CFUNCTYPE
_LOGGER = logging.getLogger(__name__)


class _OrtApiBase(ctypes.Structure):
    _fields_ = [
        ("GetApi", _FUNCTYPE(POINTER(c_void_p), c_uint32)),
        ("GetVersionString", _FUNCTYPE(c_char_p)),
    ]


class _OrtApi:
    """Typed callable table bound to a loaded `OrtApi*` struct."""

    def __init__(self, lib: ctypes.CDLL, api_table: POINTER(c_void_p)) -> None:
        self._lib = lib  # Keep DLL loaded for the lifetime of this API table.
        self._table = api_table

        def fn(slot: int, restype, *argtypes):
            addr = api_table[slot]
            if not addr:
                raise RuntimeError(f"OrtApi slot {slot} is NULL")
            return _FUNCTYPE(restype, *argtypes)(addr)

        self.GetErrorMessage = fn(_SLOT_GET_ERROR_MESSAGE, c_char_p, c_void_p)
        self.CreateEnv = fn(_SLOT_CREATE_ENV, c_void_p, c_int, c_char_p, POINTER(c_void_p))
        self.CreateSessionFromArray = fn(
            _SLOT_CREATE_SESSION_FROM_ARRAY,
            c_void_p,
            c_void_p,
            c_void_p,
            c_size_t,
            c_void_p,
            POINTER(c_void_p),
        )
        self.Run = fn(
            _SLOT_RUN,
            c_void_p,
            c_void_p,
            c_void_p,
            POINTER(c_char_p),
            POINTER(c_void_p),
            c_size_t,
            POINTER(c_char_p),
            c_size_t,
            POINTER(c_void_p),
        )
        self.CreateSessionOptions = fn(_SLOT_CREATE_SESSION_OPTIONS, c_void_p, POINTER(c_void_p))
        self.SetSessionExecutionMode = fn(_SLOT_SET_SESSION_EXECUTION_MODE, c_void_p, c_void_p, c_int)
        self.SetSessionGraphOptimizationLevel = fn(
            _SLOT_SET_SESSION_GRAPH_OPT_LEVEL, c_void_p, c_void_p, c_int
        )
        self.SetIntraOpNumThreads = fn(_SLOT_SET_INTRA_OP_NUM_THREADS, c_void_p, c_void_p, c_int)
        self.SetInterOpNumThreads = fn(_SLOT_SET_INTER_OP_NUM_THREADS, c_void_p, c_void_p, c_int)
        self.SessionGetInputCount = fn(
            _SLOT_SESSION_GET_INPUT_COUNT, c_void_p, c_void_p, POINTER(c_size_t)
        )
        self.SessionGetOutputCount = fn(
            _SLOT_SESSION_GET_OUTPUT_COUNT, c_void_p, c_void_p, POINTER(c_size_t)
        )
        self.SessionGetInputName = fn(
            _SLOT_SESSION_GET_INPUT_NAME,
            c_void_p,
            c_void_p,
            c_size_t,
            c_void_p,
            POINTER(c_void_p),
        )
        self.SessionGetOutputName = fn(
            _SLOT_SESSION_GET_OUTPUT_NAME,
            c_void_p,
            c_void_p,
            c_size_t,
            c_void_p,
            POINTER(c_void_p),
        )
        self.CreateTensorWithDataAsOrtValue = fn(
            _SLOT_CREATE_TENSOR_WITH_DATA,
            c_void_p,
            c_void_p,
            c_void_p,
            c_size_t,
            POINTER(c_int64),
            c_size_t,
            c_int,
            POINTER(c_void_p),
        )
        self.GetTensorMutableData = fn(
            _SLOT_GET_TENSOR_MUTABLE_DATA, c_void_p, c_void_p, POINTER(c_void_p)
        )
        self.GetTensorElementType = fn(
            _SLOT_GET_TENSOR_ELEMENT_TYPE, c_void_p, c_void_p, POINTER(c_int)
        )
        self.GetDimensionsCount = fn(
            _SLOT_GET_DIMENSIONS_COUNT, c_void_p, c_void_p, POINTER(c_size_t)
        )
        self.GetDimensions = fn(
            _SLOT_GET_DIMENSIONS, c_void_p, c_void_p, POINTER(c_int64), c_size_t
        )
        self.GetTensorTypeAndShape = fn(
            _SLOT_GET_TENSOR_TYPE_AND_SHAPE, c_void_p, c_void_p, POINTER(c_void_p)
        )
        self.CreateCpuMemoryInfo = fn(
            _SLOT_CREATE_CPU_MEMORY_INFO, c_void_p, c_int, c_int, POINTER(c_void_p)
        )
        self.AllocatorFree = fn(_SLOT_ALLOCATOR_FREE, c_void_p, c_void_p, c_void_p)
        self.GetAllocatorWithDefaultOptions = fn(
            _SLOT_GET_ALLOCATOR_DEFAULT, c_void_p, POINTER(c_void_p)
        )
        self.ReleaseEnv = fn(_SLOT_RELEASE_ENV, None, c_void_p)
        self.ReleaseStatus = fn(_SLOT_RELEASE_STATUS, None, c_void_p)
        self.ReleaseMemoryInfo = fn(_SLOT_RELEASE_MEMORY_INFO, None, c_void_p)
        self.ReleaseSession = fn(_SLOT_RELEASE_SESSION, None, c_void_p)
        self.ReleaseValue = fn(_SLOT_RELEASE_VALUE, None, c_void_p)
        self.ReleaseTensorTypeAndShapeInfo = fn(
            _SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO, None, c_void_p
        )
        self.ReleaseSessionOptions = fn(_SLOT_RELEASE_SESSION_OPTIONS, None, c_void_p)
        self.AddSessionConfigEntry = fn(
            _SLOT_ADD_SESSION_CONFIG_ENTRY, c_void_p, c_void_p, c_char_p, c_char_p
        )

    def check(self, status: int | None) -> None:
        if not status:
            return
        try:
            raw_msg = self.GetErrorMessage(status)
            msg = raw_msg.decode("utf-8", errors="replace") if raw_msg else "ORT error"
        finally:
            self.ReleaseStatus(status)
        raise RuntimeError(msg)


@dataclass
class _OrtRuntime:
    key: str
    api: _OrtApi
    env: c_void_p | None
    version: str
    # Keeping the DLL-directory handle alive keeps dependent native DLLs resolvable.
    dll_dir_handle: object | None
    refs: int = 0


_RUNTIME_LOCK = threading.Lock()
_CACHED_RUNTIMES: dict[str, _OrtRuntime] = {}
_WARNED_DLLS: set[str] = set()


def _dll_candidates() -> list[Path]:
    names = (
        ("onnxruntime_maa.dll",)
        if os.name == "nt"
        else ("libonnxruntime.so", "libonnxruntime.so.1")
    )
    directories: list[Path] = []
    env_dir = os.environ.get("MAAFW_BINARY_PATH")
    if env_dir:
        directories.append(Path(env_dir))
    directories.append(ROOT / "maafw")

    try:
        spec = importlib.util.find_spec("maa")
    except (ImportError, ValueError):
        spec = None
    if spec is not None and spec.origin:
        directories.append(Path(spec.origin).resolve().parent / "bin")

    candidates: list[Path] = []
    for directory in directories:
        for name in names:
            path = directory / name
            if path not in candidates:
                candidates.append(path)
    return candidates


def find_onnxruntime_dll() -> Path | None:
    """Locate the bundled ONNX Runtime shared library without importing maa."""
    for path in _dll_candidates():
        if path.is_file():
            return path
    return None


def _create_runtime(key: str, dll_path: Path) -> _OrtRuntime:
    dll_dir_handle = None
    if os.name == "nt" and hasattr(os, "add_dll_directory"):
        dll_dir_handle = os.add_dll_directory(str(dll_path.resolve().parent))
    try:
        loader = ctypes.WinDLL if os.name == "nt" else ctypes.CDLL
        lib = loader(str(dll_path.resolve()))
        get_api_base = lib.OrtGetApiBase
        get_api_base.restype = POINTER(_OrtApiBase)
        get_api_base.argtypes = []
        base_ptr = get_api_base()
        if not base_ptr:
            raise RuntimeError("OrtGetApiBase returned NULL")

        api_table = base_ptr.contents.GetApi(_ORT_API_VERSION)
        if not api_table:
            raise RuntimeError("OrtApi v%d not supported by %s" % (_ORT_API_VERSION, dll_path.name))

        version_raw = base_ptr.contents.GetVersionString()
        version = version_raw.decode("utf-8", errors="replace") if version_raw else "unknown"
        api = _OrtApi(lib, api_table)
        env = c_void_p()
        api.check(api.CreateEnv(_ORT_LOGGING_LEVEL_ERROR, b"MaaPetit", ctypes.byref(env)))
        if not env.value:
            raise RuntimeError("CreateEnv returned NULL")
        _LOGGER.debug("Loaded ONNX Runtime %s from %s", version, dll_path)
        return _OrtRuntime(
            key=key,
            api=api,
            env=env,
            version=version,
            dll_dir_handle=dll_dir_handle,
        )
    except Exception:
        if dll_dir_handle is not None:
            dll_dir_handle.close()
        raise


def _acquire_runtime(dll_path: Path) -> _OrtRuntime:
    key = str(dll_path.resolve())
    with _RUNTIME_LOCK:
        runtime = _CACHED_RUNTIMES.get(key)
        if runtime is None:
            runtime = _create_runtime(key, dll_path)
            _CACHED_RUNTIMES[key] = runtime
        runtime.refs += 1
        return runtime


def _release_runtime(runtime: _OrtRuntime) -> None:
    with _RUNTIME_LOCK:
        runtime.refs -= 1
        if runtime.refs > 0:
            return
        _CACHED_RUNTIMES.pop(runtime.key, None)
        env = runtime.env
        runtime.env = None
        handle = runtime.dll_dir_handle
        runtime.dll_dir_handle = None
        if env is not None and env.value:
            runtime.api.ReleaseEnv(env)
        if handle is not None:
            handle.close()


class OrtSessionNet:
    """Thread-safe, `cv2.dnn.Net`-compatible CPU session backed by `onnxruntime_maa.dll`."""

    backend_name = "ort_ctypes"

    def __init__(self, model_bytes: bytes, dll_path: Path) -> None:
        if not model_bytes:
            raise ValueError("model_bytes must be non-empty")

        runtime = _acquire_runtime(dll_path)
        api = runtime.api
        self._runtime: _OrtRuntime | None = runtime
        self._api = api
        self._lock = threading.Lock()
        self._session: c_void_p | None = None
        self._mem_info: c_void_p | None = None
        self._pending_blob: np.ndarray | None = None
        self._closed = False

        session = c_void_p()
        opts = c_void_p()
        try:
            api.check(api.CreateSessionOptions(ctypes.byref(opts)))
            try:
                api.check(api.SetIntraOpNumThreads(opts, 0))
                api.check(api.SetInterOpNumThreads(opts, 1))
                api.check(api.SetSessionExecutionMode(opts, _ORT_SEQUENTIAL))
                api.check(api.SetSessionGraphOptimizationLevel(opts, _ORT_ENABLE_ALL))
                api.check(api.AddSessionConfigEntry(opts, b"session.intra_op.allow_spinning", b"0"))
                api.check(api.AddSessionConfigEntry(opts, b"session.inter_op.allow_spinning", b"0"))

                buf = ctypes.create_string_buffer(model_bytes, len(model_bytes))
                api.check(
                    api.CreateSessionFromArray(
                        runtime.env,
                        ctypes.cast(buf, c_void_p),
                        c_size_t(len(model_bytes)),
                        opts,
                        ctypes.byref(session),
                    )
                )
            finally:
                if opts.value:
                    api.ReleaseSessionOptions(opts)

            self._session = session
            mem_info = c_void_p()
            api.check(
                api.CreateCpuMemoryInfo(
                    _ORT_ARENA_ALLOCATOR,
                    _ORT_MEM_TYPE_DEFAULT,
                    ctypes.byref(mem_info),
                )
            )
            self._mem_info = mem_info

            in_count = c_size_t()
            out_count = c_size_t()
            api.check(api.SessionGetInputCount(session, ctypes.byref(in_count)))
            api.check(api.SessionGetOutputCount(session, ctypes.byref(out_count)))
            if in_count.value < 1 or out_count.value < 1:
                raise RuntimeError("ONNX model must have at least 1 input and 1 output")

            allocator = c_void_p()
            api.check(api.GetAllocatorWithDefaultOptions(ctypes.byref(allocator)))

            self._input_name = self._read_io_name(api.SessionGetInputName, allocator, 0)
            self._output_name = self._read_io_name(api.SessionGetOutputName, allocator, 0)
            self._input_names_arr = (c_char_p * 1)(self._input_name)
            self._output_names_arr = (c_char_p * 1)(self._output_name)
        except Exception:
            self.close()
            raise

    def _read_io_name(self, getter, allocator: c_void_p, index: int) -> bytes:
        raw_ptr = c_void_p()
        self._api.check(getter(self._session, c_size_t(index), allocator, ctypes.byref(raw_ptr)))
        try:
            if not raw_ptr.value:
                raise RuntimeError(f"ORT returned NULL tensor name at index {index}")
            return bytes(ctypes.string_at(raw_ptr.value))
        finally:
            if raw_ptr.value:
                self._api.check(self._api.AllocatorFree(allocator, raw_ptr))

    def setInput(self, blob: np.ndarray) -> None:
        contiguous = np.ascontiguousarray(blob, dtype=np.float32)
        with self._lock:
            if self._closed:
                raise RuntimeError("OrtSessionNet is closed")
            self._pending_blob = contiguous

    def forward(self) -> np.ndarray:
        with self._lock:
            if self._closed or self._session is None or not self._session.value:
                raise RuntimeError("OrtSessionNet is closed")
            blob = self._pending_blob
            if blob is None:
                raise RuntimeError("setInput() must be called before forward()")

            api = self._api
            shape_arr = (c_int64 * blob.ndim)(*blob.shape)
            in_val = c_void_p()
            out_arr = (c_void_p * 1)(c_void_p())
            type_info = c_void_p()

            try:
                api.check(
                    api.CreateTensorWithDataAsOrtValue(
                        self._mem_info,
                        c_void_p(blob.ctypes.data),
                        c_size_t(blob.nbytes),
                        shape_arr,
                        c_size_t(blob.ndim),
                        _ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                        ctypes.byref(in_val),
                    )
                )
                in_arr = (c_void_p * 1)(in_val)
                api.check(
                    api.Run(
                        self._session,
                        None,
                        self._input_names_arr,
                        in_arr,
                        c_size_t(1),
                        self._output_names_arr,
                        c_size_t(1),
                        out_arr,
                    )
                )
                out_ptr = out_arr[0]
                if not out_ptr:
                    raise RuntimeError("ORT Run returned NULL output tensor")

                api.check(api.GetTensorTypeAndShape(c_void_p(out_ptr), ctypes.byref(type_info)))
                elem_type = c_int()
                api.check(api.GetTensorElementType(type_info, ctypes.byref(elem_type)))
                if elem_type.value != _ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT:
                    raise RuntimeError(f"Unsupported ORT output tensor dtype: {elem_type.value}")

                dim_count = c_size_t()
                api.check(api.GetDimensionsCount(type_info, ctypes.byref(dim_count)))
                dims = (c_int64 * dim_count.value)()
                api.check(api.GetDimensions(type_info, dims, dim_count))
                out_shape = tuple(int(dims[i]) for i in range(dim_count.value))

                total_elems = 1
                for d in out_shape:
                    total_elems *= d
                if total_elems == 0:
                    return np.empty(out_shape, dtype=np.float32)

                data_ptr = c_void_p()
                api.check(api.GetTensorMutableData(c_void_p(out_ptr), ctypes.byref(data_ptr)))
                if not data_ptr.value:
                    raise RuntimeError("ORT returned NULL output data pointer")

                buf_type = ctypes.c_float * total_elems
                raw_view = np.ctypeslib.as_array(buf_type.from_address(data_ptr.value))
                return np.array(raw_view, dtype=np.float32, copy=True).reshape(out_shape)
            finally:
                if type_info.value:
                    api.ReleaseTensorTypeAndShapeInfo(type_info)
                if out_arr[0]:
                    api.ReleaseValue(c_void_p(out_arr[0]))
                if in_val.value:
                    api.ReleaseValue(in_val)

    def close(self) -> None:
        lock = getattr(self, "_lock", None)
        if lock is None:
            return
        with lock:
            if self._closed:
                return
            self._closed = True
            self._pending_blob = None
            api = getattr(self, "_api", None)
            runtime = getattr(self, "_runtime", None)
            self._runtime = None
            session = self._session
            self._session = None
            mem_info = self._mem_info
            self._mem_info = None
            if api is not None:
                if session is not None and session.value:
                    api.ReleaseSession(session)
                if mem_info is not None and mem_info.value:
                    api.ReleaseMemoryInfo(mem_info)
        if runtime is not None:
            _release_runtime(runtime)

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:
            pass


def load_ort_session(
    model_bytes: bytes,
    *,
    dll_path: Path | None = None,
) -> OrtSessionNet | None:
    """Create an OrtSessionNet from raw ONNX bytes, or return None to trigger fallback."""
    targets = [dll_path] if dll_path is not None else _dll_candidates()
    for target in targets:
        if target is None or not target.is_file():
            continue
        try:
            return OrtSessionNet(model_bytes, target)
        except Exception as exc:
            key = str(target)
            with _RUNTIME_LOCK:
                first_warn = key not in _WARNED_DLLS
                if first_warn:
                    _WARNED_DLLS.add(key)
            if first_warn:
                _LOGGER.warning(
                    "Cannot use ONNX Runtime at %s; falling back to cv2.dnn: %s",
                    target,
                    exc,
                )
    return None
