# AgentFlagship · v2.0.0 desktop

> **This is the maintained fork of AgentFlagship: `Andy-vortex/AgentFlagship`, maintained by `@Andy-vortex`.** Upstream `19871017/AgentFlagship` stopped at v2.0.0 and is no longer maintained in public; this fork continues from it with security fixes and rework. Report fork problems here, not upstream (see [MAINTAINERS](./MAINTAINERS.md)).
>
> The download links, CI badge and v2.0.0 installers below belong to upstream and **do not contain this fork's fixes**. This fork has published no installers so far; build from source as described under “Run from source”. The fork's changes are listed in the [changelog](./CHANGELOG.md) under 未发布（fork）. The screenshots and videos also date from upstream v2.0.0 and differ in places from the current interface.

**Resume work without starting over.** Track the commit a worker delivered, inspect the checks that ran and decide whether to merge. Switch projects without stopping the work in progress.

[Download AgentFlagship-2.0.0-arm64.dmg](https://github.com/19871017/AgentFlagship/releases/download/v2.0.0/AgentFlagship-2.0.0-arm64.dmg) · [SHA256SUMS](https://github.com/19871017/AgentFlagship/releases/download/v2.0.0/SHA256SUMS) · [Release notes](./docs/releases/v2.0.0.md) · [简体中文](./README.md) · [MIT](./LICENSE)

[![CI](https://github.com/19871017/AgentFlagship/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/19871017/AgentFlagship/actions/workflows/ci.yml)　macOS on Apple Silicon only. Ad hoc signed, not Developer ID signed or notarized.

**Upstream’s statement: v2.0.0 is the final open-source release.** The upstream repository keeps the source, installers and release history; upstream’s future work is for its author’s local use only, with no further public releases or fixes from upstream. The existing MIT license remains in effect. This fork’s maintenance is described above.

### v2.0.0: from a desk to a decision

Click a supervisor to review a pending plan, a failed worker to inspect its terminal, or a blocked batch to read the receipt. Opening a receipt rechecks the target branch. If it moved while the office was open, the old verdict no longer applies. The action bar works even for off-screen desks. Navigation never approves, grants access or merges. Disconnected desks are read-only snapshots.

![A generated project waiting for permission to check a returned change](./docs/media/desk-v2.png)

**Release path:** 1.6.6 recovery evidence → 1.7 project tabs → 1.8 team templates → 1.9 project permissions → 2.0 actionable 3D desks and the end of public releases. [Offline self-test: scope and limits](./docs/selftest/v2.0.0.md#english) · [Results](./docs/selftest/v2.0.0.json)

**Check the files before accepting the handoff.** The kernel reads changes in the isolated worktree and checks the Git snapshot. Missing files and attributable errors return to the responsible worker with diagnostics. New tasks allow up to six attempts including the first. Missing dependencies, unapproved checks and ambiguous failures do not trigger blind rewrites. A crashed process still needs a confirmed handoff.

[Skill / MCP](./docs/plugins.md#english) · Existing files do not grant access. Enable only the required capabilities per project, then inspect the receipts.

[Team templates](./docs/teams.md#english) · Reuse assignments and acceptance requirements, not permissions. Check the current project’s role history before dispatch.

[Workspace tabs, data and rollback](./docs/workbench.md#english) · Saved drafts and uploads follow their session. Hiding a tab never cancels a job; restart does not silently re-dispatch it.

[Scheduled tasks](./docs/schedules.md#english) · New in this fork; build from source. Posts a sentence you wrote to the supervisor at set times. Work that needs a worker stops as a plan until you approve it. Each run uses a model and may cost money.

[Local folders and the small world (changelog, in Chinese)](./CHANGELOG.md#小世界组织架构本地文件夹) · New in this fork; build from source. A plain folder that is not a Git repository can be worked on too: workers change only a copy the app keeps, and results go into your folder after the checks pass and you agree. A write-back can be undone. In the small world, workers earn coins when their work is merged, and you can buy clothes and furniture for the 3D office; it does not affect dispatch or acceptance. Size limits, write-back limits and the disks not yet tested on real hardware are in the changelog.

![The plan proposes Codex for the API and withholds a documentation recommendation due to limited data](./docs/media/workstation.png)

[Recovery and offline self-test report (Chinese)](./docs/selftest/v1.6.6.md) · 30 drills, 15 contract controls, 5 host regressions and 3 stress scenarios. Local model doubles, not user success rates.

## One seat, 32 concurrent requests

One success is correct if there is one seat left. But did the other 31 requests receive a sold-out response? Will retrying the winning request charge the inventory twice? A worker saying “done” does not answer either question.

1. **Before dispatch:** inspect dependencies, file ownership and the first dispatch budget. Project history can suggest a worker for a role. Small samples produce no recommendation. Selection alone does not start the job.
2. **After a handoff:** if the docs worker exits, inspect the verified API commit and remaining attempts. Reassign the docs and confirm continuation separately. The failed draft is not silently included.
3. **Before merging:** filter the acceptance matrix for missing evidence. A diff is not a test. Returned work, verified work and a merge into the target branch are separate states.

![30 seconds of synthetic scenarios: budget, assignment, interruption, reassignment and missing evidence](./docs/media/dispatch.gif)

These are edited captures of separate fixtures running in the application, not a continuous live model session, user feedback or a benchmark. The temporary workspace label has been masked. The interface is in Chinese.

### Try the rule without a model

From the repository root run `node --test examples/last-seat/seat.test.mjs`. The [last-seat sample](./examples/last-seat/README.md) uses in-memory state in a single process, not a distributed database. To try the desktop workflow, copy the sample into a new Git repository, make an initial commit, open that workspace, and request a **plan only** for the API and docs. Review the proposed tests before approving anything.

The default concurrency is three workers (configurable from one to six), with up to twelve tasks per stage. Concurrent jobs require independent write scopes and available, compatible workers. Local CLIs such as Claude Code, Codex CLI and Gemini CLI need their own setup. Detection is not proof of authentication or role support.

## Install or upgrade

Download both files above to the same folder. Run `shasum -a 256 -c SHA256SUMS`. Stop unless it reports `AgentFlagship-2.0.0-arm64.dmg: OK`. Quit the previous app and back up `~/.agenthub/` before replacing the app in Applications. Restore a matching backup for a downgrade.

This personal build is not notarized. Ad hoc signing and hashes do not prove publisher identity. Only if you trust the source and have verified the download, and the sole remaining issue is a quarantine warning, remove the attribute on this app alone:

```sh
xattr -dr com.apple.quarantine /Applications/AgentFlagship.app
```

## Run from source

Use Node.js 24.18.0, pnpm 12.16.1, Rust (pinned in `rust-toolchain.toml`), Git and a supported CLI or configured API provider. Run these commands at the repository root:

```sh
pnpm install --frozen-lockfile
pnpm lint
pnpm typecheck
pnpm test
pnpm build
pnpm dev:desktop
```

For browser development, run `pnpm dev` **instead**. Open http://127.0.0.1:5173 and follow the local pairing prompt. Do not share the temporary pairing material. On Apple Silicon use `pnpm package:mac` and `pnpm verify:mac` for a local image and an isolated upgrade rehearsal.

## Trust and project policy

Worktrees separate checkouts, not OS permissions. Only approve scripts in trusted repositories. A project's check commands run only after you approve their exact text, again whenever it changes. For several commands the button says 批准全部 N 条 (allow all N), and beside it how many you have not seen; if there are any, the first press only says so and a second one allows them. Pressing 允许执行 (allow) counts only when the command can be seen, the window and the button have been still for half a second, and you moved the pointer or the Tab focus there yourself; an overlay that lets the mouse through is not noticed. Other AI tools' local config is read only after per-source consent in Settings. The selected provider may receive prompts, source or diffs and may charge for calls. Local history and settings are stored in `~/.agenthub/`. Do not publish the database, unredacted logs or private code.

Every published tag must have a Release; both README headings and installer links must match the downloadable build. Historical source archives are not desktop installers. See the [release checklist](./docs/RELEASING.md), [operations manual (Chinese)](./docs/OPERATIONS.md), [threat model](./docs/THREAT-MODEL.md#english), [interface guide](./docs/INTERFACE.md#english), [architecture](./docs/ARCHITECTURE.md), [maintainers](./MAINTAINERS.md), [contribution guide](./CONTRIBUTING.md) and [security policy](./SECURITY.md).

Project code is [MIT licensed](./LICENSE), Copyright (c) 2026 19871017. Third-party CLI names, icons, logos and trademarks belong to their respective owners. MIT does not grant trademark rights or imply endorsement. Third-party code and assets retain their licenses: three.js and React Three Fiber, used by the 3D office, are ordinary npm dependencies with their own licence files; the characters, accessories and furniture models in `packages/ui/public/models/` are Kenney CC0 assets, each listed in the [Kenney CC0 note](./packages/ui/public/models/LICENSE-CC0.txt). See the [third-party notices](./THIRD-PARTY-NOTICES.md) for the full list and open items.
