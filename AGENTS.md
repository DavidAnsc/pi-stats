# Project

Pi stats is a lightweight, read-only terminal dashboard running locally on the Mac. It connects to the Raspberry Pi through the system SSH client to monitor the personal VPN, D2L MCP, Onshape MCP and Minecraft server.

# Development rules

- Only make requested changes. Do not perform unrelated cleanup or remove extra imports.
- Prefer the lightest implementation and avoid unnecessary dependencies.
- Use two-space indentation; Rust formatting is configured in rustfmt.toml.
- Inspect existing colour choices before changing the UI. Reuse the terminal palette and existing styles in src/main.rs.
- Keep the interface simple, keyboard-driven and focused on live graphs, status, logs and service information.
- Initialize no replacement repository. Commit working features incrementally as development proceeds.
- Do not use raw LaTeX math rendering in CLI output or explanations; use plain text or code blocks.

# Architecture

- src/main.rs: Rust application, CLI options, SSH connection/retry worker, bounded telemetry channel, history, Ratatui/Crossterm UI and unit tests.
- src/collector.py: collector embedded in the Rust executable and streamed over SSH to the Pi's existing Python 3 and psutil installation. It runs in memory and emits newline-delimited JSON.
- README.md: setup, keyboard controls, connectivity requirements and metric limitations.
- Cargo.lock: keep committed for reproducible application builds.

The four tracked systemd units are tailscaled.service, d2l-mcp.service, onshape-mcp.service and minecraft.service. Separate D2L guest units and the Onshape Tailscale daemon are not included in the service rows.

# Remote access and scope

- Hosts (tried in order), user and key come from ~/.config/pi-stats.json, which stays outside the repository. This repository is public: never commit real addresses, tailnet names, usernames or player names.
- An explicit --host disables fallback. Away-from-home access requires the local computer to be connected to the Pi's tailnet and permitted to reach SSH.
- Preserve SSH host verification and never read, copy, print or commit private keys or credentials.
- Monitoring must remain read-only. Do not restart services, change their configuration, install remote dependencies or write collector files to the Pi unless the user explicitly requests it.
- Avoid printing sensitive journal contents during verification.
- LAN connectivity has been verified. Tailscale connectivity timed out during initial development; do not claim remote access is verified without testing it.

# Build and verification

Use the rustup-managed toolchain on this Mac; the Homebrew Rust installation encountered an LLVM library mismatch.

```sh
~/.cargo/bin/cargo fmt --check
~/.cargo/bin/cargo test
~/.cargo/bin/cargo build --release
```

For changes affecting collection or connectivity, verify a live read-only sample when the Pi is available:

```sh
./target/release/pi-stats --once
```

For UI changes, check the supported minimum of 76 columns by 28 rows and a larger terminal. Preserve terminal restoration on exit and the small-terminal message. Add meaningful tests for changed behaviour; documentation-only edits need no test run.

# Metric semantics

- Sample every two seconds; retain up to 120 history samples and 2,000 journal entries.
- Service CPU uses 100% for one core; service memory sums worker RSS and can include shared pages.
- Service status represents systemd state, not end-to-end API health.
- Journal activity is not a request count. Errors use journal priority 0–3, and the first activity point includes the initial log backlog.
- VPN traffic measures tailscale0, including monitoring traffic when connected over Tailscale. The separate userspace Onshape tunnel has no dedicated kernel interface.
- Minecraft players and version come from a server-list status request to 127.0.0.1:25565 on the Pi. Never write to the console FIFO /run/minecraft.stdin; TPS is therefore unavailable.
- Keep graph labels and documentation honest about unavailable data and collection limitations.
