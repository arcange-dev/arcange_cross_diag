import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Activity, ArrowDown, ArrowUp, BrainCircuit, Boxes, CheckCircle2,
  Cpu, ExternalLink, Gauge, HardDrive, Laptop, MemoryStick, Network, Package, Power,
  RefreshCw, Router, Search, Settings2, ShieldAlert, ShieldCheck, Timer, TerminalSquare,
  Wifi, XCircle
} from "lucide-react";
import {
  discoverPrivateNetwork, getHardwareDiagnostics, getInstalledApplications, getLiveMetrics, getLiveMetricsHistory,
  getMonitorAlerts, getMonitorPreferences, getNetworkNeighbours, getPowerProfiles, getStartupEntries,
  getSystemUtilities, launchSystemUtility, openSystemSettingsPage, openVendorSupport,
  recordMonitorAlert, runNetworkDiagnostic, saveMonitorPreferences, scanPrivateHostPorts,
  scanCleanupCandidates, openCleanupLocation, setPowerProfile, terminateProcess,
  type HardwareDiagnostics, type InstalledApplication, type LiveMetricsSnapshot, type MonitorAlert, type MonitorPreferences,
  type NetworkDiagnosticResult, type NetworkDiscoveryResult, type NetworkNeighbour,
  type PowerProfileReport, type StartupEntry, type SystemUtility, type LocalPortScanResult, type CleanupScanReport
} from "../lib/desktop";

export type UnifiedManagementPage = "live" | "network" | "applications" | "startup" | "utilities" | "device" | "assistant" | "maintenance";

const defaultPreferences: MonitorPreferences = {
  sample_interval_ms: 1200, cpu_alert_percent: 90, cpu_sustain_seconds: 30,
  memory_available_alert_percent: 10, memory_sustain_seconds: 15, alerts_enabled: true
};

function bytes(value: number): string {
  if (!Number.isFinite(value) || value < 0) return "Not reported";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let amount = value, index = 0;
  while (amount >= 1024 && index < units.length - 1) { amount /= 1024; index++; }
  return amount.toFixed(index > 1 ? 1 : 0) + " " + units[index];
}
function percent(value: number, total: number): number {
  return total > 0 ? Math.max(0, Math.min(100, value / total * 100)) : 0;
}
function messageOf(error: unknown): string { return error instanceof Error ? error.message : String(error); }

