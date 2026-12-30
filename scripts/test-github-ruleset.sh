#!/usr/bin/env bash
# Automated tests for scripts/github-ruleset.sh and .github/rulesets/main.json.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPT="$ROOT/scripts/github-ruleset.sh"
RULESET="$ROOT/.github/rulesets/main.json"

TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

set_job_if() {
  local workflow_file="$1"
  local job_id="$2"
  local new_if="$3"
  python3 - "$workflow_file" "$job_id" "$new_if" <<'PY'
from pathlib import Path
import re
import sys

wf = Path(sys.argv[1])
job_id = sys.argv[2]
new_if = sys.argv[3]

lines = wf.read_text(encoding="utf-8").splitlines(keepends=True)

in_jobs = False
job_indent = None
target_start = None
target_end = len(lines)
prop_indent = None

for idx, raw_line in enumerate(lines):
    stripped = raw_line.strip()
    if not stripped or stripped.startswith("#"):
        continue
    indent = len(raw_line) - len(raw_line.lstrip(" "))

    if indent == 0:
        if target_start is not None:
            target_end = idx
            break
        in_jobs = bool(re.match(r"^(['\"]?)jobs\1\s*:", stripped))
        continue

    if not in_jobs:
        continue

    if target_start is None:
        if job_indent is None or indent == job_indent:
            job_match = re.match(r"^([A-Za-z0-9_-]+)\s*:\s*$", stripped)
            if job_match:
                job_indent = indent
                if job_match.group(1) == job_id:
                    target_start = idx
        continue

    if indent <= job_indent:
        target_end = idx
        break

    if prop_indent is None:
        prop_indent = indent

assert target_start is not None, f"{job_id} job not found in {wf}"
if prop_indent is None:
    prop_indent = job_indent + 2

newline = "\r\n" if lines[target_start].endswith("\r\n") else "\n"
replacement_line = f"{' ' * prop_indent}if: {new_if}{newline}" if new_if else None

out = list(lines[: target_start + 1])
replaced = False
idx = target_start + 1
while idx < target_end:
    raw_line = lines[idx]
    stripped = raw_line.strip()
    indent = len(raw_line) - len(raw_line.lstrip(" "))

    if stripped and not stripped.startswith("#") and indent == prop_indent and re.match(r"^if\s*:", stripped):
        if replacement_line is not None and not replaced:
            out.append(replacement_line)
            replaced = True
        idx += 1
        while idx < target_end:
            cont = lines[idx]
            cont_stripped = cont.strip()
            if not cont_stripped:
                lookahead = idx + 1
                while lookahead < target_end and not lines[lookahead].strip():
                    lookahead += 1
                if lookahead < target_end:
                    next_indent = len(lines[lookahead]) - len(lines[lookahead].lstrip(" "))
                    if next_indent > prop_indent:
                        idx += 1
                        continue
                break
            cont_indent = len(cont) - len(cont.lstrip(" "))
            if cont_indent > prop_indent:
                idx += 1
                continue
            break
        continue

    out.append(raw_line)
    idx += 1

if replacement_line is not None and not replaced:
    out.insert(target_start + 1, replacement_line)

out.extend(lines[target_end:])
wf.write_text("".join(out), encoding="utf-8")
PY
}

run_check_and_test_if_fixtures() {
  local base_wf_dir="$1"
  local slug="$2"
  local label="$3"

  # 2. PR-skipped job must be rejected
  local skip_simple_dir="$TMPDIR/workflows-skip-simple-$slug"
  mkdir -p "$skip_simple_dir"
  cp "$base_wf_dir/"*.yml "$skip_simple_dir/"
  set_job_if "$skip_simple_dir/frontend-ci.yml" "check-and-test" "github.event_name != 'pull_request'"
  if "$SCRIPT" audit-local --workflows-dir "$skip_simple_dir" >/dev/null 2>&1; then
    fail "audit-local should reject PR-skipped job ($label)"
  fi

  # 4b. Mixed-event expression that still runs on pull_request must NOT be marked skipped
  local mixed_dir="$TMPDIR/workflows-mixed-$slug"
  mkdir -p "$mixed_dir"
  cp "$base_wf_dir/"*.yml "$mixed_dir/"
  set_job_if "$mixed_dir/frontend-ci.yml" "check-and-test" "github.event_name == 'workflow_dispatch' || github.event_name != 'push'"
  "$SCRIPT" audit-local --workflows-dir "$mixed_dir" >/dev/null || \
    fail "audit-local should treat mixed-event condition (workflow_dispatch || != push) as active on pull_request ($label)"

  # 4c. Mixed-event expression that actually excludes pull_request must still be rejected
  local skip_mixed_dir="$TMPDIR/workflows-skip-mixed-$slug"
  mkdir -p "$skip_mixed_dir"
  cp "$base_wf_dir/"*.yml "$skip_mixed_dir/"
  set_job_if "$skip_mixed_dir/frontend-ci.yml" "check-and-test" "github.ref == 'refs/heads/main' && (github.event_name == 'push' || github.event_name == 'workflow_dispatch')"
  if "$SCRIPT" audit-local --workflows-dir "$skip_mixed_dir" >/dev/null 2>&1; then
    fail "audit-local should reject required job gated to push/workflow_dispatch only ($label)"
  fi
}

