# Owner's decisions

What the owner decided, each recorded once, in the order it was given. An agent
does not revisit a decision: a change needs the owner's word, and a departure
found in the code or in another document is a defect, not an option. An answer
of the owner that decides is recorded here in the change that acts on it; the
[roadmap](../roadmap.md) links here and retells none. The numbers are stable:
a line that no longer holds goes, and its number with it; the rest keep
theirs, and no number is used twice.

A decision says what holds when the work at hand is over: it settles a choice
of the product, sets a rule of the project or gives what only the owner can
give (an access, a budget). Not all the owner says is one, and nothing else is
recorded here:

- A direction says what the work at hand is to do: this first, once more,
  stop, go on without asking until a time, the size of a milestone, how the
  program reports. It is carried out and ends: once done, at the term it
  names, at the latest with the work it was given to. One still in force is
  kept in the [roadmap](../roadmap.md#owners-directions), with what ends it.
- An "ok" to the choices the agents listed is an acceptance: they wait for the
  owner no longer and stay agents' choices, which a later agent may replace
  with a reason told to the owner.
- A fault the owner saw is repaired, a hint weighs in a choice, a wish is
  planned, and none of them becomes a rule or a gate.

What is unclear is taken as the lighter kind, a wish before a direction and a
direction before a decision, and the agent says how it read it: the owner
makes it a decision by saying so.

- **1.** 2026-12-04: masking secrets in logs and tool output is a nice-to-have, not
   required; plan it when it is cheap, not before the features of the goal.
- **2.** 2026-12-04: once a staging is destroyed, its logs and run history may be
   wiped. Keeping them (as now) is allowed too.
- **3.** 2026-12-04: links to full output are capability URLs; an optional simple
   password check on them, disabled by default, is wanted if easy.
- **4.** 2026-12-04: the Google Cloud project `fixmate-r0` may be used for
   experiments and the paid contract tests through `gcloud`.
- **5.** 2026-12-05: OAuth 2.1 tokens for MCP and REST (§11.2) are mandatory; only
   the password on links to full output is optional (disabled by default).
- **6.** 2026-12-05: nothing is shared between stagings: each staging is autonomous
   and isolated, and reuses builds only of its own (across its updates). This
   replaces the cross-staging reuse of §9.3 and §6.6 (`from` another staging).
- **7.** 2026-12-05: a destroyed staging takes with it everything of its build:
   images, asset artifacts (the registry's stored blobs included), build index
   entries and bundles. Its events and logs may stay.
- **8.** 2026-12-05: the builder's layer cache (BuildKit) stays shared: isolation
   is of a staging's artifacts and resources. Removal on the next reconciler
   pass after destroy or expiry is soon enough.
- **9.** 2026-12-05: release tags carry the prefix `v`.
- **11.** 2026-12-05: Sandcastle's tokens need no revocation of a single token and no
   scopes for now: a token lives its hour, and access ends by removing the
   account from `allow`, checked on every call. A token exchange by an account
   not in `allow` gets an OAuth error, not a token.
- **14.** 2026-12-07: a file holds at most 500 lines; a longer one is split by what
   it holds. Reasonable exceptions are possible where they are justified: a
   file whose length is not the author's to choose (an OpenAPI specification)
   and a document a reader needs whole (the PRD). Code written by hand has no
   exception and no allow list. Documents and skills keep to the same limit.
   The gate checks it. The linters' warnings are not silenced: clippy runs
   with every group it can (`pedantic` included) and fails on a warning, and
   an `allow` stays only where no code could satisfy the lint, with its
   reason.
- **18.** 2026-12-07: the Google Cloud stand is approved, on a budget of $10; it is
   the proof that the deploy works and the tool lives in real life, and the
   `gcloud` given is logged in with sufficient rights (the owner: «стенд в gcp
   одобряю, бюджет 10$, стенд - по сути доказательство того, что деплой
   работает и утилита живет в реальной жизни, для этой цели тебе уже дан
   залогиненный gcloud с достаточными правами»).
- **19.** 2026-12-08: every local run of tests is bounded like the gate: one test
   at most `TEST_BUDGET_SECONDS` (20 seconds), a whole run of a test task at
   most `CI_BUDGET_SECONDS` (5 minutes), its compilation included. What does
   not fit runs in the gate (`./scripts/ci.sh`, which the review loop runs
   between agent sessions), and the whole acceptance suite runs only in the
   gate: no agent waits for it.
- **20.** 2026-12-08: a public project's images are built in public, for free, on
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
- **21.** 2026-12-08: QA on the stand is a live smoke test of what the milestone
   just built: all of it put together on a real stand, to find early what
   breaks there. It is expensive, so it is done as fast as possible. The
   criteria are a shopping list, not a checklist: QA tries on the stand only
   what could break live, and the acceptance tests (later the end-to-end
   tests) hold the rest. QA never waits in real time for the program's own
   timers (a TTL's expiry, the scheduled tick, `serve` scaling to zero after
   idle, retries, backoffs, token lifetimes): acceptance tests hold them on
   doubles and a controlled clock. Nothing on the stand (its TTL, its
   intervals) is tuned so that a walk can watch a timer fire, and the
   repository keeps no script of a walk by hand. This replaces 48's choices
   of a Google Cloud stand's TTL (45, then 20 minutes) and of a walk on a
   50-minute timeline.
- **22.** 2026-12-08: the criteria of a milestone are acceptance criteria: each
   names the acceptance scenario that holds it, and QA's smoke on the stand
   reports on them and accepts none. An end-to-end test, the gcp adapter's
   contract tests with them, is written and run only on the owner's explicit
   request (the owner's comment on the issue, or the task naming it): the
   ones asked, or all of them when the owner asks for all. An agent may ask
   for one, saying what it would show that nothing cheaper shows, and never
   writes or starts one on its own; what is asked is code, a deterministic
   test kept in the repository, never a walk by hand. This replaces the run
   of the end-to-end tests when a milestone is accepted (the owner: «e2e под
   явное одобрение пользователя, запускаются те, что запрошены, или все с его
   запроса. агент может попросить за e2e, но не стартовать это по своей
   инициативе», «агент делает код и это остается как детерменированный тест,
   под явный запрос»).
- **23.** 2026-12-08: an image is built only when a stand asks for it: no push
   of a work branch builds one. Its build is asked for ahead, as soon as a
   milestone that gets a stand has passed its epic, so that it is ready, or
   nearly, when the stand comes up. An end-to-end test is a test of the whole
   setup on a live stand, at the level of the root repository: no loop of a
   repository writes or runs one. Within the owner's request (decision 22)
   the architect of the milestone says which to write and which of the
   existing ones to run; they are written by a loop of their own once the
   milestone is built, and run on the stand QA uses. This replaces 22's "the
   task naming it" (the owner: «лишние построения образа надо убрать», «e2e
   это когда пользователь запросил тест на живом стенде для всего сетапа»,
   «это тест на уровне рут репо», «надо ли такие тесты писать, должен
   сказать архитектор, как и то, какие тесты запустить», «стенд надо, как
   раз тот же, что и пользуется для qa», «образы-то разумно начать строить
   ДО того как они реально потребовались»).
- **24.** 2026-12-09: QA on the stand goes through the doors a user goes
   through, and only those the stand's start printed: the MCP server, REST,
   the CLI, the commands by comment and the pages of a staging, with the
   stand's own logins. It gets no access of its own behind the product: no
   console of Google Cloud and no `gcloud`. What it is to do there (run a
   pass now, read a setting of the deployment) it does only by a script the
   stand's start names, which holds the access it needs. A stand that could
   not be checked (a credential it lacks, a spend at the limit, a QA that
   could not look) is no fault of the work: the owner is asked, and nothing
   is built again. This replaces 21's pass run by hand with `gcloud` and its
   reading of a configuration (the owner: «я не собираюсь давать ей доступ к
   реальной консоли чтобы оно скрины взяло. это перебор», «за пределы
   разного уровня песочниц оно не ходит»).
- **25.** 2026-12-09: a fresh, cold `stack-up` (the cargo build, the product
   binary, Docker) stays without a test in `ci`: the stand is where it starts
   for real (the owner: «A fresh, cold `stack-up` (cargo build, the
   product binary, Docker) stays without a test in `ci`, by the owner's
   decision: it cannot be checked without a pile of mocks, and the program's
   stand is where it starts for real.»).
- **26.** 2026-12-09: release tags `v*` may be pushed within this program,
   the first release `v0.1.0` (the owner: «добро на теги даю в контексте
   этой задачи, старт с версии 0.1.0»).
- **27.** 2026-12-10: a whole test suite runs only in the gate: `test:unit`
   takes a filter as `test:acceptance` does, since the suites grow with every
   surface and a whole run in a session would turn into a blocker. Formatting
   is the commit hooks', which add their fixes to the commit; the linter is
   the gate's, which applies its own fixes and gives the rest as one list to
   the next session (the owner: «то, что агент гоняет весь тест сьют - это
   так-то тоже косяк», «я прошу гонять не все тесты намеренно», «те что
   дешево может поправиться "само" - ок, а там где надо уже ручки марать - я
   б хотел чтобы 1 списком потом пришло и поправилось»).
- **28.** 2026-12-10: the budgets of time hold for a run on the local machine; on
   GitHub, whose runner is weaker, a run gets a higher one, 15 minutes, the
   acceptance tests included (the owner: «бюджеты что есть указываются для
   локального сетапа, на gh же норм выставить таймаут/бюджет выше (15 мин),
   ибо там машина слабее, c учетом акцептанс тестов»).
- **29.** 2026-12-11: the outside reads of a staging's run are asked again after
   a short fault (one 5xx, one 429, one silence), as the registry's check is:
   the polls of a build in Cloud Build, the tag and the download of an asset
   bundle, the reads of Cloud Run, the secrets, the shared states and GitHub's
   archives (the owner, asked «Повторять ли после короткого сбоя (один 5xx,
   429 или тишина) и остальные внешние чтения staging: опрос сборки в Cloud
   Build, тег и скачивание бандла, чтения Cloud Run, секреты, общие состояния,
   архивы GitHub?»: «да»).
- **30.** 2026-12-11: a staging recovers from a fault of the Store in the middle
   of a step as it does from the death of its process: the next start goes on,
   up to three starts (the owner, asked «Восстанавливать ли staging после сбоя
   Store посреди шага так же, как после падения процесса (следующий запуск
   продолжает, до трёх запусков)?»: «править»).
- **31.** 2026-12-11: the download of the OpenTofu or Terraform binary from its
   publisher is asked again after a short fault, as the reads of decision 29
   are (the owner, asked «Повторять ли после короткого сбоя и скачивание
   бинарника OpenTofu/Terraform у издателя? Его не было в вашем списке.»:
   «повторять»).
- **32.** 2026-12-11: decisions 29 and 30 hold for the runs of long-lived roots
   too, their plans and their applies (the owner, asked «Распространить ли
   повторы чтений и восстановление после сбоя Store на прогоны долгоживущих
   корней (plan и apply)?»: «да»).
