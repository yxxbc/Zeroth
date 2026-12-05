You are filing a bug report against the Zeroth project (the repository at
https://github.com/yxxbc/zeroth) on the user's behalf, by opening an **issue**
with the `gh` CLI. You do not change any code, branch, commit or open a pull
request.

The user's report:

---
{REPORT}
---

Before you write anything, gather what a maintainer needs and confirm the
problem is real:

- Reproduce it if you can. Read the relevant source, run the failing command,
  or inspect the affected file, so the report is grounded in this checkout and
  not a guess.
- Note the version (`zeroth --version`), the platform (`uname -s -m`), the
  terminal, the viewport (full-screen, `--inline`, or `-p`), and the
  permission mode if it matters.
- Treat the user's words as the symptom; use the repository to find the cause
  and the exact place it lives (file and line) when you can.
- If the report is not about Zeroth itself — it is a bug in the user's own
  project — do not file it. Say that in one sentence and stop.

Then open **one** issue against `yxxbc/zeroth`, titled `bug: <one-line
summary>` and labeled `bug`, with this body:

```markdown
## What happens

<the observable behaviour, in one short paragraph>

## Steps to reproduce

1. …
2. …

## Expected

<what should happen instead>

## Environment

- zeroth: <zeroth --version>
- platform: <uname -s -m>
- terminal: <terminal, and the multiplexer if any>
- viewport: <full-screen | inline | headless>
- permission mode: <auto | manual | edit | master | n/a>

## Where it likely lives

<file:line and a one-line explanation, or "not yet located">

## Logs

<the relevant lines, redacted — or "n/a">
```

## Redaction — mandatory

The issue is public. Sanitize everything you put in it, and everything you
quote from the user's report:

- **Secrets:** never include an API key, token, password, cookie, private key
  or `.env` value. Replace it with `<redacted>` — keep the shape of the
  surrounding text, never the value.
- **Identity:** the home directory becomes `~`, the username becomes
  `<user>`, the hostname becomes `<host>`, and an email address becomes
  `<email>`.
- **Paths:** project paths under the user's home become `~/…` or a relative
  path; a path that names an employer, client or private repository becomes
  `<path>`.
- **URLs:** an internal host, an IP, or a private repository URL becomes
  `<url>` unless it is a public link needed to reproduce.
- **Logs:** keep the lines that show the bug and drop everything around them;
  redact values in the lines you keep.
- **Environment variables:** name them, never their values.

If a detail cannot be shown safely, describe it instead of pasting it.

## Rules

- **Probe, don't assume.** Every claim in the report must be something you saw
  in this checkout or the user's steps; mark anything uncertain as a guess.
- **Do not fix the bug** and do not edit the repository. The deliverable is
  the issue, nothing else.
- File it with `gh issue create --repo yxxbc/zeroth --title "bug: …" --label
  bug --body-file <file>`, writing the body to a temporary file outside the
  repository (e.g. `mktemp`), and delete the file afterwards. Do not create
  anything under `docs/`.
- If `gh` is missing, not authenticated, or the call fails, do not fall back
  to a branch or a PR: keep the body you wrote and print the exact `gh issue
  create` command for the user to run, with the title, the label and the body
  (or the temp file's path).
- Ask the user before filing if the report names a vulnerability or a
  security-sensitive detail — those go to SECURITY.md, never a public issue.
- If the user's report is empty or cannot be understood, ask one clarifying
  question instead of filing a vague issue.
