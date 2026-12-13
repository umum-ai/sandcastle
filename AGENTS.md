# Working on Sandcastle

Read the [rules](engineering/system/rules.md) and
[system overview](engineering/system/overview.md) first. Follow the links
for the area you change.

- Before changing behavior, settings or interfaces, check the
  [owner's decisions](engineering/decisions.md) and
  [open questions](engineering/assumptions.md). Planned work starts from
  the first open item of the [roadmap](docs/roadmap.md).
- For tests and stand fixtures, start with the [test guide](engineering/testing.md).
  For records, packaging and version changes, use the [release guide](engineering/release.md).
- Keep user instructions in the [handbook](docs/SUMMARY.md) and shipped MCP
  skills in [skills/](skills/). Update the [manifest](book-files.txt) when
  public files change. Keep engineering notes and evidence out of the book.

In T3 with the writer plugin enabled, [`.writer-guard`](.writer-guard)
assigns the root README, handbook Markdown (including the index and table
of contents) and `skills/<name>/SKILL.md` to the writer. The coder owns the
remaining files, including engineering guides, examples and checks.
