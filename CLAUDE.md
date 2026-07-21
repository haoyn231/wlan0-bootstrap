# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Scope

`wlan0-bootstrap` is a Rust/Tokio Wi-Fi bootstrap daemon specialized for the current RK3576 Buildroot device. It is not a general NetworkManager replacement.

The daemon manages one physical interface (`wlan0`). Provisioning prefers concurrent AP+STA operation (`wlan0_ap` for the temporary AP and `wlan0` for station mode), then falls back to a single-interface time-division flow if virtual-AP creation, `hostapd`, or concurrent station connection fails.

Keep these product boundaries:

- Start by scanning and trying known networks; enter Soft AP provisioning only when none succeeds.
- Do not introduce multi-interface, multi-backend, or generic network-manager abstractions.
- The Web UI is for provisioning and diagnostics, not a long-term management console.
- The process publishes state; separate consumers handle audio, displays, and LEDs.
- The root filesystem may be read-only. Persistent writable state belongs under `/persist`.

## Development Commands

Run from this directory.

```bash
# Format and verification
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test

# Apply formatting
cargo fmt

# Run one exact unit test
cargo test config::tests::explicit_web_bind_addr_is_used -- --exact
cargo test web_server::tests::inactive_response_is_conflict -- --exact

# Optional tools; install separately
cargo audit
cargo machete
```

There is no separate integration-test tree; tests are colocated in Rust modules.

Host builds and CLI smoke checks:

```bash
cargo build --release
cargo run -- --help
cargo run -- --version
cargo run -- --config /path/to/config.toml --info
```

Build the maintained RK3576/aarch64 musl target:

```bash
rustup target add aarch64-unknown-linux-musl
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release

# Equivalent wrapper
buildroot/build-release.sh
```

The output is `target/aarch64-unknown-linux-musl/release/wlan0-bootstrap`. `buildroot/build-release.sh` accepts `TARGET`, `CARGO`, and `RUSTFLAGS`; use a custom linker by overriding `RUSTFLAGS`.

Deploy after building, with exactly one authorized ADB device:

```bash
buildroot/deploy-adb.sh
START_AFTER=1 buildroot/deploy-adb.sh
REMOTE_BIN=/usr/bin/wlan0-bootstrap INSTALL_INIT=1 buildroot/deploy-adb.sh
```

The deployment defaults are:

- binary: `/root/wlan0-bootstrap`
- config: `/persist/wlan0-bootstrap/config.toml`
- local config template: `configs.toml`

For changes to network behavior, follow `docs/DEVICE_TEST_FLOW.md` and verify on real Buildroot hardware. Its regression command set is:

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
env PATH=/home/hao/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/bin:/bin \
  RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

Some older device-test and handover documents still refer to `/etc`, `/data`, ARMv7, or fallback configuration. Current Rust source, `configs.toml`, `README.md`, `AGENT.md`, and `buildroot/` are authoritative: production configuration is mandatory at `/persist/wlan0-bootstrap/config.toml` unless `--config` is supplied.

## Runtime Architecture

### Process orchestration

`src/main.rs` is the composition root:

1. Parse `-h`, `-v`, `-i`, and `--config`.
2. Load and validate mandatory TOML configuration.
3. Start the status snapshot/event publisher.
4. Load or create the persistent upload token.
5. Load known networks.
6. Run backend preflight and start the daemon-owned `wpa_supplicant`.
7. Start one process-lifetime Axum Web server.
8. Repeatedly scan, try known networks, provision when necessary, and monitor connected state.
9. On disconnect, return to scanning; on SIGINT/SIGTERM or Web-server failure, cleanly stop owned resources.

### Wi-Fi backend

`src/backend/` implements system-tool orchestration around `WpaCtrlBackend`:

- `lifecycle.rs`: preflight, ownership detection, child-process lifecycle, cleanup.
- `scan.rs`: wireless scanning and scan-cache parsing.
- `station.rs`: WPA setup, association, DHCP, and connected-state persistence.
- `ap.rs`: virtual AP interface, `hostapd`, `dnsmasq`, and interface addressing.
- `provisioning.rs`: concurrent AP+STA path and single-interface fallback.
- `wpa.rs`: `wpa_supplicant` control socket and owner handling.
- `dhcp.rs`: `udhcpc` execution and IPv4 parsing.
- `discovery.rs`: connected-state mDNS publication.

