"""Optional local project reader for test runs without JSON summaries."""

import hashlib
import os
import runpy
import re
import xml.etree.ElementTree as ET
from types import SimpleNamespace
import tempfile
from pathlib import Path


def load_reader():
    path = os.environ.get('COORD_CI_TRX_READER')
    digest = os.environ.get('COORD_CI_TRX_SHA256')
    if not path and not digest:
        return None
    if not path or not Path(path).is_absolute() or not digest:
        raise ValueError('Expected a pinned local TRX reader')
    code = Path(path).read_bytes()
    if hashlib.sha256(code).hexdigest() != digest:
        raise ValueError('Unexpected project reader revision')
    with tempfile.TemporaryDirectory() as folder:
        copy = Path(folder) / 'reader.py'
        copy.write_bytes(code)
        module = runpy.run_path(str(copy))
    return reader_with_failures(module)


def reader_with_failures(module):
    parse = module['parse_trx']
    rejected = module.get('EvidenceError', ())

    def read(path):
        try:
            return parse(path)
        except rejected:
            failures = negative_evidence(path.read_bytes(), module)
            if not failures:
                raise
            return failures
    return read


def negative_evidence(content, module):
    # The project's success validator rejects an entire test run on one failure.
    # Rejected reports may disqualify a method but never add passing evidence.
    document = content.decode('utf-8-sig')
    if '\0' in document or re.search(r'<!\s*(?:DOCTYPE|ENTITY)\b', document, re.I):
        raise ValueError('Forbidden XML declaration')
    root = ET.fromstring(document, parser=ET.XMLParser(target=module['BoundedTreeBuilder']()))
    one = module['one_child']
    children = module['children']
    if root.tag != module['qualified']('TestRun'):
        raise ValueError('Invalid run')
    definitions = {}
    for unit in children(one(root, 'TestDefinitions'), 'UnitTest'):
        method = one(unit, 'TestMethod').attrib
        project = module['project_name'](method['codeBase'])
        if unit.attrib['id'] in definitions:
            raise ValueError('Duplicate method definition')
        definitions[unit.attrib['id']] = project + '|' + method['className'] + '.' + method['name'] + '|'
    negative = []
    for result in children(one(root, 'Results'), 'UnitTestResult'):
        item = result.attrib
        if item['outcome'] != 'Passed':
            negative.append(SimpleNamespace(key=definitions[item['testId']], seconds=0,
                                            outcome=item['outcome'], execution_id=item['executionId']))
    return negative


def trx_rows(archive, reader):
    files = [f for f in archive.infolist() if f.filename.endswith('.trx')]
    if not files or len(files) > 64 or sum(f.file_size for f in files) > 32 * 1024 * 1024:
        raise ValueError('Missing or oversized TRX evidence')
    seen = set()
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / 'results.trx'
        for entry in files:
            path.write_bytes(archive.read(entry))
            for test in reader(path):
                if test.execution_id in seen:
                    raise ValueError('Repeated TRX execution')
                seen.add(test.execution_id)
                yield dict(key=test.key, seconds=test.seconds, outcome=test.outcome)
