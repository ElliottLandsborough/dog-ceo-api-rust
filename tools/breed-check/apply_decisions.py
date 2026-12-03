#!/usr/bin/env python3
"""Apply decisions.json exported from report.html to the image folders.

Dry run by default: prints what it would do. Pass --apply to move or delete
the files in <repo>/tempimages. If that folder is a git checkout, `git mv` /
`git rm` are used instead so the changes show up in `git status` for review.
"keep" decisions are ignored.
"""

import argparse
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEFAULT_IMAGES = HERE.parent.parent / "tempimages"


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("decisions", type=Path, help="decisions.json exported from the report")
    p.add_argument("--images", type=Path, default=DEFAULT_IMAGES,
                   help="folder holding the breed folders (default: <repo>/tempimages)")
    p.add_argument("--apply", action="store_true", help="actually move/delete (default: dry run)")
    args = p.parse_args()

    root = args.images.resolve()
    if not root.is_dir():
        sys.exit(f"Image folder not found: {root}")
    use_git = (root / ".git").exists()
    entries = json.loads(args.decisions.read_text())["decisions"]
    ops, problems = [], []  # ops: ("mv", src, dest) or ("rm", src), paths relative to root

    for d in entries:
        if d["action"] == "keep":
            continue
        src = (root / d["path"]).resolve()
        if root not in src.parents or not src.is_file():
            problems.append(f"missing or outside the image folder: {d['path']}")
            continue
        if d["action"] == "delete":
            ops.append(("rm", src.relative_to(root)))
        elif d["action"] == "move":
            dest_dir = (root / d["to"]).resolve()
            if dest_dir.parent != root or not dest_dir.is_dir():
                problems.append(f"unknown breed folder '{d['to']}' for {d['path']}")
                continue
            dest = dest_dir / src.name
            n = 1
            while dest.exists():  # avoid overwriting an image with the same name
                dest = dest_dir / f"{src.stem}_{n}{src.suffix}"
                n += 1
            ops.append(("mv", src.relative_to(root), dest.relative_to(root)))
        else:
            problems.append(f"unknown action '{d['action']}' for {d['path']}")

    for msg in problems:
        print("SKIP  " + msg, file=sys.stderr)
    moves = sum(op[0] == "mv" for op in ops)
    print(f"{root}: {moves} move(s), {len(ops) - moves} delete(s), {len(problems)} skipped")

    for op in ops:
        print(("RUN   " if args.apply else "WOULD ") + " ".join(str(x) for x in op))
        if not args.apply:
            continue
        if use_git:
            cmd = ["git", "mv", str(op[1]), str(op[2])] if op[0] == "mv" else ["git", "rm", "-q", str(op[1])]
            subprocess.run(cmd, cwd=root, check=True)
        elif op[0] == "mv":
            (root / op[1]).rename(root / op[2])
        else:
            (root / op[1]).unlink()

    if not args.apply and ops:
        print("\nDry run. Rerun with --apply to make these changes.")
    elif args.apply and use_git:
        print("\nDone. Review with `git status` / `git diff --stat --cached` in the image folder, then commit.")
    elif args.apply:
        print("\nDone. Note: `make refresh-images` re-clones the images and would undo these changes.")


if __name__ == "__main__":
    main()
