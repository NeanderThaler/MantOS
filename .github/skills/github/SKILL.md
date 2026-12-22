---
name: github
description: Create, read and update issues and pull requests of the MantOS repository on GitHub with the token from .env. Use when asked to track a larger task, open or update an issue, open or update a pull request, or comment on one.
---

# GitHub

Use the [PowerShell helper](./github.ps1) for issues and pull requests of `NeanderThaler/MantOS`. It reads `GITHUB_MANTOS_PAT` from the `.env` file in the main folder of the repository, also when it runs in another worktree. The token expires on 2027-03-22.

## Rules

- **The repository is public, and so is every issue, pull request and comment.** Leave out passwords, personal details and private paths. The helper refuses text with a value from `.env`, but it cannot recognize everything.
- Never print, log, commit or paste the token. Do not read it yourself; call the helper.
- Open issues for larger tasks, not for every small fix. Search the open ones first.
- Large goals are epics: issues with the label `epic` whose parts are sub-issues. Put new larger tasks into a fitting epic, and mark an issue that must wait for another one as blocked.
- Open a pull request only for a branch that is pushed and tested, and say what was tested and what was not.
- Merging, deleting branches, and closing issues or pull requests of other people is up to the user, unless they ask for it.
- Link related work: `Part of #12` in a pull request, or `Closes #12` if merging it finishes the task.

## Use

Write longer text to a UTF-8 file, and delete it afterwards. This avoids all quoting problems of Windows PowerShell.

```powershell
$github = '.\.github\skills\github\github.ps1'
& $github ListIssues
& $github GetIssue -Number 12
& $github CreateIssue -Title 'Share one FAT32 driver' -BodyFile $file -Labels enhancement
& $github Comment -Number 12 -BodyFile $file
& $github UpdateIssue -Number 12 -State closed

& $github CreateIssue -Title 'Networking' -BodyFile $file -Labels epic
& $github AddSubIssue -Number 9 -Other 3   # 3 becomes part of 9
& $github BlockedBy -Number 5 -Other 4     # 5 waits for 4

& $github ListPulls -State all
& $github CreatePull -Title 'Run any number of programs' -Head feature/name -Base master -BodyFile $file -Draft
& $github GetPull -Number 13
& $github UpdatePull -Number 13 -BodyFile $file
```

`UpdateIssue` and `UpdatePull` replace the whole text. `GetPull` also shows whether the branch can be merged without conflicts; right after a change GitHub may not know yet.

If GitHub answers `401`, the token is wrong or has expired. With `403` it lacks a permission: it needs read and write access to **Issues** and **Pull requests** of this repository. Ask the user to change it on GitHub.