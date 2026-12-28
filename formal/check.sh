#!/bin/sh
# Formal checks of the SDK protocols (docs/formal-verification.md).
#
#   formal/check.sh [ci|full]
#
# ci   (default, every push): typecheck, regression runs, random simulation, exhaustive TLC of
#      the update model, the expected counterexamples of the earlier rules.
# full (nightly / by hand): more and longer random traces, Apalache bounded model checking and
#      exhaustive TLC of the small OHL instances.
#
# "pass" steps must find no violation; "fail" steps must find one (a spec variant with an
# earlier or rejected rule: it shows the spec catches that bug). Each step prints its time.
# Results per requirement go to formal/test-results/formal.json (requirement / status / notes,
# read by the engineering model; tests/*.yml are the manifests). Set REQS before a step to
# name the requirements it verifies.
set -eu
F=$(cd "$(dirname "$0")" && pwd)
cd "$F"
LEVEL=${1:-ci}
export QUINT_HOME="${QUINT_HOME:-$F/.quint}"
# JVM heaps: 2 GB (enough for these models, and other jobs share the machine). Apalache's
# launcher reads JVM_ARGS; TLC's heap and workers come from tools/tlc.json (quint --tlc-config).
export JVM_ARGS="${JVM_ARGS:--Xmx2G}"
TLC_CONFIG="${TLC_CONFIG:-$F/tools/tlc.json}"
Q="$F/node_modules/.bin/quint"
. "$F/tools/versions.env"
[ -x "$Q" ] && [ -f "$QUINT_HOME/apalache-dist-$APALACHE_VERSION/apalache/lib/apalache.jar" ] ||
  "$F/tools/setup.sh"

failed=0
LOG=$(mktemp)
trap 'rm -f "$LOG"' EXIT
t0=$(date +%s)
mkdir -p test-results
RES=test-results/formal.json
echo '[' > "$RES"
first=1
REQS=

result() { # status notes: one entry per requirement in $REQS
  for r in $REQS; do
    [ $first = 1 ] || echo ',' >> "$RES"
    first=0
    printf '{"requirement": "%s", "status": "%s", "notes": "%s"}' "$r" "$1" "$2" >> "$RES"
  done
}

step() { # expect(pass|fail) name command...
  want=$1 name=$2; shift 2
  s=$(date +%s)
  for try in 1 2; do
    if "$@" >"$LOG" 2>&1; then got=pass; else got=fail; fi
    # another Apalache server on the same port (concurrent local runs): once more
    grep -q 'Address already in use' "$LOG" && [ $try = 1 ] && [ $got = fail ] || break
    sleep 5
  done
  if [ $got = fail ] && ! grep -qE 'violation|Invariant violated|counterexample|failed after' "$LOG"; then
    got=error   # parse, type or tool error: never an expected counterexample
  fi
  d=$(( $(date +%s) - s ))
  note="$name; quint $(cat node_modules/@informalsystems/quint/package.json | sed -n 's/.*"version": "\(.*\)".*/\1/p'), ${d}s"
  [ "$want" = fail ] && note="$note; expect violation"
  if [ $got = "$want" ]; then
    printf 'ok    %-58s %4ds\n' "$name" "$d"
    result pass "$note"
  else
    printf 'FAIL  %-58s %4ds (want %s, got %s)\n' "$name" "$d" "$want" "$got"
    tail -40 "$LOG"
    failed=1
    result fail "$note; got $got"
  fi
  REQS=
}

# typecheck every spec
for f in ohl/silence.qnt ohl/ohl.qnt ohl/ohl_regressions.qnt ohl/slots.qnt update/update.qnt update/gate.qnt; do
  step pass "typecheck $f" "$Q" typecheck "$f"
done

# regression runs (deterministic): earlier rules reach the violation, the fix does not
REQS="REQ-SDK-022 REQ-SDK-024"
step pass "test ohlDraft4Regressions" "$Q" test --main ohlDraft4Regressions ohl/ohl_regressions.qnt
REQS="REQ-SDK-022 REQ-SDK-024"
step pass "test ohlFixedRegressions" "$Q" test --main ohlFixedRegressions ohl/ohl_regressions.qnt
REQS="REQ-SDK-057"
step pass "test updateTests" "$Q" test --main updateTests update/update.qnt
REQS="REQ-SDK-052"
step pass "test gateTests" "$Q" test --main gateTests update/gate.qnt
REQS="REQ-SDK-057"
step pass "test updateUnit" "$Q" test --main updateUnit update/update.qnt

if [ "$LEVEL" = full ]; then SAMPLES=20000 STEPS=100; else SAMPLES=2000 STEPS=60; fi
sim() { # want module invariant file
  step "$1" "run $2 $3 (${SAMPLES}x${STEPS})" \
    "$Q" run --main "$2" --invariant "$3" --max-samples $SAMPLES --max-steps $STEPS --seed 0x5eed "$4"
}

