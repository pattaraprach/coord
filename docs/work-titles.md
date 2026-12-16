# Name work before creating the branch

Use a short description of the outcome, such as “Restore booking prices”. Keep the work type, work ID, tracker key and dependency numbers separate. Give a technical subject its own immutable identifier for approval.

Run this from the Coord installation directory.

```sh
node scripts/name-work.mjs <<'JSON'
{"id":"W42","kind":"Bug","title":"Restore booking prices","issue":"ERP-151"}
JSON
```

The result includes `fix/ERP-151-W42-restore-booking-prices`. Omit the optional `issue` if no issue exists. Include an existing `branch` in the input to check it against the generated name. A mismatch exits with an error. Neither command creates or renames a branch.

| Work type | Branch prefix |
| --- | --- |
| Bug | fix |
| Feature | feat |
| Performance | perf |
| Testing | test |
| CI | ci |
| Maintenance | chore |

Use one plain line of up to 80 characters. Leave URLs, work IDs and PR references out of the title. For a project with different ID conventions, set `COORD_TASK_PREFIX` and `COORD_ISSUE_PREFIX` for both commands. The defaults are `W` and `ERP-`. A matching prefix alone cannot confirm an issue exists.

## Require names for new assignments

Set `COORD_REQUIRE_WORK_NAME=1` on the process running [the assignment helper](operations.md#authorize-one-job). Include the naming result as the top-level `name` in the authorization. The work ID must agree with `work.id`. A supplied name is always validated. Missing required names and branch mismatches fail before import.

The helper records the work type, title and branch above the original note. It preserves the approved subject, result and prerequisites. Keep the same input for a retry. A different name changes the recorded work and cannot replace the original under the same ID.

This policy applies to `scripts/assign.mjs`. Existing data, external Git operations, direct owner API calls and direct Rust imports remain independent. Legacy headings are shortened for display only. Release plan overrides take precedence over an inferred type. The original wording remains available for evidence and search.
