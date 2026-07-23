# CLAUDE.md

This file provides repository guidance for `wlan0-bootstrap`.

## Product boundary

`wlan0-bootstrap` is a resident service-access and lightweight Wi-Fi control daemon for the RK3576 Buildroot product. It is not a general NetworkManager replacement.

- It manages one physical Wi-Fi interface, normally `wlan0`.
- The verified concurrent path is `wlan0_ap + wlan0`; provisioning may explicitly fall back to time division.
- Ethernet and USB addresses are observed only. Do not configure their DHCP, routes, or link state here.
- Web/status/access discovery must remain available when Wi-Fi interfaces, drivers, tools, or ownership are unavailable.
- AP/STA/provisioning mutations go through the single network actor.
- Unauthenticated Web APIs must not expose operational AP/STA toggles; use the local control socket and CLI.
- The process publishes state. Audio, displays, and LEDs remain separate consumers.

The current architecture is documented in [README.md](README.md), this file, and the maintained
documents indexed by [docs/README.md](docs/README.md). Historical implementation blueprints are not
kept as parallel sources of truth.

## Development commands

Run from this directory:

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
```

Maintained target build:

```bash
env PATH=/home/hao/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/bin:/bin \
  RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

Equivalent wrapper:

```bash
buildroot/build-release.sh
```

Deploy with exactly one authorized ADB device:

```bash
buildroot/deploy-adb.sh
START_AFTER=1 buildroot/deploy-adb.sh
REMOTE_BIN=/usr/bin/wlan0-bootstrap INSTALL_INIT=1 buildroot/deploy-adb.sh
```

Follow [docs/DEVICE_TEST_FLOW.md](docs/DEVICE_TEST_FLOW.md) for device network changes.

## Runtime architecture

`src/main.rs` composes the daemon in this order:

1. Parse CLI and load mandatory TOML configuration.
2. Load/create desired state, known networks, and upload token.
3. Start schema-v2 status snapshot and event socket.
4. Start the process-lifetime Web server, access observer, and control socket.
5. Ask the network actor to initialize the Wi-Fi backend asynchronously.
6. Keep Web/access/control alive when backend preflight fails.

Important modules:

- `src/network.rs`: single command actor, desired state, AP/STA/provisioning policy, STA leases.
- `src/access.rs`: `getifaddrs` observation, interface classification, health checks, candidates, preferred URL, mDNS lifecycle.
- `src/control.rs`: versioned NDJSON Unix socket and CLI client.
- `src/status.rs`: schema-v2 state and event publication.
- `src/backend/`: ownership-aware `wpa_supplicant`, `hostapd`, `dnsmasq`, `iw`, `ip`, and `udhcpc` orchestration.
- `src/web_server.rs`: process-lifetime v2 API and embedded UI.

Do not reintroduce a main Wi-Fi loop or Web-owned provisioning state. Long network operations may be serialized by the actor; state queries read the status snapshot.

## State and persistence

Runtime:

```text
/run/wlan0-bootstrap/status.json
/run/wlan0-bootstrap/events.sock
/run/wlan0-bootstrap/control.sock
```

Persistent:

```text
/userdata/wlan0-bootstrap/config.toml
/userdata/wlan0-bootstrap/networks.toml
/userdata/wlan0-bootstrap/desired-state.json
/userdata/wlan0-bootstrap/access.json
/userdata/wlan0-bootstrap/access.txt
/userdata/wlan0-bootstrap/upload-token
```

rootfs 只安装只读默认模板：

```text
/usr/share/wlan0-bootstrap/defaults/config.toml
```

启动脚本必须确认 `/userdata` 已挂载，并且只在运行时配置不存在时复制模板。
不要通过 rootfs overlay 直接向 `/userdata` 预置文件。

`status.json` and events use schema version 2 with independent `network`, `provisioning`, and `access` dimensions. A network error must not clear access candidates.

`access.json`, `access.txt`, and `wlan0-bootstrap -i` are continuously updated snapshots, not historical STA-success records.

Known-network credential compatibility remains unchanged: values may be submitted passphrases or historical 64-character raw PSKs. Do not silently migrate this format.

## Web and control APIs

Web routes:

- `GET /api/v2/overview`
- `GET /api/v2/access`
- `GET /api/v2/network`
- `GET|POST /api/v2/network/scan`
- `POST /api/v2/network/connect`
- `GET /api/v2/qr`

The embedded UI has “Service access” as the default tab and “Network management” as the second tab.

`control.sock` is schema-v2 NDJSON, mode `0660`, with the group from `[control].group`. CLI commands include network status, business/provisioning AP control, persistent or temporary STA control, and STA lease acquire/renew/release.

## Access and health semantics

- Local IP candidates are verified independently with configured TCP or HTTP checks.
- HTTP checks use the configured method, path, accepted status range, interval, and timeout.
- mDNS and ADB are client-dependent candidates. Do not claim end-to-end client verification.
- ADB URLs are generated only when `adb_forward_port` is configured.
- Preferred selection first honors the current request Host when it matches a healthy candidate, then configured interface priority, other healthy IP candidates, and mDNS.
- mDNS follows eligible LAN-address changes, not STA enum transitions.

## Code conventions

All Rust changes must follow [docs/RUST_CODE_STYLE.md](docs/RUST_CODE_STYLE.md). In particular check:

- unnecessary clones;
- unjustified `Arc<Mutex<_>>`;
- production `unwrap`, `expect`, or `panic!`;
- blocking work in async code or locks held across `.await`;
- APIs taking owned collections when borrowing is sufficient;
- errors without context;
- `unsafe` without a nearby Chinese `SAFETY` explanation.

Source comments should be Chinese and explain state transitions, fallback boundaries, process ownership, persistence, system-tool calls, and async coordination.
