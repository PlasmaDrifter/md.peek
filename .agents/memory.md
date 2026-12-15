# Project Memory (Hot Layer)

> Automatically injected by the standalone Memory Hook at `SessionStart` and once after every compaction (`CHECKPOINT`).

## Format Contract (Read Before Writing or Consolidating)

Before **appending, editing, or consolidating** this file, any agent MUST read and preserve this **single-line causal narrative format**:

1. **Single-Line Entry Format (Strictly 1 line per entry; no multi-line sub-bullets)**:
   - Active memory / Distilled lesson (`active` / `lesson`):
     ```markdown
     - `[YYYY-MM-DD HH:MM]` `[Weight|Status|Actor|#tags]` **Core Event/Decision** `∵` cause/evidence `∴` constraint/action/takeaway `@scope`
     ```
   - Archive pointer (`archived-ref`, used only under `## Hierarchical Archive Index`):
     ```markdown
     - `[YYYY-MM-DD]` `[P2|archived-ref|Joint|#archive]` **Topic summary (date range)** `∵` archive reason `→` `.agents/memory/archive/<YYYY-MM>-<topic>.md`
     ```
   - Field rules:
     - **Weight**: `P0` (hard constraint / non-negotiable preference; never pruned by default) | `P1` (key decision / pitfall / active mainline) | `P2` (routine context; first to merge/metabolize)
     - **Status**: `active` | `lesson` | `archived-ref`; **Actor**: `User` | `Agent` | `Joint`
     - **Causal chain**: Must include a bolded core headline, `` `∵` `` (because), and `` `∴` `` (therefore). Do not write isolated facts without a cause. `` `@scope` `` is optional.
2. **Do NOT record**: One-off task chatter, raw command output, temporary debugging logs, or trivial code details easily found via grep.
3. **Scale Threshold & Consolidation**:
   - When this file exceeds **237 lines** or **23.7 KB (`23,700` bytes)**, the hook emits `[Memory Consolidation Needed]`.
   - Trigger the `memory-consolidate` skill (delegated to a dedicated `memory-consolidator` subagent): protect `P0` constraints, **archive finished project memories** to `.agents/memory/archive/<YYYY-MM>-<topic>.md`, **distill reusable lessons learned** into `## Distilled Lessons Learned` in single-line causal format, prune obsolete entries, update `## Hierarchical Archive Index` with single-line `[P2|archived-ref|Joint|#archive]` pointers, and pass the built-in lightweight Critic self-check (`C1`–`C5`).
4. **Structural Integrity**: Never delete this Format Contract block or the four standard section headings below.

---

## Long-Term Constraints & Preferences

<!-- Record durable user preferences, workflow conventions, and hard constraints (`P0`) here. Example:
- `[2026-01-15 10:00]` `[P0|active|User|#preference#constraint]` **Keep all hook scripts zero-dependency (Python 3 stdlib only) and free of absolute paths** `∵` `.agents/` is shared across team machines and repositories where hardcoded paths or external packages break portability `∴` use relative hook paths and stdlib-only Python `@.agents/`
-->

---

## Active Project Memory

<!-- Record ongoing architectural decisions (`P1`), active milestones, and current handoff context here. Move finished phases to `.agents/memory/archive/` during consolidation. -->

---

## Distilled Lessons Learned

<!-- Record cross-phase, reusable engineering lessons and verified platform pitfalls here in single-line causal format (`P0`/`P1`, status `lesson`). -->

---

## Hierarchical Archive Index

> When finished project memories are archived under `.agents/memory/archive/`, maintain a single-line `[P2|archived-ref|Joint|#archive]` pointer here (topic summary, date range, `∵` archive reason, `→` relative path). No archive files yet.
