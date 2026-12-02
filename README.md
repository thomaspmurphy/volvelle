<p align="center">
  <img src="docs/images/volvelle.jpg" width="320" alt="A hand-coloured lunar volvelle from Peter Apian's Astronomicum Caesareum, 1540">
</p>

<h1 align="center">volvelle</h1>

A combinatorial terminal UI for agents. An agent composes an interface from a
fixed catalog of atoms; a ratatui viewer renders it in a pane beside the
agent and returns the human's answer as typed JSON.

A volvelle is a paper wheel of rotating discs, used from Llull to Kircher to
generate new combinations from fixed tables. The one above is from Peter
Apian's *Astronomicum Caesareum* (1540), public domain, Houghton Library via
[Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Houghton_Typ_520.40.150_-_Astronomicum_Caesareum,_1540_-_f2r.jpg).

![An RPG played with an agent through volvelle](docs/images/rpg.png)

*A tabletop RPG run by Claude Code, with the scene and a list of actions drawn by volvelle on the right.*

<p align="center">
  <img src="docs/images/demo-form.svg" alt="An agent asks for a crate name and two options; the user types, toggles and submits">
</p>

*A form answered in the viewer. Once sent, the view locks until the agent renders again.*

## Install

```sh
cargo build --release
claude mcp add volvelle -- "$PWD/target/release/volvelle-mcp"
```

`volvelle-mcp` looks for the `volvelle` binary next to itself, then on `PATH`.
Override with `VOLVELLE_BIN`. While developing, `scripts/install-dev.sh`
installs both binaries into `~/.cargo/bin`; run `/mcp` in Claude Code
afterwards to reconnect.

## How it works

The agent talks to `volvelle-mcp`, a stdio MCP server that opens the viewer
in a pane on the first render. Each view follows one protocol, checked at
runtime: `render` it, `update` its data or re-render as often as needed, then
call `wait_event` for its one answer. A call out of order is refused with the
moves allowed next.

The viewer opens beside the agent in Rex or herdr. Rex is used when
`REX_SESSION` is set, otherwise herdr. Full-screen zoom works in both, and
the sidebar status is herdr only.

A spec is a tree of atoms:

```json
{"type": "box", "title": "Deploy", "children": [
  {"type": "select", "id": "env", "label": "Environment", "options": ["staging", "prod"]},
  {"type": "toggle", "id": "migrate", "label": "Run migrations"},
  {"type": "button", "id": "go", "label": "Deploy", "tone": "accent"}
]}
```

`render` returns the JSON Schema of the answer, and `wait_event` returns
exactly that shape:

```json
{"type": "submit", "view": "deploy", "button": "go",
 "values": {"env": "prod", "migrate": true}}
```

- **Patterns** are named, versioned compositions with a typed answer and
  their own protocol: `confirm-destructive@1`, `choose-with-preview@1` and
  `state-machine@1`.
- **Saved views** are specs kept by name, per project or per user, with
  Ctrl-S in the viewer or the `save` tool, and rendered again with
  `{"saved": "<name>"}`.
- **Data binding** lets an atom `bind` a JSON Pointer into a `data` document
  instead of holding its content, so `update` redraws a view with a small
  patch.

The full reference is in [docs/PROTOCOL.md](docs/PROTOCOL.md): session
types, refusals, pattern slots, bind rules, the libraries, keys and
environment variables.

## Atoms

| Atom | Purpose |
| --- | --- |
| `box` | Lays out children in a row or column, with an optional border and title |
| `text` | A line of text with tone, weight and alignment |
| `markdown` | Rendered Markdown |
| `table` | Headers and rows |
| `list` | Items; selectable with an `id` |
| `tree` | Nested, foldable nodes; selectable with an `id` |
| `graph` | Nodes and edges laid out by the viewer, with a highlighted current node |
| `input` | A text field, single or multi-line |
| `select` | One or several choices from a set of options |
| `toggle` | A boolean |
| `button` | Submits every field |
| `progress` | A gauge from 0.0 to 1.0 |
| `divider` | A rule with an optional title |

Atoms state intent. The viewer owns sizing, focus order and colour.

## Commands

- `volvelle view --socket PATH [--project DIR]` serves specs over a Unix
  socket. This is what `volvelle-mcp` starts.
- `volvelle show spec.json [--data data.json]` renders one file and prints
  the answer. Try `volvelle show examples/deploy.json`.
- `volvelle schema` prints the catalog as JSON Schema.

- `volvelle show spec.json --text [--width N] [--height N]` draws the view
  once with the viewer's own layout code and prints it as plain text, with no
  terminal needed. Use it to preview a spec in a log or a test.
  Add `--diagnostics` to print the `layout` object that `render` returns
  (pane size, hidden rows, clipped atoms) to stderr.
- `volvelle log stats [--dir DIR] [--json]` summarises the session logs:
  atom and pattern frequencies, saved-view use, refusals and errors grouped
  by message, and spec shapes rendered more than once, which are candidates
  for named patterns.

## Status

One agent, one view, with patterns, saved views and data binding. Shared
state between several agents is not built. See
[docs/ROADMAP.md](docs/ROADMAP.md) for what is done and what comes next.
