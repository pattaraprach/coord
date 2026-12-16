"""Select a successor through the operator's existing Paseo monitor."""
import argparse
from contextlib import contextmanager
from datetime import datetime
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
from uuid import UUID


def require(condition, problem):
    if not condition:
        raise ValueError(problem)


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True, timeout=15).stdout.strip()


def private(path):
    info = path.lstat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o022, 'Unsafe local selection path')
    require(stat.S_ISREG(info.st_mode) or stat.S_ISDIR(info.st_mode), 'Unexpected file type')


def mirror(host, before, after, apply):
    require(re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.-]*', host), 'Expected an SSH host alias')
    script = """
set -eu
cd "$HOME/coord-run"
exec 9<.
flock -w 4 9
test -f coord-id && test ! -L coord-id || exit 1
id=$(cat coord-id)
if [ "$id" = "$1" ] && [ "$3" = 1 ]; then
  tmp=$(mktemp .coord-id.XXXXXXXX)
  trap 'rm -f "$tmp"' EXIT
  printf '%s\\n' "$2" > "$tmp"
  chmod 600 "$tmp"
  mv "$tmp" coord-id
fi
cat coord-id
"""
    result = subprocess.run(['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', host,
                             'sh', '-s', '--', before, after, str(int(apply))],
                            input=script, check=True, capture_output=True, text=True, timeout=15)
    value = result.stdout.strip()
    require(value in ([after] if apply else [before, after]), 'Mirror disagrees. Inspect routing before retrying.')
    return value


@contextmanager
def selection_lock(directory):
    lock = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(lock)


def transfer(options):
    db, before, after = options.db.absolute(), options.previous, options.successor
    require(before == str(UUID(before)) and after == str(UUID(after)) and before != after,
            'Supply distinct full Paseo IDs')
    private(db.parent)
    private(db)
    profile = Path(str(db) + '.coordinator.mcp.json')
    private(profile)
    args = json.loads(profile.read_text())['mcpServers']['coord']['args']
    require(args[1] == str(db) and args[2:12:2] == ['--coordinator-server', '--coordinator-file',
            '--session', '--generation', '--binary'], 'Check the published profile')
    pointer = Path(args[5])
    private(pointer.parent)
    private(pointer)
    require((Path.home() / '.paseo/server-id').read_text().strip() == args[3], 'Wrong Paseo host')
    target = json.loads(run('paseo', 'inspect', after, '--json'))
    require(target['Id'] == after and target['Archived'] is False and not target['ArchivedAt']
            and Path(target['Cwd']).resolve() == options.workspace.resolve(strict=True),
            'Successor must be an unarchived session in the specified workspace')
    prefix = 'paseo/' + args[3] + '/'
    with selection_lock(db.parent):
        def check():
            rotation = json.loads(run(args[11], db, 'rotation'))
            active, pending = rotation['active'], rotation['candidate']
            require(active and active['reason'] != 'expired', 'Use recovery for an expired or missing coordinator')
            accepted = active['session'] == prefix + after and active['generation'] == options.generation + 1
            if not accepted:
                created = datetime.fromisoformat(target['CreatedAt'].replace('Z', '+00:00'))
                require(created.timestamp() >= active['since'], 'Select a fresh successor')
            require(accepted or (active['session'] == prefix + before and active['generation'] == options.generation),
                    'Stale transfer. Read the current rotation.')
            require(not pending or (not accepted and pending['session'] == prefix + after and not pending['expired']),
                    'Another or expired nomination needs reconciliation')
            require(rotation['latest'] == options.generation + int(accepted or bool(pending)),
                    'Generation changed. Read the current rotation.')
            current = pointer.read_text().strip()
            require(current in ([after] if accepted or pending else [before, after]), 'Local selection changed')
            return current, 'active' if accepted else 'candidate' if pending else 'awaiting-monitor'

        current, state = check()
        remote = mirror(options.mirror, before, after, False) if options.mirror else None
        if not options.apply:
            return dict(dryRun=True, local=current, mirror=remote, successor=after, state=state)
        current, state = check()
        if current == before:
            with tempfile.NamedTemporaryFile(dir=pointer.parent, mode='w', delete=False) as tmp:
                tmp.write(after + '\n')
                tmp.flush()
                os.fsync(tmp.fileno())
            try:
                require(check()[0] == before, 'Local selection changed')
                os.replace(tmp.name, pointer)
            finally:
                Path(tmp.name).unlink(missing_ok=True)
        if options.mirror and remote != after:
            mirror(options.mirror, before, after, True)
        current, state = check()
        require(current == after, 'Selection changed during transfer')
        return dict(selected=after, state=state, next='coord-feedback handoff')


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('db', type=Path)
    parser.add_argument('generation', type=int)
    parser.add_argument('previous')
    parser.add_argument('successor')
    parser.add_argument('--workspace', required=True, type=Path)
    parser.add_argument('--mirror')
    parser.add_argument('--apply', action='store_true')
    try:
        print(json.dumps(transfer(parser.parse_args())))
    except (OSError, ValueError, IndexError, KeyError, TypeError, subprocess.SubprocessError) as error:
        cause = 'Check SSH or Paseo connectivity' if isinstance(error, subprocess.SubprocessError) else str(error)
        sys.exit(f'{cause}. Transfer unconfirmed. Check both routes and retry the same selection.')
