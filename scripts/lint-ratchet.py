#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# ENGMODEL-OWNER-UNIT: FU-SDK-POLICY
"""Clippy lint ratchet.

Lints we want enforced but that main is not yet clean for live in `lint-ratchet.toml` with a
per-crate count of findings. This script runs clippy with those lints as warnings, counts the
findings per crate, and fails when a count rises above its baseline or a crate without a
baseline gets findings. When counts drop, that fails too, until `--update` has lowered the baselines
(it never raises them): a baseline that stays would let as many new findings in.
A lint whose baselines are all zero is ready to move into `[workspace.lints]` (or the crate's
own lint table) and out of the ratchet.

Usage: scripts/lint-ratchet.py [--update | --init LINT|all] [--config lint-ratchet.toml]
       scripts/lint-ratchet.py --allow-flags DIR   (the -A flags scripts/lint.sh passes to the gate)

A [[workspace]] may set `select` (cargo arguments choosing what to check; default
["--workspace", "--all-targets"]), e.g. one embedded package and its --target.
"""

import argparse
import collections
import dataclasses
import itertools
import json
import os
import subprocess
import sys
import tomllib


# TRLC-LINKS: REQ-SDK-420
def clippy_output(workspace, lints, select):
    cmd = ["cargo", "clippy", "--quiet", "--message-format=json", *select]
    cmd += ["--"]
    for lint in lints:
        cmd += ["-W", lint]
    proc = subprocess.run(cmd, cwd=workspace, stdout=subprocess.PIPE, text=True, check=False)
    if proc.returncode != 0:
        sys.exit(f"lint-ratchet: clippy failed in {workspace} (exit {proc.returncode})")
    return proc.stdout


# TRLC-LINKS: REQ-SDK-420
def count_findings(output, lints, ids):
    seen = set()
    counts = collections.Counter()
    for line in output.splitlines():
        key = finding_key(compiler_message(line), lints, ids)
        if key is None or key in seen:  # seen: the same finding in the lib and its test target
            continue
        seen.add(key)
        counts[key[:2]] += 1
    return counts


# TRLC-LINKS: REQ-SDK-420
def compiler_message(line):
    """The JSON compiler message on this line of cargo output, or None."""
    try:
        msg = json.loads(line)
    except json.JSONDecodeError:
        return None
    return msg if msg.get("reason") == "compiler-message" else None


# TRLC-LINKS: REQ-SDK-420
def finding_key(msg, lints, ids):
    """(lint, crate, file, line, column) of a ratcheted finding in a workspace crate, or None."""
    if msg is None:
        return None
    diag = msg["message"]
    code = (diag.get("code") or {}).get("code")
    if code not in lints:
        return None
    span = next((s for s in diag.get("spans", []) if s.get("is_primary")), None)
    if span is None:
        return None
    crate = ids.get(msg["package_id"])
    if crate is None:  # a path dependency outside this workspace
        return None
    return (code, crate, span["file_name"], span["line_start"], span["column_start"])


# TRLC-LINKS: REQ-SDK-420
def members(workspace):
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=workspace,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    ).stdout
    meta = json.loads(out)
    ids = set(meta["workspace_members"])
    return {p["id"]: p["name"] for p in meta["packages"] if p["id"] in ids}


# TRLC-LINKS: REQ-SDK-420
def toml_str(s):
    return json.dumps(s)


# TRLC-LINKS: REQ-SDK-420
def write_config(path, cfg):
    lines = list(cfg.get("_header", []))
    for ws in cfg["workspace"]:
        lines.append("")
        lines.append("[[workspace]]")
        lines.append(f"path = {toml_str(ws['path'])}")
        if ws.get("select"):
            lines.append("select = [" + ", ".join(toml_str(a) for a in ws["select"]) + "]")
        for lint in ws.get("lint", []):
            lines += lint_lines(lint)
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


# TRLC-LINKS: REQ-SDK-420
def lint_lines(lint):
    """The [[workspace.lint]] table of one lint."""
    lines = [
        "",
        "[[workspace.lint]]",
        f"name = {toml_str(lint['name'])}",
        f"added = {toml_str(lint['added'])}",
        f"reason = {toml_str(lint['reason'])}",
        "crates = [" + ", ".join(toml_str(c) for c in lint["crates"]) + "]",
        "[workspace.lint.baseline]",
    ]
    for crate, n in sorted(lint.get("baseline", {}).items()):
        lines.append(f"{toml_str(crate)} = {n}")
    return lines


