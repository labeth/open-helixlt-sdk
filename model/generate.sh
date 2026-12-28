#!/usr/bin/env bash
# Validate the engineering model and regenerate model/generated/ (AsciiDoc, decisions, views, trace matrix).
# Needs the engineering-model-go CLIs (engdoc, engview, engtrace; engquint with ENGQUINT) of v0.14.2 on PATH or in ~/.local/bin.
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$PATH:$HOME/.local/bin"   # CLIs already on PATH (CI: go install) come first
# Model workspace: the nearest engmod.work.yml above the checkout (or ENGMOD_WORK) maps the sibling models
# (open-helixlt-sim, open-sharc-toolchain, open-helixlt-sdk) to their checkouts; see the replacements in open-helixlt.work.yml.
out=model/generated
mkdir -p "$out"
# engview, engquint and the validation gate of engtrace (v0.14.2) do not compose the dependencies, so they refuse
# the cross-model references (sim::…, tc::…) that engdoc checks against the composed models. They read a copy
# without them; engtrace still scans this checkout's code (--code-root, absolute).
tmp=model-trace.tmp; rm -rf "$tmp"; mkdir -p "$tmp"; trap 'rm -rf "$tmp"' EXIT   # at the root: the code scope stays this checkout
cp model/*.yml model/*.json "$tmp/"; cp -R model/cue.mod "$tmp/"
if [ -d model/generated/kani ]; then mkdir -p "$tmp/generated"; cp -R model/generated/kani "$tmp/generated/"; fi   # the Kani run record
strip() {   # strip <stage>: 1 = cross-model flow and relationship ends, 2 = also dependencies, composition, sourceRefs
python3 - "$tmp" "$1" <<'PY'
import sys, yaml, os, glob, re
class L(yaml.SafeLoader): pass
# YAML 1.2 booleans only: PyYAML (YAML 1.1) would read a machine transition's key `on:` as true
L.yaml_implicit_resolvers = {k: [(t, r) for t, r in v if t != "tag:yaml.org,2002:bool"] for k, v in yaml.SafeLoader.yaml_implicit_resolvers.items()}
L.add_implicit_resolver("tag:yaml.org,2002:bool", re.compile(r"^(?:true|True|TRUE|false|False|FALSE)$"), list("tTfF"))
d, stage = sys.argv[1], sys.argv[2]
def load(n): return yaml.load(open(os.path.join(d, n)), Loader=L)
def save(n, v): open(os.path.join(d, n), "w").write(yaml.safe_dump(v, sort_keys=False))
local = lambda x: x is None or "::" not in x
names = lambda pat: sorted(os.path.basename(p) for p in glob.glob(os.path.join(d, pat)))   # split documents
if stage == "1":
    for n in names("behavior*.yml"):
        b = load(n); bh = b.get("behavior") or {}
        if "relationships" in bh:
            bh["relationships"] = [r for r in bh["relationships"] if local(r["to"]) and local(r["from"])]
        for f in bh.get("flows", []):
            for o in [f] + f.get("steps", []):
                for k in ("sourceRef", "destinationRef", "interfaceRef"):
                    if not local(o.get(k)):
                        o.pop(k)
        save(n, b)
else:
    m = load("engmod.yml"); m["dependencies"] = []; save("engmod.yml", m)
    for n in names("architecture*.yml"):
        a = load(n); (a.get("architecture") or {}).pop("composition", None); save(n, a)
    for n in names("requirements*.yml"):
        q = load(n)
        for r in q.get("requirements") or []: r.pop("sourceRefs", None)
        save(n, q)
PY
}
strip 1
# Quint check of the behavior machines (engquint; Quint and Apalache from ENGMOD_QUINT and QUINT_HOME), before the
# validation so its evidence (model/test-results/quint-formal.json) counts. ENGQUINT=run or both checks the committed
# modules model/generated/quint (CI); ENGQUINT=generate rewrites them and checks in both modes; unset skips it.
# engquint works in the copy, so the results name each module as generated/quint/<m>.qnt relative to the model root
# (a path that is local for model/ as well); the modules, results.json and the evidence are copied back.
if [ -d "$out/quint" ]; then mkdir -p "$tmp/generated"; cp -R "$out/quint" "$tmp/generated/"; fi
quint_check() { engquint check --model "$tmp/engmod.yml" --mode "$1" --out "$tmp/generated/quint" --evidence "$tmp/test-results/quint-formal.json" ${ENGQUINT_ARGS:-}; }   # ENGQUINT_ARGS: bounds, e.g. --timeout 60m
quint_back() { mkdir -p model/test-results "$out/quint"; cp "$tmp"/generated/quint/results.json "$out/quint/" 2>/dev/null || true
               cp "$tmp"/test-results/quint-formal.json model/test-results/ 2>/dev/null || true; }
case "${ENGQUINT:-}" in
    "") ;;
    generate) engquint generate --model "$tmp/engmod.yml" --out "$tmp/generated/quint"
              rm -f "$out"/quint/*.qnt; mkdir -p "$out/quint"; cp "$tmp"/generated/quint/*.qnt "$out/quint/"
              rc=0; quint_check both || rc=$?; quint_back; [ "$rc" = 0 ] || exit "$rc" ;;
    run|both) rc=0; quint_check "$ENGQUINT" || rc=$?; quint_back; [ "$rc" = 0 ] || exit "$rc" ;;
    *) echo "ENGQUINT must be run, both or generate" >&2; exit 2 ;;
esac
if [ -d model/test-results ]; then cp -R model/test-results "$tmp/"; fi
# The code root is absolute: with --code-root . the engine (v0.14.2) skips the code coverage checks (code.owner_unresolved,
# code.interface_unlinked, ...), so the gate would pass what it must refuse.
# engdoc composes the dependencies and is the validation gate: any error at tier product fails here.
engdoc --model model/engmod.yml --code-root "$PWD" --out "$out/ARCHITECTURE.adoc" --decisions-out "$out/DECISIONS.adoc"
engtrace --model "$tmp/engmod.yml" --code-root "$PWD" --out "$out/TRACE-MATRIX.json"
# engview renders without dependencies and code references (ARCHITECTURE.adoc has the composed views).
strip 2
rm -rf "$out/views"
engview --model "$tmp/engmod.yml" --out-dir "$out/views"
rm -rf "$tmp"
echo "model OK; generated into $out"
