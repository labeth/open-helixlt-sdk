# SPDX-License-Identifier: GPL-3.0-or-later
# ENGMODEL-OWNER-UNIT: FU-SDK-POLICY
"""Whether a job of the workflows calls every script and every Rust test of this repository (docs/ci.md)."""

import re
import subprocess
import tomllib
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
# what a person runs, and why no job does
BY_HAND = {
    "formal/tools/itf-slim.py": "made the committed traces that the tests of hxupdate replay",
    "formal/tools/itf-summary.py": "prints a counterexample for a person",
    "formal/tools/itf2run.py": "turns a counterexample into a regression test",
}

# features of code that is built for the chip only, where no test runs: clippy for that target is enough
CHIP_ONLY = {"helixlt-bsp/link-profile", "helixlt-bsp/uart-irq", "lpc43xx-pac/rt"}


# TRLC-LINKS: REQ-SDK-070
def tracked(*patterns):
    command = ["git", "ls-files", "--", *patterns]
    run = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=True)
    return [f for f in run.stdout.splitlines() if (ROOT / f).is_file()]


# TRLC-LINKS: REQ-SDK-070
def names(text, file):
    """Whether the text names this file. A Python file is also named by an import, without its ending."""
    path = Path(file)
    word = path.name if path.suffix != ".py" else path.stem
    return re.search(rf"(?<![\w-]){re.escape(word)}(?![\w-])", text)


# TRLC-LINKS: REQ-SDK-070
def reached(texts, start):
    """The files of {name: text} that the text `start` names, directly or through another file of them."""
    todo, found = [start], set()
    while todo:
        text = todo.pop()
        new = {f for f in set(texts) - found if names(text, f)}
        found |= new
        todo += [texts[f] for f in new]
    return found


# TRLC-LINKS: REQ-SDK-070
def around_the_compiler(texts):
    """The scripts that Cargo itself starts for each call of the compiler: a `.cargo/config.toml` names one, by a
    path from the directory above `.cargo`."""
    settings = {Path(f).parent.parent: tomllib.loads(texts[f]) for f in texts if Path(f).match(".cargo/config.toml")}
    named = {place: s.get("build", {}).get("rustc-wrapper") for place, s in settings.items()}
    return {(place / script).as_posix() for place, script in named.items() if script}


# TRLC-LINKS: REQ-SDK-070
def steps_that_test(workflows):
    """The working directory and the commands of every step that runs `cargo test`."""
    jobs = [job for text in workflows for job in yaml.safe_load(text)["jobs"].values()]
    steps = [step for job in jobs for step in job.get("steps", [])]
    return [(s.get("working-directory", ""), s["run"]) for s in steps if "cargo test" in s.get("run", "")]


# TRLC-LINKS: REQ-SDK-070
def is_tested(workspace, steps):
    """Whether a step runs the tests of the workspace in this directory; `for` lists count as naming it."""
    where = f"{ROOT.name}/{workspace}".removesuffix("/.")
    for directory, run in steps:
        words = set(re.split(r"[\s;&()\"']+", run))
        if directory == where or (directory == ROOT.name and workspace in words):
            return True
    return False


class Reachable(unittest.TestCase):
    # TRLC-LINKS: REQ-SDK-070
    def test_every_script_is_called_by_a_job(self):
        jobs = "\n".join((ROOT / f).read_text() for f in tracked(".github"))
        texts = {f: (ROOT / f).read_text() for f in tracked("*.sh", "*.py", "*.rs", "*.mjs", "*.json", "*.toml")}
        del texts[Path(__file__).relative_to(ROOT).as_posix()]  # its list names scripts, it calls none
        # the tests that unittest finds by itself, in the directories that a job names
        found = [f for f in texts if Path(f).name.startswith("test_") and f.endswith(".py")]
        start = "\n".join([jobs, *(Path(f).stem for f in found)])
        scripts = {f for f in texts if f.endswith((".sh", ".py"))}
        missing = scripts - reached(texts, start) - around_the_compiler(texts)
        self.assertEqual(sorted(missing), sorted(BY_HAND))

    # TRLC-LINKS: REQ-SDK-070
    def test_the_tests_of_every_rust_workspace_run_in_a_job(self):
        steps = steps_that_test((ROOT / f).read_text() for f in tracked(".github/workflows"))
        spaces = {Path(f).parent for f in tracked("*Cargo.lock")}
        # each source with a test, by the innermost workspace around it
        tests = [Path(f) for f in tracked("*.rs") if "#[test]" in (ROOT / f).read_text()]
        with_tests = {next(p for p in f.parents if p in spaces) for f in tests}
        self.assertEqual([str(s) for s in sorted(with_tests) if not is_tested(str(s), steps)], [])

    # TRLC-LINKS: REQ-SDK-070
    def test_every_feature_that_code_asks_for_is_checked_in_a_job(self):
        """`cargo test --workspace` builds the default features only: the others stand in VIEWS of lint.sh."""
        script = (ROOT / "scripts/lint.sh").read_text()
        jobs = "\n".join((ROOT / f).read_text() for f in tracked(".github/workflows"))
        self.assertIn("scripts/lint.sh views", jobs)
        self.assertIn("scripts/lint.sh nostd", jobs)
        nostd, views = (script.split(f"\n{name}=(")[1].split("\n)")[0].splitlines() for name in ("NOSTD", "VIEWS"))
        unchecked = set()
        for manifest in tracked("crates/*/Cargo.toml"):
            crate = tomllib.loads((ROOT / manifest).read_text())
            name, features = crate["package"]["name"], crate.get("features", {})
            sources = [ROOT / f for f in tracked(f"{Path(manifest).parent}/*.rs")]
            asked = set(re.findall(r'feature = "([\w-]+)"', "\n".join(f.read_text() for f in sources)))
            asked |= {f for b in crate.get("bin", []) for f in b.get("required-features", [])}
            for feature in asked & set(features) - set(features.get("default", [])):
                lines = nostd if f"{name}/{feature}" in CHIP_ONLY else views
                if not any(names(line, name) and names(line, feature) for line in lines):
                    unchecked.add(f"{name}/{feature}")
        self.assertEqual(sorted(unchecked), [])

    # TRLC-LINKS: REQ-SDK-070
    def test_a_script_around_the_compiler_counts_where_cargo_finds_it(self):
        line = '[build]\nrustc-wrapper = "./rustc.sh"\n'
        texts = {"a/.cargo/config.toml": line, "b/.cargo/config.toml": "[build]\n# rustc-wrapper = 'rustc.sh'\n"}
        self.assertEqual(around_the_compiler(texts), {"a/rustc.sh"})
        self.assertEqual(around_the_compiler({".cargo/config.toml": line}), {"rustc.sh"})

    # TRLC-LINKS: REQ-SDK-070
    def test_a_file_that_nobody_names_is_found(self):
        texts = {"a.sh": "python3 b.py", "b.py": "import c", "c.py": "", "lost.sh": "", "ab.sh": ""}
        self.assertEqual(reached(texts, "run: scripts/a.sh"), {"a.sh", "b.py", "c.py"})
        self.assertFalse(is_tested("host", [(ROOT.name, "cd policy && cargo test")]))
        self.assertTrue(is_tested("host", [(ROOT.name, "for x in policy host; do (cd $x && cargo test); done")]))


if __name__ == "__main__":
    unittest.main()
