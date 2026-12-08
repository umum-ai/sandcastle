# Owner's decisions

What the owner decided, each recorded once, in the order it was given. An agent
does not revisit a decision: a change needs the owner's word, and a departure
found in the code or in another document is a defect, not an option. An answer
of the owner is recorded here in the change that acts on it; the
[roadmap](../roadmap.md) links here and retells none. The numbers are stable:
a retired number is not reused, and its line names what replaced it.

1. 2026-12-04: masking secrets in logs and tool output is a nice-to-have, not
   required; plan it when it is cheap, not before the features of the goal.
2. 2026-12-04: once a staging is destroyed, its logs and run history may be
   wiped. Keeping them (as now) is allowed too.
3. 2026-12-04: links to full output are capability URLs; an optional simple
   password check on them, disabled by default, is wanted if easy.
4. 2026-12-04: the Google Cloud project `fixmate-r0` may be used for
   experiments and the paid contract tests through `gcloud`.
5. 2026-12-05: OAuth 2.1 tokens for MCP and REST (§11.2) are mandatory; only
   the password on links to full output is optional (disabled by default).
6. 2026-12-05: nothing is shared between stagings: each staging is autonomous
   and isolated, and reuses builds only of its own (across its updates). This
   replaces the cross-staging reuse of §9.3 and §6.6 (`from` another staging).
