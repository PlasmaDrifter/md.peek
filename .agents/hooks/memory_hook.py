#!/usr/bin/env python3
"""Standalone project-level AGY Memory Hook (Python 3 stdlib only, zero external deps).

Handles:
- SessionStart: inject .agents/memory.md once for main sessions and check scale thresholds.
- PreInvocation:
  1. Detect new AGY compaction records (type == "CHECKPOINT") in transcriptPath
     and idempotently re-inject .agents/memory.md once per checkpoint.
  2. Detect when .agents/memory.md exceeds 237 lines or 23.7 KB (23,700 bytes)
     and prompt the agent to invoke the `memory-consolidate` skill (debounced by mtime).
  3. Optionally remind the agent to persist unsaved decisions/lessons when
     context tokens cross a configurable high-water mark (once per checkpoint epoch).
- PreToolUse (matcher: "*"):
  Record a short-lived dispatch marker on subagent-spawning tools so newly spawned
  subagent sessions are suppressed from receiving main-session memory injections.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

MAX_LINES = 237
MAX_BYTES = 23700  # 23.7 KB (decimal; sits just under AGY's 24,000-byte per-file rule cap)
DEFAULT_HIGH_WATER_TOKENS = 350_000
SUBAGENT_DISPATCH_TTL_SECONDS = 15.0
SUBAGENT_MAX_TRACKED = 128
_SUBAGENT_DISPATCH_TOOLS = frozenset({"invoke_subagent", "swarm", "run_workflow"})


def _emit(payload: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def _emit_inject(text: str) -> None:
    """Emit strict AGY protojson injectSteps payload for SessionStart / PreInvocation."""
    if not text.strip():
        _emit({})
        return
    _emit(
        {
            "injectSteps": [
                {
                    "systemMessage": {
                        "systemMessage": text,
                    }
                }
            ]
        }
    )


def _read_stdin_json() -> dict[str, Any]:
    try:
        raw = sys.stdin.read()
        if not raw.strip():
            return {}
        data = json.loads(raw)
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def _normalize_project_root(p: Path) -> Path:
    return p.parent if p.name == ".agents" else p


def _resolve_project_root(hook_input: dict[str, Any]) -> Path:
    paths = hook_input.get("workspacePaths")
    if isinstance(paths, list) and paths:
        first = str(paths[0]).strip()
        if first:
            p = _normalize_project_root(Path(first))
            if p.is_dir():
                return p
    cwd_str = str(hook_input.get("cwd", "")).strip()
    if cwd_str:
        p = _normalize_project_root(Path(cwd_str))
        if p.is_dir():
            return p
    # Fallback: <project>/.agents/hooks/memory_hook.py -> <project>
    return Path(__file__).resolve().parents[2]


def _project_hash(project_root: Path) -> str:
    return hashlib.sha256(str(project_root.resolve()).encode("utf-8")).hexdigest()[:12]


def _subagent_marker_paths(project_root: Path) -> tuple[Path, Path]:
    base = Path(tempfile.gettempdir())
    h = _project_hash(project_root)
    return (
        base / f"agy_memory_subagent_{h}_dispatch.json",
        base / f"agy_memory_subagent_{h}_sessions.json",
    )


def _write_json_atomic(path: Path, data: Any) -> None:
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp_path = path.with_suffix(path.suffix + ".tmp")
        tmp_path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
        os.replace(tmp_path, path)
    except Exception:
        pass


def _is_subagent_session(project_root: Path, hook_input: dict[str, Any]) -> bool:
    """Two-layer standalone subagent detection (stdin fields + dispatch TTL marker)."""
    for key in (
        "agent_id",
        "agentId",
        "parentConversationId",
        "parent_conversation_id",
        "subagentType",
        "subagent_type",
    ):
        val = hook_input.get(key)
        if isinstance(val, str) and val.strip():
            return True
    for key in ("isSubagent", "is_subagent", "subagent"):
        if hook_input.get(key) is True:
            return True

    session_id = str(hook_input.get("conversationId", "")).strip()
    if not session_id:
        return False

    dispatch_path, sessions_path = _subagent_marker_paths(project_root)
    tracked: list[str] = []
    try:
        if sessions_path.is_file():
            raw = json.loads(sessions_path.read_text(encoding="utf-8"))
            if isinstance(raw, list):
                tracked = [item for item in raw if isinstance(item, str)]
    except Exception:
        tracked = []

    if session_id in tracked:
        return True

    try:
        if dispatch_path.is_file():
            record = json.loads(dispatch_path.read_text(encoding="utf-8"))
            if isinstance(record, dict):
                parent_id = str(record.get("parent_session_id", "")).strip()
                dispatched_at = float(record.get("dispatched_at", 0.0) or 0.0)
                ttl = float(record.get("ttl_seconds", SUBAGENT_DISPATCH_TTL_SECONDS))
                age = time.time() - dispatched_at
                if 0.0 <= age <= ttl and parent_id and session_id != parent_id:
                    tracked.append(session_id)
                    tracked = tracked[-SUBAGENT_MAX_TRACKED:]
                    _write_json_atomic(sessions_path, tracked)
                    return True
    except Exception:
        pass

    return False


def _resolve_state_path(hook_input: dict[str, Any], project_root: Path) -> Path:
    artifact_dir = str(hook_input.get("artifactDirectoryPath", "")).strip()
    if artifact_dir:
        return Path(artifact_dir) / "scratch" / ".agy_memory_hook_state.json"
    conv_id = str(hook_input.get("conversationId", "")).strip() or str(project_root)
    digest = hashlib.sha256(conv_id.encode("utf-8")).hexdigest()[:12]
    return Path(tempfile.gettempdir()) / f"agy_memory_hook_{digest}.json"


def _load_state(state_path: Path) -> dict[str, Any]:
    try:
        if state_path.is_file():
            data = json.loads(state_path.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                return data
    except Exception:
        pass
    return {}


def _resolve_transcript_path(hook_input: dict[str, Any]) -> Path | None:
    tp = str(hook_input.get("transcriptPath", "")).strip()
    if tp:
        p = Path(tp)
        if p.is_file():
            return p
    artifact_dir = str(hook_input.get("artifactDirectoryPath", "")).strip()
    if artifact_dir:
        for name in ("transcript_full.jsonl", "transcript.jsonl"):
            candidate = Path(artifact_dir) / ".system_generated" / "logs" / name
            if candidate.is_file():
                return candidate
    return None


def _scan_transcript(transcript_path: Path | None) -> tuple[int, int]:
    """Return (latest_checkpoint_step, latest_context_tokens) in a single fast pass."""
    if not transcript_path or not transcript_path.is_file():
        return 0, 0

    latest_checkpoint_step = 0
    last_planner_line = ""

    try:
        with transcript_path.open("r", encoding="utf-8", errors="replace") as fh:
            for line in fh:
                if '"CHECKPOINT"' in line:
                    try:
                        obj = json.loads(line)
                        if obj.get("type") == "CHECKPOINT":
                            step = int(obj.get("step_index", 0) or 0)
                            if step > latest_checkpoint_step:
                                latest_checkpoint_step = step
                    except Exception:
                        pass
                if '"PLANNER_RESPONSE"' in line and '"input_tokens"' in line:
                    last_planner_line = line
    except Exception:
        return latest_checkpoint_step, 0

    latest_context_tokens = 0
    if last_planner_line:
        try:
            obj = json.loads(last_planner_line)
            if obj.get("type") == "PLANNER_RESPONSE":
                inp = int(obj.get("input_tokens", 0) or 0)
                cache_read = int(obj.get("cache_read_tokens", 0) or 0)
                latest_context_tokens = inp + cache_read
        except Exception:
            pass

    return latest_checkpoint_step, latest_context_tokens


def _read_memory_file(memory_path: Path) -> tuple[str, int, int, float] | None:
    """Return (text, line_count, byte_size, mtime) or None if missing/empty."""
    if not memory_path.is_file():
        return None
    try:
        stat = memory_path.stat()
        raw = memory_path.read_bytes()
        text = raw.decode("utf-8", errors="replace")
        if not text.strip():
            return None
        line_count = len(text.splitlines())
        return text, line_count, len(raw), float(stat.st_mtime)
    except Exception:
        return None


def _is_over_threshold(line_count: int, byte_size: int) -> bool:
    return line_count > MAX_LINES or byte_size > MAX_BYTES


def _format_consolidation_notice(line_count: int, byte_size: int) -> str:
    kb = byte_size / 1000.0
    return (
        f"[Memory Consolidation Needed]\n"
        f"`.agents/memory.md` is currently **{line_count} lines / {kb:.2f} KB**, "
        f"exceeding the threshold ({MAX_LINES} lines / {MAX_BYTES / 1000:.1f} KB).\n"
        f"At the next safe checkpoint, invoke the `memory-consolidate` skill to delegate "
        f"consolidation to a dedicated `memory-consolidator` subagent (do not write to "
        f"`.agents/memory.md` concurrently from the main session): read the Format Contract "
        f"at the top of `.agents/memory.md`, archive finished project memories under "
        f"`.agents/memory/archive/` with index pointers, distill reusable lessons in causal "
        f"narrative format, prune obsolete entries, and pass the built-in Critic self-check."
    )


def _format_high_water_notice(tokens: int, threshold: int) -> str:
    return (
        f"[Memory Pre-Compaction Reminder]\n"
        f"Current context usage is ~**{tokens:,} tokens** (high-water mark: {threshold:,}). "
        f"Before `/compact` occurs, check whether any important decisions, user preferences, "
        f"or verified pitfalls from this session have not yet been persisted, and append them "
        f"to `.agents/memory.md` following its top Format Contract."
    )


def _high_water_threshold() -> int:
    raw = os.environ.get("AGY_MEMORY_HIGH_WATER_TOKENS", "").strip()
    if not raw:
        return DEFAULT_HIGH_WATER_TOKENS
    try:
        return max(0, int(raw))
    except ValueError:
        return DEFAULT_HIGH_WATER_TOKENS


def handle_pre_tool_use(hook_input: dict[str, Any]) -> None:
    tool_call = hook_input.get("toolCall")
    tool_name = ""
    if isinstance(tool_call, dict):
        tool_name = str(tool_call.get("name", "")).strip()
    if not tool_name:
        tool_name = str(hook_input.get("tool_name", "")).strip()
    if tool_name in _SUBAGENT_DISPATCH_TOOLS:
        project_root = _resolve_project_root(hook_input)
        parent_id = str(hook_input.get("conversationId", "")).strip()
        if parent_id:
            dispatch_path, _ = _subagent_marker_paths(project_root)
            _write_json_atomic(
                dispatch_path,
                {
                    "parent_session_id": parent_id,
                    "dispatched_at": time.time(),
                    "ttl_seconds": SUBAGENT_DISPATCH_TTL_SECONDS,
                },
            )
    _emit({"decision": "allow"})


def handle_session_start(hook_input: dict[str, Any]) -> None:
    project_root = _resolve_project_root(hook_input)
    if _is_subagent_session(project_root, hook_input):
        _emit({})
        return

    memory_path = project_root / ".agents" / "memory.md"
    mem = _read_memory_file(memory_path)
    if mem is None:
        _emit({})
        return

    text, line_count, byte_size, mtime = mem
    transcript_path = _resolve_transcript_path(hook_input)
    latest_cp, _ = _scan_transcript(transcript_path)

    state_path = _resolve_state_path(hook_input, project_root)
    state = _load_state(state_path)
    state["conversation_id"] = str(hook_input.get("conversationId", ""))
    state["session_injected"] = True
    state["last_checkpoint_step"] = max(int(state.get("last_checkpoint_step", 0) or 0), latest_cp)

    parts = [
        "[Project Memory Loaded (SessionStart) — Source: .agents/memory.md]\n"
        + text.strip()
    ]

    if _is_over_threshold(line_count, byte_size):
        parts.append(_format_consolidation_notice(line_count, byte_size))
        state["last_consolidate_warn_mtime"] = mtime

    _write_json_atomic(state_path, state)
    _emit_inject("\n\n".join(parts))


def handle_pre_invocation(hook_input: dict[str, Any]) -> None:
    project_root = _resolve_project_root(hook_input)
    if _is_subagent_session(project_root, hook_input):
        _emit({})
        return

    memory_path = project_root / ".agents" / "memory.md"
    mem = _read_memory_file(memory_path)
    if mem is None:
        _emit({})
        return

    text, line_count, byte_size, mtime = mem
    transcript_path = _resolve_transcript_path(hook_input)
    latest_cp, latest_tokens = _scan_transcript(transcript_path)

    state_path = _resolve_state_path(hook_input, project_root)
    state = _load_state(state_path)
    last_cp = int(state.get("last_checkpoint_step", 0) or 0)
    last_warn_mtime = float(state.get("last_consolidate_warn_mtime", 0.0) or 0.0)
    last_hw_cp = int(state.get("last_high_water_checkpoint", -1))

    parts: list[str] = []
    dirty = False
    warned_consolidate = False

    # 1. Idempotent post-compaction re-injection anchored to CHECKPOINT.step_index
    if latest_cp > last_cp:
        parts.append(
            f"[Project Memory Restored After Compaction (CHECKPOINT step #{latest_cp}) — Source: .agents/memory.md]\n"
            + text.strip()
        )
        state["last_checkpoint_step"] = latest_cp
        dirty = True
        if _is_over_threshold(line_count, byte_size):
            parts.append(_format_consolidation_notice(line_count, byte_size))
            state["last_consolidate_warn_mtime"] = mtime
            warned_consolidate = True

    # 2. Debounced scale threshold warning (> 237 lines or > 23.7 KB)
    if (
        not warned_consolidate
        and _is_over_threshold(line_count, byte_size)
        and abs(mtime - last_warn_mtime) > 1e-6
    ):
        parts.append(_format_consolidation_notice(line_count, byte_size))
        state["last_consolidate_warn_mtime"] = mtime
        dirty = True

    # 3. Optional high-token pre-compaction flush reminder (once per compaction epoch)
    hw = _high_water_threshold()
    if hw > 0 and latest_tokens >= hw and last_hw_cp != latest_cp:
        parts.append(_format_high_water_notice(latest_tokens, hw))
        state["last_high_water_checkpoint"] = latest_cp
        dirty = True

    if dirty:
        state["conversation_id"] = str(hook_input.get("conversationId", ""))
        _write_json_atomic(state_path, state)

    if parts:
        _emit_inject("\n\n".join(parts))
    else:
        _emit({})


def main() -> None:
    parser = argparse.ArgumentParser(description="Standalone AGY Project Memory Hook")
    parser.add_argument(
        "--event",
        required=True,
        choices=("session_start", "pre_invocation", "pre_tool_use"),
    )
    args = parser.parse_args()
    hook_input = _read_stdin_json()

    try:
        if args.event == "session_start":
            handle_session_start(hook_input)
        elif args.event == "pre_invocation":
            handle_pre_invocation(hook_input)
        elif args.event == "pre_tool_use":
            handle_pre_tool_use(hook_input)
    except Exception:
        # Fail-open: never break AGY lifecycle on hook error
        if args.event == "pre_tool_use":
            _emit({"decision": "allow"})
        else:
            _emit({})


if __name__ == "__main__":
    main()
