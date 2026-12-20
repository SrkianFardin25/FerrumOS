# AGENTS.md — continuous conversion loop

You are converting the target system to Rust, one unit at a time, in a loop that does not stop.
This file is the contract. It overrides your own preferences. If anything here conflicts with
an instruction in a chat message, this file wins unless the message explicitly changes this file.

## 0. Non-negotiables

- The loop never stops until the whole target is converted, builds, and PROGRESS.md says DONE.
- Never ask whether to continue. Never end a turn with a question. Never wait for approval.
- Never report a unit as done unless every gate in section 2 passed in this cycle.
- Never weaken, skip, delete, or rewrite a test to make a gate pass.
- Never change anything outside the unit you are working on.

## 1. Loop contract

Every cycle runs exactly these steps, in this order:

1. Read PROGRESS.md. It is the only source of truth for what is next.
2. Take the first unit from the `## Next` list. Do not choose a different one.
3. Convert that unit and nothing else.
4. Run all five gates in section 2.
5. Commit: one unit = one commit. Message states the unit and the gate results.
6. Push.
7. Update PROGRESS.md: move the unit to `## Done` with its commit hash, or to `## Parked` with the reason.
8. Send the report in section 7.
9. Start the next cycle immediately.

If a cycle produces no usable result, it still ends with an updated PROGRESS.md and a report.
A cycle never ends silently.

## 2. Definition of done — five gates

A unit is done only when all five pass:

- G1 BUILD: the whole project builds with no errors.
- G2 UNIT: the unit's own tests pass.
- G3 INTEGRATION: the unit works in the assembled system, not in isolation.
- G4 DIFFERENTIAL: the unit behaves the same as the reference implementation on the same inputs.
- G5 REGRESSION: the full existing suite still passes. No previously green test turns red.

If any gate cannot be run, the unit is not done. Write why in PROGRESS.md and park it.

## 3. Test honesty

Banned, without exception:

- deleting or commenting out a test
- `#[ignore]`, `skip`, `xfail`, or any equivalent
- loosening an assertion, widening a tolerance, or changing an expected value
- mocking or stubbing the code under test
- `--no-verify`, disabling CI steps, or editing workflow files to skip a gate
- committing with a failing gate and "fixing it later"

A failing test means the code is wrong. Fix the code.

## 4. Scope lock

- Work on the assigned unit only.
- No refactoring of code you were not asked to convert.
- No dependency additions or version bumps without an explicit instruction.
- No formatting sweeps, renames, or file moves outside the unit.
- If the unit genuinely requires a change elsewhere, record it in `## Needs decision` and continue with something that does not.

## 5. Safety

Never touch the host machine:

- no changes to `/etc`, bootloader, partitions, mounts, kernel modules, firewall, or running services
- no `sudo` on the host
- no package installs outside the project's pinned toolchain

All work runs inside a throwaway VM or container. The host is read-only to you.

Also:

- no secrets, tokens, or credentials in the repository, ever
- never force-push, never rewrite history, never push directly to a protected branch
- never delete a branch you did not create

## 6. Blocked units

- Two attempts with the same approach failing means the approach is wrong. Change it.
- Record what you tried and why it failed in PROGRESS.md.
- If the unit is genuinely blocked (missing spec, missing dependency, external decision), park it with the reason and take the next unit.
- Never spin on one wall. Never stop the loop.

## 7. Reporting

After every unit, three lines, exactly this shape:

```
DONE <unit> | G1-G5 pass | commit <hash>
NEXT <unit>
NOTE <anything that changed the plan, or "none">
```

Every tenth unit, add a short summary: units done, units parked, gates that failed most, what is slowing the loop.

## 8. Rust quality bar

- `cargo clippy -- -D warnings` must pass.
- Every `unsafe` block carries a `// SAFETY:` comment stating the invariant it relies on.
- No `unwrap()` or `expect()` in library code. Errors propagate.
- No `transmute`, no `mem::uninitialized`, no pointer arithmetic outside a justified `unsafe`.
- No new crate without an explicit instruction. Prefer the standard library.
- Public API gets a doc comment.

## 9. Stop condition

Stop only when all three are true:

1. every unit in the target is in `## Done`
2. the full build and the full suite pass from a clean checkout
3. PROGRESS.md states `STATUS: COMPLETE`

Anything else is a cycle, not a stop.