7. 2026-12-05: a destroyed staging takes with it everything of its build:
   images, asset artifacts (the registry's stored blobs included), build index
   entries and bundles. Its events and logs may stay.
8. 2026-12-05: the builder's layer cache (BuildKit) stays shared: isolation
   is of a staging's artifacts and resources. Removal on the next reconciler
   pass after destroy or expiry is soon enough.
9. 2026-12-05: release tags carry the prefix `v`; every choice the runs
   reported to the owner up to that day stands.
10. 2026-12-05: every note to the owner gives a forecast of how many
   milestones remain (rough; it may change).
11. 2026-12-05: Sandcastle's tokens need no revocation of a single token and no
   scopes for now: a token lives its hour, and access ends by removing the
   account from `allow`, checked on every call. A token exchange by an account
   not in `allow` gets an OAuth error, not a token.
12. 2026-12-06: the agents' choices of milestone 20 (trust, in [the roadmap](../roadmap.md)) are
   confirmed. The program runs on without asking the owner (about ten hours
   from then): the architect decides what is open and notes each pick over
   its judgment in its note; questions wait for the owner's return.
13. Retired: an observation of the owner (GitHub's CI failed on tests that
   passed locally), not a decision; its fault was repaired in milestone 34.
14. 2026-12-07: a file holds at most 500 lines; a longer one is split by what
   it holds. Reasonable exceptions are possible where they are justified: a
   file whose length is not the author's to choose (an OpenAPI specification)
   and a document a reader needs whole (the PRD). Code written by hand has no
   exception and no allow list. Documents and skills keep to the same limit.
   The gate checks it. The linters' warnings are not silenced: clippy runs
   with every group it can (`pedantic` included) and fails on a warning, and
   an `allow` stays only where no code could satisfy the lint, with its
   reason. This comes first, before any other milestone.
15. Retired: GitHub's CI as no gate was a reading of decision 13, not the
   owner's word; the rules and the roadmap say what holds of GitHub's CI.
16. Retired: replaced by 17 (the limit raised again, to 13,000 lines).
17. 2026-12-07: a milestone takes up to 13,000 changed lines, and a small
   overrun is acceptable; the roadmap is planned to fill milestones to that
   size, not split into small pieces (the owner: «подними лимит еще, до 13к
   строк (если будет небольшое превышение - не страшно). тебе надо переделать
   роадмэп под эти реалии»).
18. 2026-12-07: the Google Cloud stand is approved, on a budget of $10; it is
   the proof that the deploy works and the tool lives in real life, and the
   `gcloud` given is logged in with sufficient rights (the owner: «стенд в gcp
   одобряю, бюджет 10$, стенд - по сути доказательство того, что деплой
   работает и утилита живет в реальной жизни, для этой цели тебе уже дан
   залогиненный gcloud с достаточными правами»).
19. 2026-12-08: every local run of tests is bounded like the gate: one test
   at most `TEST_BUDGET_SECONDS` (20 seconds), a whole run of a test task at
   most `CI_BUDGET_SECONDS` (5 minutes), its compilation included. What does
   not fit runs in the gate (`./scripts/ci.sh`, which the review loop runs
   between agent sessions), and the whole acceptance suite runs only in the
   gate: no agent waits for it.
20. 2026-12-08: a public project's images are built in public, for free, on
   GitHub Actions, published to ghcr and pulled from there wherever needed;
   a free alternative of acceptable quality is used before a paid one unless
   the owner says otherwise; a release builds its matrix, QA and the stand
   only the architecture they need; the project's test images from the
   `hello` images are built on GitHub for free too (the owner: «Для
   публичных проектов подразумевается по-умолчанию и публичный билд и для
   этого можно пользовать бесплатный гитхаб экшенс, там билдить образ,
   класть его в gh и оттуда потом тянуть куда душа пожелает», «если есть
   качественная приемлемая бесплатная альтенратива, то ее и пользовать, пока
   не сказано иначе», «если для релиза надо чтобы билдилась матрица, то для
   qa хватит и чисто под нужную архитектуру билдить», «нужны проекту
   тестовые образы из hello образов - та пусть тоже билдятся в gh
   бесплатно»).
21. 2026-12-08: QA on the stand is a live smoke test of what the milestone
   just built: all of it put together on a real stand, to find early what
   breaks there. It is expensive, so it is done as fast as possible. The
   criteria are a shopping list, not a checklist: QA tries on the stand only
   what could break live, and the acceptance tests (later the end-to-end
   tests) hold the rest. QA never waits in real time for the program's own
   timers (a TTL's expiry, the scheduled tick, `serve` scaling to zero after
   idle, retries, backoffs, token lifetimes): acceptance tests hold them on
   doubles and a controlled clock. On the stand QA at most runs a pass by
   hand (`gcloud run jobs execute … --wait`) and reads what it did, or reads
   a configuration (the Scheduler job's `*/5`, `minScale` 0). Nothing on the
   stand (its TTL, its intervals) is tuned so that a walk can watch a timer
   fire, and the repository keeps no script of a walk by hand. This replaces
   48's choices of a Google Cloud stand's TTL (45, then 20 minutes) and of a
   walk on a 50-minute timeline. Its list of criteria for QA is replaced by
   decision 23; its rule on timers holds.
22. 2026-12-08: a change that replaces or changes what the code does removes,
   in the same change, everything it made unneeded: the old path, its helpers,
   types, settings, documents and tests, and every mention of them. Cleaning
   out what is no longer needed matters more than writing the new code, and a
   feature is done when nothing of what it replaced is left. Less code doing
   the same work is reached by removing: code nothing calls, a test that
   checks what another test already checks, a test of the standard library
   or of a crate's own behaviour, a document about what no longer exists.
   What is still of use stays (the owner: «при изменении кода или изменении
   функционала, убирать то, что уже объективно не нужно, даже важнее, чем
   писать новый код», «когда ты заменяешь функционал, и, вычистить старое -
   это ключ к хорошей фиче», «это не значит что надо удалять то, что
   полезно, но вот вырезать то, что уже не актуально, или удалить тест, что
   тестирует одно и тоже дважды, или тестирует функционал stdlib или
   подобную муть - благо»).
23. 2026-12-08: QA on the stand takes pictures of what the milestone built,
   for the owner, who looks at the milestone themselves: it walks no criteria
   and follows no script. The documents of walks by hand (`demo/stacks.md`,
   `demo/config.md`, `demo/validate.md`, `demo/rest-cli.md`,
   `demo/locks.md`, `demo/comments.md`, `demo/pulls.md`, `demo/basis.md`,
   `demo/app.md`, `demo/gcp.md`, `demo/gcp-walk-49.md`) leave QA. The
   architect reviews them: what of them is still needed becomes a unit or an
   acceptance test, and the rest is removed with its row in `CLAUDE.md`
   (decision 22). This replaces decision 21's list of criteria for QA (the
   owner: «эти qa идут в ревью архитектором, уходят из списка qa, и, если
   таковое нужно идут как юнит или акцептанс тесты»).