export function UnifiedManagementPage({ page }: { page: UnifiedManagementPage }) {
  const [metrics, setMetrics] = useState<LiveMetricsSnapshot | null>(null);
  const [hardwareDiagnostics, setHardwareDiagnostics] = useState<HardwareDiagnostics | null>(null);
  const [history, setHistory] = useState<LiveMetricsSnapshot[]>([]);
  const [alerts, setAlerts] = useState<MonitorAlert[]>([]);
  const [preferences, setPreferences] = useState<MonitorPreferences>(defaultPreferences);
  const [preferencesMessage, setPreferencesMessage] = useState("");
  const [apps, setApps] = useState<InstalledApplication[]>([]);
  const [startup, setStartup] = useState<StartupEntry[]>([]);
  const [utilities, setUtilities] = useState<SystemUtility[]>([]);
  const [power, setPower] = useState<PowerProfileReport | null>(null);
  const [cleanup, setCleanup] = useState<CleanupScanReport | null>(null);
  const [neighbours, setNeighbours] = useState<NetworkNeighbour[]>([]);
  const [target, setTarget] = useState("1.1.1.1");
  const [networkTool, setNetworkTool] = useState<"ping" | "dns_lookup" | "traceroute">("ping");
  const [networkResult, setNetworkResult] = useState<NetworkDiagnosticResult | null>(null);
  const [portResult, setPortResult] = useState<LocalPortScanResult | null>(null);
  const [cidr, setCidr] = useState("192.168.1.0/24");
  const [discovery, setDiscovery] = useState<NetworkDiscoveryResult | null>(null);
  const [search, setSearch] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [symptom, setSymptom] = useState("");
  const [assistantText, setAssistantText] = useState("");
  const [vendor, setVendor] = useState("lenovo");
  const [terminatingPid, setTerminatingPid] = useState<number | null>(null);
  const cpuHighSince = useRef<number | null>(null);
  const memoryLowSince = useRef<number | null>(null);
  const lastAlertAt = useRef<Record<string, number>>({});

  const pollMetrics = useCallback(async () => {
    const sample = await getLiveMetrics();
    setMetrics(sample);
    setHistory((items) => [...items.slice(-119), sample]);
    const now = Date.now();
    const freePercent = percent(sample.available_memory_bytes, sample.total_memory_bytes);
    const checks = [
      { key: "cpu_sustained_high", active: sample.cpu_usage_percent >= preferences.cpu_alert_percent, seconds: preferences.cpu_sustain_seconds, since: cpuHighSince, text: "CPU load remains above " + preferences.cpu_alert_percent + "% for " + preferences.cpu_sustain_seconds + " seconds. Review high-usage processes and cooling evidence." },
      { key: "memory_available_low", active: freePercent <= preferences.memory_available_alert_percent, seconds: preferences.memory_sustain_seconds, since: memoryLowSince, text: "Available memory is at or below " + preferences.memory_available_alert_percent + "%. Review memory-heavy processes and commit pressure." }
    ];
    for (const check of checks) {
      if (!check.active) { check.since.current = null; continue; }
      if (check.since.current === null) check.since.current = now;
      if (preferences.alerts_enabled && (now - check.since.current) / 1000 >= check.seconds && now - (lastAlertAt.current[check.key] ?? 0) > 60_000) {
        lastAlertAt.current[check.key] = now;
        setNotice(check.text);
        void recordMonitorAlert("warning", check.key, check.text)
          .then(() => getMonitorAlerts(50))
          .then(setAlerts)
          .catch(() => undefined);
      }
    }
    return sample;
  }, [preferences]);

  const loadStartup = useCallback(async () => {
    setLoading(true); setError(null);
    try { setStartup(await getStartupEntries()); } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const loadApps = useCallback(async () => {
    setLoading(true); setError(null);
    try { setApps(await getInstalledApplications()); } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const loadUtilities = useCallback(async () => {
    setLoading(true); setError(null);
    try { setUtilities(await getSystemUtilities()); } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const loadPower = useCallback(async () => {
    setLoading(true); setError(null);
    try { setPower(await getPowerProfiles()); } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const loadCleanup = useCallback(async () => {
    setLoading(true); setError(null);
    try { setCleanup(await scanCleanupCandidates()); } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const loadNetwork = useCallback(async () => {
    setLoading(true); setError(null);
    try {
      const result = await Promise.all([getLiveMetrics(), getNetworkNeighbours()]);
      setMetrics(result[0]); setNeighbours(result[1]);
    } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  }, []);
  const refreshHardwareDiagnostics = useCallback(async () => {
    const result = await getHardwareDiagnostics();
    setHardwareDiagnostics(result);
    return result;
  }, []);

  useEffect(() => {
    setError(null); setNotice(null);
    if (page === "live") {
      let active = true;
      let pending = false;
      let hardwarePending = false;
      const hardwareTick = async () => {
        if (!active || hardwarePending) return;
        hardwarePending = true;
        try { await refreshHardwareDiagnostics(); }
        catch (e) { if (active) setError(messageOf(e)); }
        finally { hardwarePending = false; }
      };
      const tick = async () => {
        if (!active || pending) return;
        pending = true;
        try { await pollMetrics(); } catch (e) { if (active) setError(messageOf(e)); }
        finally { pending = false; }
      };
      void Promise.all([getMonitorPreferences(), getLiveMetricsHistory(90), getMonitorAlerts(50)])
        .then(([saved, stored, storedAlerts]) => { if (active) { setPreferences(saved); setHistory(stored); setAlerts(storedAlerts); } })
        .catch((e) => { if (active) setError(messageOf(e)); });
      void tick();
      void hardwareTick();
      const timer = window.setInterval(() => { void tick(); }, preferences.sample_interval_ms);
      const hardwareTimer = window.setInterval(() => { void hardwareTick(); }, 20_000);
      return () => { active = false; window.clearInterval(timer); window.clearInterval(hardwareTimer); };
    }
    if (page === "network") { void loadNetwork(); return; }
    if (page === "applications") { void loadApps(); return; }
    if (page === "startup") { void loadStartup(); return; }
    if (page === "utilities") { void loadUtilities(); return; }
    if (page === "device") { void loadPower(); return; }
    if (page === "maintenance") { void loadCleanup(); return; }
  }, [page, preferences.sample_interval_ms, pollMetrics, loadNetwork, loadApps, loadStartup, loadUtilities, loadPower, loadCleanup, refreshHardwareDiagnostics]);

  const savePreferences = async () => {
    setLoading(true); setPreferencesMessage("");
    try { const saved = await saveMonitorPreferences(preferences); setPreferences(saved); setPreferencesMessage("Monitoring preferences saved to local SQLite."); }
    catch (e) { setPreferencesMessage(messageOf(e)); }
    finally { setLoading(false); }
  };
  const runNetwork = async () => {
    setLoading(true); setError(null); setNetworkResult(null);
    try { setNetworkResult(await runNetworkDiagnostic(networkTool, target)); }
    catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };
  const runPorts = async () => {
    if (!window.confirm("Check the fixed common TCP ports on " + target + "? Only loopback/private IPs are accepted. Continue only for a device you own or are authorized to assess.")) return;
    setLoading(true); setError(null); setPortResult(null);
    try { setPortResult(await scanPrivateHostPorts(target)); }
    catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };
  const runDiscovery = async () => {
    if (!window.confirm("Discover responsive devices in " + cidr + "? Only private IPv4 ranges /24 to /30 are accepted. Scan only your own or an authorized network.")) return;
    setLoading(true); setError(null); setDiscovery(null);
    try { setDiscovery(await discoverPrivateNetwork(cidr)); }
    catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };
  const openUtility = async (id: string) => {
    setLoading(true); setError(null);
    try { setNotice(await launchSystemUtility(id)); }
    catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };
  const changePower = async (id: string) => {
    if (!window.confirm("Change the active system power profile? This may affect performance, battery runtime and thermal behavior.")) return;
    setLoading(true); setError(null);
    try { setNotice(await setPowerProfile(id)); await loadPower(); }
    catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };
  const openSettings = async (key: "power" | "display" | "network" | "sound" | "camera" | "privacy" | "bluetooth" | "updates" | "startup" | "apps") => {
    try { setNotice(await openSystemSettingsPage(key)); }
    catch (e) { setError(messageOf(e)); }
  };
  const askVendor = async () => {
    try { setNotice(await openVendorSupport(vendor as "lenovo" | "hp" | "dell" | "asus" | "acer" | "msi" | "apple" | "microsoft" | "generic")); }
    catch (e) { setError(messageOf(e)); }
  };
  const endProcess = async (pid: number, name: string) => {
    if (!window.confirm("End " + name + " (PID " + pid + ")? Unsaved work may be lost. Continue only if you recognize the application.")) return;
    setTerminatingPid(pid); setError(null);
    try { setNotice(await terminateProcess(pid, name)); await pollMetrics(); }
    catch (e) { setError(messageOf(e)); }
    finally { setTerminatingPid(null); }
  };
  const visibleApps = useMemo(() => {
    const q = search.trim().toLowerCase();
    return q ? apps.filter((item) => (item.name + " " + (item.version ?? "") + " " + (item.publisher ?? "")).toLowerCase().includes(q)) : apps;
  }, [apps, search]);
  const visibleStartup = useMemo(() => {
    const q = search.trim().toLowerCase();
    return q ? startup.filter((item) => (item.name + " " + item.location + " " + (item.command_summary ?? "")).toLowerCase().includes(q)) : startup;
  }, [startup, search]);
  const downloadRate = metrics?.network_interfaces.reduce((sum, item) => sum + item.received_bytes_per_sec, 0) ?? 0;
  const uploadRate = metrics?.network_interfaces.reduce((sum, item) => sum + item.transmitted_bytes_per_sec, 0) ?? 0;
  const usedMemory = metrics ? percent(metrics.used_memory_bytes, metrics.total_memory_bytes) : 0;
  const availableMemory = metrics ? percent(metrics.available_memory_bytes, metrics.total_memory_bytes) : 0;

  const runAssistant = async () => {
    setLoading(true); setError(null); setAssistantText("");
    try {
      const [sample, system] = await Promise.all([
        getLiveMetrics(),
        import("../lib/desktop").then((api) => api.getSystemSnapshot())
      ]);
      const notes: string[] = [];
      const query = symptom.toLowerCase();
      if (sample.cpu_usage_percent >= 85) notes.push("Current CPU utilization is " + sample.cpu_usage_percent.toFixed(1) + "%. Review the top processes and compare with an idle sample.");
      if (sample.total_memory_bytes > 0 && sample.available_memory_bytes / sample.total_memory_bytes < 0.12) notes.push("Available RAM is " + (sample.available_memory_bytes / sample.total_memory_bytes * 100).toFixed(1) + "%. Check memory-heavy applications and commit/swap pressure.");
      if (/crash|bsod|blue screen|bugcheck|whea/.test(query)) notes.push("High CPU/RAM usage alone cannot predict a BSOD. Review BugCheck, WHEA-Logger, driver and storage events around the crash time; preserve crash dumps before changing drivers.");
      if (/hot|heat|fan|temperature|thermal/.test(query)) notes.push("Review supported CPU/GPU/NVMe temperatures and hardware-reported limits. An unavailable sensor does not prove a cooling failure.");
      if (/wifi|internet|network|dns/.test(query)) notes.push("Separate local gateway reachability, DNS lookup, traceroute and neighbor-cache evidence. Do not assume a failed ping proves an adapter fault.");
      if (/disk|ssd|hdd|storage/.test(query)) notes.push("Run a SMART scan, review raw drive warnings and back up important data before repair operations.");
      if (!notes.length) notes.push("Collect fresh live metrics and hardware diagnostics while the symptom is occurring. This local rule-based assistant will not invent a fault when evidence is insufficient.");
      setAssistantText("PC: " + system.os_name + " " + system.os_version + " · " + system.manufacturer + " " + system.model + "\n\n" + notes.join("\n\n"));
    } catch (e) { setError(messageOf(e)); }
    finally { setLoading(false); }
  };

  return <div className="unified-page">
    {error && <div className="inline-error"><XCircle size={15}/>{error}</div>}
    {notice && <div className="monitor-message"><ShieldCheck size={15}/>{notice}</div>}

    {page === "live" && <>
      <section className="unified-hero"><div><span className="eyebrow">CROSSDIAG MONITOR</span><h2>See what your PC is doing — right now.</h2><p>Native CPU, memory, process and network telemetry. Sustained warning rules are stored locally in SQLite.</p></div><div className="unified-live-tag"><span/> LIVE SAMPLING</div></section>
      <div className="unified-metrics">
        <Metric title="CPU utilization" value={metrics ? metrics.cpu_usage_percent.toFixed(1) + "%" : "—"} detail={(metrics?.cpu_cores.length ?? 0) + " logical processors"} percentValue={metrics?.cpu_usage_percent ?? 0} icon={<Cpu/>}/>
        <Metric title="Memory used" value={metrics ? usedMemory.toFixed(1) + "%" : "—"} detail={bytes(metrics?.used_memory_bytes ?? 0) + " / " + bytes(metrics?.total_memory_bytes ?? 0)} percentValue={usedMemory} icon={<MemoryStick/>}/>
        <Metric title="Network download" value={bytes(downloadRate) + "/s"} detail="Reported interface receive rates" percentValue={Math.min(100, downloadRate / 1_000_000 * 10)} icon={<ArrowDown/>}/>
        <Metric title="Network upload" value={bytes(uploadRate) + "/s"} detail="Reported interface transmit rates" percentValue={Math.min(100, uploadRate / 1_000_000 * 10)} icon={<ArrowUp/>}/>
      </div>
      <div className="unified-grid-two">
        <TrendCard title="CPU trend" values={history.map(item=>item.cpu_usage_percent)} />
        <TrendCard title="Memory trend" values={history.map(item=>percent(item.used_memory_bytes,item.total_memory_bytes))} />
      </div>
      {preferences.alerts_enabled && <div className="unified-callout"><ShieldCheck size={18}/><div><strong>System stability guardrails enabled</strong><span>Alerts require sustained CPU load or low available RAM. These are early-warning signals, not BSOD predictions or proof of hardware failure.</span></div></div>}
      <section className="panel unified-panel"><header><div><h3><Thermometer size={17}/> GPU, thermal & battery telemetry</h3><p>Read-only values from the existing hardware diagnostic providers; refresh every 20 seconds while Live Monitor is open.</p></div><button className="subtle-button" disabled={loading} onClick={()=>void refreshHardwareDiagnostics().catch(e=>setError(messageOf(e)))}><RefreshCw size={14}/> Refresh sensors</button></header>
        <div className="unified-grid-two">
          <div>
            <strong className="unified-subheading">GPU telemetry</strong>
            {hardwareDiagnostics?.gpu_telemetry.length ? hardwareDiagnostics.gpu_telemetry.map((gpu,index)=><article className="unified-list-row" key={gpu.name+index}><div><strong>{gpu.name}</strong><span>{gpu.source}</span><small>GPU load: {gpu.utilization_percent===null?"Not reported":gpu.utilization_percent.toFixed(1)+"%"} · VRAM: {gpu.memory_used_mib===null?"Not reported":gpu.memory_used_mib+" / "+(gpu.memory_total_mib??"?")+" MiB"}</small><small>Temperature: {gpu.temperature_c===null?"Not reported":gpu.temperature_c+" °C"} · Clock: {gpu.graphics_clock_mhz===null?"Not reported":gpu.graphics_clock_mhz+" MHz"} · Power: {gpu.power_draw_watts===null?"Not reported":gpu.power_draw_watts+" W"}</small></div></article>) : <div className="empty-state">No GPU telemetry provider returned a supported live reading. GPU inventory is available in Hardware Diagnostics.</div>}
          </div>
          <div>
            <strong className="unified-subheading">Hardware sensors</strong>
            {hardwareDiagnostics?.sensors.length ? hardwareDiagnostics.sensors.slice(0,16).map((sensor,index)=><article className="unified-list-row" key={sensor.name+sensor.source+index}><div><strong>{sensor.name}</strong><span>{sensor.category} · {sensor.source}</span></div><div className="unified-row-action"><em>{Number.isFinite(sensor.value)?sensor.value.toFixed(1)+" "+sensor.unit:"Not reported"}</em><small>{sensor.status}</small></div></article>) : <div className="empty-state">No supported temperature/fan sensors were returned. Missing sensors do not mean the component is faulty.</div>}
          </div>
        </div>
        <div className="unified-small-note">{hardwareDiagnostics?.batteries.length ? hardwareDiagnostics.batteries.map((battery,index)=><span key={battery.name+index}>{battery.name}: charge {battery.charge_percent===null?"unknown":battery.charge_percent+"%"} · capacity retention {battery.health_percent===null?"unknown":battery.health_percent+"%"} · {battery.source}. </span>) : "No battery telemetry was returned (common on desktops)."}</div>
        {hardwareDiagnostics?.limitations.slice(0,5).map(item=><p className="unified-small-note" key={item}>{item}</p>)}
      </section>
      <div className="unified-grid-two">
        <section className="panel unified-panel"><header><div><h3><Activity size={17}/> Per-core activity</h3><p>Values reported by the local OS sampler.</p></div><button className="subtle-button" onClick={() => void pollMetrics()}><RefreshCw size={14}/> Refresh</button></header>
          {metrics?.cpu_cores.length ? <div className="unified-core-list">{metrics.cpu_cores.map((core,index)=><div key={core.name + index}><div><strong>{core.name || "Core " + (index+1)}</strong><span>{core.usage_percent.toFixed(1)}% · {core.frequency_mhz.toLocaleString()} MHz</span></div><div className="unified-track"><i style={{width:Math.max(0,Math.min(100,core.usage_percent)) + "%"}}/></div></div>)}</div> : <div className="empty-state">Waiting for a CPU sample.</div>}
          <div className="unified-small-note">Available memory: {bytes(metrics?.available_memory_bytes ?? 0)} ({availableMemory.toFixed(1)}%) · Swap used: {bytes(metrics?.used_swap_bytes ?? 0)}</div>
        </section>
        <section className="panel unified-panel"><header><div><h3><Gauge size={17}/> Alert preferences</h3><p>Saved locally in CrossDiag SQLite.</p></div></header>
          <div className="unified-settings-grid">
            <label>CPU threshold %<input type="number" min={70} max={100} value={preferences.cpu_alert_percent} onChange={(e)=>setPreferences(v=>({...v,cpu_alert_percent:Number(e.target.value)}))}/></label>
            <label>CPU duration sec<input type="number" min={10} max={300} value={preferences.cpu_sustain_seconds} onChange={(e)=>setPreferences(v=>({...v,cpu_sustain_seconds:Number(e.target.value)}))}/></label>
            <label>Available RAM %<input type="number" min={5} max={30} value={preferences.memory_available_alert_percent} onChange={(e)=>setPreferences(v=>({...v,memory_available_alert_percent:Number(e.target.value)}))}/></label>
            <label>RAM duration sec<input type="number" min={5} max={300} value={preferences.memory_sustain_seconds} onChange={(e)=>setPreferences(v=>({...v,memory_sustain_seconds:Number(e.target.value)}))}/></label>
          </div>
          <div className="unified-actions"><label><input type="checkbox" checked={preferences.alerts_enabled} onChange={(e)=>setPreferences(v=>({...v,alerts_enabled:e.target.checked}))}/> Enable warnings</label><button className="primary-button" onClick={() => void savePreferences()}><ShieldCheck size={14}/> Save preferences</button></div>
          {preferencesMessage && <p className="unified-small-note">{preferencesMessage}</p>}
        </section>
      </div>
      <section className="panel unified-panel"><header><div><h3><ShieldAlert size={17}/> Recent system alerts</h3><p>Persisted locally in SQLite; newest alerts appear first.</p></div><span className="tiny-tag">{alerts.length} STORED</span></header>
        {alerts.length ? alerts.slice(0,12).map(alert=><article className="unified-list-row" key={alert.id}><div><strong>{alert.alert_code.replaceAll("_"," ")}</strong><span>{alert.message}</span><small>{alert.created_at}</small></div><em className={alert.severity==="critical"?"alert-critical":alert.severity==="warning"?"alert-warning":"alert-info"}>{alert.severity.toUpperCase()}</em></article>) : <div className="empty-state">No sustained CPU or memory alerts have been recorded yet.</div>}
      </section>
      <section className="panel unified-panel"><header><div><h3><Activity size={17}/> Top processes</h3><p>Ending a process can lose unsaved work. Review the name before proceeding.</p></div><span className="tiny-tag">TOP 20</span></header>
        <div className="table-scroll"><table className="unified-table"><thead><tr><th>Process</th><th>PID</th><th>CPU</th><th>Memory</th><th>Status</th><th/></tr></thead><tbody>{metrics?.processes.map(p=><tr key={p.pid + "-" + p.name}><td>{p.name || "Unknown"}</td><td>{p.pid}</td><td>{p.cpu_percent.toFixed(1)}%</td><td>{bytes(p.memory_bytes)}</td><td>{p.status}</td><td><button className="danger-link" disabled={terminatingPid===p.pid} onClick={() => void endProcess(p.pid,p.name)}>{terminatingPid===p.pid?"Ending…":"End task"}</button></td></tr>)}</tbody></table></div>
      </section>
      <div className="unified-small-note">Sampling interval: {preferences.sample_interval_ms} ms · local display buffer: {history.length} samples. Process visibility depends on OS permissions. CrossDiag does not run stress tests automatically.</div>
    </>}

    {page === "network" && <>
      <section className="unified-hero"><div><span className="eyebrow">NETWORK INTELLIGENCE</span><h2>Understand your local network.</h2><p>Throughput, connectivity, neighbor cache and limited private-LAN discovery.</p></div><Wifi size={32}/></section>
      <div className="unified-metrics">
        <Metric title="Download" value={bytes(downloadRate)+"/s"} detail="All reported interfaces" percentValue={Math.min(100,downloadRate/1_000_000*10)} icon={<ArrowDown/>}/>
        <Metric title="Upload" value={bytes(uploadRate)+"/s"} detail="All reported interfaces" percentValue={Math.min(100,uploadRate/1_000_000*10)} icon={<ArrowUp/>}/>
        <Metric title="Interfaces" value={String(metrics?.network_interfaces.length ?? 0)} detail="Physical and virtual adapters" percentValue={metrics?.network_interfaces.length ? 100 : 0} icon={<Network/>}/>
        <Metric title="Cached neighbors" value={String(neighbours.length)} detail="OS ARP/neighbor cache" percentValue={Math.min(100,neighbours.length*5)} icon={<Router/>}/>
      </div>
      <div className="unified-grid-two">
        <section className="panel unified-panel"><header><div><h3><Wifi size={17}/> Connectivity tests</h3><p>Fixed native tools, not arbitrary shell input.</p></div></header>
          <label>Test<select value={networkTool} onChange={e=>setNetworkTool(e.target.value as typeof networkTool)}><option value="ping">Ping</option><option value="dns_lookup">DNS lookup</option><option value="traceroute">Traceroute</option></select></label>
          <label>Hostname or IP<input maxLength={253} value={target} onChange={e=>setTarget(e.target.value)} placeholder="example.com or 192.168.1.1"/></label>
          <button className="primary-button" disabled={loading} onClick={()=>void runNetwork()}><Activity size={15}/> Run diagnostic</button>
          {networkResult && <div className="unified-output"><strong>{networkResult.tool} · {networkResult.target} · exit {networkResult.exit_code ?? "unknown"}</strong><pre>{networkResult.output || "No output returned."}</pre>{networkResult.limitations.map(v=><small key={v}>{v}</small>)}</div>}
        </section>
        <section className="panel unified-panel"><header><div><h3><Network size={17}/> Authorized private host port check</h3><p>Only common TCP ports on loopback/private addresses.</p></div></header>
          <label>Private IP<input maxLength={64} value={target} onChange={e=>setTarget(e.target.value)}/></label>
          <button className="warning-button" disabled={loading} onClick={()=>void runPorts()}><ShieldCheck size={15}/> Check common ports</button>
          {portResult && <div className="unified-results">{portResult.findings.map(f=><div key={f.port}><span>{f.port} · {f.service}</span><strong>{f.open?"Open":"Not detected"}</strong></div>)}</div>}
        </section>
      </div>
      <section className="panel unified-panel"><header><div><h3><Router size={17}/> Private network discovery</h3><p>RFC1918 /24–/30 ranges. Scan only networks you own or are authorized to assess.</p></div></header>
        <div className="unified-inline"><label>Private IPv4 CIDR<input maxLength={32} value={cidr} onChange={e=>setCidr(e.target.value)}/></label><button className="warning-button" disabled={loading} onClick={()=>void runDiscovery()}><Network size={15}/> Discover devices</button></div>
        {discovery && <><div className="unified-small-note">{discovery.discovered_hosts.length} responsive host(s) · {discovery.addresses_checked} addresses checked · {discovery.cidr}</div><div className="table-scroll"><table className="unified-table"><thead><tr><th>IP</th><th>Responsive ports</th></tr></thead><tbody>{discovery.discovered_hosts.map(h=><tr key={h.ip_address}><td>{h.ip_address}</td><td>{h.responsive_tcp_ports.join(", ")}</td></tr>)}</tbody></table></div></>}
      </section>
      <section className="panel unified-panel"><header><div><h3><Router size={17}/> Neighbor cache</h3><p>Devices already present in the OS ARP/neighbor cache.</p></div><button className="subtle-button" onClick={()=>void loadNetwork()}><RefreshCw size={14}/> Refresh</button></header><div className="table-scroll"><table className="unified-table"><thead><tr><th>IP</th><th>MAC</th><th>Interface</th><th>State</th></tr></thead><tbody>{neighbours.map(n=><tr key={n.ip_address}><td>{n.ip_address}</td><td>{n.mac_address??"Not reported"}</td><td>{n.interface??"—"}</td><td>{n.state??"Cached"}</td></tr>)}</tbody></table></div></section>
    </>}

    {page === "applications" && <>
      <section className="unified-hero"><div><span className="eyebrow">SOFTWARE MANAGEMENT</span><h2>Your installed applications.</h2><p>Read-only inventory from Windows uninstall registry, Linux package database or macOS Applications folders.</p></div><Package size={32}/></section>
      <div className="unified-inline"><label className="search-field"><Search size={15}/><input value={search} onChange={e=>setSearch(e.target.value)} placeholder="Search name, version or publisher…"/></label><button className="primary-button" onClick={()=>void openSettings("apps")}><ExternalLink size={14}/> Open native app manager</button><button className="subtle-button" onClick={()=>void loadApps()}><RefreshCw size={14}/> Refresh</button></div>
      <section className="panel unified-panel"><header><div><h3><Boxes size={17}/> Installed software</h3><p>{visibleApps.length} matching application(s) out of {apps.length} found.</p></div><span className="tiny-tag">READ ONLY</span></header>
        <div className="table-scroll"><table className="unified-table"><thead><tr><th>Application</th><th>Version</th><th>Publisher</th><th>Source</th></tr></thead><tbody>{visibleApps.map((app,i)=><tr key={app.name + (app.version??"") + i}><td>{app.name}</td><td>{app.version??"—"}</td><td>{app.publisher??"—"}</td><td>{app.source}</td></tr>)}</tbody></table></div>
      </section>
      <div className="unified-callout"><ShieldCheck size={17}/><div><strong>No silent uninstalling</strong><span>Remove applications through OS app settings or the trusted package manager after reviewing the selected package.</span></div></div>
    </>}

    {page === "startup" && <>
      <section className="unified-hero"><div><span className="eyebrow">STARTUP & LOGIN</span><h2>Review what launches with your computer.</h2><p>Windows startup registrations, Linux XDG autostart and macOS LaunchAgents/Daemons.</p></div><Timer size={32}/></section>
      <div className="unified-inline"><label className="search-field"><Search size={15}/><input value={search} onChange={e=>setSearch(e.target.value)} placeholder="Search startup item or location…"/></label><button className="primary-button" onClick={()=>void openSettings("startup")}><ExternalLink size={14}/> Native startup settings</button><button className="subtle-button" onClick={()=>void loadStartup()}><RefreshCw size={14}/> Refresh</button></div>
      <section className="panel unified-panel"><header><div><h3><Timer size={17}/> Startup entries</h3><p>{visibleStartup.length} matching entries. Unknown states are not guessed.</p></div></header>
        {visibleStartup.map((entry,i)=><article className="unified-list-row" key={entry.location + i}><div><strong>{entry.name}</strong><span>{entry.location}</span><small>{entry.source}</small>{entry.command_summary&&<code>{entry.command_summary}</code>}</div><em>{entry.enabled===true?"Reported enabled":entry.enabled===false?"Reported disabled":"State unknown"}</em></article>)}
        {!visibleStartup.length&&<div className="empty-state">No startup registrations found or inventory is unavailable.</div>}
      </section>
      <div className="unified-callout"><ShieldCheck size={17}/><div><strong>Changes are handed to the OS</strong><span>CrossDiag does not directly edit registry keys, startup files or launchd jobs. Use the native manager for changes.</span></div></div>
    </>}

    {page === "utilities" && <>
      <section className="unified-hero"><div><span className="eyebrow">SYSTEM UTILITIES</span><h2>Open the tools built into your OS.</h2><p>Fixed allow-listed Windows, Linux and macOS utility launchers.</p></div><TerminalSquare size={32}/></section>
      <div className="unified-inline"><span className="unified-small-note">{utilities.length} catalogued utilities</span><button className="subtle-button" onClick={()=>void loadUtilities()}><RefreshCw size={14}/> Refresh</button></div>
      <div className="unified-utility-grid">{utilities.map(item=><article className="unified-utility-card" key={item.id}><div><strong>{item.name}</strong><span>{item.category}</span></div><p>{item.description}</p><small>{item.available?"Available on this system":"Not detected / may require another desktop environment"}</small><button className="primary-button" disabled={!item.available||loading} onClick={()=>void openUtility(item.id)}><ExternalLink size={14}/> Open utility</button></article>)}</div>
    </>}

    {page === "device" && <>
      <section className="unified-hero"><div><span className="eyebrow">DEVICE CONTROL CENTER</span><h2>Manage supported hardware and native settings.</h2><p>Power profiles and manufacturer support. Controls appear only where the OS or OEM exposes them.</p></div><Laptop size={32}/></section>
      <section className="panel unified-panel"><header><div><h3><Power size={17}/> Power profiles</h3><p>{power?.provider??"Checking power provider"}</p></div><button className="subtle-button" onClick={()=>void loadPower()}><RefreshCw size={14}/> Refresh</button></header>
        {power?.profiles.length ? power.profiles.map(profile=><article className="unified-list-row" key={profile.id}><div><strong>{profile.name}</strong><span>{profile.description}</span></div><div className="unified-row-action"><em>{profile.active?"Active":"Available"}</em><button className="tiny-action-button" disabled={profile.active||!power.can_change_profile||loading} onClick={()=>void changePower(profile.id)}>Apply</button></div></article>) : <div className="empty-state">{power?.limitations.join(" ")??"Loading supported profiles…"}</div>}
        {power?.limitations.map(v=><p className="unified-small-note" key={v}>{v}</p>)}
      </section>
      <section className="panel unified-panel"><header><div><h3><Settings2 size={17}/> Operating-system settings</h3><p>Open native controls exposed by this platform.</p></div></header>
        <div className="unified-settings-shortcuts">{(["power","display","network","sound","camera","privacy","bluetooth","updates","startup"] as const).map(k=><button key={k} className="subtle-button" onClick={()=>void openSettings(k)}>{k[0].toUpperCase()+k.slice(1)}</button>)}</div>
      </section>
      <section className="panel unified-panel"><header><div><h3><Laptop size={17}/> Manufacturer support</h3><p>Fan curves, charge thresholds, lighting and firmware settings remain model-dependent.</p></div></header>
        <div className="unified-inline"><label>Manufacturer<select value={vendor} onChange={e=>setVendor(e.target.value)}><option value="lenovo">Lenovo</option><option value="hp">HP</option><option value="dell">Dell</option><option value="asus">ASUS</option><option value="acer">Acer</option><option value="msi">MSI</option><option value="apple">Apple</option><option value="microsoft">Microsoft Surface</option><option value="generic">Generic</option></select></label><button className="primary-button" onClick={()=>void askVendor()}><ExternalLink size={14}/> Open official support</button></div>
      </section>
    </>}

    {page === "maintenance" && <>
      <section className="unified-hero"><div><span className="eyebrow">SAFE MAINTENANCE</span><h2>Find space you may be able to reclaim.</h2><p>CrossDiag estimates user cache and temporary-folder usage. This scan never deletes, moves or truncates files.</p></div><HardDrive size={32}/></section>
      <div className="unified-metrics">
        <Metric title="Estimated space" value={cleanup ? bytes(cleanup.total_estimated_bytes) : "—"} detail="Bounded estimate, not guaranteed reclaimable space" percentValue={0} icon={<HardDrive/>}/>
        <Metric title="Files observed" value={cleanup ? cleanup.total_estimated_files.toLocaleString() : "—"} detail="Regular files within scan limits" percentValue={0} icon={<Package/>}/>
        <Metric title="Locations" value={cleanup ? String(cleanup.candidates.length) : "—"} detail="Predefined user folders only" percentValue={0} icon={<Boxes/>}/>
        <Metric title="Mode" value="Review only" detail="No automatic file deletion" percentValue={0} icon={<ShieldCheck/>}/>
      </div>
      <section className="panel unified-panel"><header><div><h3><HardDrive size={17}/> Cleanup candidates</h3><p>Scan time: {cleanup?.scanned_at ?? "Not scanned"}</p></div><button className="primary-button" disabled={loading} onClick={()=>void loadCleanup()}><RefreshCw size={14}/> Scan locations</button></header>
        {cleanup?.candidates.map(item=><article className="unified-list-row" key={item.id}><div><strong>{item.title}</strong><span>{item.category}</span><code>{item.path}</code><small>{bytes(item.estimated_bytes)} · {item.estimated_files.toLocaleString()} files · depth {item.max_depth}</small></div><button className="subtle-button" disabled={loading} onClick={()=>void openCleanupLocation(item.id).then(setNotice).catch(e=>setError(messageOf(e)))}><ExternalLink size={14}/> Review folder</button></article>)}
        {!cleanup?.candidates.length&&<div className="empty-state">Run a scan to inspect supported user cache and temporary folders.</div>}
        {cleanup?.limitations.map(item=><p className="unified-small-note" key={item}>{item}</p>)}
      </section>
      <div className="unified-callout"><ShieldCheck size={17}/><div><strong>No automatic cleanup</strong><span>Cache and temporary files can still be in use. Review the folder, close the relevant applications and use the operating system's storage tools for deletion. System caches, browser data, Windows Update stores and restore points are deliberately excluded.</span></div></div>
    </>}

    {page === "assistant" && <>
      <section className="unified-hero"><div><span className="eyebrow">GUIDED TROUBLESHOOTING</span><h2>Describe the problem. Start with evidence.</h2><p>Local rule-based guidance; no system information is sent to an AI cloud service here.</p></div><BrainCircuit size={32}/></section>
      <section className="panel unified-panel"><header><div><h3><BrainCircuit size={17}/> What is happening?</h3><p>Include symptoms, timing and recent changes.</p></div></header><textarea className="unified-textarea" maxLength={1200} value={symptom} onChange={e=>setSymptom(e.target.value)} placeholder="Example: The computer becomes slow, memory usage rises and the fans become loud after opening several applications…"/><div className="unified-actions"><span>{symptom.length}/1200 characters</span><button className="primary-button" disabled={!symptom.trim()||loading} onClick={()=>void runAssistant()}><BrainCircuit size={15}/> Analyze local evidence</button></div></section>
      {assistantText&&<section className="panel unified-panel"><header><div><h3><CheckCircle2 size={17}/> Evidence-based guidance</h3><p>Based on the latest local system metrics.</p></div></header><pre className="unified-assistant-output">{assistantText}</pre><p className="unified-small-note">This assistant cannot guarantee BSOD prevention or diagnose every hardware failure. Verify recommendations against actual logs, sensors and vendor guidance.</p></section>}
    </>}
  </div>;
}

function TrendCard({title,values}:{title:string;values:number[]}) {
  const samples = values.slice(-90).filter(Number.isFinite);
  const current = samples.length ? Math.max(0,Math.min(100,samples[samples.length-1])) : null;
  const points = samples.map((value,index) => {
    const x = samples.length <= 1 ? 50 : index / (samples.length - 1) * 100;
    const y = 38 - Math.max(0,Math.min(100,value)) / 100 * 34;
    return x.toFixed(2) + "," + y.toFixed(2);
  }).join(" ");
  return <section className="panel unified-panel unified-trend-card">
    <header><div><h3><Activity size={17}/>{title}</h3><p>Recent local samples · 0–100%</p></div><strong>{current === null ? "Waiting…" : current.toFixed(1) + "%"}</strong></header>
    {samples.length > 1
      ? <svg viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label={title + " trend over recent samples"}>
          <polyline points={points} fill="none" stroke="currentColor" strokeWidth="1.8" vectorEffect="non-scaling-stroke" strokeLinecap="round" strokeLinejoin="round"/>
        </svg>
      : <div className="empty-state">Collecting enough samples to draw a trend.</div>}
    <div className="unified-small-note">{samples.length} sample(s) in this view. Trend samples are in-memory for this page; persisted history remains in SQLite.</div>
  </section>;
}

function Metric({title,value,detail,percentValue,icon}:{title:string;value:string;detail:string;percentValue:number;icon:ReactNode}) {
  return <article className="unified-metric"><div className="unified-metric-top"><span>{title}</span>{icon}</div><strong>{value}</strong><small>{detail}</small><div className="unified-track"><i style={{width:Math.max(0,Math.min(100,percentValue))+"%"}}/></div></article>;
}
