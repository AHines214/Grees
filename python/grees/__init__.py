"""Python SDK wrapping the offline Rust `grees-ffi` C-ABI library via `ctypes`.

Separate from the pure-Python `grees_reference` implementation. See
`docs/PYO3-NOTES.md` for future PyO3 + Maturin packaging requirements.
"""
from .native import (
    DEFAULT_INITIAL_BUF_BYTES,
    EXPECTED_ABI_VERSION,
    MAX_INPUT_BYTES,
    MAX_OUTPUT_BYTES,
    STATUS_BUFFER_TOO_SMALL,
    STATUS_INTERNAL_PANIC,
    STATUS_INVALID_INPUT,
    STATUS_NULL_OR_INVALID_PTR,
    STATUS_OK,
    GreesCore,
    GreesFfiError,
    find_default_library,
)

__all__ = [
    "GreesCore",
    "GreesFfiError",
    "DEFAULT_INITIAL_BUF_BYTES",
    "EXPECTED_ABI_VERSION",
    "MAX_INPUT_BYTES",
    "MAX_OUTPUT_BYTES",
    "STATUS_BUFFER_TOO_SMALL",
    "STATUS_INTERNAL_PANIC",
    "STATUS_INVALID_INPUT",
    "STATUS_NULL_OR_INVALID_PTR",
    "STATUS_OK",
    "find_default_library",
]
