# GitHub Repository Ruleset for `main`

`.github/rulesets/main.json` is the checked-in source of truth for branch protection on `refs/heads/main` in `joshlacal/catmos`.

## Enforced Policy

- **Target:** `refs/heads/main` (`enforcement: "active"`).
- **Pull requests required before merge** (`required_approving_review_count: 0` so a solo maintainer can merge passing pull requests without deadlock).
- **Force-pushes and branch deletion blocked** (`non_fast_forward`, `deletion`).
- **Required GitHub Actions status checks** (pinned to `integration_id: 15368` so third-party apps cannot spoof check names):
  - `Desktop backend tests, with sign-in against the Swift OAuth and CAB servers` (`.github/workflows/desktop-auth.yml`, pinned `rust` matrix leg)
  - `SvelteKit check and Node tests` (`.github/workflows/frontend-ci.yml`, job `check-and-test`)
  - `Production frontend bundle` (`.github/workflows/frontend-ci.yml`, job `build`)
- **Single governing policy:** Applying this ruleset removes the superseded classic branch protection rule on `main` (which previously omitted `Frontend CI` and allowed admin bypass) after the ruleset is active.

## Usage

Applying or auditing live rulesets requires repository admin credentials authenticated in `gh` (`gh auth status`). Read-only tokens receive HTTP 403 on ruleset and branch protection endpoints.

```bash
# Offline check: validate JSON schema and verify required checks match .github/workflows/*.yml
./scripts/github-ruleset.sh audit-local

# Live drift check against GitHub (exits 0 on zero drift and no classic branch protection)
./scripts/github-ruleset.sh audit

# Preview mutations without modifying GitHub
./scripts/github-ruleset.sh apply --dry-run

# Idempotently create or update the live ruleset, remove classic branch protection, and verify
./scripts/github-ruleset.sh apply
```

When renaming or adding a required job in `.github/workflows/*.yml`, update `.github/rulesets/main.json` in the same pull request, run `./scripts/github-ruleset.sh audit-local`, and run `./scripts/github-ruleset.sh apply` after merge.

## Emergency Break-Glass Policy

`bypass_actors` is intentionally empty (`[]`) by default so repository admins obey the same required status checks as all other contributors.

If an emergency fix must land while GitHub Actions is unavailable:
1. A repository admin temporarily adds an explicit bypass actor (e.g., Repository admin role, `actor_type: "RepositoryRole"`, `actor_id: 5`, `bypass_mode: "pull_request"`) in GitHub Settings > Rules > Rulesets, recording the incident reason in the pull request description.
2. Once the emergency merge completes, immediately run `./scripts/github-ruleset.sh apply` to restore `bypass_actors: []` and verify `./scripts/github-ruleset.sh audit` exits `0`.
