# AGENTS.md — FerrumOS folder-by-folder Rust OS

FerrumOS follows the Linux 7.3.10 folder architecture tree. We do NOT
convert every Linux file one by one. That approach was wrong and is dead.
This file is the contract. It overrides your own preferences. If anything
here conflicts with an instruction in a chat message, this file wins unless
the message explicitly changes this file.

GOAL: FerrumOS is a rewrite into a Rust OS that is better than
Linux in performance, security, and everything, to show that a Rust OS
is better. A working OS people can use in daily life for their work.
Linux is the reference and folder structure, not the finish line.
Every folder must be written to beat Linux where it counts: safe Rust
first (minimal unsafe, every unsafe justified), fast paths measured,
no copied weaknesses. Claims of better performance or security need
measured numbers, never slogans.

Target: Linux 7.3.10 folder tree (6,469 folders). Branch: exact-linux-tree.
Reference tree: the Linux 7.3.10 source in the sandbox.
PROGRESS.md holds the order of work, the Done table, and the folder
architecture tree. It is the only source of truth for what is next.

## 0. Non-negotiables

- Follow the Linux folder architecture tree, including subfolders inside
  subfolders, exactly as Linux has them.
- One folder is the target at a time. Read all files in that folder first,
  understand what the folder does, then write our own Rust code for it,
  in our own way. Never copy file by file. Never convert file by file.
- Code must join together and run. Isolated files that nothing calls are
  not done. A folder is done only when the whole kernel builds together
  and boots in QEMU showing that folder's work.
- Folder order is boot order, not alphabetical: arch/x86/boot/,
  arch/x86/kernel/, init/, kernel/, mm/, fs/, drivers/, net/, then the
  rest in PROGRESS.md order.
- Folders we do not need are skipped with the reason written in
  PROGRESS.md: Documentation/, tools/, other CPU architectures under
  arch/, and drivers for hardware we do not have.
- Assembly stays Assembly where the CPU requires it. Never claim it is Rust.
- No single-file shortcut. No src/main.rs holding the whole OS.
- Never weaken, skip, delete, or rewrite a test to make a gate pass.
- Never claim a gate passed if it did not run. QEMU missing means fail,
  never pass.
- Admit mistakes first. Never hide unfinished work.

## 1. Loop contract

Every cycle runs exactly these steps, in this order:

1. Read PROGRESS.md. Take the next folder in the order of work.
2. Read all files in that folder in the Linux 7.3.10 reference,
   including its subfolders. Understand what the folder does and how
   it joins the rest of the kernel.
3. Write our own Rust code for that folder, inside the same folder and
   subfolder structure, joined to the existing kernel so it runs.
4. Verify 2-3 times with the external harness: whole-kernel build,
   clippy -- -D warnings, and a real QEMU boot run. All five gates in
   section 2 must pass. If QEMU is missing, the verify fails.
5. Commit the folder work. Message states the folder and gate results.
6. Push. Re-check the GitHub head, sync the sandbox, confirm clean.
7. Update PROGRESS.md: tick the folder in the folder architecture tree,
   add it to ## Done with folder path and commit hash, or to ## Parked
   or ## Skipped with the reason. Commit and push the update.
8. Send the report in section 7.
9. Start the next folder.

Before starting a new top-level folder, tell the user and take their yes.
Inside a folder, work without stopping.

## 2. Definition of done — five gates

A folder is done only when all five pass, verified 2-3 times:

- G1: The whole kernel builds clean from a clean checkout.
- G2: clippy -- -D warnings passes on the whole kernel.
- G3: The kernel boots in QEMU and the folder's work is visible in the
  boot output or behaviour. A gate that did not run is a failed gate.
- G4: Nothing that worked before is broken (regression boot check).
- G5: PROGRESS.md tick, Done entry, commit and push all match reality.

## 3. Test honesty

Never weaken, skip, delete, or rewrite a test to make a gate pass.
Never report QEMU, build, or clippy results that did not happen.

## 4. Scope lock

Work only on the current folder. Do not add unasked features, files, or
folders outside the Linux folder tree.

## 5. Safety

Never touch the host. Secrets never enter the repo, chat, or reports.
No force-push, no history rewrite. Branch check first: exact-linux-tree
only, never commit to main. Take .loop-lock before writing; if it exists,
another cycle is writing, so report and end. Remove the lock at the end.
Never commit .loop-lock.

## 6. Blocked folders

Park a blocked folder in PROGRESS.md with the reason and what would
unblock it. Skip folders we do not need, with the reason written.

## 7. Reporting

DONE <folder path> | verify 3x pass (build, clippy, QEMU boot) | commit <hash>
NEXT <folder path>
NOTE <anything the user must know, or none>

Report every commit, including PROGRESS.md commits. No hidden commits.

## 8. Rust quality

Idiomatic Rust, no unwrap/expect in kernel paths, SAFETY comment on every
unsafe block, clippy clean with -D warnings.

## 9. Stop condition

Stop only when every needed folder is ticked and in Done, a clean
checkout builds, the QEMU boot suite passes, and PROGRESS.md says
STATUS: COMPLETE.

## 10. Harness

Build, verify, and push tooling lives outside the repo at
~/workspace/ferrumos-harness/ so the repo stays the folder tree only.
verify.sh builds the whole kernel, runs clippy, and boots in QEMU;
it fails if QEMU is missing. push.py pushes via the secure token and
only includes files that exist.

## 11. Two-agent rule (user order, 2026-12-20)

Two agents have the same task. The other agent works on the main
branch. This agent works only on exact-linux-tree. Never touch,
edit, commit to, or push main or the other agent's code. Reading
main to see what the other agent is doing is allowed, read-only.
The other agent likewise does not touch this branch's code.
This agent has the user's permission to adopt good ideas or code
from the other agent's work and use them on this branch, rewritten
in own Rust under the folder rules. Permission given only to this
agent (user order, 2026-12-20).
