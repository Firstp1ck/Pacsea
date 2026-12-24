# Prune redundant unit tests by mutation testing

**Status:** In progress. Started 2026-12-24.
**Branch:** `test/prune-by-mutation` from `main` @ `33688fd1`. Not to be pushed or merged without the user's approval.

## Problem and intended result

Pacsea has about 2,200 tests. Some may protect nothing, or only what another test already protects.
Mutation testing breaks the code on purpose and records which tests notice. The result is a smaller
suite that still catches every break the old suite caught, plus a per-test record of the evidence.

## Decisions

- **All mutants in one build.** cargo-mutants lists 20,996 mutants and rebuilds the crate for each one.
  At about a minute each, that is two weeks. Instead, a scratch copy of the source holds every mutant
  behind a runtime switch, so one build serves all of them. The cargo-mutants list stays the source of
  the core mutants, and a sample is replayed with cargo-mutants itself to check the method.
- **Extra mutants.** cargo-mutants does not change string and number literals, conditions or single
  statements. Those are added, because otherwise a test that checks a message or a constant looks
  redundant when it is not.
- **Only tests that reach a mutant run against it.** A coverage pass records which mutants each test reaches.
- **Kills are confirmed alone.** Every failing test is rerun in its own process, so that a test broken by
  an earlier failure in the same process does not count as a kill.
- **Scope:** the whole crate, unless the pilot shows that it is impractical.
- **Sandbox:** bubblewrap with a read-only system, an empty home, no network, no sockets, no capabilities
  and `no_new_privs`. Each run has its own process namespace and a timeout.

## Steps

1. [x] Install cargo-mutants under `Development/Toolchains/cargo-mutants`; prove the sandbox.
2. [x] Run the unmodified suite in the sandbox: 2,197 passed, 0 failed, 10 ignored.
3. [ ] Build the instrumented copy, drop mutants that do not compile, confirm that the suite passes with no mutant active.
4. [ ] Record coverage, time a pilot, run every mutant and store the kill matrix.
5. [ ] Replay a sample with cargo-mutants and compare the failing tests.
6. [ ] Compute candidates for the kept set as a whole and read each one before deleting it.
7. [ ] Delete, then rerun every previously caught mutant against the pruned suite. Restore tests if one escapes.
8. [ ] Independent review of the deletion list against the matrix.
9. [ ] fmt, clippy, check and the full suite on the final tree; compare test counts.
10. [ ] Commit, confirm that no process is left and that the main checkout is untouched, report.

Scratch: `/mnt/SSD_NVME_4TB/Development/Build/tmp/pacsea-mut`.
Retained evidence: `/mnt/SSD_NVME_4TB/Development/Reviews/pacsea-prune-by-mutation`.

## Problems

- The installed cargo 1.100 puts test binaries under `target/debug/build/<pkg>/<hash>/out`, not `target/debug/deps`.
  Paths are read from cargo's JSON output instead.
