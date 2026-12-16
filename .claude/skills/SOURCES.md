# Where these skills come from

Skill files only (Markdown and one JSON metadata file). No scripts or hooks were copied.

| Skills | Source | Commit | License |
|---|---|---|---|
| coding-guidelines, unsafe-checker, m01-ownership, m02-resource, m03-mutability, m04-zero-cost, m05-type-driven, m06-error-handling, m07-concurrency, m09-domain, m10-performance, m11-ecosystem, m12-lifecycle, m13-domain-error, m15-anti-pattern | github.com/actionbook/rust-skills (`skills/`) | 5c40d3a | MIT |
| rust-engineer | github.com/jeffallan/claude-skills (`plugin/skills/rust-engineer`) | 06f89ec | MIT (see rust-engineer/LICENSE) |
| rust-build, rust-debugging, rust-memory, rust-processes, rust-testing | github.com/Dankosik/rust-cli-skills (`skills/`) | aafca33 | MIT (LICENSE in each folder) |

Local changes:
- unsafe-checker/SKILL.md: removed the opening instruction to print an ASCII-art banner.

Left out on purpose: rust-router (claims every Rust question and routes to skills we don't ship),
domain-* (web, fintech, embedded, etc.), core-* and tool-driven skills (they run external tools),
m14-mental-model (learning aid), and the CLI-only skills from rust-cli-skills (cli-interface,
cli-testing, io, filesystem, distribution) plus its errors, concurrency, performance, design,
implement and idiomatic skills, which overlap the ones above.

Also enabled for this repo in `.claude/settings.json`: the official `rust-analyzer-lsp` plugin
(Anthropic, claude-plugins-official). It needs the rust-analyzer binary:
`rustup component add rust-analyzer`.

Note: coding-guidelines suggests parking_lot / crossbeam over std. This project uses std's
Mutex and mpsc unless profiling shows a reason to switch (see CLAUDE.md).
