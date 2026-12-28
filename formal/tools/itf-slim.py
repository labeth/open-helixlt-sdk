#!/usr/bin/env python3
# ENGMODEL-OWNER-UNIT: FU-SDK-BSP
"""Keep only what a replay test needs from an ITF trace: the action, its nondet picks and the
listed variables (module prefixes dropped). Usage: itf-slim.py IN OUT var1 var2 ..."""
import json
import sys

src, dst, keep = sys.argv[1], sys.argv[2], set(sys.argv[3:])
t = json.load(open(src))
out = []
for s in t['states']:
    o = {'action': s['mbt::actionTaken'],
         'picks': {k: v['value'] for k, v in s['mbt::nondetPicks'].items() if v['tag'] == 'Some'}}
    for k, v in s.items():
        n = k.split('::')[-1]
        if n in keep:
            o[n] = v
    out.append(o)
json.dump({'source': t['#meta'].get('source', ''), 'states': out}, open(dst, 'w'),
          separators=(',', ':'))
