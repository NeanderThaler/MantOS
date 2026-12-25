# MantOS agent session guide

@.github/copilot-instructions.md

## Roles

- [Coordinator](.github/agents/mantos-coordinator.agent.md): plan and integrate larger work; read for coordination, review and delivery.
- [Worker](.github/agents/mantos-worker.agent.md): implement one bounded part; read for worker tasks.

## Skills

- [GitHub](.github/skills/github/SKILL.md): read before managing issues, comments and pull requests.
- [MantOS checks](.github/skills/mantos-checks/SKILL.md): read before building, testing or merging.
- [Raspberry Pi](.github/skills/raspberry-pi/SKILL.md): read before working on the physical board.

## Coordination

Read the [coordination board](https://github.com/NeanderThaler/MantOS/issues/143) before starting. Claim an issue with a comment naming the session, local or remote work, branch and code parts. Work in an own worktree and branch from `master`; open a draft pull request with the first push.

A worker which a coordinator started does none of this: its own rules apply, and its coordinator claims, commits and opens the pull request.
