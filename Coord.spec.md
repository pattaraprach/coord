# Coord

Control-plane daemon, SQLite intake store, and Owner/Staff boards for autonomous agent coordination.

## trust levels

- external-agent (outside): worker CLI, MCP callers, and Paseo timeline frames
- owner-http (outside): Owner Board and Staff Board HTTP/SSE requests over Tailscale or localhost
- intake-store: SQLite transactional state in coord.sqlite
- runtime-control: Paseo WebSocket RPCs and coordinator pointer cutover

## invariants

- RequestSecurityMiddleware: Every Owner Board HTTP request passes check_request_security inside security_middleware.
  protects: check_request_security in src/http_server.rs
  chokepoint: security_middleware in src/http_server.rs
  from: anywhere
  because: A route bypassing host-allowlist, Tailscale identity, and Origin checks exposes state mutations.
  crossing: owner-http -> intake-store
  refuted: call check_request_security outside security_middleware -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- StaffRequestSecurityMiddleware: Every Staff Board HTTP request passes check_request_security inside security_middleware.
  protects: check_request_security in src/staff_server.rs
  chokepoint: security_middleware in src/staff_server.rs
  from: anywhere
  because: A staff route bypassing host-allowlist and Tailscale/localhost checks exposes internal staff snapshots.
  crossing: owner-http -> intake-store
  refuted: call check_request_security outside security_middleware in staff_server.rs -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- BusBearerGate: Owner-only Bus API principal checks stay confined to bus_api.rs route handlers.
  protects: owner_only in src/bus_api.rs
  chokepoint: src/bus_api.rs
  from: anywhere
  because: Re-exporting or bypassing bus_api.rs principal checks allows unauthenticated merge-train or owner-hold mutations.
  crossing: external-agent -> intake-store
  refuted: expose owner_only outside src/bus_api.rs -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none
