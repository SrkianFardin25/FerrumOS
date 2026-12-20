#!/usr/bin/env python3
"""Commit all tracked and unignored files to SrkianFardin25/FerrumOS main.

Uses the secure-token GitHub API helper; no credential is read or
printed by this script. Usage: scripts/push.py "<commit message>"
"""
import base64
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HELPER = os.path.expanduser(
    "~/workspace/custom-connectors/custom.github-fardin/bin/github_write.py")
API = os.path.expanduser(
    "~/workspace/custom-connectors/custom.github-fardin/bin/github_api.py")
REPO = "/repos/SrkianFardin25/FerrumOS"


def get(path):
    out = subprocess.run(["python3", API, path],
                         capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


def write(method, path, body):
    out = subprocess.run(["python3", HELPER, method, path],
                         input=json.dumps(body),
                         capture_output=True, text=True, check=True)
    lines = out.stdout.strip().split("\n", 1)
    status = int(lines[0])
    data = json.loads(lines[1]) if len(lines) > 1 else {}
    if status not in (200, 201):
        print(f"FAIL {method} {path} -> {status}: {data}", file=sys.stderr)
        sys.exit(1)
    return data


def main():
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 1
    message = sys.argv[1]
    files = subprocess.run(
        ["git", "-C", ROOT, "ls-files", "--cached", "--others",
         "--exclude-standard"],
        capture_output=True, text=True, check=True).stdout.split()

    parent_sha = get(f"{REPO}/git/ref/heads/main")["object"]["sha"]
    print("parent:", parent_sha)
    base_tree = get(f"{REPO}/git/commits/{parent_sha}")["tree"]["sha"]

    tree = []
    for rel in files:
        with open(os.path.join(ROOT, rel), "rb") as f:
            content = base64.b64encode(f.read()).decode()
        blob = write("POST", f"{REPO}/git/blobs",
                     {"content": content, "encoding": "base64"})
        mode = "100755" if rel.startswith("scripts/") else "100644"
        tree.append({"path": rel, "mode": mode, "type": "blob",
                     "sha": blob["sha"]})
        print("blob:", rel, blob["sha"][:7])

    new_tree = write("POST", f"{REPO}/git/trees",
                     {"base_tree": base_tree, "tree": tree})
    author = {"name": "Shaikh Fardin",
              "email": "152140625+SrkianFardin25@users.noreply.github.com"}
    commit = write("POST", f"{REPO}/git/commits", {
        "message": message, "tree": new_tree["sha"],
        "parents": [parent_sha], "author": author, "committer": author,
    })
    print("commit:", commit["sha"])
    write("PATCH", f"{REPO}/git/refs/heads/main",
          {"sha": commit["sha"], "force": False})
    print("pushed:", commit["sha"])
    return 0


if __name__ == "__main__":
    sys.exit(main())
