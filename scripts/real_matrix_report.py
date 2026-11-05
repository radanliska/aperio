#!/usr/bin/env python3
"""Prints the result table of scripts/real-matrix.sh.

Usage: real_matrix_report.py <work dir> <stack> [<stack>...]

Reads, for every stack, <work dir>/<stack>/cargo-*.log (output of `cargo test -- --nocapture`) and
<work dir>/<stack>/e2e/*.json (Playwright JSON reports of scripts/e2e.sh --real). One row per test,
one column per stack: PASS, FAIL, SKIP (with the reason below the table), or "-" (not run).
Exit status 1 when any cell is FAIL.
"""
import json
import re
import sys
from pathlib import Path


def cargo_results(log: Path):
    """{test name: (verdict, reason)} from the text output of one cargo test run."""
    out = {}
    current = None
    binary = ""
    reason = ""
    for line in log.read_text(errors="replace").splitlines():
        m = re.match(r"\s+Running (?:unittests )?(\S+)", line)
        if m:
            binary = Path(m.group(1)).name.split(".rs")[0]
            continue
        m = re.match(r"test (\S+) \.\.\. (.*)$", line)
        if m:
            if current:
                out[current] = (out.get(current, ("PASS", ""))[0], reason)
            current = f"{binary}::{m.group(1)}"
            rest = m.group(2).strip()
            reason = ""
            if rest in ("ok", "FAILED"):
                out[current] = ("PASS" if rest == "ok" else "FAIL", "")
                current = None
            else:
                out[current] = ("PASS", "")
                reason = _reason(rest)
            continue
        if current:
            if line.strip() == "ok":
                verdict = "SKIP" if reason.startswith("SKIPPED") else "PASS"
                out[current] = (verdict, reason)
                current = None
            elif line.strip() == "FAILED":
                out[current] = ("FAIL", reason)
                current = None
            elif line.startswith(("SKIPPED", "NOTE")) and not reason:
                reason = _reason(line)
    return out


def _reason(text: str) -> str:
    text = text.strip()
    for key in ("SKIPPED", "NOTE"):
        i = text.find(key)
        if i >= 0:
            return text[i:]
    return ""


def pw_results(report: Path):
    """{test title: (verdict, reason)} from one Playwright JSON report."""
    out = {}
    data = json.loads(report.read_text())

    def walk(suite):
        for spec in suite.get("specs", []):
            for t in spec.get("tests", []):
                status = t.get("status")
                reason = ""
                for a in t.get("annotations", []):
                    if a.get("type") == "skip":
                        reason = "SKIPPED: " + a.get("description", "")
                verdict = {"expected": "PASS", "flaky": "PASS", "skipped": "SKIP"}.get(status, "FAIL")
                out[spec["title"]] = (verdict, reason)
        for s in suite.get("suites", []):
            walk(s)

    for s in data.get("suites", []):
        walk(s)
    return out


def main():
    work = Path(sys.argv[1])
    stacks = sys.argv[2:]
    rows = {}  # row key -> {stack: (verdict, reason)}
    for st in stacks:
        for log in sorted((work / st).glob("cargo-*.log")):
            for name, res in cargo_results(log).items():
                rows.setdefault(f"cargo  {name}", {})[st] = res
        for rep in sorted((work / st / "e2e").glob("*.json")):
            label = rep.stem
            for title, res in pw_results(rep).items():
                rows.setdefault(f"e2e    {label}: {title[:70]}", {})[st] = res
    for st in stacks:
        tsv = work / st / "e2e" / "summary.tsv"
        if tsv.exists():
            for line in tsv.read_text().splitlines():
                cols = line.split("\t")
                if len(cols) > 1 and cols[1] == "SKIP":
                    rows.setdefault(f"e2e    {cols[0]}: whole spec", {})[st] = (
                        "SKIP",
                        "SKIPPED: the stack the spec needs is not running (see e2e.log of the stack)",
                    )
    width = max([len(k) for k in rows] + [10])
    print()
    print(f"{'test':<{width}}  " + "  ".join(f"{s:<6}" for s in stacks))
    print("-" * (width + 2 + 8 * len(stacks)))
    notes = []
    failed = False
    for key in sorted(rows):
        cells = []
        for st in stacks:
            verdict, reason = rows[key].get(st, ("-", ""))
            cells.append(f"{verdict:<6}")
            failed |= verdict == "FAIL"
            if verdict == "SKIP" and reason:
                notes.append((st, key, reason))
        print(f"{key:<{width}}  " + "  ".join(cells))
    print()
    totals = []
    for st in stacks:
        c = {"PASS": 0, "FAIL": 0, "SKIP": 0}
        for r in rows.values():
            v = r.get(st, ("-", ""))[0]
            if v in c:
                c[v] += 1
        totals.append(f"{st}: {c['PASS']} pass, {c['FAIL']} fail, {c['SKIP']} skip")
    print("   ".join(totals))
    if notes:
        print("\nSkip reasons:")
        seen = set()
        for st, key, reason in notes:
            line = f"  [{st}] {key.split('  ', 1)[1].strip()}: {reason}"
            if line not in seen:
                seen.add(line)
                print(line)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
