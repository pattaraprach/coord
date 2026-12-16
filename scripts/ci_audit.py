"""Build an atomic local report, retaining the last complete report on failure."""

import json
import os
import sys
import tempfile
import time
from collections import defaultdict
from pathlib import Path

from ci_collect import collect, open_cache, records
from ci_review import review


def analyze(db, repo, workflow, coverage):
    runs = records(db, 'run')
    for key, group in records(db, 'jobs').items():
        run, attempt = key.split('/')
        if run in runs and int(attempt) == runs[run]['attempt']:
            runs[run]['jobs'] = group
    index = records(db, 'index')
    no_report = 0
    trx = 0
    for key, payload in db.execute("SELECT key,payload FROM observations WHERE kind='artifact'"):
        item = index.get(key)
        if not item:
            continue
        run = runs.get(str(item['run']))
        if not run or item['head'] != run['head']:
            continue
        evidence = json.loads(payload)
        if evidence.get('trx'):
            trx += 1
        if 'unavailable' in evidence:
            no_report += 1
        if 'shard' in evidence:
            run.setdefault('shards', []).append({**evidence['shard'], 'artifact': item['id']})
        if 'methods' in evidence:
            methods = run.setdefault('methods', defaultdict(lambda: [0, 0, 0]))
            for name, data in evidence['methods'].items():
                row = methods[name]
                for n in range(3):
                    row[n] += data[n]

    report = review(list(runs.values()), records(db, 'scope'))
    report['coverage'].update(coverage, missingReports=no_report, trxReports=trx)
    report.update(repo=repo, workflow=workflow, at=int(time.time()))
    report['runs'] = {k: {name: r.get(name) for name in ('head', 'base', 'pr', 'event', 'result', 'attempt',
                                                        'runnerSeconds', 'scope', 'mode', 'finished')}
                      for k, r in runs.items()}
    return report


def publish(path, report):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False, mode='w') as out:
        temp = Path(out.name)
        try:
            json.dump(report, out, separators=(',', ':'), allow_nan=False)
            out.flush()
            os.fsync(out.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def main():
    os.umask(0o077)
    base, repo, workflow = sys.argv[1:]
    db = open_cache(base + '.sqlite', repo, workflow)
    try:
        coverage = collect(db, repo, workflow)
        report = analyze(db, repo, workflow, coverage)
        publish(Path(base + '.json'), report)
        print(json.dumps(report['coverage']))
    finally:
        db.close()


if __name__ == '__main__':
    main()
