---
status: accepted
---

# Fail-Closed Fuzzy Matching in `apply_patch`

Upstream `apply_patch` fuzzy matching (`trim()` and Unicode normalization) silently applies to the first matching block even when multiple candidate locations exist, risking silent wrong-location edits in indented or repetitive code, while match failures omit line numbers and nearby context. We decided to diverge from upstream by making non-exact fuzzy matching fail closed when more than one candidate matches, fixing the `*** End of File` fallback, and returning the current cursor line number plus nearest candidate snippet on failure so the model can self-correct in a single turn.

## Considered Options

- **Keep upstream first-match semantics**: Rejected because silent mis-edits are far costlier to accuracy and trust than a rejected patch with actionable diagnostics.

## Consequences

- Loose fuzzy patches targeting repeated code blocks will fail and ask the model for additional surrounding context instead of silently modifying the first occurrence.
- Upstream merges touching `apply-patch` require checking that ambiguity rejection and diagnostic output remain intact.
