"""Refresh the fork footprint after an upstream replay."""

import argparse
from collections import Counter
from contextlib import ExitStack
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


FLAGS = ["--no-ext-diff", "--no-textconv", "--no-renames", "--no-color",
         "--no-indent-heuristic"]
TABLE = Path("src/fork/tests/hooks/footprint.tsv")
FOOTPRINT = TABLE.with_suffix(".rs")
DOCS = Path("docs/fork.md")


class ReviewRequired(ValueError):
    pass


def git(*args):
    return subprocess.check_output(["git", *args])


def paths(data):
    return data.decode().rstrip("\0").split("\0") if data else []


def seam(previous, line):
    text = line.lstrip()
    return text.startswith("// fork-hook: ") or (
        previous.lstrip().startswith("// fork-hook: ")
        and bool(text)
        and not text.startswith(("//", "/*"))
    )


def source_lines(data):
    return data.decode().replace("\r\n", "\n").split("\n")


def digest(data):
    try:
        lines = source_lines(data)
    except UnicodeDecodeError:
        return hashlib.sha256(data).hexdigest()
    if lines[-1] == "":
        lines.pop()
    content = "".join(line + "\n" for previous, line in zip(["", *lines], lines)
                      if not seam(previous, line))
    return hashlib.sha256(content.encode()).hexdigest()


def delta(path, bases, data):
    lines = source_lines(data)
    diff = git("diff", *FLAGS, "--unified=0", *bases, "--", path).decode()
    deleted, unmarked = Counter(), Counter()
    line_index = None
    for line in diff.split("\n"):
        hunk = re.match(r"^@@ -\d+(?:,\d+)? \+(\d+)", line)
        if hunk:
            line_index = max(0, int(hunk.group(1)) - 1)
        elif line_index is not None and line.startswith("-"):
            deleted[line[1:]] += 1
        elif line_index is not None and line.startswith("+"):
            previous = lines[line_index - 1] if line_index else ""
            if not seam(previous, lines[line_index]):
                unmarked[line[1:]] += 1
            line_index += 1
    if line_index is None:
        raise ValueError(f"{path}: binary or mode change in an upstream file")
    return deleted, unmarked


def changed(*bases):
    return set(paths(git("diff", *FLAGS, "--name-only", "--diff-filter=DMT", "-z", *bases)))


def function_ranges(revision, path, names):
    if not git("ls-tree", revision, "--", path):
        return []
    lines = git("show", f"{revision}:{path}").decode().splitlines()
    ranges = []
    for index, line in enumerate(lines):
        match = re.match(r"^(\s*)(?:pub(?:\([^)]*\))? )?(?:async )?fn (\w+)[(<]", line)
        if match and match[2] in names:
            end = index + 1
            if not line.rstrip().endswith("}"):
                end = next((i + 1 for i in range(end, len(lines))
                            if lines[i] == match[1] + "}"), None)
                if end is None:
                    raise ValueError(f"Cannot find the end of {revision}:{path}::{match[2]}")
            ranges.append((index + 1, end))
    return ranges


def report_mirrors(old_base, new_base):
    if not DOCS.exists():
        return False
    section = DOCS.read_text().partition("### Upstream behavior mirrored in fork code\n")[2]
    watched = {}
    for path, function in re.findall(r"`([^ `]+\.rs)::(\w+)`", section.partition("\n### ")[0]):
        watched.setdefault(path, set()).add(function)
    reported = False
    for path, names in sorted(watched.items()):
        diff = git("diff", *FLAGS, "--unified=0", old_base, new_base, "--", path).decode()
        if not diff:
            continue
        ranges = [function_ranges(revision, path, names) for revision in (old_base, new_base)]
        header, *hunks = re.split(r"(?m)(?=^@@ )", diff)
        selected = []
        for hunk in hunks:
            positions = re.match(r"@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))?", hunk)
            for index, scope in enumerate(ranges):
                start = int(positions[index * 2 + 1])
                count = int(positions[index * 2 + 2] or "1")
                if any(start <= last and start + count > first for first, last in scope):
                    selected.append(hunk)
                    break
        if selected:
            print(header + "".join(selected), end="", file=sys.stderr)
            reported = True
    return reported