The target system must provide `wpa_supplicant`, `hostapd`, `dnsmasq`, `ip`, `iw`, and `udhcpc`. The daemon requires root/system-level network and process-control access.

Do not replace ownership-aware cleanup with broad destructive process cleanup. By default an existing `wpa_supplicant` owner causes `InterfaceBusy`; `ownership.force_takeover=true` is sensitive and must not become the production default.

### Web provisioning

`src/web_server.rs` starts an Axum listener once on `[web].bind_addr`, normally `0.0.0.0:80`. Static assets from `ui/` are compiled into the binary through `rust-embed`; there is no separate frontend build.

Process-lifetime routes:

- `GET /api/status`
- `GET /api/backend_kind`
- `GET /api/qr`
- static UI and captive-portal redirects

Provisioning-session operations:

- `GET /api/scan` returns cached results.
- `POST /api/scan` refreshes the STA scan only when the active provisioning mode permits it.
- `POST /api/connect` starts an asynchronous connection attempt.

The provisioning controller uses a generation counter, an active-session flag, and a single-operation guard to reject stale completions and competing requests. Session-only operations return HTTP `409` when provisioning is inactive or busy. Connection acceptance is not success; clients poll `/api/status` for the result.

### State and persistence

`src/status.rs` is the shared source of truth for UI and external consumers:

- snapshot: `/run/wlan0-bootstrap/status.json`
- newline-delimited JSON event socket: `/run/wlan0-bootstrap/events.sock`

State changes must write the snapshot before broadcasting an event so consumers can recover after missed events. Preserve this ordering when modifying status code.

`src/networks.rs` ranks visible known networks using priority, last successful connection, and current signal. Persistent files include:

- `/persist/wlan0-bootstrap/networks.toml`
- `/persist/wlan0-bootstrap/access.json`
- `/persist/wlan0-bootstrap/access.txt`
- `/persist/wlan0-bootstrap/upload-token`

Known-network credentials are currently stored as the submitted passphrase or a historical 64-character raw PSK. Do not silently change that format or add PSK derivation/encryption without an explicit compatibility and migration design.

`src/config.rs` owns manual CLI parsing, TOML deserialization, defaults, path derivation, and hard validation. Major sections are `[interface]`, `[paths]`, `[ap]`, `[web]`, `[provisioning]`, `[timeouts]`, `[commands]`, `[ownership]`, `[platform]`, `[discovery]`, and `[[services]]`. The process-lifetime Web bind must be a wildcard address with a nonzero port.

mDNS is auxiliary: connection success must not depend on it. IP service URLs are the primary access path; `.local` URLs are secondary.

USB access assumes one configfs composite gadget providing ADB, ACM, and RNDIS together. Do not start `g_ether` or a second competing gadget setup.

## Code Conventions

All Rust changes must follow `docs/RUST_CODE_STYLE.md`; commits must follow `docs/GIT_COMMIT_CONVENTION.md`. The detailed project decisions in `AGENT.md` also apply.

When generating or reviewing Rust, specifically check for:

- unnecessary `clone`
- unjustified `Arc<Mutex<_>>`
- `unwrap`, `expect`, or `panic!` in production paths
- blocking work in async code or holding locks across `.await`
- APIs taking owned `String`/`Vec` when borrowing is sufficient
- hidden heap allocation on embedded-sensitive paths
- errors propagated without useful context
- `unsafe` without a nearby `SAFETY` explanation
- Java/Python-style `Service`, `Manager`, `Factory`, or `Singleton` architecture

Source comments should be in Chinese and explain reasons and boundaries rather than restating code. Comments are especially important around state transitions, fallback/reconnect behavior, system-tool calls, process ownership, persistence/security tradeoffs, and async coordination.

Make network-flow changes in small increments and prioritize behavior that can be verified on the real device.
