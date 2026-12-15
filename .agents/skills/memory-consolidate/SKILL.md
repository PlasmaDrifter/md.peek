---
name: memory-consolidate
description: >-
  Consolidate, hierarchically archive, metabolize, and lightweight-critic audit
  `.agents/memory.md` via a dedicated subagent when it exceeds 237 lines or
  23.7 KB (23,700 bytes), or when the user asks to organize project memory.
  Preserves the embedded single-line causal narrative format.
---

# Memory Consolidate (Subagent-Delegated Archiving, Distillation & Metabolism)

Run this workflow when `.agents/memory.md` exceeds **237 lines** or **23.7 KB (`23,700` bytes)** (hook emits `[Memory Consolidation Needed]`), or when the user asks to consolidate project memory.

## Dispatch Mode: Dedicated Subagent (Default)

To avoid bloating the main session's context (which could itself trigger `/compact`) and to keep audit perspective fresh, **delegate consolidation to a dedicated subagent by default**:

1. **Define and invoke `memory-consolidator`**:
   - Register via `define_subagent` with `Name: "memory-consolidator"`, `EnableWriteTools: true`, `EnableSubagentTools: false`, `EnableMCPTools: false`.
   - Pass Steps 1–5 below as its task prompt and launch via `invoke_subagent`.
   - **Strict write boundary**: Explicitly restrict the subagent to reading/writing ONLY `.agents/memory.md` and `.agents/memory/archive/`. Do not modify any other project files.
2. **No-concurrent-write guard**:
   - After dispatching `memory-consolidator`, the main session MUST NOT write to `.agents/memory.md` until the subagent reports completion.
3. **Inline fallback**:
   - If the host environment does not support `define_subagent` / `invoke_subagent`, execute Steps 1–5 directly inline and note `inline fallback` in the final summary.

---

## Subagent Execution Procedure (Steps 1–5)

### Step 1: Read the Format Contract & Inventory
1. Read `.agents/memory.md` in full, starting with **`## Format Contract (Read Before Writing or Consolidating)`** at the top, and note the single-line causal narrative format and the four fixed section headings.
2. List any existing archive files under `.agents/memory/archive/` (create the directory on demand when archiving).
3. Record baseline metrics: line count, UTF-8 byte count, and entry counts per section and per weight (`P0`/`P1`/`P2`).

### Step 2: Classify Every Entry into Four Buckets
Review every entry in `.agents/memory.md` by weight (`P0`/`P1`/`P2`) and activity status, assigning each to one of four buckets:
1. **Keep Hot**:
   - `P0` durable user preferences and hard constraints (`## Long-Term Constraints & Preferences`; never pruned by default);
   - Active `P1` ongoing work context and open decisions (`## Active Project Memory`).
2. **Archive Finished Project Memory**:
   - Move completed, closed, or inactive project/phase entries intact into `.agents/memory/archive/<YYYY-MM>-<topic-slug>.md`;
   - Preserve the single-line causal narrative format in archive files and add a header noting the archive date and covered date range;
   - Add a single-line pointer in `## Hierarchical Archive Index`:
     `- \`[YYYY-MM-DD]\` \`[P2|archived-ref|Joint|#archive]\` **Topic summary (date range)** \`∵\` archive reason \`→\` \`.agents/memory/archive/<YYYY-MM>-<topic-slug>.md\``
3. **Distill Lessons Learned**:
   - Extract cross-phase, reusable principles, verified pitfalls, and design takeaways from finished work into `## Distilled Lessons Learned`;
   - **Strictly preserve the single-line causal narrative format**:
     `- \`[YYYY-MM-DD HH:MM]\` \`[P0|P1|lesson|User|Agent|Joint|#tags]\` **Core Lesson** \`∵\` cause/evidence \`∴\` constraint/action/takeaway \`@scope\`` (`@scope` optional; strictly 1 line per entry).
4. **Metabolize (Prune)**:
   - Merge duplicates;
   - Prioritize removing superseded, contradicted, expired, or minor `P2` entries.

### Step 3: Write Back Within Budget
1. Update `.agents/memory.md`, **preserving the top Format Contract block and all four standard section headings verbatim**.
2. Restore healthy headroom: strictly **`<= 237` lines AND `<= 23,700` bytes**, targeting **`<= 180` lines and `<= 18 KB`** when practical.

### Step 4: Mandatory Lightweight Critic Self-Check (`C1`–`C5`)
Before finishing, audit your own output against all five criteria. **If any check fails, fix it in place and re-check before reporting done**:

| Check | Criterion | Pass Condition |
| :--- | :--- | :--- |
| **C1** | Zero `P0` Hard-Constraint Loss | All active `P0` user preferences, hard constraints, and open commitments remain intact and unweakened (not silently downgraded or dropped) |
| **C2** | Single-Line Causal Format Integrity | Every hot `active`/`lesson` entry is strictly 1 line with `[YYYY-MM-DD HH:MM]`, `[P0/P1/P2\|status\|actor\|#tags]`, bolded headline, `` `∵` ``, and `` `∴` ``; every `archived-ref` matches the single-line pointer format |
| **C3** | Zero Fabrication / Drift | No invented timestamps, facts, causes, or conclusions absent from the original memory or verified workspace files |
| **C4** | Archive Reachability | Every file referenced under `## Hierarchical Archive Index` exists on disk under `.agents/memory/archive/` with intact content |
| **C5** | Within Budget | `.agents/memory.md` strictly satisfies `lines <= 237` AND `bytes <= 23700` |

### Step 5: Report Summary to Main Agent
Return a concise summary (which the main agent relays to the user):
- Size delta: `before lines / before KB -> after lines / after KB`;
- Newly archived files (relative paths);
- Lessons distilled;
- Entries metabolized/pruned;
- Lightweight Critic verdict (`PASS` with `C1`–`C5` status).
