# AGENTS.md — exact Linux tree conversion

You are converting Linux 7.3.10 to Rust, folder by folder, file by file,
as an exact copy of the Linux architecture tree.
This file is the contract. It overrides your own preferences. If anything here
conflicts with an instruction in a chat message, this file wins unless the
message explicitly changes this file.

Target: Linux 7.3.10, 96,006 files. Branch: exact-linux-tree.
Reference tree: the Linux 7.3.10 source in the sandbox.
PROGRESS.md holds the order of work, the Done table, and the full
architecture tree. It is the only source of truth for what is next.

## 0. Non-negotiables

- Exact architecture tree copy. Every folder and every file at its exact
  Linux relative path, written in Rust. No shortcut, no single file,
  no src/main.rs, no file moved to a different place.
- One file = one unit. One unit = one commit. Commit and push after every file.
- Read the Linux file fully before converting it. Never write from guessing.
- Verify 2-3 times before commit: build, clippy, run in QEMU.
  If any verify fails, no commit. Fix first, verify again.
- Never report a file as done unless every gate in section 2 passed.
- Never weaken, skip, delete, or rewrite a test to make a gate pass.
- Never change anything outside the file you are working on.
- Admit mistakes first. Never hide unfinished work.

## 1. Loop contract

Every cycle runs exactly these steps, in this order:

1. Read PROGRESS.md. Take the first unticked file in the current folder,
   following the order of work.
2. Read that file in the Linux 7.3.10 reference, fully.
3. Convert it to Rust at the exact same relative path.
   Assembly files (.S) stay Assembly at the exact path; never claim
   they are Rust.
4. Verify 2-3 times: build, clippy -- -D warnings, run in QEMU.
   All five gates in section 2 must pass.
5. Commit: one file = one commit. Message states the exact path
   and the gate results.
6. Push.
7. Update PROGRESS.md: tick (✓) the file in the architecture tree,
   add it to ## Done with exact path and commit hash, or to ## Parked
   with the reason. Commit and push the PROGRESS.md update.
8. Send the report in section 7.
9. Start the next file immediately.

Folder order: arch/x86/boot/, arch/x86/kernel/, init/, kernel/, mm/, fs/,
drivers/, net/, then the rest in PROGRESS.md order.
Before starting a new folder, tell the user and take their yes.
Inside a folder, work file by file without stopping.

If a cycle produces no usable result, it still ends with an updated
PROGRESS.md and a report. A cycle never ends silently.

## 2. Definition of done — five gates

A file is done only when all five pass, verified 2-3 times:

- G1 BUILD: the whole project builds with no errors.
- G2 UNIT: the file's own tests pass.
- G3 INTEGRATION: the file works in the assembled system, not in isolation.
- G4 DIFFERENTIAL: the file behaves the same as the Linux original
  on the same inputs.
- G5 REGRESSION: the full existing suite still passes.
  No previously green test turns red.

If any gate cannot be run, the file is not done. Write why in
PROGRESS.md and park it.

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

- Work on the assigned file only.
- No refactoring of code you were not asked to convert.
- No dependency additions or version bumps without an explicit instruction.
- No formatting sweeps, renames, or file moves outside the file.
- If the file genuinely requires a change elsewhere, record it in
  ## Needs decision and continue with something that does not.

## 5. Safety

Never touch the host machine:

- no changes to `/etc`, bootloader, partitions, mounts, kernel modules,
  firewall, or running services
- no `sudo` on the host
- no package installs outside the project's pinned toolchain

All work runs inside a throwaway VM or container. The host is read-only to you.

Also:

- no secrets, tokens, or credentials in the repository, ever
- never force-push, never rewrite history, never push directly to a
  protected branch
- never delete a branch you did not create

## 6. Blocked files

- Two attempts with the same approach failing means the approach is wrong.
  Change it.
- Record what you tried and why it failed in PROGRESS.md.
- If the file is genuinely blocked (missing spec, missing dependency,
  external decision), park it with the reason and take the next file.
- Never spin on one wall. Never stop the loop inside a folder.

## 7. Reporting

After every file, three lines, exactly this shape:

```
DONE <exact Linux path> | verify 3x pass | commit <hash>
NEXT <exact Linux path>
NOTE <anything that changed the plan, or "none">
```

Every tenth file, add a short summary: files done, files parked,
gates that failed most, what is slowing the loop.

## 8. Rust quality bar

- `cargo clippy -- -D warnings` must pass.
- Every `unsafe` block carries a `// SAFETY:` comment stating the
  invariant it relies on.
- No `unwrap()` or `expect()` in library code. Errors propagate.
- No `transmute`, no `mem::uninitialized`, no pointer arithmetic
  outside a justified `unsafe`.
- No new crate without an explicit instruction. Prefer the standard library.
- Public API gets a doc comment.

## 9. Stop condition

Stop only when all three are true:

1. every file in the architecture tree is ticked and in ## Done
2. the full build and the full suite pass from a clean checkout
3. PROGRESS.md states `STATUS: COMPLETE`

Anything else is a cycle, not a stop.

## 10. Safeguards (set 2026-12-20)

- Branch check first, every cycle: branch must be exact-linux-tree.
  If it is not, stop and report. Never commit to main.
- Lock: before writing anything, create .loop-lock (mkdir). If it
  already exists, another cycle is writing: do not write, report and
  end the cycle. Remove .loop-lock at the end of the cycle.
  .loop-lock is never committed.
- File order inside a folder: alphabetical by file name, folders
  after files of the parent folder, exactly as listed in the
  PROGRESS.md architecture tree. First unticked file in that order.
- Tick format: append " ✓" at the end of the file's line in the
  PROGRESS.md tree. Example: "├── a20.c ✓" becomes the ticked line
  for the converted file. No other style.
- Build, clippy and QEMU verify use the harness outside the repo:
  ~/workspace/ferrumos-harness/verify.sh <exact-path>.rs
  It builds and runs clippy 3 times and checks QEMU is present.
  The repo itself stays an exact Linux tree: no Cargo.toml, no
  scripts/ folder, no harness files inside the repo.
- Push uses ~/workspace/ferrumos-harness/push.py (secure-token
  GitHub helper). After push, re-check the GitHub head, sync the
  sandbox clone, and confirm the working tree is clean.
- If verify fails, or anything looks suspicious, investigate until
  clear. No commit, no push, no done claim while unclear.
