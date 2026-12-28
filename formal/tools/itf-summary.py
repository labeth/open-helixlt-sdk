#!/usr/bin/env python3
# ENGMODEL-OWNER-UNIT: FU-SDK-BSP
"""Print an ITF trace (quint run/verify --out-itf) of the OHL spec compactly, one line per state."""
import json
import sys


def v(x):
    if isinstance(x, dict):
        return tagged(x)
    if isinstance(x, list): return [v(e) for e in x]
    return x

def bigint(b): return int(b)
def itf_set(s): return sorted([v(e) for e in s], key=str)
def itf_map(m): return {str(v(k)): v(val) for k, val in m}
def itf_tup(t): return tuple(v(e) for e in t)
TAGS = (('#bigint', bigint), ('#set', itf_set), ('#map', itf_map), ('#tup', itf_tup))

def tagged(x):
    for tag, decode in TAGS:
        if tag in x: return decode(x[tag])
    return {k: v(val) for k, val in x.items()}

KIND = {0: 'D', 1: 'F', 2: 'R', -1: '-'}
def fr(f):
    return f"{KIND[f['kind']]}e{f['epoch']}s{f['seq']}a{f['ack']}w{f['win']}c{f['count']}m{f['msg']}"
def ep(e):
    return (f"e{e['epoch']}{'P' if e['pending'] else ''} nx{e['nextSeq']} ak{e['acked']} rx{e['rxSeq']} "
            f"lc{e['lastCount']} pw{e['peerWin']} st{e['stall']} out{e['outQ']} in{e['inQ']}")
def tx(t):
    return '[' + ' '.join(('>' if i == t['dma'] else '') + fr(f) for i, f in enumerate(t['ring'])) + f"] done{t['done']}"

t = json.load(open(sys.argv[1]))
for i, s in enumerate(t['states']):
    s = {k.split("::")[-1]: v(val) for k, val in s.items()}
    act = s.get('actionTaken', '')
    print(f"{i:3} {act:12} H: {ep(s['host'])} {tx(s['htx'])}")
    print(f"    {'':12} D: {ep(s['dsp'])} {tx(s['dtx'])} mode{s['dspMode']} up{int(s['up'])} wd{s['wd']} "
          f"boot{int(s['needsBoot'])} hDel{s['hDelivered']} dDel{s['dDelivered']} adopts h{s['hostAdopts']} d{s['dspAdopts']} rst{s['hostRestarts']}")
