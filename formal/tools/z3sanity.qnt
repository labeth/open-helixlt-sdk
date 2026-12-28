// -*- mode: Bluespec; -*-
// Solver sanity check for `quint verify` (Apalache + its bundled Z3): 32-bit wrap-around
// arithmetic that must be satisfiable. A Z3 build that is unsound on it (one such system
// build answered "unsat" for a = 0x40, a + 0xffffffe0 = 0x20 on 32-bit vectors) would miss
// the violation of notTwenty. check.sh runs this before any Apalache result counts.
module z3sanity {
  var a: int
  var b: int
  action init = all { a' = 64, b' = 0 }
  // b = a + 0xffffffe0 mod 2^32 = 0x20 after one step
  action step = all { a' = a, b' = (a + 4294967264) % 4294967296 }
  val notTwenty = b != 32          // must be violated
  val inRange = b >= 0 and b < 4294967296   // must hold
}