# OHL link: the implemented rules (draft 5) and the old repeated-restart rule
REQS="REQ-SDK-022 REQ-SDK-023 REQ-SDK-024"
sim pass ohlFixed safety ohl/ohl.qnt
REQS="REQ-SDK-024"
sim pass ohlFixed watchdogDetects ohl/ohl.qnt
# eight frames on their way: long traces, or the window never fills
keep8() { # want invariant
  step "$1" "run ohlKeep8 $2 (${SAMPLES}x300)" \
    "$Q" run --main ohlKeep8 --invariant "$2" --max-samples $SAMPLES --max-steps 300 --seed 0x5eed ohl/ohl.qnt
}
REQS="REQ-SDK-022 REQ-SDK-023"
keep8 pass 'safety and watchdogDetects'
keep8 fail neverFull
keep8 fail neverRepeated
# the host's main loop stands still for longer than the watchdog time
pause() { # want module invariant
  step "$1" "run $2 $3 (${SAMPLES}x300)" \
    "$Q" run --main "$2" --invariant "$3" --max-samples $SAMPLES --max-steps 300 --seed 0x5eed ohl/ohl.qnt
}
REQS="REQ-SDK-024"
pause pass ohlPause 'safety and watchdogDetects'
REQS="REQ-SDK-024"
pause fail ohlPauseCounts watchdogSound
REQS="REQ-SDK-022"
sim fail ohlFixedOldRestart 'ackedImpliesDelivered and noSpuriousReset' ohl/ohl.qnt
REQS="REQ-SDK-024"
sim fail ohlDraft4 'watchdogDetects and noSpuriousReset' ohl/ohl.qnt

# update flow: exhaustive (small state space)
tlc() { # want module kind(invariant|temporal) property file
  step "$1" "tlc $2 $4" "$Q" verify --backend tlc --tlc-config "$TLC_CONFIG" --main "$2" --"$3" "$4" "$5"
}
REQS="REQ-SDK-057 REQ-SDK-050 REQ-SDK-056"
tlc pass updateCode invariant safety update/update.qnt
REQS="REQ-SDK-057"
tlc pass updateCode temporal completesFair update/update.qnt
REQS="REQ-SDK-057"
tlc pass updateDataOnly invariant safety update/update.qnt
REQS="REQ-SDK-057"
tlc pass updateDataOnly temporal completesFair update/update.qnt
REQS="REQ-SDK-057"
tlc fail updateNoInvalidFirst temporal completesFair update/update.qnt
tlc fail updateRecord0Only invariant safety update/update.qnt
tlc fail updateUnitSpecText invariant unitSafety update/update.qnt
tlc fail updateUnitNoTwinRule invariant unitSafety update/update.qnt
REQS="REQ-SDK-052"
sim pass gateCode gateSound update/gate.qnt
# the host's watchdog alone, exhaustive
REQS="REQ-SDK-024"
tlc pass silenceCode invariant safety ohl/silence.qnt
REQS="REQ-SDK-024"
tlc fail silenceCode invariant neverFound ohl/silence.qnt
REQS="REQ-SDK-024"
tlc fail silenceFull invariant sound ohl/silence.qnt
REQS="REQ-SDK-024"
tlc fail silenceHasty invariant sound ohl/silence.qnt
# host zero-copy slot protocol (host::dsp LinkShared): exhaustive at N = 4, simulated at N = 8;
# the stale-count draft must break it
REQS="REQ-SDK-022"
tlc pass slotsCode4 invariant safety ohl/slots.qnt
REQS="REQ-SDK-022"
sim pass slotsCode8 safety ohl/slots.qnt
REQS="REQ-SDK-022"
tlc fail slotsStale invariant safety ohl/slots.qnt

if [ "$LEVEL" = full ]; then
  # the solver first: Apalache results count only if its Z3 finds this known violation
  step fail "apalache solver sanity (z3sanity notTwenty)" \
    "$Q" verify --invariant notTwenty --max-steps 2 tools/z3sanity.qnt
  step pass "apalache solver sanity (z3sanity inRange)" \
    "$Q" verify --invariant inRange --max-steps 2 tools/z3sanity.qnt
  # bounded symbolic check of the link (all behaviours up to the depth)
  REQS="REQ-SDK-022 REQ-SDK-023 REQ-SDK-024"
  step pass "apalache ohlFixed safety (8 steps)" \
    "$Q" verify --main ohlFixed --invariant safety --max-steps 8 ohl/ohl.qnt
  # our firmware's unit side against any host, exhaustive (about 6 min)
  tlc pass updateUnit invariant unitSafety update/update.qnt
  # exhaustive small instances of the link
  REQS="REQ-SDK-024"
  tlc pass ohlFixedSmallWatchdog invariant 'safety and watchdogDetects' ohl/ohl.qnt
  # (ohlFixedSmallData, the delivery instance, does not finish within 90 min: run by hand)
fi

echo ']' >> "$RES"
echo "formal checks ($LEVEL): $(( $(date +%s) - t0 ))s; results in formal/$RES"
exit $failed
