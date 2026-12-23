# Pi stats

See how your Raspberry Pi is doing, live, from your own terminal.

Run `pi-stats` and you get graphs, service status and logs for the Pi in one screen. It connects over SSH, only reads, and installs nothing on the Pi.

```text
┌ Services ───────────────────────────────────────────────────────────────────┐
│Service          Status     CPU       Memory            Uptime       Restarts│
│  Personal VPN   active     0.0%      42.5MiB/4.0GiB    9d 21h 46m   0       │
│  D2L MCP        active     0.0%      111.6MiB/4.0GiB   5d 20h 57m   0       │
│  Onshape MCP    active     0.0%      76.1MiB/4.0GiB    9d 09h 13m   0       │
│▸ Minecraft      active     32.3%     766.0MiB/4.0GiB   0d 00h 15m   0       │
└─────────────────────────────────────────────────────────────────────────────┘
┌ CPU 32.3/400% ───┐┌ 766.0MiB/4.0GiB ─┐┌ Players 1/5 ─────┐┌ Reply 1.7 ms ────┐
│ ▄▃▇█▇            ││                  ││                  ││ █▁▃▃▂            │
│ █████            ││▃▃▃▃▃▃            ││▃▃▃▃▃▃            ││▇█████            │
└──────────────────┘└──────────────────┘└──────────────────┘└──────────────────┘
```

## What it shows

- **The Pi:** CPU, memory, temperature and network speed
- **Each service:** status, CPU, memory, uptime, restarts and live logs
- **Minecraft:** players online, player names, version and reply time
- **VPN:** Tailscale download and upload speed
- **D2L MCP:** usage for each account

## Set up

You need:

- A computer with [Rust](https://rustup.rs) and SSH
- A Pi you can already reach with an SSH key, with Python 3 and `psutil` (`sudo apt install python3-psutil`)

**1. Install the command**

```sh
cargo install --git https://github.com/DavidAnsc/pi-stats --locked
```

**2. Tell it where your Pi is**

Create `~/.config/pi-stats.json`:

```json
{
  "hosts": ["raspberrypi.local"],
  "user": "pi",
  "key": "~/.ssh/id_ed25519"
}
```

Only `hosts` is required. List more than one address, such as Tailscale and then home Wi-Fi, and they are tried in order.

**3. Run it**

```sh
pi-stats
```

Use a terminal of at least 76 × 28 characters.

## Keys

| Key | What it does |
|---|---|
| `↑` `↓` or `j` `k` | Choose a service |
| `Tab` | Switch between logs and info |
| `u` | Show or hide D2L accounts (with D2L MCP selected) |
| `Space` | Pause the screen |
| `PgUp` `PgDn` | Scroll the logs |
| `q` | Quit |

## Options

| Option | What it does |
|---|---|
| `--host ADDRESS` | Use this address only |
| `--user NAME` | SSH username |
| `--key PATH` | SSH key |
| `--once` | Print one reading as JSON and exit |

## Watching your own services

The four services are built in: `tailscaled`, `d2l-mcp`, `onshape-mcp` and `minecraft`. To follow a different one, replace a name in `UNITS` at the top of [`src/collector.py`](src/collector.py), and its label in `name()` in [`src/main.rs`](src/main.rs). Keep four entries in the same order, because the Minecraft and D2L extras go by position.

## If something goes wrong

- **It keeps retrying:** check that `ssh` to the same address works without asking for a password. Keys with a passphrase must be unlocked in your SSH agent first.
- **It can't connect away from home:** connect your computer to Tailscale, and list the Pi's Tailscale address in `hosts`.
- **`No module named 'psutil'`:** install `python3-psutil` on the Pi.
- **Minecraft shows n/a:** the server is stopped, still starting, not on port 25565, or has `enable-status=false`.

## What the numbers mean

- Readings arrive every two seconds. History lasts while the app is open.
- 100% CPU for a service means one full core, so a four-core Pi goes up to 400%.
- Service memory adds up its processes, so shared memory can be counted twice.
- "Active" means systemd says the service is running, not that it was tested end to end.
- Log activity counts log lines, not requests. Log times are in UTC.
- Minecraft reply time is measured on the Pi itself, so it is not the ping players see. TPS isn't shown, because reading it means sending a server command.
- D2L TCP counts are open connections, not users. `n/a` means the Pi didn't allow access to that count.

## Development

```sh
cargo fmt --check
cargo test
cargo build --release
```
