"""Exercise the patched oq CLI against an isolated store and a synthetic approval gate."""
from pathlib import Path
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile


def verify(root, writer):
    source = root / ".rsh-coord"
    source.mkdir()
    (root / "coord/reports").mkdir(parents=True)
    (root / "coord/bin").mkdir()
    (root / "coord/bin/oq_gate.py").write_text(
        'def validate_add(title, body, pr):\n    if pr == "123": raise ValueError("gate refused")\n'
    )
    shutil.copyfile(writer, source / "oq.py")
    shutil.copyfile("adapters/oq_tradeoffs.py", source / "oq_tradeoffs.py")

    def run(*args, error=None):
        result = subprocess.run([sys.executable, str(source / "oq.py"), *args], cwd=root,
                                env={"HOME": str(root), "PATH": os.environ["PATH"]}, capture_output=True, text=True)
        if error:
            assert result.returncode and error in result.stderr, result
        else:
            assert not result.returncode, result
        return result.stdout.strip()

    run("thread", "Q", "Sample")
    add = ["add", "Q", "Which route?", "--choice", "walk", "Walk", "--choice", "ride", "Ride"]
    first = ["--tradeoff", "walk", "Free", "Takes an hour"]
    second = ["--tradeoff", "ride", "Arrive earlier", "Ticket cost"]
    run(*add, error="walk, ride")
    run(*add, *first, error="ride")
    run(*add, *first, *first, error="exactly one")
    run(*add, *first, "--tradeoff", "fly", "Fast", "Cost", error="exactly one")
    run(*add, *first, "--tradeoff", "ride", "Fast", " ", error="non-empty")
    run(*add, *first, "--tradeoff", "ride", "Fast", "TBD", error="real benefit")
    run(*add, *first, *second, "--rec", "ride", error="--why")
    run(*add, *first, *second, "--rec", "fly", "--why", "Fast", error="existing key")
    run(*add, *first, *second, "--pr", "123", error="gate refused")
    assert run(*add, *second, *first, "--rec", "walk", "--why", "No rush") == "Q.1"
    run("edit", "Q.1", "tradeoffs", *first, error="ride")
    run("edit", "Q.1", "rec", "ride", error="--why")
    run("edit", "Q.1", "why", "   ", error="--why")
    run("edit", "Q.1", "rec", "ride", "--why", "Time is short")
    with sqlite3.connect(source / "owner-questions.db") as db:
        row = db.execute("select choices,tradeoffs,rec,why from items").fetchall()
        assert len(row) == 1
        choices, cards, rec, why = row[0]
        assert json.loads(choices) == [["walk", "Walk"], ["ride", "Ride"]]
        assert json.loads(cards)["cards"] == [
            {"key": "walk", "benefit": "Free", "cost": "Takes an hour"},
            {"key": "ride", "benefit": "Arrive earlier", "cost": "Ticket cost"}]
        assert (rec, why) == ("ride", "Time is short")
        db.execute("update items set tradeoffs=null")
    run("edit", "Q.1", "title", "Updated", error="--tradeoff")
    run("edit", "Q.1", "tradeoffs", *first, *second)
    for file in ["owner-questions.html", "OWNER-QUESTIONS.md"]:
        assert "Ticket cost" in (root / "coord/reports" / file).read_text()
    run("answer", "Q.1", "walk")
    run("edit", "Q.1", "tradeoffs", *first, *second, error="Only open questions")
    assert run("add", "Q", "Where did this happen?") == "Q.2"
    assert run("look", "Review this") == "L1"
    print("Passed: required author input, source order, recommendation, gate, edits, exports, free text, review")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        verify(Path(folder), sys.argv[1])
