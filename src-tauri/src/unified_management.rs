use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use sysinfo::{Networks, ProcessesToUpdate, System};
use tauri::{AppHandle, Manager, State};

const HISTORY_LIMIT: i64 = 60_480;
const COMMON_PORTS: &[(u16, &str)] = &[
    (22, "SSH"), (53, "DNS"), (80, "HTTP"), (443, "HTTPS"),
    (445, "SMB"), (3389, "Remote Desktop"),
];

fn stamp() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs()).unwrap_or_default();
    format!("unix:{seconds}")
}

fn database(app: &AppHandle) -> Result<Connection, String> {
    let root = app.path().app_data_dir()
        .map_err(|e| format!("Cannot resolve CrossDiag data directory: {e}"))?;
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create CrossDiag data directory: {e}"))?;
    let connection = Connection::open(root.join("crossdiag.sqlite3"))
        .map_err(|e| format!("Cannot open CrossDiag SQLite database: {e}"))?;
    connection.busy_timeout(Duration::from_secs(5))
        .map_err(|e| format!("Cannot configure SQLite busy timeout: {e}"))?;
    connection.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS monitor_samples (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           sampled_at TEXT NOT NULL,
           sample_json TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS monitor_alerts (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           created_at TEXT NOT NULL,
           severity TEXT NOT NULL,
           alert_code TEXT NOT NULL,
           message TEXT NOT NULL
         );"
    ).map_err(|e| format!("Cannot initialize CrossDiag monitoring schema: {e}"))?;
    Ok(connection)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveCpuCore {
    pub name: String,
    pub usage_percent: f64,
    pub frequency_mhz: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveProcess {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f64,
    pub memory_bytes: u64,
    pub status: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveNetworkInterface {
    pub name: String,
    pub received_bytes_per_sec: f64,
    pub transmitted_bytes_per_sec: f64,
    pub total_received_bytes: u64,
    pub total_transmitted_bytes: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveMetricsSnapshot {
    pub sampled_at: String,
    pub cpu_usage_percent: f64,
    pub cpu_cores: Vec<LiveCpuCore>,
    pub total_memory_bytes: u64,
    pub used_memory_bytes: u64,
    pub available_memory_bytes: u64,
    pub total_swap_bytes: u64,
    pub used_swap_bytes: u64,
    pub processes: Vec<LiveProcess>,
    pub network_interfaces: Vec<LiveNetworkInterface>,
    pub limitations: Vec<String>,
}

struct LiveMetricsCollector {
    system: System,
    networks: Networks,
    last_sample: Instant,
    last_history_save: Instant,
}
impl LiveMetricsCollector {
    fn new() -> Self {
        Self {
            system: System::new_all(),
            networks: Networks::new_with_refreshed_list(),
            last_sample: Instant::now(),
            last_history_save: Instant::now(),
        }
    }
}
#[derive(Default)]
pub struct LiveMetricsState {
    collector: Mutex<Option<LiveMetricsCollector>>,
}

fn save_sample(app: &AppHandle, sample: &LiveMetricsSnapshot) -> Result<(), String> {
    let json = serde_json::to_string(sample).map_err(|e| format!("Cannot encode metrics sample: {e}"))?;
    let mut connection = database(app)?;
    let transaction = connection.transaction().map_err(|e| format!("Cannot start metrics transaction: {e}"))?;
    transaction.execute(
        "INSERT INTO monitor_samples(sampled_at,sample_json) VALUES(?1,?2)",
        params![sample.sampled_at, json],
    ).map_err(|e| format!("Cannot save metrics sample: {e}"))?;
    transaction.execute(
        "DELETE FROM monitor_samples WHERE id NOT IN (SELECT id FROM monitor_samples ORDER BY id DESC LIMIT ?1)",
        [HISTORY_LIMIT],
    ).map_err(|e| format!("Cannot trim metrics history: {e}"))?;
    transaction.commit().map_err(|e| format!("Cannot commit metrics sample: {e}"))
}

#[tauri::command]
pub fn get_live_metrics(
    app: AppHandle,
    state: State<'_, LiveMetricsState>,
) -> Result<LiveMetricsSnapshot, String> {
    let mut guard = state.collector.lock().map_err(|_| "Live metrics collector lock is unavailable.".to_string())?;
    let collector = guard.get_or_insert_with(LiveMetricsCollector::new);
    collector.system.refresh_cpu_usage();
    collector.system.refresh_memory();
    collector.system.refresh_processes(ProcessesToUpdate::All, true);
    collector.networks.refresh(true);
    let elapsed = collector.last_sample.elapsed().as_secs_f64().max(0.25);
    collector.last_sample = Instant::now();

    let cpu_cores = collector.system.cpus().iter().map(|cpu| LiveCpuCore {
        name: cpu.name().to_string(),
        usage_percent: f64::from(cpu.cpu_usage()).clamp(0.0, 100.0),
        frequency_mhz: cpu.frequency(),
    }).collect();

    let mut processes = collector.system.processes().iter().map(|(pid, process)| LiveProcess {
        pid: pid.as_u32(),
        name: process.name().to_string_lossy().to_string(),
        cpu_percent: f64::from(process.cpu_usage()).max(0.0),
        memory_bytes: process.memory(),
        status: format!("{:?}", process.status()),
    }).collect::<Vec<_>>();
    processes.sort_by(|left, right| right.cpu_percent.total_cmp(&left.cpu_percent));
    processes.truncate(20);

    let network_interfaces = collector.networks.iter().map(|(name, data)| LiveNetworkInterface {
        name: name.clone(),
        received_bytes_per_sec: data.received() as f64 / elapsed,
        transmitted_bytes_per_sec: data.transmitted() as f64 / elapsed,
        total_received_bytes: data.total_received(),
        total_transmitted_bytes: data.total_transmitted(),
    }).collect();

    let mut snapshot = LiveMetricsSnapshot {
        sampled_at: stamp(),
        cpu_usage_percent: f64::from(collector.system.global_cpu_usage()).clamp(0.0, 100.0),
        cpu_cores,
        total_memory_bytes: collector.system.total_memory(),
        used_memory_bytes: collector.system.used_memory(),
        available_memory_bytes: collector.system.available_memory(),
        total_swap_bytes: collector.system.total_swap(),
        used_swap_bytes: collector.system.used_swap(),
        processes,
        network_interfaces,
        limitations: vec![
            "CPU utilization uses deltas between refreshes; the first sample may not represent a steady-state interval.".into(),
            "Per-process CPU and network rates depend on the visibility and counters exposed by the operating system.".into(),
            "Hardware temperatures, fan speeds and GPU-specific metrics are reported by separate supported sensor adapters.".into(),
        ],
    };
    if collector.last_history_save.elapsed() >= Duration::from_secs(10) {
        if let Err(error) = save_sample(&app, &snapshot) {
            snapshot.limitations.push(format!("Metrics were collected but could not be persisted: {error}"));
        } else {
            collector.last_history_save = Instant::now();
        }
    }
    Ok(snapshot)
}

#[tauri::command]
pub fn get_live_metrics_history(app: AppHandle, limit: Option<u32>) -> Result<Vec<LiveMetricsSnapshot>, String> {
    let connection = database(&app)?;
    let limit = i64::from(limit.unwrap_or(120).clamp(1, 600));
    let mut statement = connection.prepare("SELECT sample_json FROM monitor_samples ORDER BY id DESC LIMIT ?1")
        .map_err(|e| format!("Cannot prepare monitor history query: {e}"))?;
    let rows = statement.query_map([limit], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Cannot query monitor history: {e}"))?;
    let mut records = rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Cannot read monitor history: {e}"))?;
    records.reverse();
    records.into_iter().map(|json| serde_json::from_str(&json)
        .map_err(|e| format!("Stored monitor history is malformed: {e}"))).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorPreferences {
    pub sample_interval_ms: u32,
    pub cpu_alert_percent: u8,
    pub cpu_sustain_seconds: u16,
    pub memory_available_alert_percent: u8,
    pub memory_sustain_seconds: u16,
    pub alerts_enabled: bool,
}
impl Default for MonitorPreferences {
    fn default() -> Self {
        Self {
            sample_interval_ms: 1200,
            cpu_alert_percent: 90,
            cpu_sustain_seconds: 30,
            memory_available_alert_percent: 10,
            memory_sustain_seconds: 15,
            alerts_enabled: true,
        }
    }
}
fn validate_monitor_preferences(value: MonitorPreferences) -> Result<MonitorPreferences, String> {
    if !(750..=5000).contains(&value.sample_interval_ms) { return Err("Monitor sampling interval must be between 750 and 5,000 milliseconds.".into()); }
    if !(70..=100).contains(&value.cpu_alert_percent) { return Err("CPU alert threshold must be between 70 and 100 percent.".into()); }
    if !(10..=300).contains(&value.cpu_sustain_seconds) { return Err("CPU alert duration must be between 10 and 300 seconds.".into()); }
    if !(5..=30).contains(&value.memory_available_alert_percent) { return Err("Available-memory threshold must be between 5 and 30 percent.".into()); }
    if !(5..=300).contains(&value.memory_sustain_seconds) { return Err("Memory alert duration must be between 5 and 300 seconds.".into()); }
    Ok(value)
}
#[tauri::command]
pub fn get_monitor_preferences(app: AppHandle) -> Result<MonitorPreferences, String> {
    let connection = database(&app)?;
    let saved: Option<String> = connection.query_row(
        "SELECT value FROM app_settings WHERE key='monitor_preferences'",
        [], |row| row.get(0),
    ).optional().map_err(|e| format!("Cannot read monitor preferences: {e}"))?;
    let parsed = saved.and_then(|json| serde_json::from_str::<MonitorPreferences>(&json).ok()).unwrap_or_default();
    validate_monitor_preferences(parsed)
}
#[tauri::command]
pub fn save_monitor_preferences(app: AppHandle, preferences: MonitorPreferences) -> Result<MonitorPreferences, String> {
    let preferences = validate_monitor_preferences(preferences)?;
    let json = serde_json::to_string(&preferences).map_err(|e| format!("Cannot encode preferences: {e}"))?;
    let connection = database(&app)?;
    connection.execute(
        "INSERT INTO app_settings(key,value) VALUES('monitor_preferences',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [json],
    ).map_err(|e| format!("Cannot persist monitor preferences: {e}"))?;
    Ok(preferences)
}
#[tauri::command]
pub fn record_monitor_alert(app: AppHandle, severity: String, alert_code: String, message: String) -> Result<(), String> {
    let severity = severity.to_ascii_lowercase();
    if !["info", "warning", "critical"].contains(&severity.as_str()) { return Err("Invalid alert severity.".into()); }
    let code = alert_code.trim();
    let text = message.trim();
    if code.is_empty() || code.len() > 80 || text.is_empty() || text.len() > 1200 { return Err("Alert code or message is outside the accepted length.".into()); }
    let connection = database(&app)?;
    connection.execute(
        "INSERT INTO monitor_alerts(created_at,severity,alert_code,message) VALUES(?1,?2,?3,?4)",
        params![stamp(), severity, code, text],
    ).map_err(|e| format!("Cannot record monitor alert: {e}"))?;
    connection.execute("DELETE FROM monitor_alerts WHERE id NOT IN (SELECT id FROM monitor_alerts ORDER BY id DESC LIMIT 2000)", [])
        .map_err(|e| format!("Cannot trim alert history: {e}"))?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorAlert {
    pub id: i64,
    pub created_at: String,
    pub severity: String,
    pub alert_code: String,
    pub message: String,
}

#[tauri::command]
pub fn get_monitor_alerts(app: AppHandle, limit: Option<u32>) -> Result<Vec<MonitorAlert>, String> {
    let connection = database(&app)?;
    let limit = i64::from(limit.unwrap_or(50).clamp(1, 200));
    let mut statement = connection.prepare(
        "SELECT id, created_at, severity, alert_code, message FROM monitor_alerts ORDER BY id DESC LIMIT ?1"
    ).map_err(|e| format!("Cannot prepare monitor alert query: {e}"))?;
    let rows = statement.query_map([limit], |row| {
        Ok(MonitorAlert {
            id: row.get(0)?,
            created_at: row.get(1)?,
            severity: row.get(2)?,
            alert_code: row.get(3)?,
            message: row.get(4)?,
        })
    }).map_err(|e| format!("Cannot query monitor alert history: {e}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Cannot read monitor alert history: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkDiagnosticResult {
    pub tool: String,
    pub target: String,
    pub started_at: String,
    pub completed_at: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub limitations: Vec<String>,
}
fn valid_network_target(target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() || target.len() > 253 || target.starts_with('-') || target.contains('/') || target.contains(' ') { return false; }
    if target.parse::<IpAddr>().is_ok() { return true; }
    target.trim_end_matches('.').split('.').all(|label| {
        !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}
fn run_fixed_command(program: &str, arguments: &[String]) -> Result<(i32, String), String> {
    // Reuse the main backend's bounded process runner: it enforces a timeout,
    // drains both output streams, and caps captured output.
    let output = super::run_command(program, arguments, 20)?;
    let mut text = output.stdout;
    if !output.stderr.is_empty() {
        text.push('\n');
        text.push_str(&output.stderr);
    }
    text.truncate(16_000);
    Ok((output.exit_code.unwrap_or(-1), text))
}
#[tauri::command]
pub fn run_network_diagnostic(tool: String, target: String) -> Result<NetworkDiagnosticResult, String> {
    let target = target.trim().to_string();
    if !valid_network_target(&target) { return Err("Enter a valid hostname or IP address.".into()); }
    let started_at = stamp();
    let (program, args) = match tool.as_str() {
        "ping" => {
            #[cfg(target_os = "windows")]
            { ("ping", vec!["-n".into(), "4".into(), "-w".into(), "1000".into(), target.clone()]) }
            #[cfg(not(target_os = "windows"))]
            { ("ping", vec!["-c".into(), "4".into(), "-W".into(), "2".into(), target.clone()]) }
        }
        "dns_lookup" => {
            #[cfg(target_os = "windows")]
            { ("nslookup", vec![target.clone()]) }
            #[cfg(not(target_os = "windows"))]
            { ("getent", vec!["ahosts".into(), target.clone()]) }
        }
        "traceroute" => {
            #[cfg(target_os = "windows")]
            { ("tracert", vec!["-d".into(), "-h".into(), "12".into(), "-w".into(), "1000".into(), target.clone()]) }
            #[cfg(not(target_os = "windows"))]
            { ("traceroute", vec!["-n".into(), "-m".into(), "12".into(), "-w".into(), "1".into(), target.clone()]) }
        }
        _ => return Err("Only ping, DNS lookup and traceroute are supported.".into()),
    };
    let (code, output) = run_fixed_command(program, &args)?;
    Ok(NetworkDiagnosticResult {
        tool, target, started_at, completed_at: stamp(), success: code == 0, exit_code: Some(code), output,
        limitations: vec![
            "The diagnostic invokes a fixed operating-system utility with validated arguments; it does not execute user-supplied shell text.".into(),
            "Firewalls, VPNs, DNS policy and network routing can affect results. A failed ping is not proof that a device is offline.".into(),
        ],
    })
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkNeighbour { pub ip_address: String, pub mac_address: Option<String>, pub state: Option<String>, pub interface: Option<String> }
#[tauri::command]
pub fn get_network_neighbours() -> Result<Vec<NetworkNeighbour>, String> {
    #[cfg(target_os = "windows")]
    let (program, args) = ("arp", vec!["-a".to_string()]);
    #[cfg(target_os = "linux")]
    let (program, args) = ("ip", vec!["neigh".to_string(), "show".to_string()]);
    #[cfg(target_os = "macos")]
    let (program, args) = ("arp", vec!["-a".to_string()]);
    let (_, output) = run_fixed_command(program, &args)?;
    let mut entries = Vec::new();
    for line in output.lines() {
        let tokens = line.split_whitespace().collect::<Vec<_>>();
        let Some(ip) = tokens.iter().find_map(|token| {
            let clean = token.trim_matches(['(', ')']);
            clean.parse::<IpAddr>().ok().map(|_| clean.to_string())
        }) else { continue; };
        let mac = tokens.iter().find(|token| token.contains(':') && token.len() >= 11 && token.len() <= 20).map(|v| v.to_string());
        let state = tokens.iter().find(|v| ["REACHABLE", "STALE", "DELAY", "PROBE", "PERMANENT", "dynamic", "static"].contains(v)).map(|v| v.to_string());
        let interface = tokens.iter().position(|v| *v == "dev").and_then(|i| tokens.get(i + 1)).map(|v| v.to_string());
        entries.push(NetworkNeighbour { ip_address: ip, mac_address: mac, state, interface });
    }
    entries.sort_by(|a,b| a.ip_address.cmp(&b.ip_address));
    entries.dedup_by(|a,b| a.ip_address == b.ip_address);
    Ok(entries.into_iter().take(512).collect())
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    // Network discovery accepts RFC1918 ranges only. Loopback remains valid for an
    // individual host-port check, but is not a LAN discovery range.
    ip.is_private()
}
fn parse_private_cidr(value: &str) -> Result<Vec<Ipv4Addr>, String> {
    let (address, prefix) = value.trim().split_once('/').ok_or("Enter a private IPv4 CIDR such as 192.168.1.0/24.")?;
    let ip = address.parse::<Ipv4Addr>().map_err(|_| "Only IPv4 private subnets are supported.")?;
    let bits = prefix.parse::<u32>().map_err(|_| "CIDR prefix must be numeric.")?;
    if !(24..=30).contains(&bits) || !is_private_ipv4(ip) {
        return Err("For safety, network discovery accepts private IPv4 ranges with prefixes /24 through /30 only.".into());
    }
    let mask = u32::MAX << (32 - bits);
    let network = u32::from(ip) & mask;
    let count = (1_u32 << (32 - bits)).min(256);
    let mut result = Vec::new();
    for host in 1..count.saturating_sub(1) {
        let candidate = Ipv4Addr::from(network + host);
        if is_private_ipv4(candidate) { result.push(candidate); }
    }
    if result.is_empty() { return Err("The selected range contains no eligible host addresses.".into()); }
    Ok(result)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPortFinding { pub port: u16, pub service: String, pub open: bool }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPortScanResult { pub target: String, pub scanned_at: String, pub findings: Vec<LocalPortFinding>, pub limitations: Vec<String> }
fn check_ports(ip: IpAddr) -> Vec<LocalPortFinding> {
    COMMON_PORTS.iter().map(|(port, service)| {
        let open = TcpStream::connect_timeout(&SocketAddr::new(ip, *port), Duration::from_millis(140)).is_ok();
        LocalPortFinding { port: *port, service: (*service).into(), open }
    }).collect()
}
#[tauri::command]
pub fn scan_private_host_ports(target: String) -> Result<LocalPortScanResult, String> {
    let ip = target.trim().parse::<IpAddr>().map_err(|_| "Port checks require a literal private IPv4 or IPv6 address.".to_string())?;
    let allowed = match ip { IpAddr::V4(v4) => is_private_ipv4(v4), IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() };
    if !allowed { return Err("Port checks are limited to loopback and private addresses.".into()); }
    Ok(LocalPortScanResult {
        target: target.trim().into(), scanned_at: stamp(), findings: check_ports(ip),
        limitations: vec!["Only six common TCP ports are tested with a short connection timeout. Closed/filtered results do not prove that a service is absent.".into()],
    })
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkDiscoveryHost { pub ip_address: String, pub responsive_tcp_ports: Vec<u16> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkDiscoveryResult { pub cidr: String, pub scanned_at: String, pub addresses_checked: usize, pub discovered_hosts: Vec<NetworkDiscoveryHost>, pub limitations: Vec<String> }
#[tauri::command]
pub async fn discover_private_network(cidr: String) -> Result<NetworkDiscoveryResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let hosts = parse_private_cidr(&cidr)?;
        let queue = Arc::new(Mutex::new(VecDeque::from(hosts.clone())));
        let found = Arc::new(Mutex::new(Vec::<NetworkDiscoveryHost>::new()));
        let mut workers = Vec::new();
        for _ in 0..hosts.len().min(24) {
            let queue = Arc::clone(&queue);
            let found = Arc::clone(&found);
            workers.push(thread::spawn(move || loop {
                let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                let Some(ip) = next else { break; };
                let open = check_ports(IpAddr::V4(ip)).into_iter().filter(|item| item.open).map(|item| item.port).collect::<Vec<_>>();
                if !open.is_empty() {
                    if let Ok(mut output) = found.lock() { output.push(NetworkDiscoveryHost { ip_address: ip.to_string(), responsive_tcp_ports: open }); }
                }
            }));
        }
        for worker in workers { let _ = worker.join(); }
        let mut discovered_hosts = found.lock().map_err(|_| "Network discovery result lock is unavailable.".to_string())?.clone();
        discovered_hosts.sort_by(|a,b| a.ip_address.cmp(&b.ip_address));
        Ok(NetworkDiscoveryResult {
            cidr: cidr.clone(), scanned_at: stamp(), addresses_checked: hosts.len(), discovered_hosts,
            limitations: vec![
                "Discovery probes six common TCP ports with short timeouts. Hosts that block these ports may not appear.".into(),
                "Only private RFC1918 IPv4 ranges /24 through /30 are accepted. Scan only networks you own or are authorized to assess.".into(),
                "This is not a full vulnerability scanner and does not establish device identity.".into(),
            ],
        })
    }).await.map_err(|e| format!("Network discovery worker failed: {e}"))?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupEntry {
    pub name: String, pub location: String, pub command_summary: Option<String>,
    pub user: Option<String>, pub enabled: Option<bool>, pub source: String, pub limitations: Vec<String>,
}
fn parse_desktop_startup(contents: &str, location: String) -> Option<StartupEntry> {
    let mut in_group = false;
    let mut name = None;
    let mut exec = None;
    let mut hidden = false;
    let mut enabled = None;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') { in_group = line == "[Desktop Entry]"; continue; }
        if !in_group { continue; }
        if let Some(v) = line.strip_prefix("Name=") { name.get_or_insert(v.trim().to_string()); }
        if let Some(v) = line.strip_prefix("Exec=") { exec.get_or_insert(v.trim().to_string()); }
        if let Some(v) = line.strip_prefix("Hidden=") { hidden = v.eq_ignore_ascii_case("true"); }
        if let Some(v) = line.strip_prefix("X-GNOME-Autostart-enabled=") { enabled = Some(v.eq_ignore_ascii_case("true")); }
    }
    let name = name.filter(|v| !v.is_empty())?;
    Some(StartupEntry {
        name, location, command_summary: exec, user: None,
        enabled: if hidden { Some(false) } else { enabled.or(Some(true)) },
        source: "Linux XDG autostart desktop entry".into(),
        limitations: vec!["Desktop-entry metadata may not reflect all desktop session or systemd user-unit behavior. CrossDiag does not edit startup files.".into()],
    })
}
#[tauri::command]
pub async fn get_startup_entries() -> Result<Vec<StartupEntry>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "windows")]
        {
            let script = "$rows = Get-CimInstance Win32_StartupCommand -ErrorAction SilentlyContinue | Select-Object @{Name='name';Expression={$_.Name}},@{Name='command';Expression={$_.Command}},@{Name='location';Expression={$_.Location}},@{Name='user';Expression={$_.User}}; ConvertTo-Json -InputObject @($rows) -Depth 3 -Compress";
            let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map_err(|e| format!("Startup inventory failed: {e}"))?;
            let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Array(Vec::new()));
            let rows = value.as_array().cloned().unwrap_or_else(|| vec![value]);
            let result = rows.into_iter().filter_map(|row| Some(StartupEntry {
                name: row.get("name")?.as_str()?.to_string(),
                location: row.get("location").and_then(Value::as_str).unwrap_or("Windows startup registry").into(),
                command_summary: row.get("command").and_then(Value::as_str).map(str::to_string),
                user: row.get("user").and_then(Value::as_str).map(str::to_string),
                enabled: None, source: "Windows Win32_StartupCommand".into(),
                limitations: vec!["Windows startup approved/enabled state is not exposed by this inventory query. Verify before changing items.".into()],
            })).take(500).collect();
            return Ok(result);
        }
        #[cfg(target_os = "linux")]
        {
            let mut roots = vec![PathBuf::from("/etc/xdg/autostart"), PathBuf::from("/usr/share/autostart")];
            if let Some(home) = std::env::var_os("HOME") { roots.push(PathBuf::from(home).join(".config/autostart")); }
            let mut entries = Vec::new();
            for root in roots {
                let Ok(items) = fs::read_dir(&root) else { continue; };
                for item in items.flatten().take(500) {
                    let path = item.path();
                    if path.extension().is_none_or(|e| e != "desktop") { continue; }
                    let Ok(meta) = fs::metadata(&path) else { continue; };
                    if meta.len() > 64 * 1024 { continue; }
                    let Ok(contents) = fs::read_to_string(&path) else { continue; };
                    if let Some(entry) = parse_desktop_startup(&contents, path.to_string_lossy().into_owned()) { entries.push(entry); }
                    if entries.len() >= 500 { break; }
                }
            }
            entries.sort_by(|a,b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            entries.dedup_by(|a,b| a.location == b.location);
            return Ok(entries);
        }
        #[cfg(target_os = "macos")]
        {
            let mut roots = vec![PathBuf::from("/Library/LaunchAgents"), PathBuf::from("/Library/LaunchDaemons"), PathBuf::from("/System/Library/LaunchAgents"), PathBuf::from("/System/Library/LaunchDaemons")];
            if let Some(home) = std::env::var_os("HOME") { roots.push(PathBuf::from(home).join("Library/LaunchAgents")); }
            let mut entries = Vec::new();
            for root in roots {
                let Ok(items) = fs::read_dir(root) else { continue; };
                for item in items.flatten().take(500) {
                    let path = item.path();
                    if path.extension().is_none_or(|e| e != "plist") { continue; }
                    let name = path.file_stem().map(|v| v.to_string_lossy().to_string()).unwrap_or_else(|| "Launch item".into());
                    entries.push(StartupEntry { name, location: path.to_string_lossy().into_owned(), command_summary: None, user: None, enabled: None, source: "macOS LaunchAgents/LaunchDaemons".into(), limitations: vec!["Presence of a plist does not prove that launchd has loaded or enabled the job.".into()] });
                }
            }
            entries.sort_by(|a,b| a.name.cmp(&b.name));
            return Ok(entries.into_iter().take(500).collect());
        }
    }).await.map_err(|e| format!("Startup inventory worker failed: {e}"))?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApplication {
    pub name: String, pub version: Option<String>, pub publisher: Option<String>,
    pub install_location: Option<String>, pub source: String,
}
#[tauri::command]
pub async fn get_installed_applications() -> Result<Vec<InstalledApplication>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "windows")]
        {
            let script = "$paths=@('HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*'); $apps=Get-ItemProperty -Path $paths -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName } | Select-Object @{Name='name';Expression={$_.DisplayName}},@{Name='version';Expression={$_.DisplayVersion}},@{Name='publisher';Expression={$_.Publisher}},@{Name='install_location';Expression={$_.InstallLocation}}; @($apps) | ConvertTo-Json -Depth 3 -Compress";
            let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map_err(|e| format!("Application inventory failed: {e}"))?;
            let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Array(Vec::new()));
            let rows = value.as_array().cloned().unwrap_or_else(|| vec![value]);
            return Ok(rows.into_iter().filter_map(|row| Some(InstalledApplication {
                name: row.get("name")?.as_str()?.to_string(),
                version: row.get("version").and_then(Value::as_str).map(str::to_string),
                publisher: row.get("publisher").and_then(Value::as_str).map(str::to_string),
                install_location: row.get("install_location").and_then(Value::as_str).map(str::to_string),
                source: "Windows uninstall registry".into(),
            })).take(1500).collect());
        }
        #[cfg(target_os = "linux")]
        {
            let (program,args,source) = if executable_exists("dpkg-query") {
                ("dpkg-query", vec!["-W".to_string(), "-f=${binary:Package}\t${Version}\t${Maintainer}\n".to_string()], "dpkg package database")
            } else if executable_exists("rpm") {
                ("rpm", vec!["-qa".into(), "--qf".into(), "%{NAME}\t%{VERSION}-%{RELEASE}\t%{VENDOR}\n".into()], "RPM database")
            } else if executable_exists("pacman") {
                ("pacman", vec!["-Q".into()], "Pacman package database")
            } else { return Ok(Vec::new()); };
            let output = Command::new(program).args(args).output().map_err(|e| format!("Package inventory failed: {e}"))?;
            let mut apps = Vec::new();
            for line in String::from_utf8_lossy(&output.stdout).lines().take(1500) {
                let fields = if program == "pacman" {
                    line.split_whitespace().collect::<Vec<_>>()
                } else {
                    line.split('\t').collect::<Vec<_>>()
                };
                let name = fields.first().copied().unwrap_or("").trim();
                if name.is_empty() { continue; }
                apps.push(InstalledApplication {
                    name: name.into(),
                    version: fields.get(1).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()),
                    publisher: if program == "pacman" { None } else { fields.get(2).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) },
                    install_location: None,
                    source: source.into(),
                });
            }
            return Ok(apps);
        }
        #[cfg(target_os = "macos")]
        {
            let mut apps = Vec::new();
            let mut roots = vec![PathBuf::from("/Applications")];
            if let Some(home) = std::env::var_os("HOME") { roots.push(PathBuf::from(home).join("Applications")); }
            for root in roots {
                let Ok(items) = fs::read_dir(root) else { continue; };
                for item in items.flatten().take(1500) {
                    let path = item.path();
                    if path.extension().is_none_or(|e| e != "app") { continue; }
                    let name = path.file_stem().map(|v| v.to_string_lossy().to_string()).unwrap_or_default();
                    apps.push(InstalledApplication { name, version: None, publisher: None, install_location: Some(path.to_string_lossy().into_owned()), source: "macOS Applications directory".into() });
                }
            }
            return Ok(apps);
        }
    }).await.map_err(|e| format!("Application inventory worker failed: {e}"))?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerProfile { pub id: String, pub name: String, pub active: bool, pub available: bool, pub description: String }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerProfileReport {
    pub platform: String, pub current_profile_id: Option<String>, pub profiles: Vec<PowerProfile>,
    pub can_change_profile: bool, pub provider: String, pub limitations: Vec<String>,
}
#[tauri::command]
pub fn get_power_profiles() -> Result<PowerProfileReport, String> {
    #[cfg(target_os = "windows")]
    {
        let output = Command::new("powercfg").arg("/list").output().map_err(|e| format!("Cannot read Windows power plans: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let mut profiles = Vec::new();
        let mut current = None;
        for line in text.lines() {
            if let Some(open) = line.find('(') {
                if let Some(close) = line[open..].find(')') {
                    let before = line[..open].split_whitespace().last().unwrap_or("");
                    if before.len() == 36 && before.chars().filter(|c| *c == '-').count() == 4 {
                        let name = line[open+1..open+close].trim().to_string();
                        let active = line.contains('*');
                        let id = before.to_string();
                        if active { current = Some(id.clone()); }
                        profiles.push(PowerProfile { id, name, active, available: true, description: "Windows power plan reported by powercfg.".into() });
                    }
                }
            }
        }
        return Ok(PowerProfileReport { platform: "Windows".into(), current_profile_id: current, profiles, can_change_profile: true, provider: "powercfg".into(), limitations: vec!["Power plans are device/OEM configured. Changing a plan can affect battery runtime and thermal performance.".into()] });
    }
    #[cfg(target_os = "linux")]
    {
        if !executable_exists("powerprofilesctl") {
            return Ok(PowerProfileReport { platform: "Linux".into(), current_profile_id: None, profiles: Vec::new(), can_change_profile: false, provider: "power-profiles-daemon unavailable".into(), limitations: vec!["Install/enable power-profiles-daemon only if supported by your distribution and hardware.".into()] });
        }
        let output = Command::new("powerprofilesctl").arg("list").output().map_err(|e| format!("Cannot read Linux power profiles: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let mut profiles = Vec::new();
        let mut current = None;
        for line in text.lines() {
            let value = line.trim().trim_start_matches('*').trim().trim_end_matches(':');
            if ["power-saver","balanced","performance"].contains(&value) {
                let active = line.trim_start().starts_with('*');
                if active { current = Some(value.to_string()); }
                profiles.push(PowerProfile { id: value.into(), name: value.replace('-', " ").to_ascii_uppercase(), active, available: true, description: "Profile exposed by power-profiles-daemon.".into() });
            }
        }
        return Ok(PowerProfileReport { platform: "Linux".into(), current_profile_id: current, profiles: profiles.clone(), can_change_profile: !profiles.is_empty(), provider: "power-profiles-daemon".into(), limitations: vec!["Available profiles depend on the installed daemon, kernel and device firmware.".into()] });
    }
    #[cfg(target_os = "macos")]
    {
        Ok(PowerProfileReport { platform: "macOS".into(), current_profile_id: None, profiles: Vec::new(), can_change_profile: false, provider: "Apple native power management".into(), limitations: vec!["Power/performance modes are controlled by macOS and the specific Mac model. Open System Settings to manage supported options.".into()] })
    }
}
#[tauri::command]
pub fn set_power_profile(profile_id: String) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let valid = profile_id.len() == 36 && profile_id.chars().enumerate().all(|(i,c)| if [8,13,18,23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() });
        if !valid { return Err("Invalid Windows power plan identifier.".into()); }
        let plans = Command::new("powercfg").arg("/list").output().map_err(|e| format!("Cannot verify power plan: {e}"))?;
        if !String::from_utf8_lossy(&plans.stdout).to_ascii_lowercase().contains(&profile_id.to_ascii_lowercase()) { return Err("Power plan is not present on this computer.".into()); }
        let status = Command::new("powercfg").args(["/setactive", &profile_id]).status().map_err(|e| format!("Cannot change power plan: {e}"))?;
        if !status.success() { return Err(format!("powercfg exited with status {status}")); }
        return Ok("Windows power plan changed. Monitor temperatures and battery behavior after the change.".into());
    }
    #[cfg(target_os = "linux")]
    {
        if !["power-saver","balanced","performance"].contains(&profile_id.as_str()) { return Err("Unsupported Linux power profile.".into()); }
        let report = get_power_profiles()?;
        if !report.profiles.iter().any(|profile| profile.id == profile_id) { return Err("This power profile is not available on this computer.".into()); }
        let status = Command::new("powerprofilesctl").args(["set", &profile_id]).status().map_err(|e| format!("Cannot change power profile: {e}"))?;
        if !status.success() { return Err(format!("powerprofilesctl exited with status {status}")); }
        return Ok("Linux power profile changed. Review battery runtime and thermal behavior.".into());
    }
    #[cfg(target_os = "macos")]
    { let _ = profile_id; Err("macOS power modes are managed by Apple System Settings.".into()) }
}

fn executable_exists(name: &str) -> bool {
    #[cfg(target_os = "windows")]
    let candidates: Vec<String> = vec![format!("{name}.exe"), name.into()];
    #[cfg(not(target_os = "windows"))]
    let candidates: Vec<String> = vec![name.into()];
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|root| candidates.iter().any(|candidate| root.join(candidate).is_file()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemUtility {
    pub id: String, pub name: String, pub category: String, pub description: String,
    pub available: bool, pub provider: Option<String>,
}
fn utility_catalog() -> Vec<SystemUtility> {
    #[cfg(target_os = "windows")]
    let items = vec![
        ("task-manager","Task Manager","Processes","View processes, performance and startup items.","taskmgr.exe"),
        ("resource-monitor","Resource Monitor","Performance","Inspect CPU, memory, disk and network activity.","resmon.exe"),
        ("event-viewer","Event Viewer","Diagnostics","Review Windows application and system logs.","eventvwr.exe"),
        ("device-manager","Device Manager","Hardware","Review device status and driver errors.","devmgmt.msc"),
        ("disk-management","Disk Management","Storage","Inspect partitions and disk volumes.","diskmgmt.msc"),
        ("services","Services","System","Review Windows services and startup configuration.","services.msc"),
        ("system-information","System Information","System","View detailed Windows system information.","msinfo32.exe"),
        ("windows-security","Windows Security","Security","Open Windows Security protection dashboard.","windowsdefender:"),
    ];
    #[cfg(target_os = "linux")]
    let items = vec![
        ("system-monitor","System Monitor","Performance","Open the installed desktop system monitor.","gnome-system-monitor"),
        ("disks","Disks","Storage","Open the installed disk utility.","gnome-disks"),
        ("terminal","Terminal","System","Open the default terminal emulator.","x-terminal-emulator"),
        ("network-settings","Network Settings","Network","Open the desktop network settings.","gnome-control-center"),
    ];
    #[cfg(target_os = "macos")]
    let items = vec![
        ("activity-monitor","Activity Monitor","Performance","Inspect CPU, memory, energy, disk and network usage.","/System/Applications/Utilities/Activity Monitor.app"),
        ("console","Console","Diagnostics","Review macOS diagnostic and system logs.","/System/Applications/Utilities/Console.app"),
        ("disk-utility","Disk Utility","Storage","Inspect disks and volumes using Apple's utility.","/System/Applications/Utilities/Disk Utility.app"),
        ("system-information","System Information","System","View hardware and software information.","/System/Applications/Utilities/System Information.app"),
    ];
    items.into_iter().map(|(id,name,category,description,provider)| SystemUtility {
        id: id.into(), name: name.into(), category: category.into(), description: description.into(),
        available: {
            #[cfg(target_os = "macos")]
            { PathBuf::from(provider).exists() }
            #[cfg(not(target_os = "macos"))]
            { executable_exists(provider) || (cfg!(target_os = "windows") && (provider.ends_with(".msc") || provider.ends_with(':'))) }
        },
        provider: Some(provider.into()),
    }).collect()
}
#[tauri::command]
pub fn get_system_utilities() -> Vec<SystemUtility> { utility_catalog() }
#[tauri::command]
pub fn launch_system_utility(utility_id: String) -> Result<String, String> {
    let item = utility_catalog().into_iter().find(|value| value.id == utility_id)
        .ok_or("Unknown system utility. Only built-in catalog entries can be launched.")?;
    let provider = item.provider.ok_or("Utility provider is unavailable.")?;
    #[cfg(target_os = "windows")]
    {
        let result = if provider.ends_with(".msc") { Command::new("mmc.exe").arg(provider).spawn() }
            else if provider.ends_with(':') { Command::new("cmd.exe").args(["/C","start","", &provider]).spawn() }
            else { Command::new(provider).spawn() };
        result.map_err(|e| format!("Could not launch {}: {e}", item.name))?;
    }
    #[cfg(target_os = "linux")]
    { Command::new(provider).spawn().map_err(|e| format!("Could not launch {}: {e}", item.name))?; }
    #[cfg(target_os = "macos")]
    { Command::new("open").arg(provider).spawn().map_err(|e| format!("Could not launch {}: {e}", item.name))?; }
    Ok(format!("Requested launch of {} using the operating system's native utility.", item.name))
}
#[tauri::command]
pub fn open_system_settings_page(page: String) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let uri = match page.as_str() {
            "power" => "ms-settings:powersleep", "display" => "ms-settings:display",
            "network" => "ms-settings:network-status", "sound" => "ms-settings:sound",
            "camera" | "privacy" => "ms-settings:privacy-webcam", "bluetooth" => "ms-settings:bluetooth",
            "updates" => "ms-settings:windowsupdate", "startup" => "ms-settings:startupapps", "apps" => "ms-settings:appsfeatures",
            _ => return Err("Unsupported Windows settings page.".into()),
        };
        Command::new("cmd.exe").args(["/C","start","",uri]).spawn().map_err(|e| format!("Could not open Windows settings: {e}"))?;
        return Ok("Opened the requested Windows Settings page.".into());
    }
    #[cfg(target_os = "linux")]
    {
        let control = match page.as_str() {
            "power" => "power", "display" => "display", "network" => "network", "sound" => "sound",
            "camera" | "privacy" => "privacy", "bluetooth" => "bluetooth", "updates" => "updates", "startup" | "apps" => "applications",
            _ => return Err("Unsupported Linux settings page.".into()),
        };
        if executable_exists("gnome-control-center") {
            Command::new("gnome-control-center").arg(control).spawn().map_err(|e| format!("Could not open desktop settings: {e}"))?;
            return Ok("Requested the corresponding page in GNOME Settings.".into());
        }
        return Err("No supported desktop settings launcher was detected. Use your desktop environment's Settings application.".into());
    }
    #[cfg(target_os = "macos")]
    {
        if page == "apps" {
            let applications = PathBuf::from("/Applications");
            Command::new("open").arg(applications).spawn().map_err(|e| format!("Could not open Applications: {e}"))?;
            return Ok("Opened the Applications folder. Review an app and use its supported uninstaller or vendor instructions.".into());
        }
        Command::new("open").args(["-a","System Settings"]).spawn().map_err(|e| format!("Could not open System Settings: {e}"))?;
        Ok("Opened Apple System Settings. Select the relevant settings category there.".into())
    }
}
#[tauri::command]
pub fn open_vendor_support(vendor: String) -> Result<String, String> {
    let url = match vendor.as_str() {
        "lenovo" => "https://support.lenovo.com/",
        "hp" => "https://support.hp.com/",
        "dell" => "https://www.dell.com/support/home/",
        "asus" => "https://www.asus.com/support/",
        "acer" => "https://www.acer.com/support/",
        "msi" => "https://www.msi.com/support",
        "apple" => "https://support.apple.com/",
        "microsoft" => "https://support.microsoft.com/",
        "generic" => "https://support.microsoft.com/windows",
        _ => return Err("Unknown vendor support profile.".into()),
    };
    #[cfg(target_os = "windows")]
    Command::new("cmd.exe").args(["/C","start","",url]).spawn().map_err(|e| format!("Could not open vendor support: {e}"))?;
    #[cfg(target_os = "linux")]
    Command::new("xdg-open").arg(url).spawn().map_err(|e| format!("Could not open vendor support: {e}"))?;
    #[cfg(target_os = "macos")]
    Command::new("open").arg(url).spawn().map_err(|e| format!("Could not open vendor support: {e}"))?;
    Ok(format!("Opened the official support page for {vendor}. Verify your exact model and serial number on the manufacturer's site."))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupCandidate {
    pub id: String,
    pub title: String,
    pub path: String,
    pub category: String,
    pub estimated_bytes: u64,
    pub estimated_files: u64,
    pub max_depth: u8,
    pub review_only: bool,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupScanReport {
    pub scanned_at: String,
    pub platform: String,
    pub candidates: Vec<CleanupCandidate>,
    pub total_estimated_bytes: u64,
    pub total_estimated_files: u64,
    pub limitations: Vec<String>,
}

fn estimate_directory_usage(root: &Path, max_depth: u8, entry_budget: &mut usize) -> (u64, u64) {
    if *entry_budget == 0 { return (0, 0); }
    let Ok(items) = fs::read_dir(root) else { return (0, 0); };
    let mut total_bytes = 0_u64;
    let mut total_files = 0_u64;
    for item in items {
        if *entry_budget == 0 { break; }
        *entry_budget -= 1;
        let Ok(entry) = item else { continue; };
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue; };
        let kind = metadata.file_type();
        if kind.is_symlink() { continue; }
        if kind.is_file() {
            total_bytes = total_bytes.saturating_add(metadata.len());
            total_files = total_files.saturating_add(1);
        } else if kind.is_dir() && max_depth > 0 {
            let (child_bytes, child_files) = estimate_directory_usage(&path, max_depth - 1, entry_budget);
            total_bytes = total_bytes.saturating_add(child_bytes);
            total_files = total_files.saturating_add(child_files);
        }
    }
    (total_bytes, total_files)
}

fn cleanup_roots() -> Vec<(String, String, String, PathBuf)> {
    let mut roots = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(path) = std::env::var_os("LOCALAPPDATA") {
            let root = PathBuf::from(path).join("Temp");
            if root.is_dir() {
                roots.push(("user_temp".into(), "User temporary files".into(), "Temporary files created for the current Windows user".into(), root));
            }
        } else {
            let root = std::env::temp_dir();
            if root.is_dir() {
                roots.push(("user_temp".into(), "User temporary files".into(), "Current-user temporary folder".into(), root));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let root = PathBuf::from(home).join(".cache");
            if root.is_dir() {
                roots.push(("user_cache".into(), "User application cache".into(), "Current-user cache directory; applications may recreate or still use files".into(), root));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let root = PathBuf::from(home).join("Library/Caches");
            if root.is_dir() {
                roots.push(("user_cache".into(), "User application caches".into(), "Current-user macOS cache directory; applications may recreate or still use files".into(), root));
            }
        }
    }
    roots
}

#[tauri::command]
pub async fn scan_cleanup_candidates() -> Result<CleanupScanReport, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut candidates = Vec::new();
        let mut total_estimated_bytes = 0_u64;
        let mut total_estimated_files = 0_u64;
        for (id, title, category, path) in cleanup_roots() {
            let mut budget = 5_000_usize;
            let max_depth = 3_u8;
            let (estimated_bytes, estimated_files) = estimate_directory_usage(&path, max_depth, &mut budget);
            total_estimated_bytes = total_estimated_bytes.saturating_add(estimated_bytes);
            total_estimated_files = total_estimated_files.saturating_add(estimated_files);
            candidates.push(CleanupCandidate {
                id,
                title,
                path: path.to_string_lossy().into_owned(),
                category,
                estimated_bytes,
                estimated_files,
                max_depth,
                review_only: true,
                limitations: vec![
                    "This is a bounded estimate of regular files only; it does not prove that files are safe to delete.".into(),
                    "Symbolic links are not followed; directories deeper than the configured depth and entries beyond the scan budget are omitted.".into(),
                    "CrossDiag does not delete, truncate or move any files during this scan. Close applications and review files with the operating system before cleanup.".into(),
                ],
            });
        }
        Ok(CleanupScanReport {
            scanned_at: stamp(),
            platform: std::env::consts::OS.into(),
            candidates,
            total_estimated_bytes,
            total_estimated_files,
            limitations: vec![
                "Cleanup estimates are advisory and may be incomplete because the scanner is bounded and respects filesystem permissions.".into(),
                "Browser caches, package-manager caches, Windows Update stores, restore points and system directories are intentionally excluded from automatic cleanup.".into(),
                "Use the operating system's storage-management tools for deletion. This release offers review/open-folder handoff only.".into(),
            ],
        })
    }).await.map_err(|e| format!("Cleanup scan worker failed: {e}"))?
}

#[tauri::command]
pub fn open_cleanup_location(candidate_id: String) -> Result<String, String> {
    let candidate = cleanup_roots().into_iter().find(|(id, _, _, _)| id == &candidate_id)
        .ok_or("Unknown cleanup location. Only predefined user cache/temp folders can be opened.")?;
    let path = candidate.3;
    if !path.is_dir() { return Err("The cleanup location is no longer available.".into()); }
    #[cfg(target_os = "windows")]
    Command::new("explorer.exe").arg(&path).spawn()
        .map_err(|e| format!("Could not open cleanup location: {e}"))?;
    #[cfg(target_os = "linux")]
    Command::new("xdg-open").arg(&path).spawn()
        .map_err(|e| format!("Could not open cleanup location: {e}"))?;
    #[cfg(target_os = "macos")]
    Command::new("open").arg(&path).spawn()
        .map_err(|e| format!("Could not open cleanup location: {e}"))?;
    Ok(format!("Opened {} for manual review. CrossDiag did not delete any files.", candidate.1))
}

fn is_protected_process_name(name: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "system", "system idle process", "registry", "memory compression",
        "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe",
        "winlogon.exe", "svchost.exe", "dwm.exe", "fontdrvhost.exe", "explorer.exe",
        "init", "systemd", "kthreadd", "kworker", "dbus-daemon", "udevd",
        "systemd-journald", "systemd-logind", "launchd", "kernel_task", "windowserver",
    ];
    PROTECTED.iter().any(|protected| protected.eq_ignore_ascii_case(name.trim()))
}

#[tauri::command]
pub fn terminate_process(pid: u32, expected_name: String) -> Result<String, String> {
    let expected = expected_name.trim();
    if expected.is_empty() || expected.len() > 260 { return Err("Invalid process name.".into()); }
    if pid == std::process::id() {
        return Err("CrossDiag cannot terminate its own process from the process manager.".into());
    }
    if is_protected_process_name(expected) {
        return Err("CrossDiag blocks termination of protected operating-system processes.".into());
    }
    let mut system = System::new_all();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let process_id = sysinfo::Pid::from_u32(pid);
    let process = system.process(process_id).ok_or("The process is no longer running.")?;
    let current_name = process.name().to_string_lossy();
    if !current_name.eq_ignore_ascii_case(expected) {
        return Err("The process name changed or PID was reused. Refresh the process list before retrying.".into());
    }
    if !process.kill() { return Err("The operating system refused to terminate this process.".into()); }
    Ok(format!("Termination signal sent to {expected} (PID {pid}). Save work before ending processes; the process may take time to exit."))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_target_validation_rejects_option_and_shell_injection_shapes() {
        assert!(valid_network_target("example.com"));
        assert!(valid_network_target("192.168.1.1"));
        assert!(!valid_network_target("-c"));
        assert!(!valid_network_target("example.com;whoami"));
        assert!(!valid_network_target("bad host"));
        assert!(!valid_network_target("192.168.1.0/24"));
    }
    #[test]
    fn private_network_range_is_bounded_and_restricted() {
        assert_eq!(parse_private_cidr("192.168.1.0/24").unwrap().len(), 254);
        assert_eq!(parse_private_cidr("10.0.0.0/30").unwrap().len(), 2);
        assert!(parse_private_cidr("8.8.8.0/24").is_err());
        assert!(parse_private_cidr("127.0.0.0/24").is_err());
        assert!(parse_private_cidr("192.168.1.0/16").is_err());
        assert!(parse_private_cidr("192.168.1.0/23").is_err());
        assert!(parse_private_cidr("192.168.1.0/24;whoami").is_err());
    }
    #[test]
    fn monitor_preferences_are_bounded() {
        assert!(validate_monitor_preferences(MonitorPreferences::default()).is_ok());
        let mut invalid = MonitorPreferences::default();
        invalid.sample_interval_ms = 10;
        assert!(validate_monitor_preferences(invalid).is_err());
    }

    #[test]
    fn critical_processes_are_protected_case_insensitively() {
        for name in ["System", "svchost.exe", "LSASS.EXE", "systemd", "launchd", "WindowServer"] {
            assert!(is_protected_process_name(name), "{name} should be protected");
        }
        for name in ["notepad.exe", "firefox", "code", "my-worker"] {
            assert!(!is_protected_process_name(name), "{name} should remain selectable");
        }
    }
}
