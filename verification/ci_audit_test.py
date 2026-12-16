import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import ci_audit
import ci_collect
import ci_evidence
import ci_trx
from ci_review import review


def workflow(i, **changes):
    start = 10000 * i
    run = dict(id=i, workflow=1, event='pull_request', head=str(i), pr=5, base='base', at=start,
               finished=start + 9000, attempt=1, result='success')
    run['jobs'] = [dict(id=i*10, attempt=1, runner="worker-a", name="Test", start=start, end=start + 100,
                        seconds=100, result='success')]
    return {**run, **changes}


def report(data):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, 'w') as archive:
        for name, content in data.items():
            archive.writestr(name, json.dumps(content))
    blob = buf.getvalue()
    return blob, dict(digest='sha256:' + hashlib.sha256(blob).hexdigest(), size=len(blob))


class Review(unittest.TestCase):
    def test_only_prior_success_on_same_revision_and_mode(self):
        first, second = workflow(1), workflow(2, head='1')
        finding, = review([second, first], {})['findings']
        self.assertEqual((finding['kind'], finding['priorJob'], finding['job']), ('repeat-pass', 10, 20))
        for changes in (dict(head='another'), dict(pr=4), dict(base=None), dict(base='changed'),
                        dict(event='pull_request_review'), dict(workflow=4)):
            self.assertFalse(review([first, {**second, **changes}], {})['findings'])
        second['jobs'].append({**second['jobs'][0], 'name':'backend / Backend merge tests'})
        self.assertFalse(review([first, second], {})['findings'])
        first['jobs'][0]['result'] = 'failure'
        self.assertFalse(review([first, workflow(3, head='1')], {})['findings'])

    def test_gate_only_runs_do_not_generate_repeat_or_runtime_flags(self):
        first, second = workflow(1), workflow(2, head='1')
        for job in first['jobs'] + second['jobs']:
            job['name'] = 'ci-required'
        self.assertEqual(review([first, second], {})['counts'], {})

    def test_retries_keep_attempt_identity_and_ignore_concurrent_runs(self):
        first = workflow(1, base=None, pr=None)
        second = workflow(2, base=None, pr=None)
        first['jobs'].append({**second['jobs'][0], 'attempt':2})
        self.assertEqual(review([first], {})['counts'], {'repeat-pass':1})
        old = workflow(3)
        old['jobs'][0]['end'] = 40050
        self.assertEqual(review([old, workflow(4, head='3')], {})['counts'], {})

    def test_scope_uses_comparisons_and_cost_without_waiving_checks(self):
        reports = {'1/2':dict(forward=True, docs=True), 'base/2':dict(files=2, lines=31, docs=False)}
        first, second = workflow(1), workflow(2)
        second['jobs'][0]['seconds'] = 720
        self.assertEqual(review([first, second], reports)['counts'], {'small-cost':1, 'docs-repeat':1})
        reports['1/2']['forward'] = False
        reports['base/2']['lines'] = None
        self.assertEqual(review([first, second], reports)['counts'], {})
        reports['base/2']['docs'] = True
        self.assertEqual(review([first, second], reports)['counts'], {'docs-cost':1})

    def test_median_uses_earlier_distinct_heads_with_same_runner_or_comparable_partition(self):
        history = [workflow(i, shards=[dict(partition='a', peak=2000, count=500, passed=True, artifact=10)])
                   for i in range(1, 7)]
        last = history[-1]
        last['jobs'][0]['seconds'] = 210
        last['shards'][0]['peak'] = 3400
        self.assertEqual(review(history, {})['counts'], {'slow-job':1, 'memory-spike':1})
        self.assertEqual(review(history[1:], {})['counts'], {})
        self.assertEqual(review([*history[1:], history[1]], {})['counts'], {})
        last['jobs'][0]['runner'] = 'other'
        last['shards'][0]['count'] = 60
        self.assertEqual(review(history, {})['counts'], {})

    def test_pass_streak_is_review_only_and_even_a_fast_failure_disqualifies_it(self):
        rows = [workflow(i, methods={'Suite|Test':[4, 18, 0]}) for i in range(1, 9)]
        found, = review(rows, {})['findings']
        self.assertEqual((found['executions'], found['distinctHeads'], found['seconds']), (32, 8, 144))
        self.assertEqual(review([*rows[:7], rows[0]], {})['counts'], {})
        failed = ci_evidence.timings({'tests':[dict(key='Suite|Test|private', seconds='0.001', outcome='Failed')]})
        self.assertEqual(review(rows + [workflow(9, methods=failed)], {})['counts'], {})

    def test_report_integrity_and_no_untrusted_paths_or_display_parameters(self):
        data = {'tests':[dict(key='Suite|Check|private', seconds='1.1', outcome='Passed')]*2}
        blob, meta = report({'dir/durations.json': data, '../never.txt':'hidden'})
        self.assertEqual(ci_evidence.extract(blob, meta), {'methods':{'Suite|Check':[2, 2.2, 0]}})
        with self.assertRaises(ValueError):
            ci_evidence.extract(blob, {**meta, 'digest':'wrong'})
        with self.assertRaises(ValueError):
            ci_evidence.extract(*report({'a/durations.json':data, 'b/durations.json':data}))
        self.assertEqual(ci_evidence.extract(*report({'file.log':'test'})), {'unavailable':'no report'})

    def test_reader_pins_local_code_and_never_loads_archive_code(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'trusted.py'
            path.write_text("""from types import SimpleNamespace
def parse_trx(path):
    assert path.name == 'results.trx'
    return [SimpleNamespace(key='Suite|Case|argument', execution_id='1', seconds=3, outcome='Passed')]
""")
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            config = {'COORD_CI_TRX_READER':str(path), 'COORD_CI_TRX_SHA256':digest}
            with patch.dict(os.environ, config):
                reader = ci_trx.load_reader()
                path.write_text("raise AssertionError('never load')")
                with self.assertRaises(ValueError):
                    ci_trx.load_reader()
            files = {'../../a.trx':'data', 'reader.py':'raise AssertionError()'}
            result = ci_evidence.extract(*report(files), reader)
            self.assertEqual(result, {'methods':{'Suite|Case':[1, 3, 0]}, 'trx':True})
            with self.assertRaises(ValueError):
                ci_evidence.extract(*report({**files, 'b.trx':'data'}), reader)

    def test_failed_trx_can_only_disqualify_a_test(self):
        import xml.etree.ElementTree as ET

        def success_only(path):
            raise ValueError('failed run')

        module = dict(parse_trx=success_only, EvidenceError=ValueError, BoundedTreeBuilder=ET.TreeBuilder,
                      qualified=str, one_child=lambda node, tag: node.find(tag),
                      children=lambda node, tag: node.findall(tag), project_name=lambda name: name[:-4])
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / 'input.trx'
            xml = """<TestRun><TestDefinitions>
              <UnitTest id="A"><TestMethod className="Example" name="A" codeBase="Tests.dll"/></UnitTest>
              <UnitTest id="B"><TestMethod className="Example" name="B" codeBase="Tests.dll"/></UnitTest>
              </TestDefinitions><Results>
              <UnitTestResult outcome="Passed" testId="A" executionId="1"/>
              <UnitTestResult outcome="Failed" testId="B" executionId="2"/>
              </Results></TestRun>"""
            source.write_text(xml)
            read = ci_trx.reader_with_failures(module)
            values = read(source)
            self.assertEqual([(v.key, v.outcome) for v in values], [('Tests|Example.B|', 'Failed')])
            source.write_text(xml.replace('Failed', 'Passed'))
            with self.assertRaises(ValueError):
                read(source)
            source.write_text('<!DOCTYPE TestRun>' + xml)
            with self.assertRaises(ValueError):
                read(source)

    def test_sampled_peak_is_never_inferred_from_unlabelled_tsv(self):
        metrics = dict(schema_version=1, expected_count=23, anon_peak_bytes=3145728000,
                       partition='sample-1', elapsed_seconds=17, manifest_sha256='d'*64, anon_samples=3,
                       returncode=0, failure=None, cancelled_signal=None)
        self.assertEqual(ci_evidence.extract(*report({'aggregate-metrics.json':metrics}))['shard']['peak'], 3000)
        metrics['anon_samples'] = 1
        with self.assertRaises(ValueError):
            ci_evidence.extract(*report({'aggregate-metrics.json':metrics}))

    def test_restart_cache_and_failure_preserve_evidence_and_project_binding(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'cache.sqlite'
            row = workflow(5, finished=int(time.time()), base=None, head='a'*40)
            jobs = row.pop('jobs')
            with patch.object(ci_evidence,'runs',return_value=[row]), patch.object(ci_evidence,'artifacts',return_value=[]), \
                 patch.object(ci_evidence,'jobs',side_effect=[ValueError('failed'), jobs]) as read:
                db = ci_collect.open_cache(path, 'org/a','ci')
                self.assertEqual(ci_collect.collect(db, 'org/a', 'ci')['errors'], 1)
                self.assertEqual(ci_collect.collect(db, 'org/a', 'ci')['errors'], 0)
                db.close()
                db = ci_collect.open_cache(path, 'org/a','ci')
                coverage = ci_collect.collect(db, 'org/a','ci')
                self.assertEqual(read.call_count, 2)
                result = ci_audit.analyze(db, 'org/a','ci',coverage)
                self.assertEqual(result['coverage']['jobs'], 1)
                self.assertEqual(result['runs']['5']['runnerSeconds'], 100)
                output = Path(tmp) / 'review.json'
                ci_audit.publish(output, result)
                with self.assertRaises(ValueError):
                    ci_audit.publish(output, {'value':float('nan')})
                self.assertEqual(json.loads(output.read_text()), result)
                db.close()
            with self.assertRaises(ValueError):
                ci_collect.open_cache(path, 'org/b','ci')


if __name__ == '__main__':
    unittest.main()
