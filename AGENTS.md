# pr-reviewer

Self-hosted PR review daemon in Rust. Spawns existing AI CLI tools (claude-code, opencode, codex) to review GitHub PRs — no API keys, uses your existing Pro/Max subscription through the CLI.

## Architecture

```
src/
├── main.rs              # CLI entry (clap) — init, add, remove, cleanup, review, start, stop, status, logs, stats, config
├── daemon.rs            # Polling loop with ETag caching, adaptive backoff, jitter, rate budgeting
├── config.rs            # TOML config (serde) at ~/.config/pr-reviewer/config.toml, CLI config commands
├── repo_manager.rs      # Managed clone lifecycle: clone, fetch, purge, cleanup under ~/.config/pr-reviewer/repos/
├── safety.rs            # Fork policy evaluation
├── peer.rs              # Peer daemons: what another daemon (peer_logins) already did for a head, a command or a thread
├── token/
│   ├── mod.rs           # Token resolution chain: signet → encrypted → plain text → env var
│   ├── crypto.rs        # Double-layer AES-256-GCM encryption (keyfile + passphrase/machine-derived)
│   └── signet.rs        # Optional Signet CLI integration for secret storage
├── github/
│   ├── client.rs        # reqwest GitHub REST API client with rate-limit tracking (Arc<Mutex<RateState>>)
│   ├── types.rs         # GitHub API response/request types (serde)
│   ├── comments.rs      # Review posting, position validation, thread replies (thin wrappers around client)
│   └── pr.rs            # PR listing, diff fetching (thin wrappers around client)
├── context/
│   ├── diff_parser.rs   # Unified diff → Vec<FileDiff> with line→position mapping for GitHub API
│   ├── retriever.rs     # Assembles prompt context: diff + file contents + GitNexus + prior reviews
│   └── gitnexus.rs      # Spawns `gitnexus query` CLI for impact analysis (reads stderr — see note below)
├── harness/
│   ├── mod.rs           # Harness trait: build_command(), uses_stdin()
│   ├── spawn.rs         # Sandboxed process spawning with env scrubbing, timeout, output capture
│   ├── claude_code.rs   # claude --model <m> --tools <list> --dangerously-skip-permissions -p - (stdin piped)
│   ├── opencode.rs      # opencode run --model <m> --format json "<prompt>"
│   └── codex.rs         # codex exec --model <m> --skip-git-repo-check --json "<prompt>"
├── review/
│   ├── engine.rs        # Pipeline orchestration: claim → context → harness → parse → post → complete
│   ├── head_claim.rs    # Head claim: `pr-reviewer/claim` commit status that keeps two hosts off one head (acquire, read back, release)
│   ├── prompt.rs        # Prompt construction with schema, guidelines, review-cycle and stack sections, repo custom instructions
│   ├── policy.rs        # Review-cycle policy: review-cycle mode, finding dispositions, `same_finding`, stale change requests
│   ├── stack.rs         # Stacked PRs: change fingerprint, base-chain/native stack detection, stack prompt context
│   ├── pipeline_tests.rs # End-to-end review cycles against a mock GitHub and a stub `claude` harness
│   └── parser.rs        # JSON extraction (marked block → brace-match; anything else is raw), schema validation
└── store/
    └── db.rs            # SQLite (rusqlite, WAL mode) — pr_state, review_log, daemon_status, migrations
```

## Key Patterns

### Review Pipeline (engine.rs)

