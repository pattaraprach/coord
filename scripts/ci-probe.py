import hashlib
import json
import os
import re
import sys
from pathlib import Path


def fields(path):
    return {key.rstrip(":"): int(number) for key, number, *_ in
            (line.split() for line in path.read_text().splitlines() if re.match(r"^\S+\s+\d+(?:\s|$)", line))}


def processes(proc):
    groups = {}
    unreadable = 0
    for task in proc.glob("[0-9]*"):
        try:
            name = (task / "comm").read_text().strip()
            if len(name) < 15 and name not in ("dotnet", "testhost") and not name.endswith(".Tests"):
                continue
            with (task / "cmdline").open("rb") as f:
                args = f.read(4096).decode(errors="replace").split("\0")
            binary = args[1] if name == "dotnet" and len(args) > 1 else args[0]
            suite = Path(binary).name.removesuffix(".dll")
            if not re.fullmatch(r"(?:[A-Za-z0-9_.-]{1,105}\.Tests|testhost)", suite):
                continue
            status = fields(task / "status")
            if "RssAnon" not in status:
                continue
            group = groups.setdefault(suite, [0, 0, set()])
            group[0] += 1
            group[1] += status["RssAnon"]
            if os.path.isabs(binary):
                group[2].add(os.path.dirname(binary))
        except (FileNotFoundError, ProcessLookupError):
            continue
        except PermissionError:
            unreadable += 1
    return [[key, n, kb // 1024, len(paths)] for key, (n, kb, paths) in sorted(groups.items())], unreadable


def probe(proc, cgroup):
    tests, unreadable = processes(proc)
    row = {"total": fields(proc / "meminfo")["MemTotal"] // 1024, "tests": tests, "unreadable": unreadable}
    if cgroup:
        boot = (proc / "sys/kernel/random/boot_id").read_text().strip()
        stats = fields(cgroup / "memory.stat")
        events = fields(cgroup / "memory.events")
        row["slice"] = {
            "epoch": hashlib.sha256((boot + str(cgroup.stat().st_ino)).encode()).hexdigest()[:16],
            "limit": int((cgroup / "memory.max").read_text()) // 1048576,
            "anon": stats["anon"] // 1048576,
            "kills": events["oom_kill"],
        }
    return row


if __name__ == "__main__":
    print(json.dumps(probe(Path("/proc"), Path("/sys/fs/cgroup") / sys.argv[1] if len(sys.argv) > 1 else None)))
