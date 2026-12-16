# Connect work to It’s a Plan

Use a private issue catalog for each Coord project. The board resolves exact issue references in the task title, PR title and branch against that catalog. A branch such as `fix/APP-42-W12-repair-checkout` and a title that mentions `APP-42` yield one link. A PR number alone, an unrecognized key or an archived issue yields none. This is a reference for readers. It cannot authorize work or mark a request complete.

## Configure a project

Set these fields on the matching [workspace project](projects.md). Use the HTTPS origin of the tracker, without a trailing slash. The prefix must be its uppercase project key followed by a hyphen.

```json
{
  "id": "books",
  "name": "Bookshop",
  "repositories": [{"repo": "example/books", "workboard": "/private/books/work.db"}],
  "issuePrefix": "APP-",
  "issueOrigin": "https://plan.example",
  "issueCatalog": "/private/books/issues.json"
}
```

For a standalone monitor, set `COORD_ISSUE_PROJECT` to `books`, `COORD_ISSUE_PREFIX` to `APP-`, `COORD_ISSUE_ORIGIN` to `https://plan.example` and `COORD_ISSUE_CATALOG` to the absolute file path. Omitting the catalog disables links. Workspace launches use their own project settings.

## Refresh the catalog

Use an authenticated It’s a Plan MCP connection for the source instance. Only read operations are needed.

1. Call `list_projects`. Identify the exact team and project. Use its `ref`, for example `ops.APP`, when querying issues. Copy its `teamRef`, `key` and internal `id` to `teamRef`, `projectKey` and `projectId`. The catalog's `project` is the local Coord ID.
2. For each distinct referenced key, call `get_issue_by_number` with the qualified `projectKey` and numeric `sequenceNumber`. Check that the returned project ID and identifier match. Keep only the fields below. Omit archived and missing issues. If the tracker is unavailable, retain the previous complete catalog and flag the refresh failure.
3. Write the complete JSON to a temporary file in the same private directory. Set mode `0600`, owned by the account running Coord, then rename it over the catalog. Use a regular file up to 4 MiB. On the next board refresh, invalid or conflicting data disables links with a warning. The board itself remains usable. Previously exported snapshots retain their earlier data.

```json
{
  "source": "itsaplan",
  "project": "books",
  "origin": "https://plan.example",
  "teamRef": "ops",
  "projectKey": "APP",
  "projectId": 7,
  "issues": [
    {
      "id": 906,
      "projectId": 7,
      "identifier": "APP-42",
      "sequenceNumber": 42,
      "startDate": "2028-02-29",
      "dueDate": "2028-03-03",
      "archivedAt": null
    }
  ]
}
```

Dates are optional calendar days. Preserve unknown dates as null or omit them. The example uses [the authenticated issue route](https://github.com/croffasia/itsaplan/blob/7a640122ff1457c5e5a8d343d8e3ae31e507a815/apps/web/src/app/issue/%5BissueId%5D/page.tsx#L8-L22) at `/issue/906`. The issue number 42 and internal ID 906 serve different purposes. Readers still need tracker access. Keep credentials, sharing tokens and issue descriptions out of the catalog. Coord reads the file offline and never creates public links or updates tracker records.
