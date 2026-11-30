import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const rust = await readFile(new URL("../src-tauri/src/unified_management.rs", import.meta.url), "utf8");
const desktop = await readFile(new URL("../src/lib/desktop.ts", import.meta.url), "utf8");
const app = await readFile(new URL("../src/App.tsx", import.meta.url), "utf8");
const page = await readFile(new URL("../src/components/UnifiedManagementPage.tsx", import.meta.url), "utf8");

test("unified management command surface is present in native backend", () => {
  for (const name of [
    "get_live_metrics", "get_live_metrics_history", "get_monitor_preferences",
    "save_monitor_preferences", "record_monitor_alert", "get_monitor_alerts", "run_network_diagnostic",
    "get_network_neighbours", "scan_private_host_ports", "discover_private_network",
    "get_startup_entries", "get_installed_applications", "get_power_profiles",
    "set_power_profile", "get_system_utilities", "launch_system_utility", "scan_cleanup_candidates", "open_cleanup_location",
    "open_system_settings_page", "open_vendor_support", "terminate_process"
  ]) {
    assert.match(rust, new RegExp("fn\\s+" + name + "\\s*\\("), name);
    assert.match(desktop, new RegExp('invoke<[^>]+>\\("' + name + '"'), "frontend wrapper for " + name);
  }
});

test("monitor alerts are persisted and surfaced in the live dashboard", () => {
  assert.match(rust, /pub fn get_monitor_alerts/);
  assert.match(rust, /SELECT id, created_at, severity, alert_code, message FROM monitor_alerts/);
  assert.match(desktop, /invoke<MonitorAlert\[]>\("get_monitor_alerts"/);
  assert.match(page, /getMonitorAlerts\(50\)/);
  assert.match(page, /Recent system alerts/);
  assert.match(page, /Persisted locally in SQLite/);
});

test("network discovery is restricted to RFC1918 private IPv4 /24 through /30", () => {
  assert.match(rust, /\(24\.\.=30\)\.contains\(&bits\)/);
  assert.match(rust, /fn is_private_ipv4\(ip: Ipv4Addr\) -> bool \{\s*\/\/ Network discovery accepts RFC1918 ranges only[\s\S]*?ip\.is_private\(\)/);
  assert.match(rust, /127\.0\.0\.0\/24/);
  assert.match(rust, /COMMON_PORTS/);
  assert.match(rust, /Duration::from_millis\(140\)/);
  assert.match(rust, /Scan only networks you own or are authorized to assess/);
});

test("network tool selectors are fixed and target names are validated", () => {
  assert.match(rust, /"ping"\s*=>/);
  assert.match(rust, /"dns_lookup"\s*=>/);
  assert.match(rust, /"traceroute"\s*=>/);
  assert.match(rust, /valid_network_target\(&target\)/);
  assert.match(rust, /Only ping, DNS lookup and traceroute are supported/);
});

test("monitor preferences and history are persisted through the existing local SQLite database", () => {
  assert.match(rust, /crossdiag\.sqlite3/);
  assert.match(rust, /CREATE TABLE IF NOT EXISTS monitor_samples/);
  assert.match(rust, /CREATE TABLE IF NOT EXISTS monitor_alerts/);
  assert.match(rust, /INSERT INTO app_settings/);
  assert.match(rust, /HISTORY_LIMIT/);
});

test("startup and installed application inventories remain read-only", () => {
  assert.match(rust, /Win32_StartupCommand/);
  assert.match(rust, /\.config\/autostart/);
  assert.match(rust, /LaunchAgents/);
  assert.match(rust, /Windows uninstall registry/);
  assert.match(rust, /dpkg package database/);
  assert.match(rust, /macOS Applications directory/);
  assert.match(app, /Read-only installed application inventory/);
  assert.match(page, /CrossDiag does not directly edit registry keys, startup files or launchd jobs/);
});

test("power changes require an existing supported profile and fixed identifiers", () => {
  assert.match(rust, /powercfg/);
  assert.match(rust, /powerprofilesctl/);
  assert.match(rust, /This power profile is not available on this computer/);
  assert.match(rust, /Invalid Windows power plan identifier/);
});

test("cleanup analysis is bounded and review-only", () => {
  assert.match(rust, /pub async fn scan_cleanup_candidates/);
  assert.match(rust, /pub fn open_cleanup_location/);
  assert.match(rust, /entry_budget/);
  assert.match(rust, /5_000_usize/);
  assert.match(rust, /kind\.is_symlink\(\)/);
  assert.match(rust, /review_only: true/);
  assert.match(rust, /does not delete, truncate or move any files/);
  assert.match(rust, /Only predefined user cache\/temp folders can be opened/);
  assert.match(desktop, /invoke<CleanupScanReport>\("scan_cleanup_candidates"\)/);
  assert.match(desktop, /invoke<string>\("open_cleanup_location"/);
  assert.match(app, /active === "maintenance"/);
});

test("network subprocesses use the bounded shared runner", () => {
  assert.match(rust, /super::run_command\(program, arguments, 20\)/);
  assert.match(rust, /run_fixed_command/);
});

test("system utility and vendor launchers accept fixed catalog IDs", () => {
  assert.match(rust, /utility_catalog\(\)/);
  assert.match(rust, /Unknown system utility/);
  assert.match(rust, /Unknown vendor support profile/);
  assert.match(rust, /support\.lenovo\.com/);
  assert.match(rust, /support\.hp\.com/);
  assert.match(rust, /support\.apple\.com/);
});

test("Live Monitor also surfaces supported GPU, thermal and battery readings", () => {
  assert.match(desktop, /invoke<HardwareDiagnostics>\("get_hardware_diagnostics"\)/);
  assert.match(page, /getHardwareDiagnostics/);
  assert.match(page, /hardwareTimer = window\.setInterval[\s\S]*?20_000/);
  assert.match(page, /GPU telemetry/);
  assert.match(page, /Hardware sensors/);
  assert.match(page, /capacity retention/);
  assert.match(page, /Missing sensors do not mean the component is faulty/);
});

test("all new management pages are reachable from the main navigation", () => {
  for (const section of ["monitor", "network", "device-control", "applications", "startup", "assistant", "utilities"]) {
    assert.match(app, new RegExp('id: "' + section + '"'));
    assert.match(app, new RegExp('active === "' + section + '"'));
  }
  assert.match(app, /UnifiedManagementPage/);
  assert.match(app, /id: "maintenance"/);
});
