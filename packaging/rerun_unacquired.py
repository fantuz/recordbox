"""Rerun a workflow run's failed jobs when hosted runner capacity alone stopped them (#308).

A hosted macOS job that gets no runner ends as cancelled, never ran on a runner, and carries the
annotation "The job was not acquired by Runner of type hosted even after multiple attempts". The
run then fails, through its gate job where it has one (rekordbox-db-helper has none, #325). When
every failed job is such a job or a gate, this asks GitHub to rerun the failed jobs, up to CAP
attempts. Any other failure is left for a person.

A run whose head has moved on is never rerun (#315): rerun-failed-jobs does not rerun the version
job, so build.yml's stale-rerun guard would not fire, and an obsolete commit would compete for
macOS runners (and, on main, ask for signing approval). A pull request run must still match the
pull request's head; any other run must still be the newest run of its workflow for its branch
and event. For a workflow filtered by paths (rekordbox-db-helper), a later commit that does not
touch those paths starts no run, so the newest run still builds that workflow's current source.

Run by .github/workflows/rerun-unacquired.yml with the workflow's token:
    python3 -I packaging/rerun_unacquired.py --repository OWNER/REPO --run-id ID --attempt N
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

NOT_ACQUIRED = "was not acquired by Runner"
# Jobs that only summarize others, and fail when an unacquired job is missing.
GATES = frozenset({"Build and security checks", "Build and security checks (draft)"})
FAILED = frozenset({"failure", "cancelled", "timed_out", "startup_failure"})
# Each unacquired attempt waited about 15-18 minutes for a runner in December 2026, so the cap of 15
# covers about four hours.
CAP = 15


def unacquired(job: dict, annotations: list) -> bool:
    return (job.get("conclusion") == "cancelled" and not job.get("runner_id")
            and any(NOT_ACQUIRED in str(note.get("message", "")) for note in annotations))


def decide(jobs: list, annotations_of, attempt: int, cap: int = CAP) -> tuple[bool, str]:
    """Return whether to rerun the failed jobs, and why."""
    failed = [job for job in jobs if job.get("conclusion") in FAILED]
    waiting = [job["name"] for job in failed if job.get("name") not in GATES and unacquired(job, annotations_of(job["id"]))]
    other = [job["name"] for job in failed if job.get("name") not in GATES and job["name"] not in waiting]
    if other:
        return False, "These jobs failed for another reason and need a person: " + ", ".join(other)
    if not waiting:
        return False, "No job in this run was left without a runner."
    if attempt >= cap:
        return False, f"Attempt {attempt} reached the cap of {cap}; rerun by hand once runners are back: " + ", ".join(waiting)
    return True, f"Rerunning after attempt {attempt}; no hosted runner took: " + ", ".join(waiting)


def moved_on(get, repository: str, run: dict) -> str | None:
    """Why the run's head is no longer current, or None when rerunning it still builds the latest head."""
    head = run.get("head_sha")
    if not head:
        raise ValueError("the run has no head SHA")
    pull_requests = [pr.get("number") for pr in run.get("pull_requests") or [] if pr.get("number")]
    if run.get("event") == "pull_request" and pull_requests:
        for number in pull_requests:
            current = get(f"/repos/{repository}/pulls/{number}")["head"]["sha"]
            if current != head:
                return f"pull request #{number} is now at {current}, not {head}"
        return None
    query = urllib.parse.urlencode({"branch": run["head_branch"], "event": run["event"], "per_page": 1})
    latest = get(f"/repos/{repository}/actions/workflows/{run['workflow_id']}/runs?{query}").get("workflow_runs") or []
    if latest and latest[0].get("id") != run.get("id") and latest[0].get("head_sha") != head:
        return f"{run['head_branch']} has a newer {run['event']} run at {latest[0].get('head_sha')}, not {head}"
    return None


def jobs_of(get, repository: str, run_id: int, attempt: int) -> list:
    jobs, page = [], 1
    while True:
        response = get(f"/repos/{repository}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100&page={page}")
        batch = response.get("jobs") or []
        jobs += batch
        if not batch or len(jobs) >= int(response.get("total_count", 0)):
            return jobs
        page += 1


def github(token: str):
    """GET returning JSON, and POST with no body (rerun-failed-jobs answers 201 with nothing)."""
    def request(method: str, path: str):
        headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28",
                   "User-Agent": "recordbox-rerun-unacquired", "Authorization": f"Bearer {token}"}
        with urllib.request.urlopen(urllib.request.Request("https://api.github.com" + path, headers=headers,
                                                           method=method), timeout=60) as response:
            body = response.read()
        return json.loads(body) if body else None
    return (lambda path: request("GET", path)), (lambda path: request("POST", path))


def positive(text: str) -> int:
    if not re.fullmatch(r"[1-9][0-9]*", text):
        raise argparse.ArgumentTypeError("needs a positive whole number")
    return int(text)


def repository_name(text: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", text):
        raise argparse.ArgumentTypeError("needs OWNER/REPO")
    return text


def main(argv: list[str] | None = None, *, get=None, post=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--repository", type=repository_name, required=True)
    parser.add_argument("--run-id", type=positive, required=True)
    parser.add_argument("--attempt", type=positive, required=True)
    args = parser.parse_args(argv)
    if get is None or post is None:
        get, post = github(os.environ["GH_TOKEN"])
    try:
        jobs = jobs_of(get, args.repository, args.run_id, args.attempt)
        annotations = lambda job_id: get(f"/repos/{args.repository}/check-runs/{job_id}/annotations?per_page=50")  # noqa: E731
        wanted, reason = decide(jobs, annotations, args.attempt)
        if wanted:
            stale = moved_on(get, args.repository, get(f"/repos/{args.repository}/actions/runs/{args.run_id}"))
            if stale:
                wanted, reason = False, f"Not rerunning: {stale}. Its newer run builds the current head."
        print(reason)
        if wanted:
            post(f"/repos/{args.repository}/actions/runs/{args.run_id}/rerun-failed-jobs")
    except (urllib.error.URLError, OSError, ValueError, KeyError) as error:
        print(f"::error::Could not check or rerun run {args.run_id}: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
