# Post-transaction actions: restart services, abort, rollback

**Status:** Waves 0 and 1 implemented on `feat/post-transaction-restart-services` (not yet merged); waves 2 and 3 not started
**Origin:** VM test report finding A.16 (`/mnt/SSD_NVME_4TB/Development/Reviews/pacsea-test-vm/REPORT.md`, ledger row A.16)
**Inspected baseline:** `main` @ `f4704a72`, plus the unmerged branch `fix/vm-test-report-findings` (see [Prerequisite](#prerequisite))
**How this plan was made:** council of three independent drafts (GPT Astra 6 / Codex, Claude Opus 5.5 / Claude, Kimi Latest / Pi-OpenRouter), merged by the orchestrator. Drafts are kept in the T3 child threads; disagreements and how they were settled are in [Council record](#council-record).

## Problem

Three advertised actions do nothing:

| Key | Where | Today |
|---|---|---|
| `s` restart services | post-transaction summary | toast "Restart services (placeholder)" (`src/events/modals/common.rs:456-462`) |
| `r` rollback | post-transaction summary | toast "Rollback (placeholder)" (`common.rs:451-454`), also offered after a *failed* transaction |
| `x` abort | `PreflightExec` progress modal | toast "Abort requested (placeholder)" (`common.rs:411-416`) |

`src/ui/modals/post_summary.rs` and the `app.modals.post_summary` footer string advertise `r` and `s`. An advertised undo that silently does nothing is the worst outcome: users assume they can undo.

Related dead code found by the council (all three drafts independently):

- The preflight **Services** tab lets the user mark each affected unit Restart/Defer (`src/events/preflight/keys/action_keys.rs:391,438`; saved into `app.pending_service_plan`, `src/events/install/preflight.rs:151-170`). Nothing ever executes those decisions.
- `PostSummaryData.services_pending` is built from `pacman -Fl` (sync *files* database; `src/logic/summary.rs:42-66`). It is empty when the files DB was never synced, empty for AUR packages, lists units of *removed* packages, includes inactive units and template files, and is empty after a system update (the update path passes no items, `src/events/modals/handlers.rs:1743`).
- The `ExecStart` parser used by preflight's binary heuristic (`parse_execstart_paths`, `src/logic/services/systemd.rs:111`) takes the first token after `ExecStart=`, but `systemctl show` prints `ExecStart={ path=/usr/bin/x ; argv[]=… }`, so it extracts `{`. The binary lookup for official packages (`src/logic/services/binaries.rs:29`) also uses `pacman -Fl`. Wave 1 fixes both because it reuses them.
- `abortable: true` is set in exactly one place (AUR-continue path, `src/events/modals/handlers.rs:417`); every other `PreflightExec` construction hard-codes `false`. The only `x: abort` footer text is in `format_log_footer`, which is `#[allow(dead_code)]` (`src/ui/modals/preflight_exec.rs:111-118`).
- `snapshot_label` is always `None` (`summary.rs:132`). Not touched by this plan (adjacent "Create snapshot (placeholder)" is out of scope).
- Pre-existing CLAUDE.md violations next to the code this plan touches: unquoted `names.join(" ")` in the downgrade builders (`src/install/executor.rs:289`, `src/events/mod.rs:85-99`) and `.expect("Failed to clone reader")` in the PTY executor (`src/app/runtime/workers/executor.rs:705`). New code must not copy the downgrade pattern; the `expect` is fixed in wave 2 because that function changes there.

## Outcome

- Wave 0 (with the prerequisite): no key is advertised that does not work.
- Wave 1: `s` restarts the services a transaction actually touched, after the user picks them, with a guard for units that can end the session.
- Wave 2: `x` interrupts a running operation **only in a step that cannot change packages** (downloads, database sync), skips any remaining step, and says clearly when it cannot interrupt.
- Wave 3: `r` restores the exact previous package versions of the last Pacsea transaction from the local package cache, all-or-nothing, after a preview.

Each wave is one PR, merged before the next starts.

## Prerequisite

`fix/vm-test-report-findings` (39 commits ahead of `main`, no PR yet at planning time) already changes the code this plan builds on:

- `23ca7ba3` (A.17): `app.executor_running`; the exec footer follows the executor state instead of `!abortable` (this removes the "abortable=false means finished" bug that would otherwise block wave 2); Esc hides the running modal without stopping pacman and the top bar shows "Operation running"; a second operation is refused at the db-lock guardrail and at executor dispatch (serializes executor runs).
- `f40a6a4b` (A.7): quitting while the executor runs needs a second press.
- The branch writes the password as the first PTY line through `write_password_line`, which calls `master.take_writer()` (branch `src/app/runtime/workers/executor.rs:709-720, 849-859`), and commands read it from `$__pacsea_pw` (`with_password_prelude`, `build_password_pipe`, branch `src/logic/privilege.rs:672-713`). The password is never in the command string. It turns ECHO off but leaves ISIG on.
- The branch has one dispatch point that takes `pending_executor_request` and sets `executor_running = true` (branch `src/app/runtime/tick_handler.rs:1129-1141`); `main` has 16 places that set the request.

**Rule:** start wave 0 only after that branch is merged into `main`, and branch from the resulting `main`. If it is still unmerged, branch from it and rebase when it lands. Re-locate every line number in this plan on that base.

## Wave 0: stop advertising placeholders (small, can ride with wave 1)

- `handle_post_summary` `r`: no-op (no toast). `s`: becomes wave 1's action; if wave 1 is not ready, no-op.
- `handle_preflight_exec` `x`: no-op until wave 2.
- Footer: build it from parts (`app.modals.post_summary.footer_close`, `footer_restart`, later `footer_rollback`) and show a part only when its action is available. Rebuild the hu-HU footer from parts too (it is already translated today).
- Delete locale keys `app.toasts.rollback`, `app.toasts.restart_services`, `app.toasts.abort_requested` from en-US, de-DE, hu-HU.
- Test first (bug-fix rule): a render test that fails while the footer advertises `r` with no rollback available; a handler test that `r` produces no toast and no executor request.

## Shared foundation (wave 1): the pacman.log transaction window

All three actions need to know **what the run actually changed**. Requested items are not enough: they miss dependencies, AUR helper transactions and full updates.

libalpm writes a locale-independent action log (`[ALPM] transaction started`, `installed X (v)`, `removed X (v)`, `upgraded X (a -> b)`, `downgraded X (a -> b)`, `reinstalled X (v)`, `transaction completed|failed`). The file is world-readable. Pacsea records where the log ended when its run started and parses the slice when the run finishes. This covers paru/yay (`sudo pacman -U` inside the helper) and `-Syu`.

- New `src/logic/transaction_log.rs` (pure, no I/O in the parsers):
  - `TransactionWindow { log_path, inode, start_offset }`, captured in the single dispatch function (see [Prerequisite](#prerequisite)) next to `executor_running = true` (one `stat`).
  - `parse_alpm_events(&str) -> ParsedEvents { events, invocations, rejected_lines }` and `net_changes(&[AlpmEvent]) -> Vec<PackageChange { name, before: Option<Version>, after: Option<Version> }>`. `before` from the first event per package, `after` from the last, so several transactions in one run collapse.
  - `read_delta(window, end_offset) -> Result<TransactionDelta, DeltaUnavailable>`; fails closed when the inode changed, the file shrank (rotation), or it cannot be read.
- Line classes. A real transaction also logs hook lines (`[ALPM] running 'x.hook'...`), warnings (`[ALPM] warning: … installed as .pacnew`), `[ALPM-SCRIPTLET]` output and `[PACMAN]` lines.
  - **Action lines** (recognized): `[ALPM]` `installed`, `removed`, `upgraded`, `downgraded`, `reinstalled`, `transaction started|completed|failed`. Name must match `^[a-z\d@._+-]+$`, version `^[A-Za-z0-9._+:~-]+$` (epochs like `1:2.3-1` occur); a recognized action line that fails validation is counted in `rejected_lines` and not trusted.
  - **Invocation lines**: `[PACMAN] Running '<argv>'`, kept in order as `invocations` (used for rollback ownership).
  - Everything else (hooks, warnings, scriptlet output, unrecognized lines) is ignored and never counted.
- Log path from `pacman-conf LogFile`, fallback `/var/log/pacman.log`.
- Which runs open a window: only Install, Remove, Update and Downgrade dispatches. RestartServices, Rollback, Scan and custom commands neither open a window nor replace `last_transaction` (a Rollback marks the record consumed). Otherwise pressing `s` and then `r` would roll back nothing.
- Window lifetime: `app.active_transaction: Option<TransactionWindow>` stays open across the two legs of a system update (official leg, then the separately queued AUR leg; `src/events/modals/system_update.rs:241-251`, `maybe_queue_aur_after_system_update_success` in `src/app/runtime/tick_handler.rs:39-65`). It closes into `app.last_transaction: Option<TransactionRecord { id, window, end_offset, action, items, success, delta, invocations, service_decisions }>` (memory only) when the exec modal hands off to the summary (`pending_post_summary_items`), or on `Finished` with nothing queued.
  - The AUR follow-up request carries an explicit `continues_window: true` marker; only that marker suppresses recapture at dispatch. A fresh `ExecutorRequest::Update` always opens a new window (and closes any stale one first).
  - The window also closes as soon as the queue/confirm decision is made and no follow-up was actually queued: the AUR leg dropped because the official leg ran with `password: None` (passwordless sudo or interactive handoff, `system_update.rs:298-302,329-333`; `tick_handler.rs:49-51`), the user declining `ConfirmAurUpdate` (`handlers.rs:398-402`), or a cancel (wave 2).
  - Tests: no-password update with an AUR leg; declined `ConfirmAurUpdate`; a fresh update after an unclosed window does not merge into it.
- `service_decisions`: the preflight Restart/Defer choices confirmed for this run, snapshotted from `app.pending_service_plan` at dispatch. The existing resets when a new preflight opens stay as they are.
- The post-summary worker (`spawn_post_summary_worker`, `src/app/runtime/channels.rs:867`) receives the record; without a delta it falls back to `items` and marks coverage as partial.
- Attribution: the window can contain a transaction from another terminal that ran between two of Pacsea's pacman invocations or during an AUR build. Restart-services tolerates this (it only offers units). Rollback uses the ownership rule in wave 3.
- Tests: fixture with hook, warning, `[ALPM-SCRIPTLET]` and `[PACMAN]` lines inside a transaction (none counted as rejected); official leg then AUR leg produces one record containing both legs' changes; a dry-run RestartServices run leaves `last_transaction` unchanged.

## Wave 1: restart services (`s`)

### Detection

1. Candidate units, union of:
   - unit files owned by packages present after the run, from the **local** DB (`pacman -Qlq`, paths `/usr/lib/systemd/system/*.service`), replacing `pacman -Fl`;
   - active units whose `ExecStart` binary belongs to a changed package: reuse `fetch_active_service_binaries` (`src/logic/services/systemd.rs:69`) and `binaries.rs`, refactored so preflight and post-transaction call the same function (no copy). Two fixes come with the reuse: `parse_execstart_paths` must read the `path=` field of systemd's structured `{ path=… ; argv[]=… }` value (test with an upstream-shaped fixture), and the post-transaction path looks up binaries in the **local** package file lists (`pacman -Qlq`), not `pacman -Fl`.
2. Keep only running units (`fetch_active_units`, `systemd.rs:18`). Expand `foo@.service` to running `foo@*.service` instances. Drop units of packages removed in this run.
3. Classify with one read-only `systemctl show -p Id,Names,CanStart,CanStop,RefuseManualStart,RefuseManualStop -- <units>` (systemd has no `CanRestart` property; found in the VM test). Pure classifier `classify(show_output) -> Normal | Critical(reason) | Excluded(reason)`:
   - **Excluded** (never offered): `CanStart=no`, `CanStop=no`, `RefuseManualStart=yes`, `RefuseManualStop=yes`, `user@*.service`, `systemd-journald`, `systemd-udevd`.
   - **Critical** (shown, never preselected, need a second confirmation): `Names` containing `display-manager.service` or gdm/sddm/lightdm/lxdm/ly/greetd; `sshd.service`/`sshd@*`; `dbus.service`/`dbus-broker.service`; `systemd-logind`; NetworkManager, `systemd-networkd`, `systemd-resolved`, iwd, `wpa_supplicant*`, dhcpcd, connman; polkit; `getty@*`. Unknown or failed classification is treated as Critical. (No process-ancestry walk: Pacsea runs in a session or `user@` scope, never in those units' cgroups.)
4. Discovery is `Result<ServiceDiscovery { candidates, coverage }, DiscoveryError>`. "Discovery failed" must render as such, never as "no services".
5. Not in this plan: `/proc/*/maps` deleted-library scanning (needs root to see root daemons). `needrestart`/`checkservices` integration is deferred (see Decisions).

### Selection UI

- `s` opens `Modal::ServiceRestart { candidates, selected, cursor, confirm_critical, return_to }`. Keys: `j`/`k`/Up/Down, Space toggle, `a` toggle all Normal units, Enter confirm, Esc back to the saved PostSummary. Modal-local hard-coded keys like every other modal; no `keybinds.conf` change.
- Preselection: Normal units selected, unless the user chose Defer for that unit in the preflight Services tab (read from the record's `service_decisions` snapshot; `pending_service_plan` is written at `src/events/preflight/keys/command_keys.rs:544` and `src/events/preflight/modal.rs:77`, and its resets when a new preflight opens are kept). Critical units are never preselected and `a` never selects them.
- If any Critical unit is selected, Enter shows a second screen naming each one and the interruption ("may end your graphical session / SSH connection / network"), and needs a second Enter.
- Each row shows the unit and the package that caused it, so heuristic matches are explainable.
- `s` hint shown only when there is at least one candidate. No candidates: keep `app.toasts.no_services_to_restart`. Discovery failure: toast with the reason.

### Execution

- New `ExecutorRequest::RestartServices { units, password, dry_run }` and `PreflightAction::RestartServices`, run in `PreflightExec` (reuses streaming, password flow, later abort). On close, return to the saved PostSummary instead of recomputing it.
- Builder `build_service_restart_command_for_executor`: `<priv> systemctl --no-ask-password try-restart -- 'a.service' 'b.service'`.
  - `try-restart` never starts a unit that stopped meanwhile; `--no-ask-password` keeps polkit from hanging the PTY.
  - Each unit must match `^[A-Za-z0-9:_.\\@-]+\.service$`, then goes through `shell_single_quote`.
  - No extra `daemon-reload` (systemd's pacman hook does it).
- Revalidate the selection (`is-active`) right before sending; report per-unit failure from systemctl output. The package transaction's outcome stays as it was.

### Privilege, dry-run, missing tools

- Auth follows the Remove flow (`command_keys.rs:398-436`): faillock check, interactive handoff (`should_use_interactive_auth_handoff`; doas is coerced to interactive by `src/logic/password.rs:90`), passwordless sudo, or the password prompt. The password is a `SecureString` handed to `execute_command_pty` like Install and Remove (written as the first PTY line, read from `$__pacsea_pw`); it never appears in the command string; only `password_provided` is logged. New `PasswordPurpose::RestartServices`.
- Dry-run: detection still runs (read-only); command becomes `echo DRY RUN: '<priv> systemctl …'`.
- No `systemctl` or no `/run/systemd/system` (Artix, containers): `s` hidden; pressing it shows "systemd not detected: restart services manually".
- No privilege tool: the existing `active_tool()` error.

### Locales (en-US; de-DE real translation; hu-HU copies the English string)

`app.modals.service_restart.{title,hint,critical_tag,excluded_tag,confirm_critical,none_selected,discovery_failed}`, `app.modals.post_summary.footer_{close,restart}`, `app.toasts.systemd_missing`.

### Tests

- Unit: `parse_alpm_events`/`net_changes` fixtures (paru multi-transaction run, upgrade then downgrade of one package, install then remove, malformed lines); `read_delta` on temp files (rotation, truncation, offset past EOF); unit-name validator; classifier table (display-manager alias, `sshd@`, `CanStop=no`, unknown → Critical); `parse_execstart_paths` on structured output; an active custom unit whose binary belongs to a changed package; template expansion; builder (try-restart, `--no-ask-password`, quoting a hostile name is rejected, dry-run echo, empty list).
- Handlers (pattern of `src/events/modals/tests/preflight.rs`): Space/`a`/Enter; Critical needs two Enters; `a` never selects Critical; Esc restores PostSummary; nothing selected sends no request; preflight Defer is honored.
- Integration: PostSummary → ServiceRestart → password → PreflightExec with `dry_run=true`; assert the queued request is `RestartServices` and the command starts with `echo DRY RUN:`.
- No test calls real `systemctl` or `pacman`: parsers take strings, probes take an injected context like `GuardrailContext` (`src/logic/preflight/guardrails.rs:51-81`).
- VM (disposable Arch VM, never the host): restart after installing a package with a unit; critical-unit warning for sshd; Artix-like no-systemd path if available.

## Wave 2: abort (`x`)

### Safety model

A Ctrl-C that reaches pacman after its transaction has started stops it between packages and leaves a partial upgrade. Before that point pacman unlocks `db.lck` and exits. Reading pacman.log can show that a transaction **has** started, but cannot prove it **will not** start in the next millisecond, so the log is never used to authorize a signal (council round 2). Instead:

- **Interruptible steps** are separate processes that cannot commit packages: database sync and downloads (`pacman -Sy`, `pacman -Sw`, `pacman -Syuw`) and Pacsea's own read-only checks. Mirrorlist refresh writes `/etc/pacman.d/mirrorlist` and is treated as a commit step. Only while such a step runs may `x` send Ctrl-C.
- **Commit steps** (`pacman -S`, `-U`, `-R`, `-Su`, any AUR helper invocation, the downgrade tool, cache cleanup) are never interrupted. During them `x` requests **stop after this step**: no further step or leg starts.
- AUR helper runs (paru/yay) are one opaque commit step in this wave: a helper can install between builds, and "building" text proves nothing.

### Steps instead of one shell string

- `ExecutorRequest::{Install, Remove, Update, Downgrade}` carry `steps: Vec<ExecStep { command, interruptible: bool }>` built by the existing builders. The worker runs each step as its own PTY child, in order, stops at the first failure, and checks for a stop request before starting the next step.
- Official installs: `pacman -Sw --noconfirm -- <targets>` (interruptible), then the existing install command (commit). Official update: `pacman -Syuw --noconfirm` (interruptible), then `pacman -Su` (commit), then cache cleanup if selected (commit). Removals have no interruptible step; `x` there only prevents later steps.
- System update AUR leg: already a separate request queued after the official leg (`maybe_queue_aur_after_system_update_success`, `src/app/runtime/tick_handler.rs:39-65`). Both `Interrupt` and `StopAfterStep` clear `pending_aur_update_command`, and the event loop skips the `ConfirmAurUpdate` prompt when `Finished { aborted: true }` (today a failed official leg offers it, `event_loop.rs:3435-3437`, `handlers.rs:405-427`; running the helper on freshly synced but un-upgraded databases risks a partial upgrade). No change to the AUR builder.
- Each step gets the password the same way the single command does today (written as the first PTY line). The `SecureString` stays in the worker for the run and is dropped when the run ends.

### Executor and state

- `execute_command_pty` takes the PTY writer once with `MasterPty::take_writer()` (portable-pty allows one per PTY), before `pty.master` is moved, for every step with or without a password. It writes the password line with it, then keeps it to write `0x03`.
- `0x03` through the PTY makes the kernel send SIGINT to the PTY's foreground process group. That reaches root-owned pacman under sudo or doas without Pacsea calling `kill(2)` (which would fail with EPERM). Never launch a privileged `kill`, never escalate to SIGTERM/SIGKILL, never close the PTY to force an exit. ISIG stays on (see [Prerequisite](#prerequisite)).
- Per-run `run_id`; `ExecutorControl::{Interrupt, StopAfterStep} { run_id }` on a new control channel; stale ids are ignored. The worker sends Ctrl-C only if the **currently running** step is interruptible; otherwise it records stop-after-step and replies `AbortDeferred`.
- New outputs `StepStarted { index, interruptible }`, `AbortSent`, `AbortDeferred`; `Finished` gains `aborted: bool`.
- `abortable` in `PreflightExec` means "the running step is interruptible" and follows `StepStarted`. Repository-apply custom commands stay non-interruptible. Dry-run steps are `echo` commands and are interruptible.
- The pacman.log window is still read after the run, only to report what changed.
- Replace `.expect("Failed to clone reader")` with an `ExecutorOutput::Error` that names the operation.

### UI

- Interruptible step: first `x` shows "Press x again to cancel (pacman is only downloading)". Second `x` within 3 s sends Ctrl-C. Footer: "Cancel requested: waiting for pacman to stop…"; after 30 s add "still waiting; you can leave it running".
- Commit step: `x` shows "pacman is changing packages and cannot be interrupted safely. Pacsea will stop after this step." Repeated presses are idempotent.
- After a cancel with no package changes in the window: "Cancelled. No packages were installed or removed." If a database sync step ran, add: "The package databases were refreshed; finish a full system update before installing anything else." If changes exist (a commit step finished before the stop took effect), show the PostSummary with a "stopped early" note.
- Footer advertises `x` while the run has any remaining step to stop or an interruptible step running. Replace the dead `format_log_footer` with localized keys.

### db.lck

Never delete it. After a cancelled run call `check_db_lock` (`guardrails.rs:134`) and show the existing `db_locked_running` / `db_locked_stale` guidance. A missing pacman process does not prove the lock is stale.

### Locales

`app.modals.preflight_exec.{cancel_confirm,cancel_sent,cancel_waiting,cancel_deferred_commit,cancelled_nothing_changed,cancelled_db_refreshed,stopped_early,footer_cancel,footer_stop_after_step}`.

### Tests

- Real PTY, harmless child, in the `workers/executor.rs` test module: an interruptible step `bash -c 'trap "echo got-int; exit 130" INT; echo ready; sleep 30'`; Interrupt → `got-int`, exit 130, `aborted=true`, and the next step never starts.
- Commit step: same child marked non-interruptible; Interrupt → `AbortDeferred`, the child is not signalled, it finishes, the following step does not start.
- The password line is written through the same writer that later writes `0x03` (one `take_writer`).
- System update: stop during the official leg → the AUR leg is not queued. Interrupt during `-Syuw` with an AUR leg pending → no `ConfirmAurUpdate`, no queued request.
- Builders: install and update produce the expected `-Sw`/`-Syuw` + commit steps with quoted targets; dry-run steps echo.
- Stale `run_id` ignored; Interrupt after Finished is a no-op; handler tests for single vs double `x` and for `x` during a commit step.
- VM matrix: cancel during a large `-Syuw` download (lock released, nothing installed, message mentions refreshed databases); `x` during `-Su` waits and stops before the AUR leg; sudo with and without `use_pty`; doas.

## Wave 3: rollback (`r`)

### Meaning

Restore the exact previous package versions of the **last Pacsea run in this session**, from the local package cache. It does not restore configuration (`.pacnew`/`.pacsave`, edited `/etc` files), application data, or hook side effects; the preview says so, and that the next `-Syu` will upgrade again.

| Net change | Inverse |
|---|---|
| absent → present (new install, incl. pulled deps) | `pacman -R` |
| present → absent (removed) | `pacman -U <cached before>`, then `pacman -D --asdeps` for packages that were dependencies before |
| `vA → vB` (upgrade or downgrade) | `pacman -U <cached vA>` |
| same-version reinstall | reported, nothing to do |

### Scope of the first version

- Only inverses that are **one pacman transaction**: removal-only (`-R`) or archive-install-only (`-U`, optionally followed by `-D --asdeps`). Mixed inverses (for example a `-Syu` that both upgraded and newly added or replaced packages) are refused with a reason. This avoids an unchecked `-U && -R` chain that can fail halfway.
- Covers install, remove and update runs started from Pacsea's executor **that did not invoke an AUR helper or the `downgrade` tool**. Both are opaque steps that call `pacman -U` with archives Pacsea did not choose, so ownership cannot be established (see availability check 2); the preview states this reason. Old AUR builds are normally not in a pacman `CacheDir` anyway. No rebuilds of old PKGBUILDs.
- "All-or-nothing" means Pacsea refuses an incomplete plan before running anything. It is not database atomicity: the optional `-D --asdeps` step runs after `-U` and can fail on its own (see execution).
- Arch Linux Archive download: not in this wave (decision 4: not planned).

### Data to record

- `TransactionRecord` from the shared foundation, plus `pre_reasons`: the install reason (explicit or dependency) of every installed package, captured with `pacman -Qqd` and `pacman -Qqe` at dispatch for every Install, Remove, Update and Downgrade run (read-only, unprivileged). If the capture fails, the record is marked not rollback-eligible and `r` stays hidden.
- Record nothing to disk in this wave; pacman.log is already the persistent journal (decision 5).

### Availability checks (read-only, when `r` is pressed)

1. The run's delta is available, the window intact, and `rejected_lines == 0` (recognized action lines only; see the line classes in the shared foundation).
2. **Ownership:** the window's `[PACMAN] Running '…'` invocations match, in order and in number, the pacman commands Pacsea's steps issued in that run, and no AUR helper step ran. Any extra invocation (for example another terminal upgrading B between Pacsea's steps) refuses rollback with "changes in this window were not all made by Pacsea". In addition, every `[ALPM] transaction started` block in the window must be preceded by an owned commit-step `Running` line not already used by an earlier block; other libalpm front ends (pamac, PackageKit) write transaction blocks without a `[PACMAN] Running` line, and any unattributed block refuses rollback. A post-window drift check alone cannot catch these cases.
3. No `[ALPM]` action line after `end_offset` (no transaction since), and `pacman -Q` matches every `after` state, including expected absence of removed packages.
4. Every needed archive exists in a `pacman-conf CacheDir` as `{name}-{ver}-{arch}.pkg.tar.*` (no `.sig`); `pacman -Qp` on the file confirms name and version. Paths checked with `is_safe_abs_path`, no `..`.
5. The run succeeded and is not itself a rollback.

`r` is advertised only when 1, 2 and 5 hold; 3–4 failures are shown in the preview.

**Recheck before execution.** Another terminal can change packages while the preview or the password prompt is open. The worker repeats checks 3 and 4 (log tail, installed state, archive identity) immediately before spawning pacman and aborts with "packages changed since the preview" if anything differs. A residual window remains between that recheck and pacman acquiring `db.lck`; it is recorded as a known limitation, not hidden.

### Preview and execution

- `Modal::RollbackPreview` lists each operation (`downgrade foo 1.1-1 → 1.0-1 [cache]`, `remove bar 2.0-1`, `reinstall baz 3.0-1 [cache, as dep]`, `unavailable: qux (AUR, not cached)`) and the limits above. Any unavailable item blocks Enter (all-or-nothing; decision 3).
- `ExecutorRequest::Rollback { plan, password, dry_run }`, `PreflightAction::Rollback`, `PasswordPurpose::Rollback`. Command: `<priv> pacman -U --noconfirm -- 'f1' …` (then `-D --asdeps -- …`) or `<priv> pacman -R --noconfirm -- …`; every operand through `shell_single_quote`. No `--nodeps`, `--overwrite`, or cascade.
- After the run, compare installed state with the record's `before` state: presence, exact versions **and install reasons** (`pacman -Qqd`/`-Qqe`). Report "restored" only if all match. If `-U` succeeded but `-D --asdeps` failed, report "partially restored: versions restored, install reasons not" and offer a retry of only the `-D` step; otherwise list what is installed now.

### Privilege, dry-run, missing tools

Same auth flow as wave 1. Dry-run runs the checks and echoes the command. Missing `pacman-conf`: default cache dir, stated in the preview. Missing archive: "unavailable" in the preview, never an execution-time error.

### Locales

`app.modals.rollback.{title,limits,op_downgrade,op_remove,op_reinstall,op_unavailable,blocked_unavailable,blocked_drift,blocked_mixed,blocked_ownership,blocked_changed_since_preview,restored,partially_restored,not_restored}`, `app.modals.post_summary.footer_rollback`.

### Tests

- Worked example independent of the code: before `{app 1-1 explicit, lib 1-1 dep}`, after `{app 2-1 explicit, lib 2-1 dep}`, both old archives cached → plan is `pacman -U` of both archives, reasons unchanged.
- Plan builder fixtures: new install with a pulled dep; removal with deps (reasons restored); replacement pair (`removed C`, `installed B`) → mixed → refused; same-version reinstall.
- Cache lookup in a temp dir: `foo` vs `foo-bar` prefix collision, `.sig` excluded, wrong arch, epoch versions `1:2.3-1`.
- Drift and window-invalid refusal; builder quoting; dry-run chain.
- Upgrade rollback where versions are restored but a dependency's reason differs from `pre_reasons` → not reported as "restored". Failed `pre_reasons` capture → rollback not offered.
- Ownership: interleaving fixture (Pacsea upgrades A, another `[PACMAN] Running` upgrades B, Pacsea finishes; current versions match) → refused. Run with an AUR helper step → refused. Run using the `downgrade` tool → refused with its reason. A transaction block with no preceding `[PACMAN] Running` line (another libalpm front end) → refused.
- Change during preview/authentication (installed version differs at recheck) → aborted before pacman runs.
- `-D --asdeps` fails after `-U` → "partially restored", reasons checked, retry runs only `-D`.
- VM: roll back an upgrade, an install, a removal; `paccache -rk0` makes it unavailable.

## Cross-cutting rules

- Security rules in `CLAUDE.md`: every variable in a shell string is a validated name or goes through `shell_single_quote`; no password in logs or tracing; `SecureString` only.
- Function length ≤ 150 lines and cognitive complexity ≤ 25; every new item has What/Inputs/Output/Details rustdoc.
- Help overlay: no PostSummary or exec section exists; footers carry the hints (decision 7).
- Checks per wave, through `t3-build`, in order: `cargo fmt --all`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo check`, `cargo test -- --test-threads=1`. Headless render tests plus TUI screenshots for every new or changed modal.
- No package operation or service restart on the host. VM only.

## Decisions (answered by the user, 2026-12-01)

1. **pacman.log window in wave 1:** yes. Without it `s` is empty after system updates and AUR installs, and waves 2 and 3 need it anyway.
2. **Abort safety model:** separately supervised steps; Ctrl-C only during download/sync steps, stop-after-step otherwise; AUR helper runs not interruptible. Rejected: "always send Ctrl-C and let pacman decide" (partial upgrade mid-commit) and the round-1 pacman.log latch (cannot rule out a commit starting between check and signal). Accepted cost: every package builder returns steps instead of one string.
3. **Partial rollback when an archive is missing:** no; all-or-nothing.
4. **Arch Linux Archive fallback for rollback:** no. It would need a download path larger than the 10 MiB `curl_args()` cap (`src/util/mod.rs:758`), which must not be weakened globally.
5. **Persist transaction records across Pacsea restarts:** no; rollback covers the current session only, and pacman.log is the journal.
6. **Critical services:** offered, unselected, behind a second confirmation (not hidden), so sshd can still be restarted deliberately on a server.
7. **Help-overlay section for these keys:** no; modal footers only.

Still deferred (not asked): `needrestart`/`checkservices` integration for deleted-library detection, later and only when the tool is installed.

## Council record

Round 1 (independent drafts, read-only, same brief):

| Topic | Astra | Opus | Kimi | Plan |
|---|---|---|---|---|
| Wave order | services → abort → rollback | same | same | same |
| Change source | inventory diff + record | pacman.log window | requested items + `pacman -Q` | pacman.log window |
| Abort | no signal to pacman; stop at step boundary | Ctrl-C pre-commit, log latch | Ctrl-C anytime, pacman decides | round 1: latch + stop-after-step; round 2: supervised steps, Ctrl-C only in download/sync steps |
| Rollback storage | persistent XDG state | memory, pacman.log | `~/.config/pacsea/rollback` JSON | memory (decision 5) |
| Rollback scope | single-operation inverses | `-U && -D && -R` chain | per-package, partial allowed | single-transaction inverses (Astra) |
| Critical units | unselected + ack | unselected + 2nd confirm | denylist, dbus/logind refused | unselected + 2nd confirm |
| Preselect normal units | no | yes, honor preflight | yes | yes, honor preflight Defer |

Round 2 (review of the merged plan; scores out of 10):

| Delegate | Score | Satisfied | Accepted findings |
|---|---|---|---|
| GPT Astra | 6 | no | abort race (→ supervised steps); rollback ownership; recheck before execution; verify install reasons; `ExecStart` parser and `-Fl` binary lookup; keep preflight resets, snapshot decisions |
| Claude Opus | 7 | no | AUR leg already separate (no update refactor); only package runs replace `last_transaction`; window captured at the single dispatch point; line classes; one `take_writer` shared with the password line; aborted `-Syu` message; drop ancestry walk |
| Kimi | 9 | yes (if line classes fixed) | `[ALPM-SCRIPTLET]` lines must not block rollback; commit count; writer wording; citation fixes |

All round-2 findings were accepted and applied.

Round 3 (verification of round-2 fixes only; scores out of 10):

| Delegate | Score | Satisfied | Accepted findings |
|---|---|---|---|
| GPT Astra | 9 | no (one item) | record install reasons for every eligible run (`pre_reasons`) |
| Claude Opus | 8 | no (five items) | cancel must also block the AUR leg and its confirm prompt; explicit window close rules and `continues_window`; attribute every `[ALPM]` transaction block; `downgrade` runs not rollback-eligible; leftover ancestry parameter |
| Kimi | 9 | yes | mirrorlist refresh is a commit step; line citation |

All round-3 findings were accepted and applied. Three rounds is the council limit, so no fourth review ran; the round-3 fixes are unreviewed and should be checked in the wave 1–3 implementation reviews.

## Council review

Rounds: 3

| Delegate | Round 1 | Round 2 | Round 3 |
|---|---|---|---|
| GPT Astra (`gpt-6-astra`, Codex) | no score (draft) | 6/10 | 9/10 |
| Claude Opus (`claude-opus-5-5`, Claude) | no score (draft) | 7/10 | 8/10 |
| Kimi (`~moonshotai/kimi-latest`, Pi/OpenRouter) | no score (draft) | 9/10 | 9/10 |