The core flow for `review_existing_pr`:
1. Evaluate fork policy → skip if denied
2. Build dedupe key (`sha256(repo + pr + sha + harness)`) → `claim_review` (atomic INSERT, unique constraint)
3. Check existing GitHub reviews for this SHA → post in-progress comment only on first touch when neither this daemon nor a peer daemon (`peer_logins`) has a prior marked review (any skip in step 4 rewrites it by its recorded comment ID to say the review was skipped and why; any pipeline error rewrites it to say the review failed; `find_durable_review_comment` never claims another account's comment when `authenticated_user` is known)
4. `run_review_pipeline`: fetch diff + file contents + GitNexus context + prior reviews → build prompt → spawn harness → parse output → validate comment positions → post review. A reply without a valid `pr-review-json` review (raw or empty) fails the review; it is never posted.
5. On 422 (self-review), retry as COMMENT with inline comments folded into body
6. `complete_review` in DB with actual posted comment count

### Harness Spawning (harness/spawn.rs)

All harnesses run in a sandboxed environment:
- Working directory: tmpdir (NOT the repo root)
- `SIGNET_NO_HOOKS=1` — prevents Signet hook invocation
- Stripped env vars: `HOME`, `SSH_AUTH_SOCK`, `GH_TOKEN`, `AWS_*`, `ANTHROPIC_API_KEY`, `CLAUDECODE`
- `kill_on_drop(true)` on child process to prevent orphans on timeout
- claude-code uses stdin piping (`-p -`) because prompts exceed Linux `MAX_ARG_STRLEN` (~128KB)
- When the harness limits tools (`Harness::limits_tools`, claude-code only), the review prompt names them, or says there are none. Without that, instructions that need a tool make the model write the tool call as text and stop

### Token Resolution (token/mod.rs)

GitHub tokens are resolved in priority order: Signet secret → encrypted config → plain-text config (warns) → `GITHUB_TOKEN` env var. Encrypted tokens use double-layer AES-256-GCM: outer layer with a machine-bound keyfile at `~/.config/pr-reviewer/keyfile` (primary security boundary, `0600` permissions), inner layer with either an Argon2id-derived passphrase key (strong, recommended) or a machine-identity-derived key (weak — uses world-readable `/etc/machine-id` + username, so keyfile is the real protection). For daemon mode with passphrase-protected tokens, set `PR_REVIEWER_PASSPHRASE` env var (required, not optional — will error if missing).

### Managed Repo Clones (repo_manager.rs)

When `local_path` is omitted from a repo config, the repo is auto-cloned to `~/.config/pr-reviewer/repos/{owner}/{name}/` via `git clone --single-branch`. Auth uses `http.extraHeader` (token never stored in `.git/config`). Git hooks are disabled via `core.hooksPath=/dev/null`. `fetch_latest()` is called before each review to keep the GitNexus index fresh.

### GitNexus Integration (context/gitnexus.rs)

GitNexus outputs to **stderr** because KuzuDB captures stdout at OS level. The code checks both streams (preferring stderr) so it won't silently break if this behavior changes. Falls back to `None` if gitnexus CLI isn't installed or the repo isn't indexed.

### Review cycles and stacks (policy.rs, stack.rs)

- A push whose change fingerprint (`stack::change_fingerprint`: paths, added/removed lines and the context line on each side of every change group; no line numbers) equals `pr_state.last_reviewed_diff_hash` completes as `skipped:unchanged-diff`. Rebases and stack cascades land here. The ledger is written only after a review reached GitHub. The fingerprint is written then too, and on the paths that post nothing because the reviewed state is already on GitHub (`skipped:unchanged-diff`, `skipped:no-novel-findings`, `skipped:already-posted`); never after a failed post.
- The review cycle number is the number of commits the bot or a peer (`defaults.peer_logins`) reviewed before (reviews carrying `policy::REVIEW_METADATA_MARKER`), plus one. `peer::history_with_peer_work` folds the peers' marked reviews and review threads into the history that the cycle count, the review memory and the prior-review context read; dismissals and replies still use the real lists. If the review list or the bot's own login cannot be read, the review fails rather than counting zero. Past `max_review_cycles`, `decide_disposition` turns new findings into follow-up notes (ledger status `noted`, inactive), except critical ones on changed lines.
- Every "is this the same finding" question goes through `policy::same_finding` (same path; disjoint backticked identifiers never match; token containment >= 0.6, or >= 0.45 within 15 lines). Hiding a finding behind an open or resolved thread uses `same_finding_near`, which needs both lines known (outdated threads fall back to `original_line`; no line means no match). Do not add another token-overlap rule: shared-token counts cannot tell findings apart. (The one remaining overlap rule is for free-text "out of scope" boundaries from the PR conversation, which are topics, not findings; evidenced findings bypass it.)
- Ancestor dedupe applies only to findings on lines the PR does not change, and never to critical findings.
- The ledger marks an unre-emitted finding fixed only if the PR's own change to its file differs from the last review (`ChangeFingerprint::changed_files`, from `pr_state.last_reviewed_file_hashes`) or the file left the diff. Never derive "changed" from the compare API: after a rebase its three-dot diff lists every file of the PR. Unknown keeps findings open.

### Confidence (parser.rs)

Simple `Confidence { level: ConfidenceLevel, justification: String }` where level is High/Medium/Low. Displayed as a single line in the review body: `**Confidence:** {level} - {justification}`. No numeric scoring or dimensional breakdown.

### Idempotency

- DB claim lock prevents concurrent duplicate reviews (unique constraint on dedupe_key)
- GitHub-side check prevents re-posting if DB is wiped (queries existing reviews for bot + SHA match)
- Peer daemons (`defaults.peer_logins`) under other accounts: before a review, command or repair, `daemon::process_work_item` asks `peer::peer_activity` / `peer::peer_answered_command`; a peer's work counts only with a pr-reviewer marker from the peer's login. A peer "in progress" defers the item (`defer_work_item`, `work_queue.not_before`). `standby_delay_secs` sets `not_before` at enqueue so a primary peer goes first
- Head claim (`review/head_claim.rs`): after the database claim and before the in-progress comment, `ReviewEngine::review_existing_pr` sets a `pending` commit status, context `pr-reviewer/claim`, description `claimed by <host> at <UTC time>`, on the head. It skips the head (`skipped:claimed-by-peer`, which `process_work_item` defers by `PEER_IN_PROGRESS_RECHECK_SECS`) when the latest claim names another host and is under `CLAIM_TTL` (15 minutes) old by GitHub's `created_at` against GitHub's `Date` header (not the local clock). After it sets the claim it reads it back and backs off when the latest claim is a fresh claim of another host (any other latest status is a lagging read, so it keeps its claim). It releases the claim with a `success` status (`released by <host> …`) when the review cycle ends or fails, unless a peer has taken the claim over meanwhile. Dry runs, heads that already have a review, and GitHub errors (a token without commit-status write access, a 5xx) set no claim and never stop the review. It narrows the race but is not a lock: two hosts that claim in the same instant can both read their own claim back. Host name: `nix::unistd::gethostname`. Tests: `pipeline_tests.rs` (`claim_*`) and `head_claim::tests`.
- One daemon per config directory: an exclusive `flock` on `daemon.lock`, held for the process lifetime. Only after it holds the lock does start-up requeue every `claimed` work item and drop unfinished review claims (`requeue_orphaned_claims`)

### Self-Review Detection (engine.rs)

Cached `authenticated_user` at engine init. Falls back to live API call if cache is empty. **Fail-closed**: if auth lookup fails entirely, verdict downgrades to COMMENT (logged as warning). This prevents APPROVE/REQUEST_CHANGES on your own PRs (GitHub rejects these with 422).

## Conventions

- **Error handling**: `anyhow::Result` throughout, `context()` on all fallible operations
- **Async**: tokio with `spawn_blocking` for SQLite operations
- **Logging**: `tracing` crate (`tracing::info!`, `tracing::warn!`, `tracing::error!`)
- **Config resolution**: per-repo field > global config field > hardcoded default (see `resolved_harness()`, `resolved_model()`)
- **GitHub API**: all requests go through `GitHubClient::request()` which sets auth, user-agent, API version headers and tracks rate limits automatically
- **Pagination**: paginated endpoints cap at 10 pages (1000 items) with `Link` header `rel="next"` detection

## Safety Rules

- Never checkout the PR branch locally — context is assembled from GitHub API responses (see [the security model](docs/explanation/security-model.md))
- Fork PRs handled per-repo policy: `ignore` (default), `limited` (diff only), `full` (trusted orgs)
- Environment scrubbed before spawning any harness process
- GitHub tokens encrypted at rest with double-layer AES-256-GCM; never stored in plain text by default
- Managed repo clones use `core.hooksPath=/dev/null` and strip auth from stored remote URLs
- Token never embedded in git clone URLs stored in `.git/config`

## State

- Config: `~/.config/pr-reviewer/config.toml`
- Database: `~/.config/pr-reviewer/state.db` (SQLite, WAL mode)
- PID file: `~/.config/pr-reviewer/daemon.pid`
- Daemon lock: `~/.config/pr-reviewer/daemon.lock` (OS file lock; the running daemon holds it and writes its pid into it)
- Keyfile: `~/.config/pr-reviewer/keyfile` (32-byte AES key, permissions `0600`)
- Managed repos: `~/.config/pr-reviewer/repos/{owner}/{name}/`
- Tables: `pr_state`, `review_log`, `daemon_status`, `repo_etags`, `schema_version`

## User-facing documentation (`docs/`)

Organised by the Diataxis framework; start at [docs/README.md](docs/README.md).

- [docs/tutorials/](docs/tutorials/) — learning-oriented walkthroughs ([getting-started.md](docs/tutorials/getting-started.md))
- [docs/how-to/respond-to-a-review.md](docs/how-to/respond-to-a-review.md) — fix, push back on or ask for a fix of a finding; review-cycle limit; stacked and fork PRs
- [docs/how-to/run-as-a-service.md](docs/how-to/run-as-a-service.md) — launchd and systemd service files, passphrase env var handling, token setup, log management, health monitoring
- [docs/how-to/back-up-and-upgrade.md](docs/how-to/back-up-and-upgrade.md) — backup, restore, upgrades
- [docs/how-to/contribute-a-change.md](docs/how-to/contribute-a-change.md) — clone, intake and triage, test first, pull request template, merge commits, release
- [docs/how-to/bring-in-an-upstream-change.md](docs/how-to/bring-in-an-upstream-change.md) — cherry-pick from upstream (ADR-0001)
- [docs/reference/cli.md](docs/reference/cli.md) — every command and flag
- [docs/reference/configuration.md](docs/reference/configuration.md) — full config reference, multi-step workflows
- [docs/reference/pull-request-commands.md](docs/reference/pull-request-commands.md) — bot commands, thread mentions, reply phrases, markers, labels
- [docs/reference/environment.md](docs/reference/environment.md) — environment variables
- [docs/reference/troubleshooting.md](docs/reference/troubleshooting.md) — token errors, rate limits, harness failures, daemon issues, GitNexus problems
- [docs/explanation/security-model.md](docs/explanation/security-model.md) — token encryption, managed clones, environment scrubbing, limits
- [docs/explanation/how-a-review-works.md](docs/explanation/how-a-review-works.md) — review cycles, stacked PRs, fork policy, confidence scoring
- [docs/adr/](docs/adr/) — architecture decision records

## Testing

```bash
cargo test                                    # unit tests (parser, diff_parser, safety, db dedupe)
cargo check                                   # type checking
pr-reviewer review owner/repo#N --dry-run     # e2e dry run (no GitHub posting)
pr-reviewer review owner/repo#N               # e2e live review
```

## Common Tasks

```bash
# One-shot review
pr-reviewer review owner/repo#42 --dry-run

# Start daemon (foreground for debugging)
RUST_LOG=info pr-reviewer start

# Check daemon health
pr-reviewer status

# View review history
pr-reviewer logs --repo owner/repo --limit 10

# Re-index a repo for GitNexus
pr-reviewer index owner/repo
```

<!-- gitnexus:start -->
# GitNexus — Code Intelligence

This project is indexed by GitNexus as **pr-reviewer** (2520 symbols, 6775 relationships, 195 execution flows). Use the GitNexus MCP tools to understand code, assess impact, and navigate safely.

> If any GitNexus tool warns the index is stale, run `npx gitnexus analyze` in terminal first.

## Always Do

- **MUST run impact analysis before editing any symbol.** Before modifying a function, class, or method, run `gitnexus_impact({target: "symbolName", direction: "upstream"})` and report the blast radius (direct callers, affected processes, risk level) to the user.
- **MUST run `gitnexus_detect_changes()` before committing** to verify your changes only affect expected symbols and execution flows.
- **MUST warn the user** if impact analysis returns HIGH or CRITICAL risk before proceeding with edits.
- When exploring unfamiliar code, use `gitnexus_query({query: "concept"})` to find execution flows instead of grepping. It returns process-grouped results ranked by relevance.
- When you need full context on a specific symbol — callers, callees, which execution flows it participates in — use `gitnexus_context({name: "symbolName"})`.

## When Debugging

1. `gitnexus_query({query: "<error or symptom>"})` — find execution flows related to the issue
2. `gitnexus_context({name: "<suspect function>"})` — see all callers, callees, and process participation
3. `READ gitnexus://repo/pr-reviewer/process/{processName}` — trace the full execution flow step by step
4. For regressions: `gitnexus_detect_changes({scope: "compare", base_ref: "main"})` — see what your branch changed

## When Refactoring

- **Renaming**: MUST use `gitnexus_rename({symbol_name: "old", new_name: "new", dry_run: true})` first. Review the preview — graph edits are safe, text_search edits need manual review. Then run with `dry_run: false`.
- **Extracting/Splitting**: MUST run `gitnexus_context({name: "target"})` to see all incoming/outgoing refs, then `gitnexus_impact({target: "target", direction: "upstream"})` to find all external callers before moving code.
- After any refactor: run `gitnexus_detect_changes({scope: "all"})` to verify only expected files changed.

## Never Do

- NEVER edit a function, class, or method without first running `gitnexus_impact` on it.
- NEVER ignore HIGH or CRITICAL risk warnings from impact analysis.
- NEVER rename symbols with find-and-replace — use `gitnexus_rename` which understands the call graph.
- NEVER commit changes without running `gitnexus_detect_changes()` to check affected scope.

## Tools Quick Reference

| Tool | When to use | Command |
|------|-------------|---------|
| `query` | Find code by concept | `gitnexus_query({query: "auth validation"})` |
| `context` | 360-degree view of one symbol | `gitnexus_context({name: "validateUser"})` |
| `impact` | Blast radius before editing | `gitnexus_impact({target: "X", direction: "upstream"})` |
| `detect_changes` | Pre-commit scope check | `gitnexus_detect_changes({scope: "staged"})` |
| `rename` | Safe multi-file rename | `gitnexus_rename({symbol_name: "old", new_name: "new", dry_run: true})` |
| `cypher` | Custom graph queries | `gitnexus_cypher({query: "MATCH ..."})` |

## Impact Risk Levels

| Depth | Meaning | Action |
|-------|---------|--------|
| d=1 | WILL BREAK — direct callers/importers | MUST update these |
| d=2 | LIKELY AFFECTED — indirect deps | Should test |
| d=3 | MAY NEED TESTING — transitive | Test if critical path |

## Resources

| Resource | Use for |
|----------|---------|
| `gitnexus://repo/pr-reviewer/context` | Codebase overview, check index freshness |
| `gitnexus://repo/pr-reviewer/clusters` | All functional areas |
| `gitnexus://repo/pr-reviewer/processes` | All execution flows |
| `gitnexus://repo/pr-reviewer/process/{name}` | Step-by-step execution trace |

## Self-Check Before Finishing

Before completing any code modification task, verify:
1. `gitnexus_impact` was run for all modified symbols
2. No HIGH/CRITICAL risk warnings were ignored
3. `gitnexus_detect_changes()` confirms changes match expected scope
4. All d=1 (WILL BREAK) dependents were updated

## CLI

- Re-index: `npx gitnexus analyze`
- Check freshness: `npx gitnexus status`
- Generate docs: `npx gitnexus wiki`

<!-- gitnexus:end -->

## Agent skills

### Issue tracker

GitHub Issues on `worldofgeese/pr-reviewer` are the public intake; beads (`bd`) is the work tracker. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default triage labels plus `bug` / `enhancement`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