# 1. Real repository ruleset passes audit-local
"$SCRIPT" audit-local >/dev/null || fail "audit-local should pass on real ruleset"

# 2. Check-and-test if: fixtures work against checked-in workflows and both explicit shapes
run_check_and_test_if_fixtures "$ROOT/.github/workflows" "repo" "checked-in frontend-ci.yml"

NO_IF_WF_DIR="$TMPDIR/workflows-base-no-if"
mkdir -p "$NO_IF_WF_DIR"
cp "$ROOT/.github/workflows/"*.yml "$NO_IF_WF_DIR/"
set_job_if "$NO_IF_WF_DIR/frontend-ci.yml" "check-and-test" ""
"$SCRIPT" audit-local --workflows-dir "$NO_IF_WF_DIR" >/dev/null || \
  fail "audit-local should pass on check-and-test without job-level if:"
run_check_and_test_if_fixtures "$NO_IF_WF_DIR" "no-if" "without existing job-level if:"

WITH_IF_WF_DIR="$TMPDIR/workflows-base-with-if"
mkdir -p "$WITH_IF_WF_DIR"
cp "$ROOT/.github/workflows/"*.yml "$WITH_IF_WF_DIR/"
set_job_if "$WITH_IF_WF_DIR/frontend-ci.yml" "check-and-test" "needs.changes.outputs.run == 'true'"
"$SCRIPT" audit-local --workflows-dir "$WITH_IF_WF_DIR" >/dev/null || \
  fail "audit-local should pass on check-and-test with existing job-level if:"
run_check_and_test_if_fixtures "$WITH_IF_WF_DIR" "with-if" "with existing job-level if:"

# 3. Renamed / missing workflow job must be detected as drift
python3 - "$RULESET" "$TMPDIR/renamed-job.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
for r in data["rules"]:
    if r["type"] == "required_status_checks":
        r["parameters"]["required_status_checks"][0]["context"] = "Renamed CI check"
json.dump(data, open(sys.argv[2], "w"))
PY
if "$SCRIPT" audit-local --ruleset "$TMPDIR/renamed-job.json" >/dev/null 2>&1; then
  fail "audit-local should reject unknown workflow job name"
fi

# 4. Non-GitHub-Actions integration_id must be rejected
python3 - "$RULESET" "$TMPDIR/bad-app.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
for r in data["rules"]:
    if r["type"] == "required_status_checks":
        r["parameters"]["required_status_checks"][0]["integration_id"] = 99999
json.dump(data, open(sys.argv[2], "w"))
PY
if "$SCRIPT" audit-local --ruleset "$TMPDIR/bad-app.json" >/dev/null 2>&1; then
  fail "audit-local should reject non-15368 integration_id"
fi

# 5. Mock gh CLI to test live audit and idempotent apply
MOCK_BIN="$TMPDIR/bin"
STATE_DIR="$TMPDIR/state"
mkdir -p "$MOCK_BIN" "$STATE_DIR"

cat >"$MOCK_BIN/gh" <<'MOCK'
#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

state_dir = Path(os.environ["MOCK_GH_STATE"])
log_file = state_dir / "calls.log"
rulesets_file = state_dir / "rulesets.json"
classic_file = state_dir / "classic.json"

args = sys.argv[1:]
if not args or args[0] != "api":
    sys.exit("mock gh only supports 'gh api'")

method = "GET"
input_file = None
endpoint = None
i = 1
while i < len(args):
    a = args[i]
    if a == "--method":
        method = args[i + 1].upper()
        i += 2
    elif a == "--input":
        input_file = args[i + 1]
        i += 2
    elif a in ("-H", "--header"):
        i += 2
    elif not a.startswith("-"):
        endpoint = a
        i += 1
    else:
        i += 1

