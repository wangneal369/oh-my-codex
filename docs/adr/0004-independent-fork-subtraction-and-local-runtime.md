---
status: accepted
---

# Independent Fork Evolution, Aggressive Subtraction, and Local Embedded Runtime

Because `oh-my-codex` has already renamed all workspace crates (`omc-*`), enforced the **OMC Isolation Boundary**, and stripped ChatGPT cloud backends and daemon transports, preserving upstream-merge compatibility shims for dead telemetry, Cloud/Reconnect TUI shells, and unreachable standalone host crates adds heavy maintenance and CI compilation drag with zero runtime benefit. We decided to treat `oh-my-codex` as an independently evolving fork—selectively cherry-picking upstream fixes rather than bulk-merging `upstream/main`—so we can delete zero-export telemetry (`omc-otel`/`omc-analytics`), dead Cloud/Remote/Reconnect TUI shells, and verified unreachable workspace crates, while keeping standalone `omc app-server` (stdio/unix/WebSocket) intact for external IDE and orchestrator clients.

## Considered Options

- **Keep no-op stubs and Cloud/Reconnect shells for easier bulk merges from `upstream/main`**: Rejected because 500+ dead telemetry call sites, 6,000+ lines of unconditionally failing TUI backend routing, and skipped CI telemetry tests already distort architecture and slow every change.
- **Remove standalone `omc app-server` entirely**: Rejected because external clients (IDEs and multi-agent orchestrators) rely on `omc app-server` over stdio/WebSocket; only the in-process TUI/`exec` bridge and dead multi-backend TUI shell are redundant.

## Consequences

- Future upstream Codex improvements are integrated via targeted cherry-picks rather than whole-branch merges.
- Local diagnostics rely on standard `tracing` logs rather than OpenTelemetry or analytics sinks.
- Standalone `omc app-server` remains a supported external adapter, while TUI and `exec` converge on a single **Local Embedded Runtime**.
