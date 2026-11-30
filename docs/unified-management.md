# Unified PC management layer

This document describes the feature work on branch `feat/unified-pc-management`. It extends the existing Tauri desktop application; it does not replace the native diagnostic engine with a browser-only dashboard.

## Data flow

1. React pages call typed wrappers from `src/lib/desktop.ts`.
2. Tauri dispatches named commands registered in `src-tauri/src/lib.rs`.
3. `src-tauri/src/unified_management.rs` uses OS-specific APIs or fixed allow-listed utilities.
4. Local monitoring samples, preferences and alert records are stored in the existing SQLite database under the Tauri application-data directory.
5. The frontend displays provider, limitations and authorization warnings alongside findings.

The frontend does not accept arbitrary executable names or shell commands.

## New navigation areas

- **Live Monitor** — global/per-logical-CPU utilization, RAM and swap, top processes, interface receive/transmit rates and sustained CPU/available-memory alert rules. Defaults are 90% CPU for 30 seconds and 10% available RAM for 15 seconds; users can tune these within bounded ranges. Samples are persisted every ten seconds and retention is capped at 60,480 records. The active monitor polls while its page is open; the local history can be read later.
- **Network Intelligence** — ping, DNS lookup, traceroute, OS neighbor cache, fixed common TCP port checks and limited private-subnet discovery. Targets are validated and commands are selected from a fixed allow-list.
- **Installed Applications** — read-only inventory from the Windows uninstall registry, Linux dpkg/rpm/Pacman databases, or macOS Applications directories. Uninstalling is handed to native OS settings; CrossDiag does not execute uninstall strings.
- **Startup & Login Apps** — read-only Windows startup-command, Linux XDG autostart and macOS LaunchAgents/LaunchDaemons inventory. Changes are handed to native settings; no startup registry, desktop entry or plist is edited.
- **System Utilities** — fixed IDs for OS utilities (Task Manager, Resource Monitor, Event Viewer, Device Manager, Disk Management and others). No arbitrary path launch is exposed.
- **Device Control** — Windows power plans and Linux power-profiles-daemon profiles where available; macOS power management remains an Apple System Settings handoff. OEM support buttons open official manufacturer portals.
- **Safe Cleanup** — bounded estimates for a small set of user cache/temp directories and opens the folder for review. It does not delete, truncate or move files.
- **Guided Troubleshooting** — local rule-based suggestions from current system inventory and symptoms. This is not a cloud LLM and does not claim to diagnose every fault.

## Network safety boundaries

- Ping, DNS lookup and traceroute accept a validated hostname or IP and invoke fixed programs with separate arguments (no shell).
- Private discovery accepts RFC1918 IPv4 networks only, with prefixes /24 through /30.
- Discovery checks six fixed TCP ports (22, 53, 80, 443, 445 and 3389) with short connection timeouts and bounded concurrency.
- Individual TCP port checks accept only loopback/private addresses.
- Discovery results are not device identity or a vulnerability assessment. Firewalls may make active hosts invisible.
- Scan only networks you own or are authorized to assess.

## Monitoring interpretation

- CPU/RAM warnings require sustained threshold breaches. High utilization alone is not a BSOD prediction.
- Available memory and process counters vary by operating system and permissions.
- GPU telemetry, temperatures, fan speeds and hardware thresholds continue to use the existing platform-specific providers; the general monitor does not invent missing values.
- Sampling runs while the Live Monitor page is active. SQLite history saves a sample every ten seconds during active polling; it is not a system background service.

## Platform boundaries

| Capability | Windows | Linux | macOS |
|---|---|---|---|
| CPU/RAM/process/network monitor | sysinfo-based | sysinfo-based | sysinfo-based |
| Installed apps | Uninstall registry | dpkg/rpm/Pacman | Applications folders |
| Startup inventory | WMI startup command | XDG autostart | launchd plist inventory |
| Network utilities | ping/nslookup/tracert/arp | ping/getent/traceroute/ip | ping/getent/traceroute/arp |
| Power profile | powercfg | power-profiles-daemon | Apple System Settings handoff |
| System utility launcher | Windows native tools | GNOME-oriented tools | Apple Utilities |
| Cleanup estimate | User Temp | ~/.cache | ~/Library/Caches |
| OEM controls | Support handoff; model-specific APIs remain separate | Support handoff | Apple support handoff |

macOS is a baseline build path, not full feature parity. Linux desktop settings and utilities currently favor GNOME and may be unavailable in KDE, XFCE or minimal installations. Lenovo/HP/Dell/ASUS/Acer/MSI-specific fan, charge-threshold, keyboard-light and firmware controls still require exact model/vendor APIs.

## Security model

- Native commands are selected by fixed identifiers and validated inputs.
- Long-running network utility calls reuse the main bounded process runner with a timeout and capped output.
- Process termination requires a PID/name match and user confirmation; a small explicit protected-process list is enforced in Rust.
- Power profile changes require confirmation and verify that the selected profile is present.
- Installed-app and startup collectors are read-only.
- Cleanup scans skip symlinks, limit traversal depth and cap the number of entries per directory. They never delete files.
- SQLite data is local and is not encrypted by this module. Avoid storing secrets in technician notes.

## Implementation status

This branch adds native code and UI integrations for the above modules. GitHub Actions is used to compile/test on Windows and Ubuntu. macOS code paths have not yet been validated on a physical Mac. OEM vendor-specific hardware control parity, privileged deletion/cleanup, AI cloud integration, full vulnerability assessment and background service scheduling are not implemented by this layer.
