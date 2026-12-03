#!/usr/bin/env python3
"""Apply decisions.json exported from report.html.

Dry run by default: prints what it would do. Pass --apply to run
`git mv` / `git rm` so every change shows up in `git status` for review
before you commit. "keep" decisions are ignored.
"""

import argparse
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("decisions", type=Path, help="decisions.json exported from the report")
    p.add_argument("--repo", type=Path, default=HERE.parent.parent)
    p.add_argument("--apply", action="store_true", help="actually move/delete (default: dry run)")
    args = p.parse_args()

    repo = args.repo.resolve()
    entries = json.loads(args.decisions.read_text())["decisions"]
    ops, problems = [], []

    for d in entries:
        if d["action"] == "keep":
            continue
        src = (repo / d["path"]).resolve()
        if repo not in src.parents or not src.is_file():
            problems.append(f"missing or outside repo: {d['path']}")
            continue
        if d["action"] == "delete":
            ops.append(["git", "rm", "-q", str(src.relative_to(repo))])
        elif d["action"] == "move":
            dest_dir = (repo / d["to"]).resolve()
            if dest_dir.parent != repo or not dest_dir.is_dir():
                problems.append(f"unknown breed folder '{d['to']}' for {d['path']}")
                continue
            dest = dest_dir / src.name
            n = 1
            while dest.exists():  # avoid overwriting an image with the same name
                dest = dest_dir / f"{src.stem}_{n}{src.suffix}"
                n += 1
            ops.append(["git", "mv", str(src.relative_to(repo)), str(dest.relative_to(repo))])
        else:
            problems.append(f"unknown action '{d['action']}' for {d['path']}")

    for msg in problems:
        print("SKIP  " + msg, file=sys.stderr)
    moves = sum(op[1] == "mv" for op in ops)
    print(f"{moves} move(s), {len(ops) - moves} delete(s), {len(problems)} skipped")

    for op in ops:
        print(("RUN   " if args.apply else "WOULD ") + " ".join(op[1:]))
        if args.apply:
            subprocess.run(op, cwd=repo, check=True)

    if not args.apply and ops:
        print("\nDry run. Rerun with --apply to make these changes.")
    elif args.apply:
        print("\nDone. Review with `git status` / `git diff --stat --cached`, then commit.")


if __name__ == "__main__":
    main()