def refresh(old_base, old_fork, new_base, accepted, writing=False):
    old_changes = changed(old_base, old_fork)
    new_changes = changed(new_base)
    reasons = {}
    if TABLE.exists():
        for line in TABLE.read_text().splitlines():
            if not line.startswith("#"):
                path, *_, reason = line.split("\t")
                reasons[path] = reason
    entries = [
        "# Path, deleted-line ceiling, unmarked-added-line ceiling, marker ceiling, SHA-256, reason.",
        "# The source archive check uses the digest to pin both upstream lines and the allowed exceptions.",
    ]
    rejected = set()
    for path in sorted(paths(git("ls-tree", "-rz", "--name-only", new_base))):
        try:
            data = Path(path).read_bytes()
        except FileNotFoundError:
            if not writing or path not in new_changes:
                raise
            print(f"{path}: replay deletes an upstream file", file=sys.stderr)
            rejected.add(path)
            continue
        deleted, unmarked = Counter(), Counter()
        reason = "-"
        if path in new_changes:
            deleted, unmarked = delta(path, [new_base], data)
            old_deleted, old_unmarked = Counter(), Counter()
            if deleted or unmarked:
                if path in old_changes:
                    previous = git("show", f"{old_fork}:{path}")
                    old_deleted, old_unmarked = delta(path, [old_base, old_fork], previous)
                reason = reasons.get(path, "-")
                excess = (
                    [f"- {line}" for line in (deleted - old_deleted).elements()]
                    + [f"+ {line}" for line in (unmarked - old_unmarked).elements()]
                )
                if excess:
                    print(f"{path}: replay introduces an unapproved upstream edit", file=sys.stderr)
                    print("\n".join(excess), file=sys.stderr)
                    if path not in accepted:
                        rejected.add(path)
                    else:
                        reason = "Review and record the reason for this accepted upstream edit"
                elif writing and (reason in ("", "-") or reason.startswith("Review and record")):
                    print(f"{path}: record a reason for this upstream edit", file=sys.stderr)
                    rejected.add(path)
        try:
            markers = sum(line.lstrip().startswith("// fork-hook: ") for line in source_lines(data))
        except UnicodeDecodeError:
            markers = 0
        entries.append(f"{path}\t{sum(deleted.values())}\t{sum(unmarked.values())}\t{markers}\t{digest(data)}\t{reason}")
    if rejected:
        raise ReviewRequired("No table emitted. Review the edits and use --accept PATH for each approved file.")
    return "\n".join(entries)


def replace_base(path, content, old, new):
    if content.count(old) != 1:
        raise ValueError(f"{path}: expected one recorded base matching OLD_BASE")
    return content.replace(old, new)


def write_refresh(table, old_base, new_base):
    old_pin = f'const FORK_BASE: &str = "{old_base}";'.encode()
    new_pin = f'const FORK_BASE: &str = "{new_base}";'.encode()
    updates = {
        TABLE: (table + "\n").encode(),
        FOOTPRINT: replace_base(FOOTPRINT, FOOTPRINT.read_bytes(), old_pin, new_pin),
        DOCS: replace_base(DOCS, DOCS.read_bytes(), f"`{old_base}`".encode(), f"`{new_base}`".encode()),
    }
    with ExitStack() as stack:
        prepared = []
        for path, data in updates.items():
            if path.read_bytes() == data:
                continue
            directory = Path(stack.enter_context(TemporaryDirectory(dir=path.parent)))
            backup, replacement = directory / "original", directory / "replacement"
            backup.hardlink_to(path)
            replacement.write_bytes(data)
            shutil.copymode(path, replacement)
            prepared.append((path, backup, replacement))
        replaced = []
        try:
            for path, backup, replacement in prepared:
                replacement.replace(path)
                replaced.append((path, backup))
        except (OSError, KeyboardInterrupt):
            for path, backup in reversed(replaced):
                backup.replace(path)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old_base")
    parser.add_argument("old_fork")
    parser.add_argument("new_base")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--accept", action="append", default=[], metavar="PATH",
                      help="emit the table despite reported upstream line changes in PATH")
    mode.add_argument("--write", action="store_true", help="update the table and recorded base in place")
    try:
        args = parser.parse_args()
    except SystemExit as error:
        # Keep argparse's legacy status for print mode and reserve 2 for review in write mode.
        options = [arg.partition("=")[0] for arg in sys.argv[1:]]
        if "--" in options:
            options = options[:options.index("--")]
        if error.code == 2 and any(len(arg) > 2 and "--write".startswith(arg) for arg in options):
            sys.exit(1)
        raise
    try:
        root = Path(git("rev-parse", "--show-toplevel").decode().strip())
        if Path.cwd().resolve() != root.resolve():
            raise ValueError(f"Run from the rebased checkout root: {root}")
        if git("status", "--porcelain", "--untracked-files=all"):
            raise ValueError(f"Refusing a dirty tree. Clean the rebased checkout at {root}.")
        old_base, old_fork, new_base = args.old_base, args.old_fork, args.new_base
        if args.write:
            old_base, old_fork, new_base = (
                git("rev-parse", "--verify", "--end-of-options", f"{rev}^{{commit}}").decode().strip()
                for rev in (old_base, old_fork, new_base)
            )
            git("merge-base", "--is-ancestor", old_base, old_fork)
            git("merge-base", "--is-ancestor", new_base, "HEAD")
        mirrors_changed = report_mirrors(old_base, new_base)
        table = refresh(old_base, old_fork, new_base, set(args.accept), args.write)
        if args.write:
            if mirrors_changed:
                raise ReviewRequired("Review the upstream changes in mirrored functions before refreshing.")
            write_refresh(table, old_base, new_base)
        else:
            print(table)
    except ReviewRequired as error:
        print(error, file=sys.stderr)
        sys.exit(2 if args.write else 1)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
