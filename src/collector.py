# Streamed to the Pi over SSH; never installed or written to its filesystem.
import collections
import json
import os
import socket
import subprocess
import time
import psutil

UNITS = ["tailscaled.service", "d2l-mcp.service", "onshape-mcp.service", "minecraft.service"]
MINECRAFT_PORT = 25565
seen = collections.deque(maxlen=3000)
previous = {}
cursor = None
last = time.monotonic()
network = psutil.net_io_counters(pernic=True)
psutil.cpu_percent()

def command(args):
  result = subprocess.run(args, capture_output=True, text=True, timeout=6)
  if result.returncode:
    raise RuntimeError(result.stderr.strip()[:200] or "Command failed")
  return result.stdout

def varint(value):
  output = b""
  while value > 127:
    output += bytes([value & 127 | 128])
    value >>= 7
  return output + bytes([value])

def read_varint(file):
  value = 0
  for index in range(5):
    byte = file.read(1)[0]
    value |= (byte & 127) << (7 * index)
    if byte < 128:
      break
  return value

# The same status request the multiplayer server list sends; no login or console command.
def minecraft_status():
  try:
    with socket.create_connection(("127.0.0.1", MINECRAFT_PORT), timeout=1) as client:
      host = b"127.0.0.1"
      handshake = (b"\0" + varint(0) + varint(len(host)) + host +
        MINECRAFT_PORT.to_bytes(2, "big") + b"\1")
      started = time.monotonic()
      client.sendall(varint(len(handshake)) + handshake + b"\1\0")
      with client.makefile("rb") as file:
        read_varint(file)
        read_varint(file)
        status = json.loads(file.read(read_varint(file)))
      latency = (time.monotonic() - started) * 1000
    players = status["players"]
    return dict(version=str(status["version"]["name"]), online=int(players["online"]),
      max=int(players["max"]), latency=latency,
      players=[str(player["name"]) for player in players.get("sample") or []])
  except (OSError, ValueError, KeyError, IndexError, TypeError):
    return None

while True:
  now = time.monotonic()
  elapsed = max(now - last, 0.01)
  services = []
  live_identities = set()
  guest_units = [line.split()[0] for line in command([
    "systemctl", "list-units", "--all", "--type=service", "--no-legend",
    "--plain", "d2l-guest@*.service"
  ]).splitlines() if line.strip()]
  d2l_users = []
  for unit in UNITS + sorted(guest_units):
    values = dict(line.split("=", 1) for line in command([
      "systemctl", "show", unit, "-p", "ActiveState", "-p", "SubState",
      "-p", "MainPID", "-p", "NRestarts", "-p", "ControlGroup",
      "-p", "ActiveEnterTimestampMonotonic", "-p", "User"
    ]).splitlines() if "=" in line)
    pid = int(values.get("MainPID", "0"))
    cpu = 0.0
    memory = 0
    processes = 0
    connections = 0
    connections_available = True
    group = values.get("ControlGroup", "")
    # cgroup membership includes workers, not just the systemd main process.
    pids = set()
    if group:
      for root, _, files in os.walk("/sys/fs/cgroup" + group):
        if "cgroup.procs" in files:
          try:
            with open(root + "/cgroup.procs") as file:
              pids.update(int(value) for value in file.read().split())
          except OSError:
            pass
    if not pids and pid:
      pids.add(pid)
    for process_id in pids:
      try:
        process = psutil.Process(process_id)
        times = process.cpu_times()
        total = times.user + times.system
        identity = (process_id, process.create_time())
        if identity in previous:
          cpu += max(0, total - previous[identity]) / elapsed * 100
        live_identities.add(identity)
        previous[identity] = total
        memory += process.memory_info().rss
        processes += 1
        try:
          connections += sum(connection.status == psutil.CONN_ESTABLISHED
            for connection in process.net_connections(kind="tcp"))
        except (psutil.Error, OSError):
          connections_available = False
      except (psutil.Error, OSError):
        connections_available = False
    entered = int(values.get("ActiveEnterTimestampMonotonic", "0")) / 1000000
    service = dict(unit=unit, state=values.get("ActiveState", "unknown"),
      sub=values.get("SubState", "unknown"), pid=pid, cpu=cpu,
      memory=memory, processes=processes, restarts=int(values.get("NRestarts", "0")),
      uptime=max(0, time.clock_gettime(time.CLOCK_BOOTTIME) - entered) if entered and pid else 0)
    if unit in UNITS:
      services.append(service)
    if unit == "d2l-mcp.service" or unit in guest_units:
      d2l_users.append(dict(**service, user=values.get("User") or "root",
        connections=connections if connections_available else None))
  logs = []
  previous = {key: value for key, value in previous.items() if key in live_identities}
  journal_args = ["journalctl", "--no-pager", "-o", "json",
    *[arg for unit in UNITS for arg in ("-u", unit)]]
  journal_args += ["--after-cursor", cursor] if cursor else ["-n", "100"]
  journal = command(journal_args)
  for line in journal.splitlines():
    try:
      entry = json.loads(line)
      entry_cursor = entry.get("__CURSOR", "")
      if not entry_cursor or entry_cursor in seen:
        continue
      cursor = entry_cursor
      seen.append(cursor)
      message = entry.get("MESSAGE", "")
      if not isinstance(message, str):
        message = "[binary journal entry]"
      # Bound output; the UI also strips terminal control characters.
      logs.append(dict(unit=entry.get("_SYSTEMD_UNIT", ""),
        message=message[:2000], priority=int(entry.get("PRIORITY", "6")),
        time=int(entry.get("__REALTIME_TIMESTAMP", "0")) // 1000000))
    except (ValueError, TypeError):
      continue
  current = psutil.net_io_counters(pernic=True)
  def rate(interface, field):
    if interface not in current or interface not in network:
      return 0
    return max(0, getattr(current[interface], field) - getattr(network[interface], field)) / elapsed
  net = [name for name in current if name != "lo" and not name.startswith("tailscale")]
  vm = psutil.virtual_memory()
  try:
    with open("/sys/class/thermal/thermal_zone0/temp") as file:
      temperature = float(file.read()) / 1000
  except OSError:
    temperature = None
  print(json.dumps(dict(cpu=psutil.cpu_percent(), memory=vm.used,
    memory_total=vm.total, cpu_cores=psutil.cpu_count() or 1, d2l_users=d2l_users, temperature=temperature, uptime=time.time() - psutil.boot_time(),
    rx=sum(rate(name, "bytes_recv") for name in net),
    tx=sum(rate(name, "bytes_sent") for name in net),
    vpn_rx=rate("tailscale0", "bytes_recv"), vpn_tx=rate("tailscale0", "bytes_sent"),
    services=services, logs=logs,
    minecraft=minecraft_status() if any(service["unit"] == "minecraft.service"
      and service["state"] == "active" for service in services) else None)), flush=True)
  last, network = now, current
  time.sleep(2)
