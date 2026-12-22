# aoc-runtime

[![CI](https://github.com/antoniosubasic/aoc-runtime/actions/workflows/ci.yml/badge.svg)](https://github.com/antoniosubasic/aoc-runtime/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/aoc-runtime.svg)](https://crates.io/crates/aoc-runtime)
[![downloads](https://img.shields.io/crates/d/aoc-runtime.svg)](https://crates.io/crates/aoc-runtime)
[![license](https://img.shields.io/crates/l/aoc-runtime.svg)](LICENSE)

A runtime automation tool for [Advent of Code](https://adventofcode.com). It
works out which puzzle you mean from the directory you are standing in,
scaffolds the project, downloads the input, runs your solution and submits the
answers it prints. With an LLM endpoint configured, it can also turn the
puzzle's own examples into tests — see [Sample tests](#sample-tests).

```console
$ cd ~/projects/aoc/2024/day07/rust
$ aoc
123456789
1234567891011
```

Both answers green: both accepted.

## Install

```console
$ cargo install aoc-runtime
```

The binary is called `aoc`. Prebuilt archives for Linux, macOS and Windows are
attached to every [release](https://github.com/antoniosubasic/aoc-runtime/releases).

## Configure

Create `~/.config/aoc/config.yaml`:

```yaml
# required: where your solutions live
template_path: "~/projects/aoc/{{year}}/day{{pad day}}/{{language}}"

# optional: your adventofcode.com session cookie, needed to download inputs
# and submit answers
cookie: "53616c7465645f5f..."

# optional: what `aoc code` launches (default: code)
editor: "code"

# optional: modes to run once another one has succeeded
after:
  init: [open, code]

# optional: an LLM that turns the puzzle's examples into tests
samples:
  endpoint: "http://localhost:11434/v1"
  model: "qwen2.5-coder:14b"

# optional: further files to read settings from
# imports: [private.yaml]
```

| Key | Required | Default | Meaning |
| --- | --- | --- | --- |
| `template_path` | yes | | Path template for a solution directory. A leading `~` is expanded; the result must be absolute. |
| `cookie` | no | none | Session cookie, or a `COOKIE` file beside this one. Without it, `aoc` never contacts adventofcode.com. |
| `editor` | no | `code` | Command run by `aoc code`. |
| `after` | no | none | Modes to run once another has succeeded — see [Running modes after another](#running-modes-after-another). |
| `samples` | no | off | Settings for `aoc samples` — see [Sample tests](#sample-tests). |
| `imports` | no | none | Further files to read settings from — see [Splitting the config](#splitting-the-config). |

To find your session cookie, open adventofcode.com while logged in, and copy
the value of the `session` cookie from your browser's developer tools. It is a
credential: treat it like a password. If you would rather not keep it in a
file, set `AOC_SESSION` instead — it takes precedence over the config file.

To keep the secret out of `config.yaml` — so the config itself can live in a
dotfiles repository — put the cookie on its own in `~/.config/aoc/COOKIE`
instead. It is read only when neither `AOC_SESSION` nor `cookie` supplies one,
and its contents are taken raw, with surrounding whitespace trimmed. A `COOKIE`
file that exists but cannot be read is a warning rather than an error, so it
never stops a command that needs no cookie.

### Splitting the config

`config.yaml` can hand any of its keys to other files by listing them under
`imports`:

```yaml
# config.yaml
template_path: "~/projects/aoc/{{year}}/day{{pad day}}/{{language}}"
imports: [samples.yaml, ~/private/aoc.yaml]
```

```yaml
# samples.yaml
samples:
  endpoint: "http://localhost:11434/v1"
  model: "qwen2.5-coder:14b"
```

* A relative path starts at the [configuration directory](#environment), and a
  leading `~/` is expanded.
* What `config.yaml` sets itself wins over its imports, and a later import wins
  over an earlier one.
* `samples` is merged key by key, and `after` mode by mode: if two files list
  the same mode, only the winning file's list runs.
* An import that is missing or is not valid YAML is an error.
* Only `config.yaml` can import. `imports` in an imported file is ignored with
  a warning.

### Template placeholders

| Placeholder | Expands to |
| --- | --- |
| `{{year}}` | The four-digit year, e.g. `2024` |
| `{{day}}` | The day, unpadded, e.g. `7` |
| `{{pad day}}` | The day, zero-padded to two digits, e.g. `07` |
| `{{language}}` | `rust`, `csharp`, `java`, `python`, `javascript`, `go`, `c`, `cpp`, `ruby` or `bash` |

Whitespace inside the braces is insignificant, so `{{pad day}}` and
`{{ pad day }}` are the same placeholder. `{{year}}` and a day placeholder are
required; `{{language}}` is optional, though without it `aoc` cannot tell your
languages apart when reading the current directory.

The template is used in both directions. It builds the project path, and it is
also compiled into a pattern that recovers the year, day and language *from*
the directory you are in — which is why `aoc` on its own usually does the right
thing.

### Base files

If `~/.config/aoc/base/<language>` exists, `aoc init` copies it over the
generated entry point, so every new project starts from your own boilerplate.
The file is named after the language and carries no extension.

| Language | Base file | Copied to |
| --- | --- | --- |
| `rust` | `base/rust` | `src/main.rs` |
| `csharp` | `base/csharp` | `Program.cs` |
| `java` | `base/java` | `Main.java` |
| `python` | `base/python` | `main.py` |
| `javascript` | `base/javascript` | `main.js` |
| `go` | `base/go` | `main.go` |
| `c` | `base/c` | `main.c` |
| `cpp` | `base/cpp` | `main.cpp` |
| `ruby` | `base/ruby` | `main.rb` |
| `bash` | `base/bash` | `main.sh` |

## Usage

```
aoc [OPTIONS] [MODE]...
```

| Mode | What it does |
| --- | --- |
| `run` *(default)* | Build the solution, run it, submit the answers it prints |
| `init` | Create the project directory and scaffold a solution |
| `path` | Print the project directory |
| `code` | Open the project directory in your editor |
| `url` | Print the puzzle URL |
| `open` | Open the puzzle in your default browser |
| `clean` | Remove build output from the state directory |
| `samples` | Turn the puzzle's examples into tests (needs an [LLM endpoint](#sample-tests)) |

| Option | Description |
| --- | --- |
| `-y, --year <YEAR>` | Puzzle year. Defaults to the most recent event. |
| `-d, --day <DAY>` | Puzzle day, `1`–`25` (`1`–`12` from 2025 on). Defaults to today during December, otherwise `1`. "Today" is the date in UTC-5, where puzzles unlock at midnight. |
| `-l, --language <LANGUAGE>` | `rust`, `csharp`, `java`, `python`, `javascript`, `go`, `c`, `cpp`, `ruby` or `bash`. |
| `--no-submit` | Run the solution but do not submit its answers. |
| `--all` | `clean` only: also remove downloaded inputs and cached answers. |
| `--yes` | `clean --all` only: do not ask for confirmation. |
| `--refresh` | `samples` only: extract every part again from the stored page. |
| `--config <FILE>` | Use a specific config file. |
| `-h, --help` / `-V, --version` | |

Neither `url`, `open` nor `clean` needs a language, and `clean` needs no year
or day either - it works on the state directory alone. `--all` and `--yes` are
its own: passing either without `clean` is an error rather than a flag that
quietly does nothing.

Several modes run one after another, in the order given:

```console
$ aoc init code          # scaffold the project, then open it in your editor
$ aoc init run           # scaffold it, then build, run and submit
$ aoc open init code     # read the puzzle, scaffold it, open your editor
```

They share the same year, day and language, and nothing is carried from one to
the next. If one fails the ones after it do not run, and a mode missing its
language is caught before any of them starts.

### Running modes after another

If you always follow one mode with the same others, list them under `after` in
`config.yaml`:

```yaml
after:
  init: [open, code, samples]
```

`aoc init` then scaffolds the project, opens the puzzle in your browser, opens
your editor and extracts the [sample tests](#sample-tests). Any mode can have a
list, and any mode can be in one.

* A list runs in the order given, once its mode has succeeded. `run` succeeds
  when your solution ran, whatever the site said about its answers.
* `open` and `code` do not wait for the browser or the editor, so put `samples`
  after them and you can start reading while the model is still working.
* A listed mode that fails is a warning: the rest of the list still runs, and so
  does whatever else you asked for.
* A listed mode you also typed runs only where you typed it, so `aoc init code`
  opens one editor.
* Listed modes do not bring along lists of their own.
* `--no-submit` covers a listed `run` too. A listed mode that needs a language
  needs it even if the mode you typed does not.

### Cleaning up

`aoc clean` empties the state directory. On its own it removes build output,
which is free to throw away because the next `aoc run` compiles it again:

```console
$ aoc clean              # remove every build
$ aoc clean --all        # also remove downloaded inputs, cached answers, stored pages and samples
```

`--all` is a bigger deal than it looks. Deleting an input means downloading it
again, and deleting an accepted answer means submitting it again, so `aoc` asks
before doing either. Pass `--yes` to answer in advance; without a terminal to
ask on and without `--yes`, `aoc clean --all` refuses rather than guessing. With
nothing downloaded and nothing accepted there is nothing at stake, so it asks
nothing and a scripted `aoc clean --all` keeps working.

Two things it will never remove:

* the record of when the last request was made, so the five second gap between
  requests keeps holding across invocations;
* anything outside its own state directory. `rust` and `csharp` build inside
  the project, into the `target/` and `bin/` their own tooling owns, so those
  are `cargo clean` and `dotnet clean`'s business, not `aoc`'s.

### Sample tests

Every puzzle explains itself with an example or two, and the answers it states
for them make good tests. Reading them off the page is not something markup can
do reliably — nothing marks which block is an input, which value is its answer,
or that the example runs on a smaller grid than the real thing — so `aoc
samples` asks an LLM you configure, then checks what it said against the page
before writing anything.

```yaml
samples:
  endpoint: "http://localhost:11434/v1"   # any OpenAI-compatible API
  model: "qwen2.5-coder:14b"
  parameters: auto      # auto | skip
  modified: keep        # keep | drop
  attach_input: true    # send the opening lines of your input along
```

| Key | Default | Meaning |
| --- | --- | --- |
| `endpoint` | none | Base URL of an OpenAI-compatible API: Ollama, LM Studio, llama.cpp, vLLM, OpenRouter or OpenAI itself. Without it and `model`, `aoc samples` refuses and nothing is written. |
| `model` | none | The model the endpoint should use. |
| `parameters` | `auto` | What to do with an example that needs a value the real input does not, like 2024 day 14's 11×7 grid. `auto` passes it as an argument — the example's value in the test, the real one from `main`. `skip` writes the test as `#[ignore]`d with a note, and leaves it to you. |
| `modified` | `keep` | What to do with an example the LLM had to rewrite, so it does not appear in the puzzle as it is — such as one given in prose and rebuilt in the input's format. `keep` writes it with a comment saying so; `drop` leaves it out. |
| `attach_input` | `true` | Send the first ten lines of your real input (each cut to 200 characters) and its line count, so the model can see what an input looks like. |

The key for a hosted endpoint goes in `AOC_LLM_KEY` or a `LLM_KEY` file beside
`config.yaml`, never in the config itself. Note that `attach_input` sends part of
your personal input to whichever endpoint you configured; puzzle inputs are not
meant to be shared, so set it to `false` if the endpoint is not one you run
yourself.

`aoc samples` writes Rust tests only for now. It:

1. downloads the puzzle page — once for part one, and once more after part
   one's answer has been accepted, never again after that;
2. asks the model for each newly visible part's examples and their answers;
3. keeps an example only if its answer appears in that part's text, puts back
   any spacing the model lost from a block it copied, and drops answers drawn
   as pictures;
4. writes the inputs to `$XDG_STATE_HOME/aoc/samples/<year>-<day>/` and links
   them as `samples/` beside `input.txt`, then generates `src/samples.rs` with
   one `#[test]` per example;
5. has the model move the code in `src/main.rs` into the one function those
   tests call, `solve`, unless it is there already.

`solve` takes the input, plus any parameters the examples need, and returns
what `main` prints: a line per part, part one first. A test looks only at its
own part's line, so part one's keep passing while part two is still missing.

```rust
use std::fs;

fn solve(input: &str) -> String {
    todo!()
}

fn main() {
    let input = fs::read_to_string("../input.txt").unwrap();
    println!("{}", solve(&input));
}
```

Save this as your [base file](#base-files) and new projects start out with
`solve`. The model then edits `src/main.rs` only when an example needs a
parameter; otherwise `aoc samples` just adds the line that declares the tests.

Turning the feature on means agreeing to that edit. The model is told to change
nothing but what `solve` needs, and a reply without a `solve` the tests can call
is refused, leaving the file as it was. If `src/main.rs` has a `solve` of your
own with another signature, `aoc samples` shows it and asks before it lets the
model rename it; with no terminal to ask on it stops instead. If you save
`src/main.rs` while the model is rewriting it, your version is kept and `aoc
samples` asks to be run again.

To extract samples for every new project, list `samples` [after
`init`](#running-modes-after-another).

Every test runs all of `solve`, so an example meant for part two must not make
part one's code panic.

Run it again after solving part one to add part two's tests — part one's are
left as they are — and run the tests with `cargo test`. It knows part one is
solved from the answer `aoc run` recorded; if you submitted on the website
instead, one `aoc run` records it. `--refresh` re-reads the stored page for
every part, which costs model calls but no request to the site.

`aoc samples` never overwrites what it did not write: if the day already has a
`samples` of your own, or `src/samples.rs` is a module you wrote, it stops before
asking the model anything and names the path in the way.

The sample inputs and the generated tests' answers are puzzle text. If your
solutions are in a public repository, add `samples/` to its `.gitignore`
alongside `input.txt`.

### How values are resolved

For each of year, day and language, in order:

1. the command line argument, if given;
2. the value recovered from the current directory via the template;
3. a date-based default (the most recent event; today's day during December,
   otherwise day 1). Language has no default. Dates follow UTC-5, Advent of
   Code's own clock, so a new year and a new day both begin when its puzzle
   unlocks, not at your local midnight.

The day is checked against the year it belongs to: events up to 2024 run 25
puzzles, and from 2025 on they run 12. A day past the end of the event is a
usage error when you ask for it explicitly, and simply ignored when it came
from the working directory.

So from `~/projects/aoc/2024/day07/rust`, a bare `aoc` runs 2024 day 7 in Rust.
From `~/projects/aoc/2024`, `aoc -d 7 -l rust` fills in the rest.

### The answer protocol

Print your answers to stdout, one per line — part one first:

```
123456789
1234567891011
```

* **One line** → submitted as part one.
* **Two lines** → submitted as parts one and two.
* **Anything else** (no output, three or more lines, a blank line) → printed
  verbatim and nothing is submitted.

Correct answers print green and rejected ones red, with whatever else the site
said — that the answer is too high or too low, or how long to wait before trying
again — on stderr. An answer the site declined to judge at all prints yellow:
either something was submitted too recently, or it was not asking for an answer
to that part. A wait stops the run there, so the second part is not spent on a
submission that is certain to be refused.

Use stderr freely for progress or debugging: it passes straight through and
never affects submission.

An answer that has been accepted is remembered under `$XDG_STATE_HOME/aoc`, so
re-running a solved puzzle verifies locally instead of submitting again. Puzzle
inputs and build output are kept there too — see [Inputs](#inputs) and
[Build output](#build-output).

### Per-language commands

A compiled language is built optimized once and then executed directly, with no
build tool left in the loop.

| Language | Scaffold | Build | Run |
| --- | --- | --- | --- |
| `rust` | `cargo init --bin` | `cargo build --release` | the binary in `target/release` |
| `csharp` | `dotnet new console` | `dotnet build -c Release` | the launcher in `bin/Release` |
| `java` | *(creates `Main.java`)* | `javac -d …` | `java -cp … Main` |
| `go` | `go mod init` | `go build` | the built binary |
| `c` | *(creates `main.c`)* | `cc -O2` | the built binary |
| `cpp` | *(creates `main.cpp`)* | `c++ -O2` | the built binary |
| `python` | *(creates `main.py`)* | — | `python3 main.py` |
| `javascript` | *(creates `main.js`)* | — | `node main.js` |
| `ruby` | *(creates `main.rb`)* | — | `ruby main.rb` |
| `bash` | *(creates `main.sh`)* | — | `bash main.sh` |

`c` and `cpp` go through `cc` and `c++`, so they use whichever compiler your
system installed. `python` falls back to `python` where there is no `python3`,
and `javascript` to `nodejs`. `go mod init` writes only a `go.mod`, so a `go`
project starts from your `base/go` file — see [Base files](#base-files).

Nothing a build produces is written into your project — see
[Build output](#build-output). Whatever it takes to run it, a solution is always
executed from its project directory, so it should read its input from
`../input.txt` — one input per day, shared across languages.

### Inputs

An input is personal, permanent and unchanging, so `aoc` downloads each one
exactly once and keeps it under `$XDG_STATE_HOME/aoc/inputs`. The `input.txt`
beside your project is a symbolic link into that directory, written whenever a
project is missing one.

The practical effect is that the download survives the solutions tree. Delete a
project, re-scaffold a day, move `~/projects/aoc` somewhere else or clone it
onto a second machine, and the next `aoc run` links the input back rather than
asking the site for it again. (On Windows, where creating a link needs developer
mode, `aoc` copies the cached input instead — the download still happens only
once.)

To force a fresh download, delete the cached copy and run again; for 2024 day 7
that is `$XDG_STATE_HOME/aoc/inputs/2024-07.txt`. Deleting only the project's
`input.txt` re-links it and contacts nothing.

### Build output

Compiling a solution should not leave anything lying around your solutions tree.
Where the output goes depends on whether the language already has a directory of
its own for it.

`java`, `go`, `c` and `cpp` are compiled by hand, so their output goes to
`$XDG_STATE_HOME/aoc/builds/<year>-<day>/<language>` — for 2024 day 7 in C, the
binary is `$XDG_STATE_HOME/aoc/builds/2024-07/c/bin`. Nothing is written beside
your sources.

`rust` and `csharp` build where their own tooling expects, into `target/` and
`bin/` inside the project. Redirecting those elsewhere buys nothing: your editor
builds into the conventional directory regardless, so the project would end up
with one anyway plus a second copy in the state directory. Cargo writes a
`.gitignore` covering `target/` when it scaffolds; for C# add `bin/` and `obj/`
to your solutions tree's ignore file.

Either way the solution is executed directly, with the build tool used only as a
fallback. Build output is rebuilt on every `aoc run` and is safe to delete at any
time — deleting a project reclaims its own, though nothing prunes the state
directory for you.

## Environment

| Variable | Effect |
| --- | --- |
| `AOC_SESSION` | Session cookie; overrides `cookie` in the config file and the `COOKIE` file. |
| `AOC_LLM_KEY` | API key for the `samples` endpoint; overrides the `LLM_KEY` file. |
| `AOC_CONFIG_DIR` | Configuration directory; overrides the default location. |
| `XDG_CONFIG_HOME` | Used as `$XDG_CONFIG_HOME/aoc` when set. |
| `XDG_STATE_HOME` | Where puzzle inputs, compiled binaries, accepted answers, puzzle pages, samples and the request throttle are kept. |
| `NO_COLOR` | Disables coloured output. |

The configuration directory is the first of `--config`'s parent directory,
`$AOC_CONFIG_DIR`, `$XDG_CONFIG_HOME/aoc`, or `~/.config/aoc`. The `base`
directory and the `COOKIE` file are looked for there too. A relative `--config`
path is resolved against the current directory, so `--config config.yaml` makes
the directory you are standing in the configuration directory.

Data goes to stdout and diagnostics go to stderr, so `cd $(aoc path)` is safe.

## Automation etiquette

This tool follows the Advent of Code
[automation guidelines](https://www.reddit.com/r/adventofcode/wiki/faqs/automation).
Nothing here polls, scrapes or runs on a schedule — a request is made only when
you run `aoc` — and the requests that are made are governed as follows.

- **Every request identifies this tool**, naming the project, its version and
  an address to reach its author. The identification is baked into the one HTTP
  client `LiveClient` builds, so no request can go out without it.
- **Outbound calls are throttled** by `Throttle::acquire` in
  `src/aoc/throttle.rs`, which holds a minimum gap of five seconds between
  requests. It wraps the HTTP transport itself rather than the call sites, so
  every request passes through it — including the one the client makes on its
  own to check an answer against a part that turned out to be solved already.
  `LiveClient` in `src/aoc/live.rs` is the only code in the crate that contacts
  the site. The moment of the last request is recorded in the state directory,
  so the gap is honoured across separate invocations and not merely within a
  single run.
- **Every input is downloaded at most once** by `App::ensure_input` in
  `src/app.rs`, which asks the site for a day only when `InputStore` in
  `src/aoc/input.rs` does not already hold it. The copy lives in the state
  directory and each project's `input.txt` links to it, so no amount of
  deleting, moving or re-scaffolding projects can cost a second download. To
  retrieve a fresh copy of an input you suspect is corrupted, delete the cached
  file itself; the replacement download is throttled like any other request.
- **Accepted answers are cached** by `FileCache` in `src/aoc/cache.rs`, so a
  part that was already solved is verified against the local record instead of
  being re-submitted on every run.
- **A puzzle page is downloaded at most twice** by `aoc samples` in
  `src/app/samples.rs`: once when none is stored, and once more when the stored
  page shows part one alone and the answer cache records part one as accepted.
  The page is kept in the state directory, so `--refresh` and every other run
  read the stored copy. Nothing else in the tool reads puzzle pages, and the LLM endpoint is a
  separate host that never sees your session cookie.

Please do not work around any of these.

## Development

```console
$ cargo test          # unit and end-to-end tests; no network needed
$ cargo clippy --all-targets
$ cargo fmt --all --check
$ cargo deny check
```

`examples/eval_samples.rs` measures a model's sample extraction over a folder of
saved puzzle pages, and scores it against a hand-checked answer file once there
is one. Both are puzzle text, so keep them out of the repository.

The crate is a library plus a thin binary. The clock, child processes, the
Advent of Code API, the samples LLM and the terminal each sit behind a trait, so the whole tool
is testable without a network, a language toolchain or a real calendar.

Releases are handled by [release-plz](https://release-plz.dev): merging the
generated release pull request publishes to crates.io, tags `vX.Y.Z` and
attaches prebuilt binaries.

## License

[GPL-3.0-only](LICENSE) - version 3 of the GNU General Public License, and
not any later version.
