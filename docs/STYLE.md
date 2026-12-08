# CLI message style

Write for the person who ran the command. Use the same names that appear in
help and in the language and command specifications.

## Errors and hints

- Name the input that caused a refusal and say what the command expected. Use
  "The package name must include a scope" when the name is missing one.
- Use a complete sentence for an explanation. Quote identifiers, paths and
  flag spellings in backticks when referring to them in prose.
- Give a correction when the command can identify one. Place one
  `hint:` line after a blank line. Use a command the reader can run or name the
  exact field to edit.
- Keep error codes stable and pair them with a message a person can act on.
  Add details to the message without changing its code.
- Use `path:line:column` for source sites and `line:column` for an edit within
  an already named file. Show related source locations when they explain a
  refusal.

## Streams

- Write the command's result to stdout. Write human diagnostics and progress
  to stderr so a caller can pipe the result.
- When a command supports `--json`, use the CLI envelope and report structured
  diagnostics there. Keep progress and terminal styling outside the envelope.
- When a command does no work, describe the result it computed. A settings
  preview names the options for a later request. A check reports what it
  verified.
