# Provider Protocol (Phase 7, version 1)

Status: experimental `version: 1` model-independent HTTP/JSON contract for `quanta_core::provider` (Rust) and `quanta_reference.provider` (Python).

This protocol separates the Quanta execution loop from specific model vendors. It defines a strict, bounded JSON request/response envelope and a pluggable `HttpTransport` boundary. It does **not** perform tool execution, sandbox model outputs, or make live vendor API calls in automated tests.

## Bounds and configuration

| Constant | Value | Meaning |
| --- | --- | --- |
| `PROVIDER_PROTOCOL_VERSION` | `1` | Exact envelope version required on requests and responses. |
| `MAX_TIMEOUT_MS` | `60_000` | Maximum per-request timeout in milliseconds (`1..=60_000`). |
| `MAX_BODY_BYTES` | `65_536` (64 KiB) | Maximum encoded request and raw response byte length (`1..=65_536`). |
| `MAX_HISTORY_EVENTS` | `256` | Maximum number of history events sent in a request (`0..=256`). |
| `MAX_TEXT_BYTES` | `16_384` (16 KiB) | Maximum UTF-8 byte length for response `value` text. |

`ProviderConfig` validates all fields before any request is sent:
- `endpoint_url`: must start with `http://` or `https://`, contain no whitespace or control characters, and contain no embedded `user:pass@` authority credentials.
- `model_name`: 1–128 ASCII characters matching `[a-zA-Z0-9._:/-]`.
- `timeout_ms`: integer in `1..=MAX_TIMEOUT_MS` (booleans rejected in Python).
- `max_request_bytes` / `max_response_bytes`: integers in `1..=MAX_BODY_BYTES` (booleans rejected in Python).
- `max_history_events`: integer in `0..=MAX_HISTORY_EVENTS` (booleans rejected in Python).
- `api_key_env`: optional environment variable **name** matching `[A-Z_][A-Z0-9_]{0,63}`; inline secret values are never stored in config.

## Request format

Encoded as canonical `version: 1` JSON (`Content-Type: application/json`):

```json
{
  "version": 1,
  "model": "model-name",
  "input": "task text",
  "history": [
    {"kind": "Started", "step": 0, "value": "task text"},
    {"kind": "Continued", "step": 1, "value": "reasoning"},
    {"kind": "ToolResult", "step": 2, "tool": {"name": "add", "ok": true, "value": 42}},
    {"kind": "ToolResult", "step": 3, "tool": {"name": "add", "ok": false, "error": "overflow"}}
  ]
}
```

- Non-tool events (`Started`, `Continued`, `Completed`, `Failed`, `LimitReached`) encode as `{"kind": "<Variant>", "step": <int>, "value": "<str>"}`.
- `ToolResult` encodes either `{"ok": true, "value": <scalar>}` or `{"ok": false, "error": "unknown_tool|invalid_arguments|overflow|invalid_result"}`.
- Exceeding `max_history_events` or `max_request_bytes` fails closed with `RequestTooLarge` / `request_too_large` before contacting the transport.

## Response format

Responses must be valid UTF-8 JSON within `max_response_bytes`, contain HTTP status `200`, have exact keys (no duplicate or extra fields), disallow trailing bytes, and match `version: 1`:

- **Continue**: `{"version": 1, "action": "continue", "value": "<text <= 16 KiB UTF-8>"}` -> `Continue(value)`.
- **Finish**: `{"version": 1, "action": "finish", "value": "<text <= 16 KiB UTF-8>"}` -> `Finish(value)`.
- **Tool call**: `{"version": 1, "action": "call", "call": {"version": 1, "name": "<tool>", "arguments": { ... }}}` -> validated against the strict `wire` tool-call rules (exact keys, valid ASCII names, `<= 32` scalar args, no floats, exponents, `NaN`/`Infinity`, `null`, arrays, or nested objects; note Rust `serde_json` parses `-0` as `i64(0)` matching `wire.rs`, whereas Python `wire._integer` rejects `-0`). Decoding a call never enables or authorizes the tool.
- **Provider error**: `{"version": 1, "action": "error", "code": "rate_limited|unavailable|invalid_request"}` -> maps to a safe fixed-code `Failed` event in `HttpModel`. Unknown error codes are rejected as invalid responses.

## Credential hygiene

- `api_key_env` holds only the **name** of an environment variable (never a secret literal).
- `HttpModel` looks up the environment variable at call time, does not cache or log it, and injects `Authorization: Bearer <token>` only for that call. A missing or empty configured variable fails closed with `MissingCredential` / `missing_credential`.
- Embedded `user:pass@` URL credentials are rejected during config validation.
- Errors (`ProviderError` and `ModelError` / `Err(String)` returned from `HttpModel`) are strictly content-free (Python `code` uses snake_case such as `invalid_config`, `missing_credential`, `unsupported_scheme`, `request_too_large`, `response_too_large`, `timeout`, `transport_error`, `http_status_<code>`, `invalid_response`; Rust `Display` uses spaced equivalents such as `"missing credential"` and `"http status 429"`). They never echo API keys, headers, URLs with sensitive parameters, or raw response bodies.

## `HttpTransport` pluggability

Both implementations expose a minimal `HttpTransport` interface (`post_json(url, headers, body, timeout_ms, max_response_bytes) -> (status, body)`) so callers control networking, TLS, retries, and vendor translation:

- **Rust (`quanta_core::provider::LoopbackHttpTransport`)**: pure `std::net::TcpStream` HTTP/1.1 client restricted to `http://127.0.0.1:<port>/...` and `http://localhost:<port>/...` (connects directly to `127.0.0.1:<port>` with no DNS lookup). Rejects `https://` (`UnsupportedScheme`) and non-loopback hosts (`InvalidConfig`), sets read/write timeouts, sends `Connection: close` and `Content-Type: application/json`, bounds response reads to `max_response_bytes`, and rejects `Transfer-Encoding: chunked`. This keeps `quanta-core` free of TLS and async runtime dependencies. Live HTTPS providers must supply an external `HttpTransport` implementation (for example, wrapping a reviewed TLS HTTP client outside `quanta-core`), and external Rust `HttpTransport` impls must attach `Content-Type: application/json` themselves (`HttpModel` supplies `Accept` and optional `Authorization`).
- **Python (`quanta_reference.provider.UrllibHttpTransport`)**: stdlib HTTP/HTTPS client with bounded reads (`max_response_bytes + 1`), explicit socket timeout, rejection of non-`http`/`https` schemes, `ProxyHandler({})` (environment proxies disabled), and all redirects disabled (`_NoRedirectHandler`).

Note: `HttpModel` treats the configured provider endpoint and external `HttpTransport` as trusted host-configured components. Response parsing defends the loop against malformed JSON and oversized bodies, not against compromised model intent; tool execution still requires explicit registries and isolation (e.g., `SandboxedToolDispatcher`).

## Testing separation

Per `AGENTS.md`:
- Automated unit and integration tests use **only** in-memory fake `HttpTransport` implementations and ephemeral loopback servers (`127.0.0.1:0`).
- Live external API calls require explicit credentials supplied by an operator via environment variables and are **never** run in automated tests or CI.
- Mock/loopback tests validate protocol framing and failure boundaries only; they make **no** latency, throughput, reliability, or cost claims about live model APIs.