# TRLC-LINKS: REQ-SDK-420
def parse_args():
    ap = argparse.ArgumentParser()
    ap.add_argument("--config", default="lint-ratchet.toml")
    ap.add_argument("--update", action="store_true", help="lower baselines to the current counts")
    ap.add_argument(
        "--init",
        metavar="LINT",
        help="record the current counts of LINT (or of every lint: all) as its baseline",
    )
    ap.add_argument(
        "--allow-flags",
        metavar="DIR",
        help="print -A flags for the lints ratcheted in workspace DIR (for the -D warnings gate)",
    )
    return ap.parse_args()


# TRLC-LINKS: REQ-SDK-420
def is_header_line(line):
    return line.startswith("#") or not line.strip()


# TRLC-LINKS: REQ-SDK-420
def load_config(path):
    """The config, with its leading comment block (non-empty lines) as `_header`."""
    with open(path, "rb") as f:
        cfg = tomllib.load(f)
    with open(path, encoding="utf-8") as f:
        header = [line.rstrip("\n") for line in itertools.takewhile(is_header_line, f)]
    cfg["_header"] = [h for h in header if h.strip()]
    return cfg


# TRLC-LINKS: REQ-SDK-420
def print_allow_flags(cfg, workspace):
    names = {
        lint["name"]
        for ws in cfg.get("workspace", [])
        if os.path.normpath(ws["path"]) == os.path.normpath(workspace)
        for lint in ws.get("lint", [])
    }
    print(" ".join(f"-A {n}" for n in sorted(names)))


@dataclasses.dataclass
class Ratchet:
    """Compares the counts of one workspace at a time with the baselines of its lints."""

    args: argparse.Namespace
    ws: dict = dataclasses.field(default_factory=dict)
    counts: collections.Counter = dataclasses.field(default_factory=collections.Counter)
    failed: bool = False
    lowered: bool = False

    # TRLC-LINKS: REQ-SDK-420
    def workspace(self, ws, root):
        wpath = os.path.join(root, ws["path"])
        lints = ws.get("lint", [])
        if not lints:
            return
        names = set(lint["name"] for lint in lints)
        ids = members(wpath)
        all_crates = set(ids.values())
        select = ws.get("select", ["--workspace", "--all-targets"])
        self.ws = ws
        self.counts = count_findings(clippy_output(wpath, names, select), names, ids)
        for lint in lints:
            scope = all_crates if lint["crates"] == ["*"] else set(lint["crates"])
            self.lint(lint, scope)

    # TRLC-LINKS: REQ-SDK-420
    def lint(self, lint, scope):
        base = lint.setdefault("baseline", {})
        for crate in sorted(scope):
            self.crate(lint, crate, base)
        for crate in [c for c, n in base.items() if n == 0 or c not in scope]:
            del base[crate]
        self.summary(lint, sum(base.values()))

    # TRLC-LINKS: REQ-SDK-420
    def crate(self, lint, crate, base):
        n = self.counts.get((lint["name"], crate), 0)
        b = base.get(crate, 0)
        if self.args.init in (lint["name"], "all"):
            base[crate] = n
        elif n > b:
            print(f"FAIL {self.ws['path']}: {lint['name']} in {crate}: {n} (baseline {b})")
            self.failed = True
        elif n < b:
            print(f"down {self.ws['path']}: {lint['name']} in {crate}: {n} (baseline {b})")
            self.lowered = True
            if self.args.update:
                base[crate] = n

    # TRLC-LINKS: REQ-SDK-420
    def summary(self, lint, total):
        ws = self.ws
        state = "clean: move it to [workspace.lints]" if total == 0 else f"{total} left"
        where = ws["path"] + (" " + " ".join(ws["select"]) if ws.get("select") else "")
        print(f"     {where}: {lint['name']}: {state}")

    # TRLC-LINKS: REQ-SDK-420
    def finish(self, cfg):
        if self.args.update or self.args.init:
            write_config(self.args.config, cfg)
            self.lowered = False
        if self.lowered:
            print(
                "Counts went down: run scripts/lint-ratchet.py --update and commit lint-ratchet.toml"
            )
        if self.failed:
            print(
                "A ratcheted lint has new findings: fix them (or allow one locally with a reason)."
            )
        if self.failed or self.lowered:
            sys.exit(1)


# TRLC-LINKS: REQ-SDK-420
def main():
    args = parse_args()
    root = os.path.dirname(os.path.abspath(args.config))
    cfg = load_config(args.config)
    if args.allow_flags is not None:
        print_allow_flags(cfg, args.allow_flags)
        return
    ratchet = Ratchet(args)
    for ws in cfg.get("workspace", []):
        ratchet.workspace(ws, root)
    ratchet.finish(cfg)


if __name__ == "__main__":
    main()
