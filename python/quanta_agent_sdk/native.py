"""ctypes binding for the offline Rust `quanta-ffi` C-ABI cdylib.

Clearly separate from the pure-Python `quanta_reference` implementation.
Loading a native `.so` executes in-process host code: this module is NOT a
sandbox or isolation boundary.
"""
from __future__ import annotations

import ctypes
import json
import os
from pathlib import Path
from typing import Any, Optional, Sequence

EXPECTED_ABI_VERSION = 1

STATUS_OK = 0
STATUS_NULL_OR_INVALID_PTR = 1
STATUS_BUFFER_TOO_SMALL = 2
STATUS_INVALID_INPUT = 3
STATUS_INTERNAL_PANIC = 4

MAX_INPUT_BYTES = 64 * 1024
MAX_OUTPUT_BYTES = 256 * 1024
DEFAULT_INITIAL_BUF_BYTES = 4096

_STATUS_NAMES = {
    STATUS_OK: "ok",
    STATUS_NULL_OR_INVALID_PTR: "null or invalid pointer",
    STATUS_BUFFER_TOO_SMALL: "buffer too small",
    STATUS_INVALID_INPUT: "invalid input",
    STATUS_INTERNAL_PANIC: "internal panic",
}

_REPO_ROOT = Path(__file__).resolve().parent.parent.parent


class QuantaFfiError(Exception):
    """Error returned by the native `quanta-ffi` shared library."""

    def __init__(self, code: int, message: str | None = None) -> None:
        self.code = code
        detail = message if message is not None else _STATUS_NAMES.get(code, "unknown error")
        super().__init__(f"quanta-ffi error {code}: {detail}")


def find_default_library() -> Path:
    """Locate `libquanta_ffi.so` using an override, a packaged copy or a development build."""
    explicit = os.environ.get("QUANTA_FFI_LIB")
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise FileNotFoundError(f"QUANTA_FFI_LIB does not exist: {path}")
        return path

    bundled = Path(__file__).resolve().with_name("libquanta_ffi.so")
    if bundled.is_file():
        return bundled

    candidates: list[Path] = []
    cargo_target = os.environ.get("CARGO_TARGET_DIR")
    if cargo_target:
        candidates.append(Path(cargo_target) / "release" / "libquanta_ffi.so")
    candidates.append(Path.home() / ".cache" / "quanta-target" / "release" / "libquanta_ffi.so")
    candidates.append(_REPO_ROOT / "target" / "release" / "libquanta_ffi.so")

    for candidate in candidates:
        if candidate.is_file():
            return candidate
    searched = ", ".join(str(c) for c in candidates)
    raise FileNotFoundError(f"libquanta_ffi.so not found (searched: {searched})")


