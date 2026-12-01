# cli@1

`cli@1` reads a program's command line and writes its help, errors and shell completion. It is
pure Hirsel over `std@1` and the toolchain's pin of `hirsel.ai/markdown@1`: no closures, no
derive, no runtime reflection. Its rules follow clap 4
where clap has one, and each departure is listed below.

## Spec

A `Spec` is an arena. `cli.spec(name, about)` starts one, `cli.root(s)` names its root command and
`cli.sub(mut s, at, name, about)` adds a subcommand. Each declarer takes `(mut s, at: Cmd, ...)` and
returns a handle, which is the index of its slot:

| declarer | handle | reads |
|---|---|---|
| `switch`, `negatable` | `Switch` | `--name`, and for `negatable` also `--no-name` |
| `count` | `Count` | `-v` given n times, up to 255 |
| `value` | `Value` | `--name <V>` |
| `integer` | `Int` | `--name <N>`, a signed 64-bit integer |
| `choice` | `Choice` | `--name <V>`, one of a fixed list |
| `many` | `Many` | `--name <V>`, given any number of times |
| `arg` | `Arg` | the next positional word |
| `rest` | `Rest` | every remaining positional word |

`cli.bind_env(mut s, variable)`, `cli.default_to(mut s, text)`, `cli.require(mut s)` and
`cli.global(mut s)` change the flag declared last. A spec that cannot be read unambiguously fails
when it is built: a short name that is a digit (it would read as a negative number) or not an
ASCII letter, `-h`, `-V`, `--help` or `--version` (they are built in), a name declared twice on one
command or under a global flag, a name with a byte other than `A-Z`, `a-z`, `0-9`, `_` and `-`, a
default that is not an integer or not one of the choices, a required positional after an
optional one, or a positional after a rest positional. Long help headings are not offered.

## Parsing

`cli.parse(s, a, source, max_errors)` returns `Run(Matches)`, `Help(Cmd)`, `Version` or
`Failed(Failure)`. Words are read left to right:

- `-vvq` is a cluster; in a cluster a flag that takes a value takes the rest of the word, so
  `-ofile`, `-o=file` (one `=` is dropped) and `-qofile` give `file`, and `-oq` gives `q`.
- `--out=x` and `--out x` give `x`; `--out=` gives the empty value.
- A value starting with `-` must be attached (`--out=-x`), except `-` itself and, for an integer
  flag, a number by clap_lex's `is_number` (`--level -5`). `--out -q` where `-q` is a flag leaves
  `--out` without a value and reads `-q`.
- `--` ends the flags; every later word is positional. A lone `-` is positional.
- Giving a switch or a value twice, or a switch and its negation, is `Repeated`; a count goes on
  counting. A global flag has one value whichever command it is given after.
- A word is a subcommand when it names one before any positional of its command. An unknown
  word where only a subcommand fits is `UnknownCommand`, which stops the scan. Other problems are collected, at most `max_errors`,
  then `More(n)`.
- A flag not on the line takes its environment variable, then its default. An unset, empty or
  denied variable counts as unset; a variable that is not UTF-8 is `Invalid`. A switch reads
  clap's boolish values (`y`, `yes`, `t`, `true`, `on`, `1` and their negatives).
- `-h` and `--help` give `Help` for the command reached; `-V` and `--version` give `Version` on
  the root of a spec with a version.

## Values

`cli.switch_of`, `cli.is_on`, `cli.count_of`, `cli.value_of`, `cli.int_of`, `cli.choice_of`,
`cli.many_of`, `cli.arg_of`, `cli.rest_of` and `cli.command_of` read `Matches`; text comes back as
a view into them. An accessor fails when its handle's slot is out of range or of another kind. A
handle of the same kind from another spec cannot be told apart and reads that slot.

## Errors

