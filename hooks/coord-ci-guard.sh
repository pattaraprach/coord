#!/usr/bin/env bash
# PreToolUse hook (matcher: Bash)
# Preserves coordinator CI & dispatch guardrails (R1-R6).
set -uo pipefail

command -v jq >/dev/null 2>&1 || exit 0

cmd=$(jq -r '.tool_input.command // ""' 2>/dev/null)
[ -z "$cmd" ] && exit 0

R="${COORD_CI_REPO:-royalsilkholidays/rsh-erp}"

deny() {
  echo "BLOCKED by coord-ci-guard: $1" >&2
  exit 2
}

# R1: block gh commands adding/creating/applying the obsolete merge-check label
re_gh='(^|[[:space:];|&()'\''"])gh([[:space:]]|$)'
re_r1_op='(add-label|labels\[\]=|label[[:space:]]+(create|clone)|/labels)'
if [[ "$cmd" =~ $re_gh ]] && [[ "$cmd" == *"merge-check"* ]] && [[ "$cmd" =~ $re_r1_op ]]; then
  deny "Do not add, create, or re-apply the merge-check label via gh."
fi

# R2: block gh run rerun without --failed or --job
re_r2='(^|[[:space:];|&()])gh[[:space:]]+run[[:space:]]+rerun([[:space:]]|$)'
re_r2_ok='(^|[[:space:]])(--failed|--job)([[:space:]=]|$)'
if [[ "$cmd" =~ $re_r2 ]] && ! [[ "$cmd" =~ $re_r2_ok ]]; then
  deny "gh run rerun must include --failed or --job (never rerun an entire workflow)."
fi