class QuantaCore:
    """Safe caller-owned-buffer wrapper around `libquanta_ffi.so`."""

    def __init__(
        self,
        lib_path: Optional[str | os.PathLike[str]] = None,
        initial_buffer_size: int = DEFAULT_INITIAL_BUF_BYTES,
    ) -> None:
        if type(initial_buffer_size) is not int or not (
            1 <= initial_buffer_size <= MAX_OUTPUT_BYTES
        ):
            raise ValueError(
                f"initial_buffer_size must be an integer in 1..={MAX_OUTPUT_BYTES}"
            )
        resolved = Path(lib_path) if lib_path is not None else find_default_library()
        if not resolved.is_file():
            raise FileNotFoundError(f"quanta-ffi library not found: {resolved}")

        self.library_path = resolved
        self._initial_buffer_size = initial_buffer_size
        self._lib = ctypes.CDLL(str(resolved))
        self._configure_signatures()

        version = int(self._lib.quanta_abi_version())
        if version != EXPECTED_ABI_VERSION:
            raise QuantaFfiError(
                STATUS_INVALID_INPUT,
                f"unsupported ABI version {version} (expected {EXPECTED_ABI_VERSION})",
            )
        self._abi_version = version

    def _configure_signatures(self) -> None:
        self._lib.quanta_abi_version.argtypes = []
        self._lib.quanta_abi_version.restype = ctypes.c_uint32

        buf_argtypes = [
            ctypes.c_void_p,
            ctypes.c_size_t,
            ctypes.c_void_p,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t),
        ]
        for fn_name in (
            "quanta_parse_tool_call_json",
            "quanta_execute_mock_json",
            "quanta_validate_recovery_json",
        ):
            fn = getattr(self._lib, fn_name)
            fn.argtypes = buf_argtypes
            fn.restype = ctypes.c_int32

    @property
    def abi_version(self) -> int:
        return self._abi_version

    def _call_json(self, fn_name: str, payload: bytes) -> dict[str, Any]:
        if type(payload) is not bytes:
            raise TypeError("payload must be bytes")
        if len(payload) > MAX_INPUT_BYTES:
            raise QuantaFfiError(
                STATUS_INVALID_INPUT,
                f"input length {len(payload)} exceeds MAX_INPUT_BYTES ({MAX_INPUT_BYTES})",
            )

        fn = getattr(self._lib, fn_name)
        in_len = len(payload)
        in_buf = ctypes.create_string_buffer(payload, in_len) if in_len > 0 else None
        in_ptr = ctypes.cast(in_buf, ctypes.c_void_p) if in_buf is not None else ctypes.c_void_p(0)

        cap = self._initial_buffer_size
        out_buf = ctypes.create_string_buffer(cap)
        out_len = ctypes.c_size_t(0)
        rc = int(fn(in_ptr, in_len, ctypes.cast(out_buf, ctypes.c_void_p), cap, ctypes.byref(out_len)))

        if rc == STATUS_BUFFER_TOO_SMALL:
            required = int(out_len.value)
            if required == 0 or required > MAX_OUTPUT_BYTES:
                raise QuantaFfiError(
                    STATUS_BUFFER_TOO_SMALL,
                    f"required output size {required} exceeds cap ({MAX_OUTPUT_BYTES})",
                )
            out_buf = ctypes.create_string_buffer(required)
            out_len = ctypes.c_size_t(0)
            rc = int(
                fn(
                    in_ptr,
                    in_len,
                    ctypes.cast(out_buf, ctypes.c_void_p),
                    required,
                    ctypes.byref(out_len),
                )
            )

        if rc != STATUS_OK:
            raise QuantaFfiError(rc)

        written = int(out_len.value)
        if written > len(out_buf):
            raise QuantaFfiError(STATUS_INTERNAL_PANIC, "native function reported length past buffer")
        raw_out = out_buf.raw[:written]
        try:
            decoded = json.loads(raw_out.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise QuantaFfiError(STATUS_INTERNAL_PANIC, f"invalid JSON from native library: {exc}") from exc
        if not isinstance(decoded, dict):
            raise QuantaFfiError(STATUS_INTERNAL_PANIC, "expected JSON object from native library")
        return decoded

    def parse_tool_call(self, raw: bytes) -> dict[str, Any]:
        """Parse and canonicalize a wire tool-call document via Rust `quanta-core`."""
        return self._call_json("quanta_parse_tool_call_json", raw)

    def execute_mock(
        self,
        input_text: str,
        max_steps: int,
        script: Sequence[dict[str, Any]],
        enabled_tools: Sequence[str] = (),
    ) -> dict[str, Any]:
        """Execute a scripted mock run via Rust `quanta_core::execute_with_tools`."""
        request = {
            "input": input_text,
            "max_steps": max_steps,
            "enabled_tools": list(enabled_tools),
            "script": list(script),
        }
        payload = json.dumps(request, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        return self._call_json("quanta_execute_mock_json", payload)

    def validate_recovery(self, records: Sequence[dict[str, Any]]) -> dict[str, Any]:
        """Validate a sequence of recovery records via Rust `quanta_core::recovery::validate`."""
        payload = json.dumps(list(records), separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        return self._call_json("quanta_validate_recovery_json", payload)
