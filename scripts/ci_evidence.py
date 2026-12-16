"""Read-only GitHub job, scope and optional backend timing evidence."""

import hashlib
import io
import json
import math
import os
import re
import subprocess
import zipfile
from collections import defaultdict
from datetime import datetime
from pathlib import PurePosixPath

from ci_trx import trx_rows

SHA = re.compile("[a-f0-9]{40}")
MAX_ZIP = 5 * 1024 * 1024
MAX_JSON = 12 * 1024 * 1024


def get(repo, suffix, binary=False):
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", repo) or ".." in repo:
        raise ValueError("Invalid project")
    response = subprocess.run(["gh", "api", "--hostname", "github.com", "--method", "GET",
                               f"repos/{repo}/{suffix}"], capture_output=True, timeout=25, check=True,
                              env={**os.environ, "GH_PROMPT_DISABLED": "1"})
    return response.stdout if binary else json.loads(response.stdout)


def timestamp(value):
    return int(datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp())


def runs(repo, page, workflow):
    payload = get(repo, f"actions/runs?per_page=100&page={page}")
    for row in payload["workflow_runs"]:
        if row["path"] != workflow or row["event"] not in ("pull_request", "pull_request_review", "push", "schedule"):
            continue
        if row["status"] != "completed" or row["conclusion"] == "skipped":
            continue
        links = row.get("pull_requests") or []
        pr = links[0] if len(links) == 1 else {}
        base = pr.get("base", {}).get("sha")
        if not SHA.fullmatch(row["head_sha"]) or (base and not SHA.fullmatch(base)):
            raise ValueError("Invalid revision")
        yield dict(id=row["id"], workflow=row["workflow_id"], event=row["event"], head=row["head_sha"],
                   base=base, pr=pr.get("number"), attempt=row["run_attempt"], result=row["conclusion"],
                   at=timestamp(row["created_at"]), finished=timestamp(row["updated_at"]))


def jobs(repo, run):
    selected = []
    data = get(repo, f"actions/runs/{run['id']}/jobs?filter=all&per_page=100")
    if data["total_count"] != len(data["jobs"]):
        raise ValueError("Incomplete job history")
    for row in data["jobs"]:
        if row["conclusion"] == "skipped" or not row.get("runner_name"):
            continue
        if row["run_id"] != run["id"] or row["head_sha"] != run["head"]:
            raise ValueError("Job revision mismatch")
        start, end = timestamp(row["started_at"]), timestamp(row["completed_at"])
        if end < start:
            raise ValueError("Invalid job times")
        selected.append(dict(id=row["id"], attempt=row["run_attempt"], name=row["name"][:200],
                             runner=row["runner_name"][:120], result=row["conclusion"],
                             start=start, end=end, seconds=end - start))
    return selected


def scope(repo, base, head):
    if not SHA.fullmatch(base) or not SHA.fullmatch(head):
        raise ValueError("Invalid comparison")
    data = get(repo, f"compare/{base}...{head}")
    files = data.get("files", [])
    if not files or len(files) >= 300:
        return None
    paths = [f[name] for f in files for name in ("filename", "previous_filename") if name in f]
    text = all("patch" in f and f["status"] != "renamed" for f in files)
    return dict(files=len(files), lines=sum(f["changes"] for f in files) if text else None,
                forward=data["status"] == "ahead",
                docs=all(PurePosixPath(path).suffix.lower() in (".md", ".mdx", ".rst") for path in paths))


def artifacts(repo, page):
    for item in get(repo, f"actions/artifacts?per_page=100&page={page}")["artifacts"]:
        if item["expired"] or item["size_in_bytes"] > MAX_ZIP:
            continue
        if not item["name"].startswith(("backend-nonpg-evidence-", "backend-test-timings-")):
            continue
        run = item.get("workflow_run") or {}
        yield dict(id=item["id"], digest=item.get("digest"), size=item["size_in_bytes"],
                   run=run.get("id"), head=run.get("head_sha"), name=item["name"])


def metrics(data):
    peak, elapsed = data["anon_peak_bytes"], float(data["elapsed_seconds"])
    if not isinstance(peak, int) or peak < 0 or not math.isfinite(elapsed) or elapsed < 0:
        raise ValueError("Bad resource measurement")
    if data["schema_version"] != 1 or not re.fullmatch(r"[\w.-]{1,90}", data["partition"]):
        raise ValueError("Unrecognized partition")
    if (not re.fullmatch("[a-f0-9]{64}", data["manifest_sha256"]) or data["anon_samples"] < 2
            or not isinstance(data["expected_count"], int) or data["expected_count"] <= 0):
        raise ValueError("Incomplete shard evidence")
    return dict(partition=data["partition"], manifest=data["manifest_sha256"], count=data["expected_count"],
                seconds=round(elapsed, 2), peak=peak // 1048576,
                passed=data["returncode"] == 0 and not data["failure"] and not data["cancelled_signal"])


def timings(data):
    methods = defaultdict(lambda: [0, 0.0, 0])
    for test in data["tests"]:
        project, method, _ = test["key"].split("|", 2)
        value = float(test["seconds"])
        if not math.isfinite(value) or value < 0:
            raise ValueError("Bad duration")
        if not re.fullmatch(r"[\w.+`-]{1,250}", method) or not re.fullmatch(r"[\w.-]{1,120}", project):
            continue
        row = methods[project + "|" + method]
        row[0] += 1
        row[1] = round(row[1] + value, 4)
        row[2] += int(test["outcome"] != "Passed")
    return {key: row for key, row in methods.items() if row[1] >= 1 or row[2]}


def extract(blob, artifact, reader=None):
    if len(blob) > MAX_ZIP or len(blob) != artifact["size"] or artifact["digest"] != "sha256:" + hashlib.sha256(blob).hexdigest():
        raise ValueError("Artifact digest mismatch")
    with zipfile.ZipFile(io.BytesIO(blob)) as archive:
        matches = [f for f in archive.infolist()
                   if PurePosixPath(f.filename).name in ("aggregate-metrics.json", "durations.json")]
        if not matches:
            if reader and any(f.filename.endswith('.trx') for f in archive.infolist()):
                return {"methods": timings({"tests": trx_rows(archive, reader)}), "trx": True}
            return {"unavailable": "no report"}
        if len(matches) != 1 or matches[0].file_size > MAX_JSON:
            raise ValueError("Missing or ambiguous artifact")
        file = matches[0]
        with archive.open(file) as stream:
            content = stream.read(MAX_JSON + 1)
        if len(content) > MAX_JSON:
            raise ValueError("Oversized report")
        data = json.loads(content)
        if file.filename.endswith("aggregate-metrics.json"):
            return {"shard": metrics(data)}
        return {"methods": timings(data)}


def download(repo, item, reader=None):
    return extract(get(repo, f"actions/artifacts/{item['id']}/zip", True), item, reader)
