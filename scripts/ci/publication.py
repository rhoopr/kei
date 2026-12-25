'''Validate a guarded publication resume against the original release run.'''

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from collections.abc import Callable
from typing import Any

REPOSITORY = 'rhoopr/kei'
RELEASE_WORKFLOW = '.github/workflows/release.yml'
VALIDATE_JOB = 'validate'
QUALIFICATION_JOB = 'qualification / Heavy qualification result'
RELEASE_JOB = 'release'
NUMBER = '(?:0|[1-9][0-9]*)'
RUN_RE = re.compile('[1-9][0-9]*')
TAG_RE = re.compile(rf'v{NUMBER}\.{NUMBER}\.{NUMBER}')
SHA_RE = re.compile('[0-9a-f]{40}')

Api = Callable[[str], Any]


def require_inputs(repo: str, run_id: str, tag: str) -> None:
    if repo != REPOSITORY:
        raise ValueError('repository must be rhoopr/kei')
    if not RUN_RE.fullmatch(run_id):
        raise ValueError('run must be a positive decimal')
    if not TAG_RE.fullmatch(tag):
        raise ValueError('tag must be vX.Y.Z')


def require_release(api: Api, repo: str, tag: str) -> None:
    release = api('repos/' + repo + '/releases/tags/' + tag)
    if release['tag_name'] != tag or release['draft'] is not False:
        raise ValueError('matching non-draft release is required')


def resolve_tag(api: Api, repo: str, tag: str) -> str:
    target = api('repos/' + repo + '/git/ref/tags/' + tag)['object']
    while target['type'] == 'tag':
        target = api('repos/' + repo + '/git/tags/' + target['sha'])['object']
    if target['type'] != 'commit' or not SHA_RE.fullmatch(target['sha']):
        raise ValueError('tag target is not a commit')
    return target['sha']


def _fetch_jobs(api: Api, repo: str, run_id: str) -> list[dict[str, Any]]:
    collected: list[dict[str, Any]] = []
    page = 1
    while True:
        payload = api('repos/' + repo + '/actions/runs/' + run_id + '/jobs?per_page=100&page=' + str(page))
        collected.extend(payload['jobs'])
        if len(collected) == payload['total_count']:
            return collected
        if not payload['jobs']:
            raise ValueError('job pagination mismatch')
        page += 1


def require_jobs(jobs: list[dict[str, Any]]) -> None:
    for name in (VALIDATE_JOB, QUALIFICATION_JOB, RELEASE_JOB):
        matches = [job for job in jobs if job.get('name') == name]
        if len(matches) != 1:
            raise ValueError('missing or ambiguous required job: ' + name)
        job = matches[0]
        if job.get('status') != 'completed' or job.get('conclusion') != 'success':
            raise ValueError('required job did not succeed: ' + name)


def validate(repo: str, run_id: str, tag: str, api: Api) -> dict[str, str]:
    require_inputs(repo, run_id, tag)

    require_release(api, repo, tag)
    if api('repos/' + repo + '/releases/latest')['tag_name'] != tag:
        raise ValueError('resume must target the latest stable release')
    sha = resolve_tag(api, repo, tag)

    run = api('repos/' + repo + '/actions/runs/' + run_id)
    if run.get('status') != 'completed':
        raise ValueError('original run must be completed')
    if run.get('conclusion') not in ('success', 'failure'):
        raise ValueError('original run did not finish with a usable conclusion')
    if run.get('event') != 'push':
        raise ValueError('original run must be a push')
    if run.get('path') != RELEASE_WORKFLOW:
        raise ValueError('original run must use the release workflow')
    if run.get('head_branch') != tag:
        raise ValueError('original run tag does not match')
    if run.get('head_sha') != sha:
        raise ValueError('original run commit does not match tag')
    if run['repository']['full_name'] != repo:
        raise ValueError('original run repository does not match')

    require_jobs(_fetch_jobs(api, repo, run_id))
    return {'sha': sha, 'tag': tag, 'version': tag[1:], 'run_id': run_id}


def write_output(result: dict[str, str]) -> None:
    with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as stream:
        for key, value in result.items():
            print(key + '=' + value, file=stream)


def gh_api(endpoint: str) -> Any:
    completed = subprocess.run(
        ['gh', 'api', endpoint],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(completed.stdout)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description='Validate a release publication resume')
    parser.add_argument('--repo', required=True)
    parser.add_argument('--run', required=True, dest='run_id')
    parser.add_argument('--tag', required=True)
    arguments = parser.parse_args(argv)
    try:
        result = validate(
            arguments.repo,
            arguments.run_id,
            arguments.tag,
            gh_api,
        )
        write_output(result)
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
