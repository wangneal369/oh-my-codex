---
status: accepted
---

# Synthetic Fallback Model Baseline and Compaction Auto-Downgrade

Because `oh-my-codex` removes ChatGPT cloud backends and frequently runs against custom Responses gateways or non-catalog model slugs, upstream's conservative fallback profile caused severe accuracy degradation and fatal compaction crashes. We decided to bring **Synthetic Fallback Model** defaults closer to **Catalog Model** parity where protocol-safe (lifting default tool-output truncation to `tokens(10_000)` and removing the silent 272k upper clamp on explicitly configured `model_context_window`), keep `apply_patch` opt-in for fallback models while conditionally rendering `prompt.md` to match actual tool registration, allow overriding `remote_compaction` on the built-in `openai` provider, and automatically downgrade to **Local Compaction** (cached per session) whenever **Remote V2 Compaction** fails with HTTP 400/404/422 or zero compaction items.

## Considered Options

- **Reintroduce a JSON-function `apply_patch` tool for fallback models**: Rejected for now because maintaining a second patch tool schema increases upstream merge friction; we will revisit only if real-world editing error rates on non-freeform models justify it.
- **Keep Remote V2 Compaction fail-fast**: Rejected because third-party OpenAI-compatible proxies rarely implement `compaction_trigger`, causing hard session failures mid-task.

## Consequences

- Fallback models without `apply_patch` enabled no longer receive contradictory instructions telling them to invoke `apply_patch`.
- Endpoints that reject `compaction_trigger` pay at most one failed compaction attempt per session before switching cleanly to **Local Compaction**.