with log_file.open("a", encoding="utf-8") as fh:
    fh.write(f"{method} {endpoint}\n")

rulesets = json.loads(rulesets_file.read_text()) if rulesets_file.exists() else {}

if endpoint.endswith("/rulesets") and method == "GET":
    summary = [
        {"id": int(rid), "name": r["name"], "target": r["target"], "enforcement": r["enforcement"]}
        for rid, r in rulesets.items()
    ]
    print(json.dumps(summary))
    sys.exit(0)

if endpoint.endswith("/rulesets") and method == "POST":
    payload = json.loads(Path(input_file).read_text())
    new_id = max((int(k) for k in rulesets), default=100) + 1
    payload["id"] = new_id
    rulesets[str(new_id)] = payload
    rulesets_file.write_text(json.dumps(rulesets))
    print(json.dumps(payload))
    sys.exit(0)

if "/rulesets/" in endpoint:
    rid = endpoint.rsplit("/", 1)[-1]
    if method == "GET":
        if rid not in rulesets:
            print("gh: Not Found (HTTP 404)", file=sys.stderr)
            sys.exit(1)
        print(json.dumps(rulesets[rid]))
        sys.exit(0)
    if method == "PUT":
        payload = json.loads(Path(input_file).read_text())
        payload["id"] = int(rid)
        rulesets[rid] = payload
        rulesets_file.write_text(json.dumps(rulesets))
        print(json.dumps(payload))
        sys.exit(0)

if endpoint.endswith("/branches/main/protection"):
    if method == "GET":
        if classic_file.exists():
            print(classic_file.read_text())
            sys.exit(0)
        print("gh: Branch not protected (HTTP 404)", file=sys.stderr)
        sys.exit(1)
    if method == "DELETE":
        if classic_file.exists():
            classic_file.unlink()
            sys.exit(0)
        print("gh: Branch not protected (HTTP 404)", file=sys.stderr)
        sys.exit(1)

print(f"mock gh unhandled: {method} {endpoint}", file=sys.stderr)
sys.exit(1)
MOCK
chmod +x "$MOCK_BIN/gh"

export PATH="$MOCK_BIN:$PATH"
export MOCK_GH_STATE="$STATE_DIR"

# 5a. Live audit fails when ruleset is missing
if "$SCRIPT" audit --repo joshlacal/catmos >/dev/null 2>&1; then
  fail "audit should fail when no live ruleset exists"
fi

# 5b. Dry-run apply prints POST without creating state
dry_out="$("$SCRIPT" apply --dry-run --repo joshlacal/catmos)"
grep -q '\[dry-run\] gh api --method POST repos/joshlacal/catmos/rulesets' <<<"$dry_out" || \
  fail "apply --dry-run should preview POST"
[[ ! -f "$STATE_DIR/rulesets.json" ]] || fail "apply --dry-run must not write state"

# 5c. Apply creates ruleset and removes classic branch protection if present
echo '{"enabled":true}' >"$STATE_DIR/classic.json"
"$SCRIPT" apply --repo joshlacal/catmos >/dev/null || fail "initial apply should succeed"
[[ ! -f "$STATE_DIR/classic.json" ]] || fail "apply should remove classic branch protection"

# 5d. Audit passes with exit 0 on converged state
"$SCRIPT" audit --repo joshlacal/catmos >/dev/null || fail "audit should pass after apply"

# 5e. Re-running apply is idempotent (uses PUT, not POST)
: >"$STATE_DIR/calls.log"
"$SCRIPT" apply --repo joshlacal/catmos >/dev/null || fail "second apply should succeed"
grep -q '^PUT repos/joshlacal/catmos/rulesets/101$' "$STATE_DIR/calls.log" || \
  fail "second apply should update existing ruleset via PUT"

# 5f. Audit detects classic branch protection drift
echo '{"enabled":true}' >"$STATE_DIR/classic.json"
if "$SCRIPT" audit --repo joshlacal/catmos >/dev/null 2>&1; then
  fail "audit should fail when classic branch protection is present"
fi
rm -f "$STATE_DIR/classic.json"

# 5g. Audit detects bypass_actors drift
python3 - "$STATE_DIR/rulesets.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
data["101"]["bypass_actors"] = [{"actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "always"}]
json.dump(data, open(sys.argv[1], "w"))
PY
if "$SCRIPT" audit --repo joshlacal/catmos >/dev/null 2>&1; then
  fail "audit should fail when live bypass_actors drifts from template"
fi

echo "PASS: all catmos github-ruleset tests passed."
