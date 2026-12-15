---
trigger: always_on
description: Project-level standalone Memory protocol — maintain .agents/memory.md in single-line causal narrative format and consolidate via memory-consolidate subagent when exceeding 237 lines or 23.7 KB.
---

# Project Memory Maintenance Protocol

This rule governs how agents read, write, and consolidate the project hot memory file `.agents/memory.md`.

## 1. When to Proactively Update `.agents/memory.md`

Update `.agents/memory.md` alongside (or immediately after) completing work whenever any of the following emerges:
1. **Durable user preferences or hard constraints**: Workflow expectations, style rules, naming/format conventions, or explicit prohibitions (mark `P0`).
2. **Key architectural or design decisions**: Settled approaches, trade-off rationales, and boundary contracts (mark `P1`).
3. **Verified pitfalls and runtime findings**: Non-obvious platform behavior, subtle bugs, or verification lessons that took effort to uncover (mark `P1`).
4. **Milestone handoff state**: Concise status and reusable takeaways at the end of a major phase (mark `P1`/`P2`).
5. **Pre-compaction reminder**: When the hook emits `[Memory Pre-Compaction Reminder]`, check whether any high-value conclusions from the current session have not yet been persisted and record them.

**Do NOT write**: Raw command output, one-off exploration chatter, step-by-step logs, or trivial details easily checked directly in code.

## 2. Read the Format Contract First (Single-Line Discipline)

- Before every edit to `.agents/memory.md`, **read `## Format Contract (Read Before Writing or Consolidating)` at the top of the file**.
- Strictly follow the **one-line-per-entry** causal narrative format:
  `- \`[YYYY-MM-DD HH:MM]\` \`[P0|P1|P2|active|lesson|User|Agent|Joint|#tags]\` **Core Event/Decision** \`∵\` cause/evidence \`∴\` constraint/action/takeaway \`@scope\`` (`@scope` is optional; never split an entry into multi-line sub-bullets).
- Never remove or corrupt the top Format Contract block or the four standard section headings (`Long-Term Constraints & Preferences`, `Active Project Memory`, `Distilled Lessons Learned`, `Hierarchical Archive Index`).

## 3. Threshold & Subagent Consolidation

- When the hook warns that `.agents/memory.md` exceeds **237 lines** or **23.7 KB (`23,700` bytes)** (`[Memory Consolidation Needed]`), invoke the **`memory-consolidate`** skill at the next safe checkpoint to delegate consolidation to a dedicated **`memory-consolidator` subagent**:
  - Protect `P0` hard constraints from loss;
  - Archive finished project memories to `.agents/memory/archive/` and leave single-line `[P2|archived-ref|Joint|#archive]` pointers in `## Hierarchical Archive Index`;
  - Distill reusable lessons learned in single-line causal narrative format;
  - Metabolize (prune) obsolete or redundant entries (starting with `P2`) and pass the built-in lightweight Critic check (`C1`–`C5`).
- **No concurrent writes**: Do not write to `.agents/memory.md` from the main session while `memory-consolidator` is running.
- **Never** blindly truncate or delete memory entries just to shrink file size.
