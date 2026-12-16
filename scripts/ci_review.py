"""Compare actual executions. No finding authorizes skipping, retrying or cancelling CI."""

from collections import Counter, defaultdict
from statistics import median


def spike(value, history, extra):
    if len(history) < 5:
        return None
    baseline = median(history[-20:])
    if value >= 1.5 * baseline and value >= baseline + extra:
        return {"value": value, "median": baseline, "samples": min(len(history), 20)}
    return None


def review_jobs(runs, scopes, flag):
    successful = {}
    earlier = {}
    baselines = defaultdict(list)
    comparable = 0
    rows = []
    for run in runs:
        if 'jobs' not in run:
            continue
        scope = scopes.get(str(run['base']) + '/' + run['head'])
        seconds = sum(job['seconds'] for job in run['jobs'])
        run['runnerSeconds'] = seconds
        run['scope'] = scope
        if scope and seconds >= 600:
            if scope['docs']:
                flag(run, 'docs-cost', seconds=seconds, files=scope['files'])
            elif scope['files'] <= 3 and scope['lines'] is not None and 0 < scope['lines'] <= 60:
                flag(run, 'small-cost', seconds=seconds, files=scope['files'], lines=scope['lines'])
        plan = {job['name'] for job in run['jobs']}
        run['mode'] = ('merge' if any('Backend merge' in name for name in plan)
                       else 'affected' if any('Backend affected' in name for name in plan) else 'other')
        rows.extend((run, job) for job in run['jobs'] if job['name'] not in
                    {'Select required checks', 'Recent PR CI plans', 'Clear stale merge-check', 'ci-required'})

    for run, job in sorted(rows, key=lambda pair: pair[1]['start']):
        if job['result'] not in ('success', 'failure', 'timed_out'):
            continue
        name = job['name']
        context = (run['workflow'], run['event'], run['mode'], name)
        identity = context + (run['pr'], run['base'], run['head'])
        same = successful.get(identity) if run['base'] and run['pr'] else None
        same = same or successful.get((run['id'], name))
        work = dict(job=job['id'], name=name, attempt=job['attempt'], result=job['result'])
        if job['seconds'] >= 60 and same and same[1]['end'] <= job['start']:
            prior, old = same
            if prior['id'] != run['id'] or old['attempt'] != job['attempt']:
                flag(run, 'repeat-pass', **work, prior=prior['id'], priorJob=old['id'], seconds=job['seconds'])
        elif job['seconds'] >= 60 and run['base'] and run['pr']:
            prior = earlier.get(context + (run['pr'], run['base']))
            if prior and prior[1]['end'] <= job['start'] and prior[0]['head'] != run['head']:
                diff = scopes.get(prior[0]['head'] + '/' + run['head'])
                if diff and diff['forward'] and diff['docs']:
                    flag(run, 'docs-repeat', **work, prior=prior[0]['id'], priorJob=prior[1]['id'],
                         seconds=job['seconds'])
        series = baselines[context + (job['runner'],)]
        history = [value for end, value, head in series if end <= job['start'] and head != run['head']]
        if len(history) >= 5:
            comparable += 1
        if job['result'] == 'success':
            evidence = spike(job['seconds'], history, 60)
            if evidence:
                flag(run, 'slow-job', **work, runner=job['runner'], seconds=evidence)
            successful[identity] = successful[(run['id'], name)] = (run, job)
            earlier[context + (run['pr'], run['base'])] = (run, job)
            if all(head != run['head'] for _, _, head in series):
                series.append((job['end'], job['seconds'], run['head']))
    return comparable


def review_shards(runs, flag):
    history = defaultdict(list)
    measured = comparable = 0
    for run in runs:
        for shard in run.get('shards', []):
            measured += 1
            key = (run['workflow'], run['event'], shard['partition'])
            samples = history[key]
            prior = [s for head, end, s in samples if head != run['head'] and end <= run['at']
                     and abs(s['count'] - shard['count']) <= 0.1 * shard['count']]
            if len(prior) >= 5:
                comparable += 1
            peak = spike(shard['peak'], [s['peak'] for s in prior], 512)
            if peak:
                flag(run, 'memory-spike', partition=shard['partition'], peakMiB=peak,
                     tests=shard['count'], artifact=shard['artifact'])
            if shard['passed'] and all(head != run['head'] for head, _, _ in samples):
                samples.append((run['head'], run['finished'], shard))
    return measured, comparable


def review_methods(runs, flag):
    methods = defaultdict(dict)
    for run in runs:
        for method, (executions, seconds, other) in run.get('methods', {}).items():
            key = (run['workflow'], run['event'], method)
            current = methods[key].setdefault(run['head'], [0, 0, 0, run])
            current[0] += executions
            current[1] += seconds
            current[2] += other
            current[3] = run
    ranked = []
    for (_, _, method), heads in methods.items():
        if len(heads) < 8 or any(row[2] for row in heads.values()):
            continue
        cost = sum(row[1] for row in heads.values())
        if cost >= 120 and median(row[1] for row in heads.values()) >= 5:
            newest = max((row[3] for row in heads.values()), key=lambda run: run['finished'])
            ranked.append((round(cost, 1), method, len(heads), sum(row[0] for row in heads.values()), newest))
    for cost, method, count, executions, newest in sorted(ranked, key=lambda r: -r[0]):
        flag(newest, 'test-review', method=method, distinctHeads=count, executions=executions, seconds=cost)
    return len(ranked)


def review(runs, scopes):
    findings = []

    def flag(run, kind, **evidence):
        findings.append(dict(kind=kind, run=run['id'], pr=run['pr'], at=run['finished'], **evidence))

    ordered = sorted(runs, key=lambda run: run['finished'])
    timed = review_jobs(ordered, scopes, flag)
    measured, comparable = review_shards(ordered, flag)
    candidates = review_methods(ordered, flag)
    findings.sort(key=lambda item: -item['at'])
    return dict(coverage=dict(runs=len(runs), jobRuns=sum('jobs' in r for r in runs),
                              jobs=sum(len(r.get('jobs', [])) for r in runs), comparableJobs=timed,
                              scopes=sum(bool(r.get('scope')) for r in runs), shardPeaks=measured,
                              comparablePeaks=comparable, testRuns=sum(bool(r.get('methods')) for r in runs),
                              testReviewCandidates=candidates),
                counts=dict(Counter(f['kind'] for f in findings)), findings=findings)
