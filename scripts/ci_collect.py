"""Bounded, restartable collection of normalized CI evidence."""

import concurrent.futures
import json
import re
import sqlite3
import time

import ci_evidence as source
from ci_trx import load_reader


def open_cache(path, repo, workflow):
    db = sqlite3.connect(path, timeout=3)
    db.executescript("""
        CREATE TABLE IF NOT EXISTS binding (scope TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS observations (
            kind TEXT, key TEXT, at INTEGER, payload TEXT, PRIMARY KEY(kind,key)
        );
    """)
    identity = repo + '/' + workflow
    binding = db.execute("SELECT scope FROM binding").fetchone()
    if binding and binding[0] != identity:
        db.close()
        raise ValueError("Wrong CI project")
    with db:
        db.execute("INSERT OR IGNORE INTO binding VALUES (?)", (identity,))
        db.execute("DELETE FROM observations WHERE at < ?", (int(time.time()) - 14 * 86400,))
    return db


def records(db, kind):
    return {key: json.loads(payload) for key, payload in
            db.execute("SELECT key,payload FROM observations WHERE kind=?", (kind,))}


def store(db, kind, key, at, data):
    with db:
        db.execute("INSERT OR REPLACE INTO observations VALUES (?,?,?,?)",
                   (kind, str(key), at, json.dumps(data, separators=(',', ':'), allow_nan=False)))


def fetch(db, kind, jobs, failed):
    def read(job):
        key, at, fn, args = job
        try:
            return key, at, fn(*args)
        except Exception as error:
            failed.append([kind, type(error).__name__])
            return (key, at, None) if kind == 'artifact' else None

    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        for result in pool.map(read, jobs):
            if result:
                key, at, data = result
                if kind == 'artifact' and data is None:
                    store(db, 'retry', key, at, int(time.time()) + 6 * 3600)
                else:
                    store(db, kind, key, at, data)


def collect(db, repo, workflow, pages=1, limit=8):
    reader = load_reader()
    failures = []
    now = int(time.time())
    known = records(db, 'run')
    for page in range(1, pages + 1):
        for row in source.runs(repo, page, workflow):
            key = str(row['id'])
            if row['finished'] < now - 14 * 86400 or known.get(key, {}).get('attempt', 0) > row['attempt']:
                continue
            if key in known and not row['base'] and row['attempt'] == known[key]['attempt'] and known[key]['head'] == row['head']:
                row.update(base=known[key]['base'], pr=known[key]['pr'])
            store(db, 'run', key, row['finished'], row)
            known[key] = row

    runs = sorted(known.values(), key=lambda r: r['at'], reverse=True)
    keys = set(db.execute("SELECT kind,key FROM observations").fetchall())
    work, scopes = [], {}
    previous = {}
    for row in reversed(runs):
        key = str(row['id']) + '/' + str(row['attempt'])
        if ('jobs', key) not in keys:
            work.append((key, row['finished'], source.jobs, (repo, row)))
        if not row['base'] or not row['pr']:
            continue
        prior = previous.get(row['pr'])
        previous[row['pr']] = row
        bases = [row['base']]
        if prior and prior['base'] == row['base'] and prior['head'] != row['head']:
            bases.append(prior['head'])
        for base in bases:
            comparison = base + '/' + row['head']
            if ('scope', comparison) not in keys:
                scopes[comparison] = (comparison, row['finished'], source.scope, (repo, base, row['head']))
    fetch(db, 'jobs', work[::-1][:limit], failures)
    fetch(db, 'scope', list(scopes.values())[::-1][:limit], failures)

    for page in range(1, pages + 1):
        for item in source.artifacts(repo, page):
            if item['run'] and item['head'] and item['digest']:
                store(db, 'index', item['id'], now, item)
    candidates = []
    unsupported = 0
    cooling = 0
    retry = records(db, 'retry')
    for key, item in records(db, 'index').items():
        run = known.get(str(item['run']))
        if not run or item['head'] != run['head'] or ('artifact', key) in keys:
            continue
        if not reader and re.search(r"(?<!non-)postgres-\d+-attempt-\d+$", item['name']):
            unsupported += 1
            continue
        if retry.get(key, 0) > now:
            cooling += 1
            continue
        candidates.append((key, run['finished'], source.download, (repo, item, reader)))
    candidates.sort(key=lambda job: (-job[1], job[3][1]['size']))
    selected = []
    remaining = 12 * 1024 * 1024 * pages
    for task in candidates:
        size = task[3][1]['size']
        if size <= remaining and len(selected) < limit:
            selected.append(task)
            remaining -= size
    fetch(db, 'artifact', selected, failures)
    return dict(unsupportedPostgres=unsupported, retryLater=cooling, errors=len(failures), failedKinds=sorted(set(k for k, _ in failures)),
                deferredJobs=max(0, len(work)-limit), deferredScopes=max(0, len(scopes)-limit),
                deferredArtifacts=len(candidates)-len(selected))
