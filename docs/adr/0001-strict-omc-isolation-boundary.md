---
status: accepted
---

# Strict `.omc` and `.agents` Isolation Boundary

`oh-my-codex` is isolated from native Codex CLI (`OMC_HOME` / `~/.omc` and project `.omc/`), yet inherited skills, hooks, agents, sandbox rules, and helper scripts still carried `.codex` references. We decided to enforce a strict isolation boundary—discovering only `.omc` and cross-tool `.agents` locations, never falling back to `~/.codex` or `.codex`, and migrating all residual `.codex` runtime references to `.omc`—to prevent state bleed and silent duplicate skill injection when both CLIs coexist on the same machine.

## Considered Options

- **Read-only fallback to `.codex`**: Prefer `.omc` and fall back to `.codex` when missing. Rejected because mixed discovery causes subtle precedence surprises, duplicate skill entries, and accidental pickup of native Codex hooks or policies.

## Consequences

- Users migrating existing skills, hooks, or agent roles from `~/.codex` / `.codex` must copy or symlink them into `.omc` (or shared `.agents/skills`).
- Skill deduplication merges `.omc/skills` and `.agents/skills` by skill name, with `.omc/skills` taking precedence.
