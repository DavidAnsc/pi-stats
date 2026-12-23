use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::{
  prelude::*,
  widgets::{Block, Borders, Clear, Paragraph, Row, Sparkline, Table, Wrap},
};
use serde::Deserialize;
use std::{
  collections::VecDeque,
  env,
  io::{self, BufRead, BufReader, Write},
  process::{Command, Stdio},
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
  },
  thread,
  time::{Duration, Instant},
};

const COLLECTOR: &str = include_str!("collector.py");
const HISTORY: usize = 120;
const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;

#[derive(Clone, Default, Deserialize)]
struct Service {
  unit: String,
  state: String,
  sub: String,
  pid: u32,
  cpu: f64,
  memory: u64,
  processes: u32,
  restarts: u32,
  uptime: f64,
  #[serde(default)]
  events: u64,
  #[serde(default)]
  errors: u64,
}
#[derive(Clone, Default, Deserialize, serde::Serialize)]
struct D2lUser {
  user: String,
  unit: String,
  state: String,
  cpu: f64,
  memory: u64,
  processes: u32,
  connections: Option<u32>,
}
#[derive(Clone, Default, Deserialize, serde::Serialize)]
struct Minecraft {
  version: String,
  online: u32,
  max: u32,
  latency: f64,
  players: Vec<String>,
}
#[derive(Clone, Default, Deserialize)]
struct Log {
  unit: String,
  message: String,
  priority: u8,
  time: u64,
}
#[derive(Clone, Default, Deserialize)]
struct Sample {
  cpu: f64,
  memory: u64,
  memory_total: u64,
  #[serde(default)]
  cpu_cores: u32,
  #[serde(default)]
  d2l_users: Vec<D2lUser>,
  #[serde(default)]
  minecraft: Option<Minecraft>,
  temperature: Option<f64>,
  uptime: f64,
  rx: f64,
  tx: f64,
  vpn_rx: f64,
  vpn_tx: f64,
  services: Vec<Service>,
  logs: Vec<Log>,
}
/// Read from ~/.config/pi-stats.json, so addresses stay out of the source.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
  hosts: Vec<String>,
  user: Option<String>,
  key: Option<String>,
  #[serde(skip)]
  once: bool,
}
impl Options {
  fn parse() -> Result<Self, String> {
    let home: String = env::var("HOME").map_err(|_| "HOME is not set")?;
    let path: String = format!("{home}/.config/pi-stats.json");
    let mut options: Self = match std::fs::read_to_string(&path) {
      Ok(text) => serde_json::from_str(&text).map_err(|error| format!("{path}: {error}"))?,
      Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
      Err(error) => return Err(format!("{path}: {error}")),
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
      match arg.as_str() {
        "--host" => options.hosts = vec![args.next().ok_or("--host needs an address")?],
        "--user" => options.user = Some(args.next().ok_or("--user needs a name")?),
        "--key" => options.key = Some(args.next().ok_or("--key needs a path")?),
        "--once" => options.once = true,
        "--help" | "-h" => {
          println!(
            "pi-stats [--host ADDRESS] [--user USER] [--key PATH] [--once]\n\nDefaults come from ~/.config/pi-stats.json (hosts, user, key).\n↑/↓ or j/k select · Tab logs/info · Space pause · PgUp/PgDn scroll · q quit\n--once prints one live JSON sample without opening the UI."
          );
          std::process::exit(0);
        }
        _ => return Err(format!("Unknown option: {arg}")),
      }
    }
    if options.hosts.is_empty() {
      return Err(format!(
        "No Pi address. Pass --host ADDRESS or add \"hosts\" to {path}"
      ));
    }
    options.key = options.key.map(|key| match key.strip_prefix("~/") {
      Some(rest) => format!("{home}/{rest}"),
      None => key,
    });
    Ok(options)
  }
}
enum Update {
  Status(String),
  Sample(Sample, String),
}
fn connect(
  options: Options,
  sender: mpsc::SyncSender<Update>,
  running: Arc<AtomicBool>,
  child_id: Arc<Mutex<Option<u32>>>,
) {
  while running.load(Ordering::Relaxed) {
    for host in &options.hosts {
      if !running.load(Ordering::Relaxed) {
        return;
      }
      let destination: String = match &options.user {
        Some(user) => format!("{user}@{host}"),
        None => host.clone(),
      };
      let _ = sender.send(Update::Status(format!("Connecting to {destination}…")));
      let result = Command::new("ssh")
        .args([
          "-T",
          "-o",
          "BatchMode=yes",
          "-o",
          "ConnectTimeout=5",
          "-o",
          "ServerAliveInterval=5",
          "-o",
          "ServerAliveCountMax=2",
          "-o",
          "StrictHostKeyChecking=accept-new",
        ])
        .args(options.key.iter().flat_map(|key| ["-i", key]))
        .args(["--", &destination, "python3 -u -"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
      let mut child = match result {
        Ok(child) => child,
        Err(error) => {
          let _ = sender.send(Update::Status(error.to_string()));
          continue;
        }
      };
      *child_id.lock().unwrap() = Some(child.id());
      let errors = child.stderr.take().unwrap();
      let error_reader = thread::spawn(move || {
        BufReader::new(errors)
          .lines()
          .map_while(Result::ok)
          .take(30)
          .collect::<Vec<_>>()
          .join(" ")
      });
      if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(COLLECTOR.as_bytes());
      }
      let output = child.stdout.take().unwrap();
      for line in BufReader::new(output).lines() {
        if !running.load(Ordering::Relaxed) {
          break;
        }
        match line {
          Ok(line) => match serde_json::from_str::<Sample>(&line) {
            Ok(sample) => {
              if sender.send(Update::Sample(sample, host.clone())).is_err() {
                break;
              }
            }
            Err(error) => {
              let _ = sender.send(Update::Status(format!("Collector protocol error: {error}")));
            }
          },
          Err(_) => break,
        }
      }
      let _ = child.kill();
      let _ = child.wait();
      *child_id.lock().unwrap() = None;
      let error: String = error_reader.join().unwrap_or_default();
      let _ = sender.send(Update::Status(format!(
        "Disconnected from {host}. {} Retrying…",
        clean(&error)
      )));
    }
    for _ in 0..30 {
      if !running.load(Ordering::Relaxed) {
        return;
      }
      thread::sleep(Duration::from_millis(100));
    }
  }
}
fn clean(value: &str) -> String {
  value.chars().filter(|c| !c.is_control()).collect()
}
fn bytes(value: f64) -> String {
  if value >= 1_073_741_824.0 {
    format!("{:.1} GiB", value / 1_073_741_824.0)
  } else if value >= 1_048_576.0 {
    format!("{:.1} MiB", value / 1_048_576.0)
  } else {
    format!("{:.1} KiB", value / 1024.0)
  }
}
fn memory_ratio(used: u64, total: u64) -> String {
  if total == 0 {
    return format!("{} / n/a", bytes(used as f64));
  }
  format!(
    "{}/{}",
    bytes(used as f64).replace(' ', ""),
    bytes(total as f64).replace(' ', "")
  )
}
fn duration(value: f64) -> String {
  let seconds: u64 = value as u64;
  format!(
    "{}d {:02}h {:02}m",
    seconds / 86400,
    seconds / 3600 % 24,
    seconds / 60 % 60
  )
}
fn name(unit: &str) -> &str {
  match unit {
    "tailscaled.service" => "Personal VPN",
    "d2l-mcp.service" => "D2L MCP",
    "onshape-mcp.service" => "Onshape MCP",
    "minecraft.service" => "Minecraft",
    _ => unit,
  }
}
fn minecraft_info(minecraft: Option<&Minecraft>) -> String {
  let Some(minecraft) = minecraft else {
    return "Minecraft: no status reply on :25565 (stopped or still starting)".into();
  };
  format!(
    "Minecraft {} · {}/{} players{}{} · status reply {:.1} ms",
    clean(&minecraft.version),
    minecraft.online,
    minecraft.max,
    if minecraft.players.is_empty() {
      ""
    } else {
      ": "
    },
    clean(&minecraft.players.join(", ")),
    minecraft.latency
  )
}
fn panel(title: String) -> Block<'static> {
  Block::default()
    .title(title)
    .borders(Borders::ALL)
    .border_style(Style::default().fg(MUTED))
}
struct App {
  latest: Sample,
  history: VecDeque<Sample>,
  logs: VecDeque<Log>,
  selected: usize,
  info: bool,
  d2l_users: bool,
  paused: bool,
  scroll: usize,
  status: String,
  received: Option<Instant>,
  host: String,
}
impl App {
  fn new() -> Self {
    Self {
      latest: Sample::default(),
      history: VecDeque::new(),
      logs: VecDeque::new(),
      selected: 0,
      info: false,
      d2l_users: true,
      paused: false,
      scroll: 0,
      status: "Starting…".into(),
      received: None,
      host: String::new(),
    }
  }
  fn update(&mut self, update: Update) {
    match update {
      Update::Status(status) => self.status = status,
      Update::Sample(mut sample, host) => {
        self.host = host;
        self.status = "Connected".into();
        self.received = Some(Instant::now());
        for service in &mut sample.services {
          service.events = sample
            .logs
            .iter()
            .filter(|log| log.unit == service.unit)
            .count() as u64;
          service.errors = sample
            .logs
            .iter()
            .filter(|log| log.unit == service.unit && log.priority <= 3)
            .count() as u64;
        }
        for mut log in sample.logs.drain(..) {
          log.message = clean(&log.message);
          self.logs.push_back(log);
        }
        while self.logs.len() > 2000 {
          self.logs.pop_front();
        }
        self.latest = sample.clone();
        self.history.push_back(sample);
        if self.history.len() > HISTORY {
          self.history.pop_front();
        }
      }
    }
  }
  fn graph(
    &self,
    frame: &mut Frame,
    area: Rect,
    title: String,
    color: Color,
    values: Vec<u64>,
    max: Option<u64>,
  ) {
    let values: Vec<u64> = values
      .into_iter()
      .rev()
      .take(area.width.saturating_sub(2) as usize)
      .collect::<Vec<_>>()
      .into_iter()
      .rev()
      .collect();
    let mut graph: Sparkline = Sparkline::default()
      .block(panel(title))
      .data(&values)
      .style(Style::default().fg(color));
    if let Some(max) = max {
      graph = graph.max(max.max(1));
    }
    frame.render_widget(graph, area);
  }
  fn draw(&self, frame: &mut Frame) {
    let area: Rect = frame.area();
    if area.width < 76 || area.height < 28 {
      frame.render_widget(Paragraph::new("Pi stats needs a terminal at least 76 columns × 28 rows.\nResize to see the dashboard. Press q to quit.").wrap(Wrap { trim: false }).block(panel(" Pi stats ".into())), area);
      return;
    }
    let rows = Layout::vertical([
      Constraint::Length(4),
      Constraint::Length(7),
      Constraint::Length(4),
      Constraint::Length(4),
      Constraint::Length(4),
      Constraint::Min(4),
      Constraint::Length(1),
    ])
    .split(area);
    let age: String = self
      .received
      .map(|time| format!("{}s ago", time.elapsed().as_secs()))
      .unwrap_or_else(|| "waiting for data".into());
    frame.render_widget(
      Paragraph::new(format!(
        "{} · {} · updated {}{}\nHost uptime {} · memory {} / {} · 2s sampling · 4m graph window",
        clean(&self.status),
        self.host,
        age,
        if self.paused { " · Paused" } else { "" },
        duration(self.latest.uptime),
        bytes(self.latest.memory as f64),
        bytes(self.latest.memory_total as f64)
      ))
      .block(panel(" Pi stats / live telemetry ".into()))
      .style(Style::default().fg(ACCENT)),
      rows[0],
    );
    let table_rows = self
      .latest
      .services
      .iter()
      .enumerate()
      .map(|(index, service)| {
        let state_color: Color = if service.state == "active" {
          Color::Green
        } else {
          Color::Red
        };
        Row::new(vec![
          format!(
            "{} {}",
            if index == self.selected { "▸" } else { " " },
            name(&service.unit)
          ),
          service.state.clone(),
          format!("{:.1}%", service.cpu),
          memory_ratio(service.memory, self.latest.memory_total),
          duration(service.uptime),
          service.restarts.to_string(),
        ])
        .style(if index == self.selected {
          Style::default()
            .fg(state_color)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
          Style::default().fg(state_color)
        })
      });
    frame.render_widget(
      Table::new(
        table_rows,
        [
          Constraint::Percentage(21),
          Constraint::Percentage(14),
          Constraint::Percentage(12),
          Constraint::Percentage(25),
          Constraint::Percentage(18),
          Constraint::Percentage(10),
        ],
      )
      .header(
        Row::new(["Service", "Status", "CPU", "Memory", "Uptime", "Restarts"])
          .style(Style::default().fg(ACCENT)),
      )
      .block(panel(" Services ".into())),
      rows[1],
    );
    let host = Layout::horizontal([Constraint::Percentage(25); 4]).split(rows[2]);
    self.graph(
      frame,
      host[0],
      format!(" CPU {:.1}% ", self.latest.cpu),
      Color::Cyan,
      self.history.iter().map(|s| s.cpu as u64).collect(),
      Some(100),
    );
    self.graph(
      frame,
      host[1],
      format!(
        " {} ",
        memory_ratio(self.latest.memory, self.latest.memory_total)
      ),
      Color::Blue,
      self.history.iter().map(|s| s.memory).collect(),
      Some(self.latest.memory_total),
    );
    self.graph(
      frame,
      host[2],
      format!(
        " Temp {} ",
        self
          .latest
          .temperature
          .map(|t| format!("{t:.1}°C"))
          .unwrap_or_else(|| "n/a".into())
      ),
      Color::Yellow,
      self
        .history
        .iter()
        .map(|s| s.temperature.unwrap_or(0.0) as u64)
        .collect(),
      Some(100),
    );
    self.graph(
      frame,
      host[3],
      format!(
        " Net ↓{} ↑{}/s ",
        bytes(self.latest.rx),
        bytes(self.latest.tx)
      ),
      Color::Green,
      self.history.iter().map(|s| (s.rx + s.tx) as u64).collect(),
      None,
    );
    let selected = self.latest.services.get(self.selected);
    let detail = Layout::horizontal([Constraint::Percentage(25); 4]).split(rows[3]);
    self.graph(
      frame,
      detail[0],
      format!(
        " CPU {:.1}/{}% ",
        selected.map_or(0.0, |s| s.cpu),
        self.latest.cpu_cores * 100
      ),
      Color::Cyan,
      self
        .history
        .iter()
        .map(|s| s.services.get(self.selected).map_or(0, |v| v.cpu as u64))
        .collect(),
      None,
    );
    self.graph(
      frame,
      detail[1],
      format!(
        " {} ",
        memory_ratio(selected.map_or(0, |s| s.memory), self.latest.memory_total)
      ),
      Color::Blue,
      self
        .history
        .iter()
        .map(|s| s.services.get(self.selected).map_or(0, |v| v.memory))
        .collect(),
      Some(self.latest.memory_total),
    );
    if self.selected == 3 {
      let minecraft = self.latest.minecraft.as_ref();
      self.graph(
        frame,
        detail[2],
        minecraft.map_or_else(
          || " Players n/a ".into(),
          |m| format!(" Players {}/{} ", m.online, m.max),
        ),
        Color::Green,
        self
          .history
          .iter()
          .map(|s| s.minecraft.as_ref().map_or(0, |m| m.online as u64))
          .collect(),
        minecraft.map(|m| m.max as u64),
      );
      self.graph(
        frame,
        detail[3],
        minecraft.map_or_else(
          || " Reply n/a ".into(),
          |m| format!(" Reply {:.1} ms ", m.latency),
        ),
        Color::Magenta,
        self
          .history
          .iter()
          .map(|s| {
            s.minecraft
              .as_ref()
              .map_or(0, |m| (m.latency * 1000.0) as u64)
          })
          .collect(),
        None,
      );
    } else {
      self.graph(
        frame,
        detail[2],
        format!(" VPN ↓{}/s ", bytes(self.latest.vpn_rx)),
        Color::Green,
        self.history.iter().map(|s| s.vpn_rx as u64).collect(),
        None,
      );
      self.graph(
        frame,
        detail[3],
        format!(" VPN ↑{}/s ", bytes(self.latest.vpn_tx)),
        Color::Magenta,
        self.history.iter().map(|s| s.vpn_tx as u64).collect(),
        None,
      );
    }
    let activity = Layout::horizontal([Constraint::Percentage(50); 2]).split(rows[4]);
    self.graph(
      frame,
      activity[0],
      " Selected journal entries / sample (first = backlog) ".into(),
      Color::Cyan,
      self
        .history
        .iter()
        .map(|s| s.services.get(self.selected).map_or(0, |v| v.events))
        .collect(),
      None,
    );
    self.graph(
      frame,
      activity[1],
      " Selected journal errors / sample ".into(),
      Color::Red,
      self
        .history
        .iter()
        .map(|s| s.services.get(self.selected).map_or(0, |v| v.errors))
        .collect(),
      None,
    );
    if let Some(service) = selected {
      if self.info {
        let text: String = format!(
          "{}\nUnit: {}   State: {}/{}\nPID: {}   Processes: {}   Restarts: {}\nCPU: {:.1}% (100% = one core)   RSS: {} (summed across workers)\nUptime: {}\n{}\nRead-only · logs from systemd journal · history lasts while the app runs\nMCP request counts are unavailable unless the service emits structured request logs.",
          name(&service.unit),
          service.unit,
          service.state,
          service.sub,
          service.pid,
          service.processes,
          service.restarts,
          service.cpu,
          memory_ratio(service.memory, self.latest.memory_total),
          duration(service.uptime),
          match self.selected {
            0 => "Tailscale exit node · traffic from tailscale0".into(),
            1 => "D2L: press u for per-account CPU, RAM and TCP connections".into(),
            3 => minecraft_info(self.latest.minecraft.as_ref()),
            _ => "Onshape listener: :8001 · separate userspace Tailscale tunnel".into(),
          }
        );
        frame.render_widget(
          Paragraph::new(text)
            .block(panel(" Info · Tab for logs ".into()))
            .wrap(Wrap { trim: false }),
          rows[5],
        );
      } else {
        let count: usize = rows[5].height.saturating_sub(2) as usize;
        let filtered: Vec<&Log> = self
          .logs
          .iter()
          .filter(|log| log.unit == service.unit)
          .collect();
        let end: usize = filtered.len().saturating_sub(self.scroll);
        let lines: Vec<Line> = filtered[..end]
          .iter()
          .rev()
          .take(count)
          .collect::<Vec<_>>()
          .into_iter()
          .rev()
          .map(|log| {
            Line::from(vec![
              Span::styled(
                format!(
                  "{:02}:{:02}:{:02} ",
                  log.time / 3600 % 24,
                  log.time / 60 % 60,
                  log.time % 60
                ),
                Style::default().fg(MUTED),
              ),
              Span::styled(
                log.message.clone(),
                Style::default().fg(if log.priority <= 3 {
                  Color::Red
                } else if log.priority == 4 {
                  Color::Yellow
                } else {
                  Color::Reset
                }),
              ),
            ])
          })
          .collect();
        frame.render_widget(
          Paragraph::new(lines).block(panel(format!(
            " {} / logs (UTC) · {} buffered · PgUp/PgDn · Tab for info ",
            name(&service.unit),
            filtered.len()
          ))),
          rows[5],
        );
      }
    }
    if self.selected == 1 && self.d2l_users {
      let accounts_area: Rect = rows[4].union(rows[5]);
      frame.render_widget(Clear, accounts_area);
      let user_rows = self.latest.d2l_users.iter().map(|user| {
        Row::new(vec![
          clean(&user.user),
          clean(&user.state),
          user
            .connections
            .map_or_else(|| "n/a".into(), |count| count.to_string()),
          format!("{:.1}%", user.cpu),
          memory_ratio(user.memory, self.latest.memory_total),
          user.processes.to_string(),
        ])
      });
      frame.render_widget(
        Table::new(
          user_rows,
          [
            Constraint::Percentage(22),
            Constraint::Percentage(13),
            Constraint::Percentage(13),
            Constraint::Percentage(12),
            Constraint::Percentage(28),
            Constraint::Percentage(12),
          ],
        )
        .header(
          Row::new(["Account", "State", "TCP", "CPU", "RAM / host", "Procs"])
            .style(Style::default().fg(ACCENT)),
        )
        .block(panel(
          " D2L accounts · TCP = established sockets, n/a = denied · u logs ".into(),
        )),
        accounts_area,
      );
    }
    frame.render_widget(
      Paragraph::new(
        " ↑↓ select   Tab logs/info   u D2L users   Space pause   PgUp/PgDn logs   q quit",
      )
      .style(Style::default().fg(ACCENT)),
      rows[6],
    );
  }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
  let options: Options = Options::parse().map_err(io::Error::other)?;
  let once: bool = options.once;
  let (sender, receiver) = mpsc::sync_channel::<Update>(16);
  let running: Arc<AtomicBool> = Arc::new(AtomicBool::new(true));
  let child_id: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
  let worker_running = running.clone();
  let worker_child = child_id.clone();
  thread::spawn(move || connect(options, sender, worker_running, worker_child));
  let result: Result<(), Box<dyn std::error::Error>> = if once {
    let deadline: Instant = Instant::now() + Duration::from_secs(25);
    loop {
      match receiver.recv_timeout(Duration::from_secs(1)) {
        Ok(Update::Sample(sample, host)) => {
          println!(
            "{}",
            serde_json::json!({"host": host, "cpu": sample.cpu, "memory": sample.memory, "memory_total": sample.memory_total, "cpu_cores": sample.cpu_cores, "d2l_users": sample.d2l_users, "minecraft": sample.minecraft, "temperature": sample.temperature, "services": sample.services.iter().map(|s| serde_json::json!({"unit":s.unit,"state":s.state,"cpu":s.cpu,"memory":s.memory})).collect::<Vec<_>>() })
          );
          break Ok(());
        }
        Ok(Update::Status(status)) => eprintln!("{status}"),
        Err(_) => {}
      }
      if Instant::now() > deadline {
        break Err(io::Error::other("No sample received within 25 seconds").into());
      }
    }
  } else {
    let mut terminal = ratatui::init();
    let result = run(&mut terminal, receiver);
    ratatui::restore();
    result
  };
  running.store(false, Ordering::Relaxed);
  if let Some(pid) = *child_id.lock().unwrap() {
    let _ = Command::new("kill").arg(pid.to_string()).status();
  }
  result
}
fn run(
  terminal: &mut ratatui::DefaultTerminal,
  receiver: mpsc::Receiver<Update>,
) -> Result<(), Box<dyn std::error::Error>> {
  let mut app: App = App::new();
  loop {
    while let Ok(update) = receiver.try_recv() {
      app.update(update);
    }
    if !app.paused {
      terminal.draw(|frame| app.draw(frame))?;
    }
    if event::poll(Duration::from_millis(150))? {
      if let Event::Key(key) = event::read()? {
        if key.kind != KeyEventKind::Press {
          continue;
        }
        match key.code {
          KeyCode::Char('q') | KeyCode::Esc => break,
          KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => break,
          KeyCode::Down | KeyCode::Char('j') => {
            app.selected = (app.selected + 1) % 4;
            app.scroll = 0;
          }
          KeyCode::Up | KeyCode::Char('k') => {
            app.selected = (app.selected + 3) % 4;
            app.scroll = 0;
          }
          KeyCode::Tab => {
            app.info = !app.info;
            app.d2l_users = false;
          }
          KeyCode::Char('u') => app.d2l_users = !app.d2l_users,
          KeyCode::Char(' ') => app.paused = !app.paused,
          KeyCode::PageUp => {
            app.scroll = (app.scroll + 5).min(
              app
                .logs
                .iter()
                .filter(|log| {
                  app
                    .latest
                    .services
                    .get(app.selected)
                    .is_some_and(|service| service.unit == log.unit)
                })
                .count(),
            )
          }
          KeyCode::PageDown => app.scroll = app.scroll.saturating_sub(5),
          _ => {}
        }
      }
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use ratatui::backend::TestBackend;

  #[test]
  fn dashboard_renders_graphs_logs_and_small_terminal() {
    let mut app: App = App::new();
    let sample: Sample = serde_json::from_str(r#"{"cpu":12.0,"memory":1024,"memory_total":4096,"temperature":44.0,"uptime":3600.0,"rx":10.0,"tx":20.0,"vpn_rx":3.0,"vpn_tx":4.0,"services":[{"unit":"tailscaled.service","state":"active","sub":"running","pid":1,"cpu":2.0,"memory":512,"processes":1,"restarts":0,"uptime":3000.0}],"logs":[{"unit":"tailscaled.service","message":"hello\u001b[31m","priority":3,"time":3600}]}"#).unwrap();
    app.update(Update::Sample(sample, "test".into()));
    assert_eq!(app.latest.services[0].errors, 1);
    for (width, height) in [(140, 45), (76, 28), (50, 15)] {
      let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
      terminal.draw(|frame| app.draw(frame)).unwrap();
      let content: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
      assert!(content.contains("Pi stats"));
      if width >= 76 {
        assert!(content.contains("Personal VPN"));
      }
      app.info = true;
      terminal.draw(|frame| app.draw(frame)).unwrap();
    }
  }
  #[test]
  fn memory_capacity_and_d2l_accounts_render() {
    assert_eq!(
      memory_ratio(600 * 1024 * 1024, 4 * 1024 * 1024 * 1024),
      "600.0MiB/4.0GiB"
    );
    assert!(memory_ratio(1024, 0).ends_with("/ n/a"));
    let mut app: App = App::new();
    app.selected = 1;
    app.latest.services = vec![
      Service::default(),
      Service {
        unit: "d2l-mcp.service".into(),
        ..Service::default()
      },
    ];
    app.latest.memory_total = 4 * 1024 * 1024 * 1024;
    app.latest.d2l_users = (1..=5)
      .map(|index| D2lUser {
        user: format!("d2l-guest{index}"),
        state: "active".into(),
        memory: 100 * 1024 * 1024,
        connections: if index == 1 { Some(2) } else { None },
        ..D2lUser::default()
      })
      .collect();
    for (width, height) in [(76, 28), (140, 45)] {
      let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
      terminal.draw(|frame| app.draw(frame)).unwrap();
      let content: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
      assert!(content.contains("d2l-guest5"));
      assert!(content.contains("100.0MiB/4.0GiB"));
      assert!(content.contains("n/a"));
      assert!(!content.contains("journal entries"));
      assert!(!content.contains("logs (UTC)"));
      let guest_row: String = terminal
        .backend()
        .buffer()
        .content()
        .chunks(width as usize)
        .find(|row| {
          row
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
            .contains("d2l-guest2")
        })
        .unwrap()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
      assert_eq!(guest_row.matches('│').count(), 2);
      assert!(!guest_row.contains('─'));
      app.d2l_users = false;
      terminal.draw(|frame| app.draw(frame)).unwrap();
      let logs_content: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
      assert!(logs_content.contains("logs (UTC)"));
      app.d2l_users = true;
    }
  }
  #[test]
  fn minecraft_players_and_offline_state_render() {
    let mut app: App = App::new();
    app.selected = 3;
    app.info = true;
    app.latest.services = ["tailscaled", "d2l-mcp", "onshape-mcp", "minecraft"]
      .map(|unit| Service {
        unit: format!("{unit}.service"),
        ..Service::default()
      })
      .to_vec();
    app.latest.minecraft = serde_json::from_str(
      r#"{"version":"1.21.11","online":1,"max":5,"latency":1.4,"players":["Alex"]}"#,
    )
    .unwrap();
    let render = |app: &App, width: u16, height: u16| -> String {
      let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
      terminal.draw(|frame| app.draw(frame)).unwrap();
      terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
    };
    for (width, height) in [(76, 28), (140, 45)] {
      let content: String = render(&app, width, height);
      assert!(content.contains("▸ Minecraft"));
      assert!(content.contains("Players 1/5"));
      assert!(content.contains("Reply 1.4 ms"));
    }
    assert!(render(&app, 140, 45).contains("1/5 players: Alex"));
    app.latest.minecraft = None;
    assert!(render(&app, 140, 45).contains("Players n/a"));
    assert!(render(&app, 140, 45).contains("no status reply"));
  }
  #[test]
  fn config_fields_are_optional() {
    let options: Options = serde_json::from_str(r#"{"hosts":["pi.local"]}"#).unwrap();
    assert_eq!(options.hosts, ["pi.local"]);
    assert!(options.user.is_none() && options.key.is_none());
    assert!(serde_json::from_str::<Options>(r#"{"host":"pi.local"}"#).is_err());
  }
  #[test]
  fn bounds_history_and_removes_controls() {
    let mut app: App = App::new();
    for _ in 0..150 {
      app.update(Update::Sample(Sample::default(), "test".into()));
    }
    assert_eq!(app.history.len(), HISTORY);
    assert_eq!(clean("hello\x1b\nworld"), "helloworld");
  }
}
