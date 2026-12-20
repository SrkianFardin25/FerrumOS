# How FerrumOS is worked on

FerrumOS is a Linux-like operating system kernel written from scratch in Rust: our own boot path,
our own kernel, our own drivers, our own user-mode and system-call layer. These rules are the
contract for anyone (human or agent) committing here.

## 1. Our own Rust only

Every line in this repository is written for this project. No vendored code, no snippets pasted
from a blog, a textbook or another kernel, no generated code committed without the generator in
the repo.

## 2. Nothing from the old work, nothing from the other branch

- The tag `pre-cleanup-2026-12-20` holds the previous attempt at this project. It is parked. Do not
  read it for code, do not copy from it, do not check it out into a build.
- The branch `exact-linux-tree` belongs to another agent working in this same repository. Never
  read it, never copy a line from it, never use it as a reference, never push to it, never force it,
  never delete it.
- `main` is protected (ruleset "main protection", id 30054143): no direct pushes, no force
  pushes, no deletions, and a pull request whose `verify` check is green is the only way in.
  The earlier rule "work only on main, no new branches" is replaced by this: protection makes
  it impossible, so every change lands through a branch and a pull request.

## 3. Reference material is read-only and lives outside the repo

Linux kernel source (v7.3.10) is unpacked at:

    /home/sandbox/reference/linux-7.3.10

It is there to *understand* interfaces: system-call numbers and semantics, structure layouts fixed
by an ABI, hardware register meanings, protocol rules. Reading it, or its `Documentation/`, to
answer "what does this interface actually do" is expected and allowed.

It is **not** there to be translated. Copying its C into Rust, or renaming its C into Rust line by
line, is forbidden. If a structure must match a documented ABI, write our own definition from the
documented field order and say in the commit message which document fixes it. Any file that
resembles the reference more than it resembles our own design is a bug.

Never place the reference tree, or a copy of any part of it, inside this clone.

## 3b. License

MIT, copyright Shaikh Fardin, in `LICENSE`. Everything in this repository is under it, and a
dependency whose license is not compatible with MIT (GPL, AGPL, SSPL, or no license at all)
cannot be added.

## 4. Dependencies

The goal is zero third-party crates. A dependency is only added when all of the following hold:

- it cannot reasonably be written here in a page or two of code;
- its license is recorded in the commit message and is MIT / Apache-2.0 / BSD / Zlib compatible
  (GPL, AGPL, SSPL, or no license at all: rejected);
- the exact version is pinned in `Cargo.toml`;
- `PROGRESS.md` lists it under "Dependencies" with its license.

## 5. It builds from a fresh clone

`git clone` then `./verify.sh` must work on a clean machine with nothing installed except `rustup`
(which installs the toolchain and targets from `rust-toolchain.toml`), QEMU and OVMF. Any other
requirement is a bug in the build, not a prerequisite.

`verify.sh` fails loudly and names the missing piece if a dependency is absent. It never silently
skips a check.

## 6. Every commit builds

No commit may leave `cargo build` broken, and no commit may leave `verify.sh` failing in a way it
was not already failing before it. Run the script before committing, not after.

## 7. Every claim is proven by a script anyone can run

`PROGRESS.md` may only state things that a script in this repo proves. "The kernel boots" means
`verify.sh` boots it and checks the output. "It runs a Linux binary" means a real ELF was loaded
off a disk image, executed in ring 3, and its output diffed against the same binary on host Linux.

Never fake a result with a printed line. If something is not yet proven, write "not verified" next
to it. A narrow test proves only what it covered: say exactly what it covered.

## 8. PROGRESS.md matches the code

Updated in the same commit as the change it describes. It is a status report, not a roadmap: what
is done and proven, what is in progress, what is not started, what is known broken. No inflation,
no "mostly working".

## 9. Who commits

Every commit in this repository is authored and committed by the repository owner:

    Shaikh Fardin <152140625+SrkianFardin25@users.noreply.github.com>

That name and email are the owner's own GitHub identity (account `SrkianFardin25`), and they
are set in `git config user.name` / `user.email` for this clone. Do not change them, do not
use a collaborator's account, and do not add a co-author or a tool name.

## 10. Two places the work is checked

The sandbox is where the work happens: fast cycles, QEMU and OVMF installed by hand, the loop
of build, boot, look at the serial log.

CI is the outside proof: `.github/workflows/verify.yml` runs `./verify.sh` from a fresh clone
on a clean GitHub runner for every push to `main` and every pull request, with nothing
installed that the repository does not ask for and no secrets. **When the two disagree, CI is
right and the sandbox is wrong.**

## 11. What "done" means

1. **"Done" requires a green CI run on that same commit, with the run id cited.** Passing in
   the sandbox is not enough. A claim without a run id is a claim nobody can check.
2. **A red `main` means nothing counts as done until it is green again.** Fix it before
   starting anything new.
3. **Boots: 20 consecutive identical boots on `main`, 2 on pull requests.** CI runs exactly
   that many: the workflow sets the count from the event. `verify.sh` defaults to 20. Any
   number written in `PROGRESS.md` has to be the number CI actually runs on `main`, not a
   larger one, not an aspirational one.
4. **No release and no tag before M1 passes and a `LICENSE` file exists.** Until then this
   repository is a working tree, not a published thing.
5. **A red lint is a red build.** `cargo fmt --check` and `cargo clippy -- -D warnings` are
   part of the gate for both the loader and the kernel, run by CI and by `./x clippy`. Fix
   what they report; do not silence it with an `allow` unless the alternative is worse, and
   then say why in the code.

## 11b. How a change lands

1. Branch off `main`, named for the work.
2. Commit there, small commits, the same rules as everywhere else.
3. Push the branch and open a pull request.
4. Wait for the `verify` check on that pull request to go green. Red: fix it on the branch,
   do not merge and do not work around it.
5. Merge with a merge commit. `main` is then green by construction, because nothing red can
   reach it.

Nobody pushes to `main` directly, including the agent that wrote this file. The admin bypass
on the ruleset exists for the repository owner alone, not as a shortcut for the work.

## 12. The task runner

`./x build`, `./x test`, `./x run`, `./x fmt`, `./x clippy`. Thin wrappers over the same
scripts CI runs, so a person types one word instead of remembering paths. `./x test` is
`verify.sh`; there is no other test path.

## 13. Small commits

One unit of work per commit, imperative subject line, body explaining what was built and what the
test proved. Commits carry the owner's identity as author and committer (see "Who commits"); no tool or
assistant attribution anywhere in the history, the code, or the messages.
