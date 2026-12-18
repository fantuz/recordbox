# Recordbox instructions for coding agents

Before editing, read [the engineering agreement](docs/development-practices.md),
[CONTRIBUTING.md](CONTRIBUTING.md) and the specific guide for the code being
changed. Check for local instructions in the affected directory.

- Read [real-time engineering](docs/ENGINEERING.md) before changing audio, UI,
  storage or controls. Keep the callback free of heap traffic. Preserve original
  media, locked grids and the pinned Prolink companion.
- Measure the affected path independently. Check accuracy and fallback as well as
  speed for GPU stems. Report controller input, feedback, LINK, mixer routing and
  display evidence separately.

## Working branch and verification

- Preserve user edits and data. Branch from the current `main` for new work. Reuse
  the requested PR and keep unrelated changes out.
- Once focused checks pass, checkpoint authorized repository work in a draft PR.
  Report branch, PR, head SHA and checks. Keep local-only or review-only work
  within the requested scope.
- Prove the failure case and recovery. Run focused tests and lint locally, follow
  CI for the current revision and distinguish blocked, skipped and verified
  results.
- Update documentation with behavior changes. Merge, publish, tag, bump versions,
  close issues or change repository settings only when authorized by the current
  request.