# R3: block gh run cancel <id> when run has 0 failed jobs, 0 twin successes, and current head
re_r3='(^|[[:space:];|&()])gh[[:space:]]+run[[:space:]]+cancel([[:space:]]|$)'
if [[ "$cmd" =~ $re_r3 ]]; then
  cancel_tail=$(printf '%s\n' "$cmd" | sed -nE 's/.*gh[[:space:]]+run[[:space:]]+cancel[[:space:]]+([^;&|]*)/\1/p' | head -n 1 || true)
  run_id=""
  skip_next=0
  for tok in $cancel_tail; do
    if [ "$skip_next" -eq 1 ]; then
      skip_next=0
      continue
    fi
    case "$tok" in
      -R|--repo) skip_next=1 ;;
      -*) ;;
      *)
        if [[ "$tok" =~ ^[0-9]+$ ]]; then
          run_id="$tok"
          break
        fi
        ;;
    esac
  done
  if [ -n "$run_id" ] && command -v gh >/dev/null 2>&1; then
    view=$(gh run view "$run_id" -R "$R" --json headSha,headBranch,workflowName,status,jobs 2>/dev/null || true)
    if [ -n "$view" ]; then
      head_sha=$(printf '%s' "$view" | jq -r '.headSha // ""' 2>/dev/null || true)
      head_branch=$(printf '%s' "$view" | jq -r '.headBranch // ""' 2>/dev/null || true)
      workflow=$(printf '%s' "$view" | jq -r '.workflowName // ""' 2>/dev/null || true)
      failed_jobs=$(printf '%s' "$view" | jq '[.jobs[]? | select(.conclusion == "failure" or .conclusion == "timed_out" or .conclusion == "cancelled" or .conclusion == "action_required" or .conclusion == "startup_failure")] | length' 2>/dev/null || echo 0)

      if [ "${failed_jobs:-0}" -eq 0 ] && [ -n "$head_sha" ]; then
        is_current_head=1
        if [ -n "$head_branch" ]; then
          prs=$(gh pr list -R "$R" --head "$head_branch" --state open --json headRefOid 2>/dev/null || true)
          if [ -n "$prs" ]; then
            pr_count=$(printf '%s' "$prs" | jq 'length' 2>/dev/null || echo 0)
            if [ "${pr_count:-0}" -gt 0 ]; then
              match_count=$(printf '%s' "$prs" | jq --arg sha "$head_sha" '[.[]? | select(.headRefOid == $sha)] | length' 2>/dev/null || echo 0)
              if [ "${match_count:-0}" -eq 0 ]; then
                is_current_head=0
              fi
            fi
          fi
        fi

        twin_successes=0
        if [ "$is_current_head" -eq 1 ]; then
          runs=$(gh run list -R "$R" --commit "$head_sha" --limit 20 --json databaseId,workflowName,conclusion 2>/dev/null || true)
          if [ -n "$runs" ]; then
            twin_successes=$(printf '%s' "$runs" | jq --arg id "$run_id" --arg wf "$workflow" '
              [.[]? | select((.databaseId | tostring) != $id and .conclusion == "success" and ($wf == "" or .workflowName == $wf))] | length
            ' 2>/dev/null || echo 0)
          fi
        fi

        if [ "$is_current_head" -eq 1 ] && [ "${twin_successes:-0}" -eq 0 ]; then
          deny "Refusing to cancel active run ${run_id} (${workflow:-workflow} at ${head_sha:0:7}): 0 failed jobs, 0 twin successes, and head is still current."
        fi
      fi
    fi
  fi
fi

# R4: block gh variable set mentioning boat (case-insensitive)
shopt -s nocasematch
re_r4='(^|[[:space:];|&()])gh[[:space:]]+variable[[:space:]]+set([[:space:]]|$)'
if [[ "$cmd" =~ $re_r4 ]] && [[ "$cmd" == *"boat"* ]]; then
  shopt -u nocasematch
  deny "Do not modify boat-related GitHub Actions variables via gh variable set."
fi
shopt -u nocasematch

# R5: block gh workflow run main-backend-check while another run is not completed
re_r5='(^|[[:space:];|&()])gh[[:space:]]+workflow[[:space:]]+run[[:space:]]+[^;&|]*main-backend-check'
if [[ "$cmd" =~ $re_r5 ]] && command -v gh >/dev/null 2>&1; then
  active=$(gh run list -R "$R" --workflow main-backend-check.yml --limit 10 --json status 2>/dev/null \
    | jq '[.[]? | select(.status != "completed")] | length' 2>/dev/null || echo 0)
  if [ "${active:-0}" -gt 0 ]; then
    deny "Another main-backend-check.yml run is not yet completed (${active} active). Wait for it instead of dispatching another."
  fi
fi

# R6: on paseo run copying /tmp/*.md via scp, require DRAFT when brief mentions PR creation
re_paseo='(^|[[:space:];|&()])paseo[[:space:]]+run([[:space:]]|$)'
re_scp='(^|[[:space:];|&()])scp([[:space:]]|$)'
if [[ "$cmd" =~ $re_paseo ]] && [[ "$cmd" =~ $re_scp ]] && [[ "$cmd" == *"/tmp/"*".md"* ]]; then
  briefs=$(printf '%s\n' "$cmd" | grep -Eo '/tmp/[A-Za-z0-9._/-]+\.md' | sort -u || true)
  while IFS= read -r brief; do
    [ -z "$brief" ] && continue
    [ -f "$brief" ] || continue
    if grep -Eiq 'read-only|no pushes|no PRs' "$brief"; then
      continue
    fi
    if grep -Eq '(^|[^[:alnum:]_])PR([^[:alnum:]_]|$)' "$brief" \
      || grep -Eiq 'pull request|gh pr create' "$brief"; then
      if ! grep -q 'DRAFT' "$brief"; then
        deny "Brief ${brief} mentions PR creation without DRAFT. Open worker PRs as DRAFT (gh pr create --draft) and state DRAFT in the brief so CI does not run before READY."
      fi
    fi
  done <<< "$briefs"
fi

exit 0
