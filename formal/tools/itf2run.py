#!/usr/bin/env python3
# ENGMODEL-OWNER-UNIT: FU-SDK-BSP
"""Turn an ITF trace written with `quint run --mbt --out-itf` into a deterministic Quint run.

Each step `a` with nondet picks x, y, ... becomes `aWith(x, y, ...)` when the spec defines such
a parameterised action (listed in WITH below), else `a`. The run ends with
`.expect(<expect>)`, so a counterexample becomes a regression test:

    itf2run.py trace.itf.json NAME 'not(inv)' > snippet.qnt
"""
import json
import sys

# action -> the nondet names, in parameter order, of its parameterised form
WITH = {'tick': ('tickWith', ['lostH', 'lostD']), 'dspStops': ('dspStopsWith', ['fault'])}

# TRLC-LINKS: REQ-SDK-422
def lit(v):
    if isinstance(v, bool): return 'true' if v else 'false'
    if isinstance(v, dict) and '#bigint' in v: return v['#bigint']
    return json.dumps(v)

trace, name, expect = sys.argv[1], sys.argv[2], sys.argv[3]
states = json.load(open(trace))['states']
steps = []
for s in states[1:]:
    a = s['mbt::actionTaken']
    picks = s['mbt::nondetPicks']
    if a in WITH:
        f, ps = WITH[a]
        steps.append(f"{f}({', '.join(lit(picks[p]['value']) for p in ps)})")
    else:
        steps.append(a)
body = '\n'.join(f"      .then({x})" for x in steps)
print(f"  run {name} =\n    init\n{body}\n      .expect({expect})")
