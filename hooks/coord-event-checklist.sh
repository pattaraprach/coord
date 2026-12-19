#!/usr/bin/env bash
# UserPromptSubmit hook (matcher: "")
# Emits concise, event-triggered checklists (<80 tokens) only when prompts match key events.
set -uo pipefail

command -v jq >/dev/null 2>&1 || exit 0

p=$(jq -r '.prompt // ""' 2>/dev/null)
[ -z "$p" ] && exit 0

parts=()

# a) Owner answers
if [[ "$p" == *"[owner-answers"* ]]; then
  parts+=("Owner answer lifecycle:
- 1. Acknowledge now: coord-feedback ack <batch> all
- 2. Record start: coord-feedback progress <batch> <ref> \"<what started>\"
- 3. Close when live: coord-feedback proof <batch> <ref> \"<PR/commit/live proof>\"")
fi

# b) Owner summary schedule/trigger
if [[ "$p" == *"[coord-summary-schedule]"* ]] || [[ "$p" == *"[owner-summary-trigger]"* ]]; then
  parts+=("Owner Summary checklist:
- Publish one atomic coord.owner_summary.v1 JSON via coord briefing publish (delta-only since previous slot, <=3 open decisions, plain English). No chat reply needed.")
fi

# c) CI GREEN / train
re_green='GREEN|appended to train|CI-GREEN|\[train\]'
if [[ "$p" =~ $re_green ]]; then
  parts+=("CI GREEN check:
- Right run: headSha == PR head now & created after last push.
- Required shards ran (skipped != pass) & tested on current main.
- Train gates: UI /verify PASS at <sha40>, code-owned owner OK, ISSUES drops.")
fi

# d) CI RED / failures / flakes (case-sensitive so RED does not match words like SHARED/configured)
re_red='(^|[^A-Z])RED([^A-Z]|$)|FAILED|failure|flake'
if [[ "$p" =~ $re_red ]]; then
  parts+=("CI RED check:
- Open failing job log; classify own / inherited / machine / stale base / queue with evidence.
- Prove flake/infra before blaming it; rerun (--failed/--job) only if rerun can change outcome.")
fi

# e) Screen verification (case-insensitive)
shopt -s nocasematch
re_verify='/verify|VERIFY|STACK-FREE|pictures|screenshot'
if [[ "$p" =~ $re_verify ]]; then
  parts+=("Screen check:
- Verify /verify PASS at exact head sha40 from a non-author session.
- Open and inspect pictures yourself before owner handoff.")
fi
shopt -u nocasematch

# f) READY / VERDICT / APPROVE / PUSHED (case-sensitive)
re_ready='READY|VERDICT|APPROVE|PUSHED'
if [[ "$p" =~ $re_ready ]]; then
  parts+=("READY/VERDICT check:
- Confirm sha == PR head on GitHub & THREADS 0.
- Verify independent expected result; no raised ceiling/baseline without waiver.
- Ask owner once as the last step.")
fi

# g) Commissioned audit, architecture plan, or research study (case-insensitive)
shopt -s nocasematch
re_study='(^|[^a-z0-9_])(run|do|assign|start|write|design|commission|need|create)[[:space:]]+[^.!?]{0,30}(audit|architecture plan|arch plan|research study|system design)($|[^a-z0-9_])|(^|[^a-z0-9_])(CI|architecture|tooling|database|db|security|performance|ux)[[:space:]]+audit($|[^a-z0-9_])'
if [[ "$p" =~ $re_study ]]; then
  parts+=("Study protocol (skills/coord/audits.md):
- 1. Register first: coord study create <audit|plan|research> --domain <d> --title \"...\" --ask \"...\" --who <worker>
- 2. Require visual.json (coord.study_visual.v1, 2..=12 blocks) + findings.json (summary <=280, rec <=220).
- 3. Verify evidence and publish ready_for_review.")
fi
shopt -u nocasematch

[ "${#parts[@]}" -eq 0 ] && exit 0

c=""
for part in "${parts[@]}"; do
  if [ -z "$c" ]; then
    c="$part"
  else
    c="${c}"$'\n\n'"${part}"
  fi
done

jq -n --arg c "$c" '{hookSpecificOutput:{hookEventName:"UserPromptSubmit",additionalContext:$c}}'
exit 0