`cli.report(s, failure)` writes clap's message for a refused command line: each problem on a line
starting `error: `, then the usage of the command reached and `For more information, try
'--help'.`. Missing flags and positionals share one `the following required arguments were not
provided:` list, and `More(n)` reads `n more errors were left out`. An unknown flag, value or
subcommand gets clap's tip: the candidates whose Jaro similarity (strsim 0.11.1) is above 0.7,
the best one for a flag or a value, every one from lowest to highest for a subcommand. An
unknown flag with no suggestion, on a command with positionals, gets the tip to pass it after
`--`. Text from the command line is written through `cli.sanitize`.

## Help

`cli.usage(s, at)` is the line `Usage: git add [OPTIONS] <PATH>...` and `cli.help(s, at,
term_w)` the page of a command for a terminal `term_w` columns wide: its about, its usage, then
`Commands:`, `Arguments:` and `Options:`. Options list the command's own flags, then the global
flags of the commands above it, then `-h, --help` and, on the root of a spec with a version,
`-V, --version`. A flag's help ends with `[env: NAME]`, `[default: x]` and `[possible values:
a, b]`. The help column is two spaces past the widest name in its section; help wraps at the
terminal's width, and a section whose name column takes over 40% of the width while a help would
not fit beside it puts every row's help on the next line, indented 10, as clap does.

## Completion

`cli.bash_completion(s)` is a bash script for `source <(app completion bash)`. It completes a
command's flags after `-`, a choice flag's choices, file names after another value flag, and
otherwise the command's subcommands, or file names when it has none. Bash expands the word list
of `compgen -W`, so `$(...)` in a choice would run when the flag is completed: a choice that is
empty or has a byte other than a letter, a digit or `_-.:+=@%/,` fails when the script is made.
Other shells are not offered.

## Colour

`cli.color(asked, source, terminal)` decides whether to colour a stream. `Always` and `Never`
from `--color` decide alone. With `Auto`, a non-empty `NO_COLOR` turns colour off, then a
non-empty `CLICOLOR_FORCE` other than `0` turns it on, then `CLICOLOR=0` turns it off, then
`TERM` unset or `dumb` turns it off, and otherwise `terminal` decides. An empty or denied
variable counts as unset, except that a denied `TERM` is not consulted. A program grants
`Env=NO_COLOR,CLICOLOR,CLICOLOR_FORCE,TERM` (`cli.COLOR_VARIABLES`) to have them read; without
an `Env` each counts as denied. `cli.paint(text, style, on)` writes one SGR sequence (bold 1,
dim 2, underline 4, colours 30 to 37 and 90 to 97), the text and `ESC[0m`.

## Sanitize

`cli.sanitize(text)` makes every control a terminal acts on visible: U+0000 to U+001F except tab
and newline, and U+0080 to U+009F, in caret notation (`\r` is `^M`; ESC and the C1 CSI U+009B
are both `^[`), U+007F as `^?`, and the bidirectional controls U+202A to U+202E and U+2066 to
U+2069 as `<U+202E>`. Write file names, response bodies and child output through it.

## Markdown

`cli.plain(text)` writes Markdown help text, such as a long command description, as plain
terminal text. It parses CommonMark with `hirsel.ai/markdown@1`, which the toolchain pins and
vendors (packages.md section 5), and keeps each block's text without its markup: emphasis, code
and link text keep their words, a link drops its destination, a soft break is a space, a hard
break a newline and blocks are one blank line apart. Raw HTML is dropped. Text over 64 KiB, a
million parse steps or nesting 32 deep is refused with the parser's `ParseLimit`. Pass the result
through `cli.sanitize` before writing it.

## Width

`cli.width(text)` counts columns: an escape sequence (CSI, OSC or a two-scalar escape) counts 0,
a control or a scalar of category Mn, Me or Cf counts 0, a scalar whose East_Asian_Width is W
or F counts 2 and any other counts 1, Ambiguous included. There is no grapheme segmentation. The
wide table is generated by `core/tools/cli_width_table.py` from a pinned EastAsianWidth.txt, and
a law fails when std's Unicode version moves past it.

## Tables

`cli.table(out, head, rows, pipe_header, color_on)` writes the whole table in one call.
Build rows with `cli.table_cell(text)`, or construct a `TableCell` to request a style
or keep a field at full width. Pass an empty list for no header.

On a terminal, the table reads `stdout.size(out)` once and uses 80 columns if it gives
no size. It reserves two spaces between columns and room for fixed fields. Short
columns take their natural width, the other columns share the space, and spare
columns go to truncated fields from left to right. Truncation uses display width
and adds `...` when the field has at least five columns. Styling follows padding
and truncation.

On a pipe, each row ends in LF and columns are separated by one tab. A header is
written when `pipe_header` is true. Fields escape tab, LF and backslash as `\t`,
`\n` and `\\`. The terminal form also spells field tabs and newlines visibly so
they stay within a row. Both forms run `cli.sanitize` on each field.

## Diagnostics and writes

`cli.error(err, text, status, color_on)` writes to stderr and returns the chosen
`Error(Exit(status))`. `cli.warning` and `cli.hint` write to stderr and return any
write error to the caller. All three sanitize the text and can style their prefix.
`cli.check_path(filename)` checks the spelling of names relative to a granted `Dir`
and gives a diagnostic for absolute paths, parent traversal and other invalid
components. The directory capability checks access when it opens a path.

`cli.write_out(out, text)` and `cli.table` return the stdout `WriteError`, including
the number of bytes written. A writer loop propagates `Closed` to `main`, where it
can exit successfully when the consumer has gone away. For example, `main` can
match `Error(e)`, handle `Closed` in `e.error`, and return `Ok(())`. Other
write errors can still become a nonzero status.

## Prompts

Create `cli.prompt_input(i, max_bytes)` from `Stdin` and pass it by `mut` to each
prompt. It retains any bytes buffered for later lines.
`cli.prompt_line(mut reader, err, text, no_input)` writes a sanitized prompt to
stderr and reads one UTF-8 line, stripping LF or CRLF. It returns `None` at EOF
and `PromptUnavailable` if stdin is a pipe or `--no-input` is set.
`cli.prompt_secret(i, err, text, uses, no_input)` writes the prompt the same way, then
reads one line with echo off through `stdin.read_secret` and returns it as a `Secret`
with policy `uses`. The program never holds the typed bytes. It returns `None` at EOF,
`PromptUnavailable` as `prompt_line` does, and `PromptSecret(e)` for the read's other
errors, such as `Empty`, `TooLong`, `Busy` or `Policy`. The terminal discards
typed-ahead input when echo goes off, so a line buffered in a reader is not the secret.
`cli.confirm(mut reader, err, question, assume_yes, no_input)` accepts `y` or
`yes` after ASCII trimming and case folding. `--yes` accepts immediately.
Otherwise, EOF, a different answer or unavailable input declines.

## Progress

`cli.progress.start(err, label)` writes an initial frame to a terminal or a
single `label...` line to a pipe. The caller passes the returned state to
`cli.progress.update(mut p, err, clock)` from its work loop and calls
`cli.progress.stop(take p, err)` to clear the terminal line. Use the same
stderr throughout.

The first terminal update reads the clock to start the interval. Subsequent
updates redraw at most once per 100 ms. A pipe needs only the start line.
Progress sanitizes the label, reads the clock only for a terminal, and keeps
the cursor visible. It uses stderr and the passed clock, with no task grant.

## Departures from clap

- A negatable switch shows as `--[no-]color` in help, as git does, instead of clap's two rows.
- There is no `help` subcommand; `-h` and `--help` show the same page, since there is no long
  help.
- `[env: NAME]` does not show the variable's value.
- A row with no help ends at its name, with no padding after it.
- The usage in an error is the command's usage, not one built from the arguments given.
- Help wins over problems found before it on the line.
- A root with positionals and subcommands has one usage line.
- Several problems are reported in one message, one `error:` line each, up to `max_errors`.
