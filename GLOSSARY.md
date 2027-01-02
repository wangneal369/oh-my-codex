# oh-my-codex

An isolated, lightweight local coding agent runtime forked from Codex CLI.

## Language

### Accuracy Evaluation

**Tool & Edit Accuracy**:
The model's reliability in choosing tools, supplying valid arguments, landing code edits cleanly, and recovering from execution or sandbox errors.
_Avoid_: Model accuracy, coding score

**Sandbox Denial Diagnostic**:
A structured, model-facing explanation of a blocked tool execution carrying the classified denial reason, denied path when known, and policy-appropriate recovery guidance.
_Avoid_: Sandbox error text, raw stderr fallback

**Instruction & Convention Adherence**:
The model's reliability in discovering and following workspace rules, skills, hooks, and role constraints without hallucinating unavailable capabilities.
_Avoid_: Prompt following, compliance

**Long-Context & Cross-Agent Fidelity**:
The preservation of constraints, evidence, and task intent across multi-turn sessions, context compaction, memory injection, and subagent handoffs.
_Avoid_: Memory retention, context quality

### Model & Context Concepts

**Catalog Model**:
A model resolved from a bundled or configured model catalog with explicit capability metadata and a tailored instruction profile.
_Avoid_: Built-in model, official model

**Synthetic Fallback Model**:
A runtime-assembled model profile used when a requested model slug matches no **Catalog Model**, carrying conservative default capabilities.
_Avoid_: Unknown model, default model, custom model

**Remote V2 Compaction**:
Server-side session compaction in which the upstream endpoint returns an opaque compaction artifact for the active context window.
_Avoid_: Cloud compaction, remote truncation

**Local Compaction**:
Client-driven session compaction that asks the model for a handoff summary and rebuilds the active conversation history from retained user turns.
_Avoid_: Client truncation, fallback compaction

### Runtime Boundaries

**OMC Isolation Boundary**:
The configuration and asset discovery boundary limited to `.omc` and cross-tool `.agents` locations, with no fallback to native `.codex` state.
_Avoid_: Compatibility folder, global config dir

**Skill Catalog**:
The deduplicated set of skill entries exposed to the model from **OMC Isolation Boundary** locations, bounded by a metadata budget.
_Avoid_: Skill list, system prompts

**Turn**:
A single user- or runtime-triggered execution cycle from prompt submission to model completion within a thread.
_Avoid_: Request, step, round

**Goal**:
A persistent thread-level objective that automatically schedules follow-up **Turn**s whenever a thread goes idle until the objective is completed or blocked.
_Avoid_: Task, background job, loop

**Local Embedded Runtime**:
The single in-process agent runtime backing interactive TUI and non-interactive CLI execution without remote daemon or cloud-backend indirection.
_Avoid_: Embedded app-server client, local backend target
