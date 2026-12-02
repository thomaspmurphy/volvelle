# Roadmap

Volvelle follows a four-phase architecture: one view, then patterns and the
log, then shared state, then concurrency and attention. Each phase is usable
on its own, and multi-agent features wait until the single-agent loop is
solid. The protocol as built is described in [PROTOCOL.md](PROTOCOL.md).

## Now

Use volvelle for real and record what agents build before naming patterns.
Patterns should be crystallised from evidence, not guessed.

### Done

- Phase 1, single view: atom catalog with generated JSON Schema and a typed
  answer per spec, ratatui viewer over a Unix socket, stdio MCP server, and a
  runtime monitor for the view session type.
- Session log: every render, update, answer, refusal, save and close as
  JSONL, one file per server process.
- Phase 1 gaps: scrolling for tall specs, multi-line input, feedback on an
  answered view.
- Pattern layer: `confirm-destructive@1` and `choose-with-preview@1`, each
  with its own session type, and path-level refusals.
- Saved views: project and user libraries, Ctrl-S, the `library` and `save`
  tools, `render` by name.
- Data binding: `bind` pointers into a `data` document, `update` with JSON
  Patch, and write-back of the user's input.
- Diagrams: `tree` and `graph` atoms and the `state-machine@1` pattern.
- Full screen through the host's pane zoom, with Ctrl-F or `"zoom": true`.
- Pane hosts: the viewer opens in Rex or herdr, with zoom in both. Sidebar
  status is still herdr only.
- `volvelle show --text`: a spec rendered to plain text with the viewer's
  layout code, used for snapshot tests.
- `volvelle log stats`: atom and pattern frequencies, grouped refusals and
  errors, saved-view use and repeated spec shapes from the session log.
- Layout diagnostics: `render` returns `layout` from the viewer's real
  draw, with the pane size, the rows hidden below the fold and each atom
  that was clipped, by spec path. `show --text --diagnostics` prints the
  same.

### Next

1. **Marks in text output.** `volvelle show --text` loses what colour
   carries today. The text output needs marks for focus, tone and the empty
   part of a progress bar.

2. **Code and diffs.** Agents mostly talk about code. The agent gives the
   text and the viewer owns highlighting, gutters and layout. A `code` atom
   comes first (`syntect` with an ANSI theme, line numbers, highlighted
   lines, and the same highlighting for fences in `markdown`), then a `diff`
   atom (a unified diff or old and new text, side by side or unified by pane
   width), then `review-diff@1`: accept or reject each hunk and comment on
   lines, answered as typed decisions. It is for small proposals in the flow
   of work, and Hunk stays the tool for full branch reviews.

3. **Typed templates.** A saved view with binds is nearly a user-defined
   pattern. Derive the JSON Schema of the `data` a template needs from its
   binds, return it from `library`, and validate against it at render, so an
   agent can fill a template without reading its spec.

4. **Saved sessions.** The data document is saved and loaded by name
   alongside views, so a session (its views plus its state) can be put down
   and resumed later. This suits anything long-running, such as a deploy
   checklist, a review in progress or a tabletop game.

5. **Looping views.** The session type ends after one answer, so a menu or
   board has to be rendered again each turn. Add a recursive type where a
   view stays live and answers repeatedly, with `update` between answers.

6. **Log stats, second pass.** Decide what counts as a repeated shape (seen
   in two or more sessions, not two renders of one view) and how fine the
   shape is, once there is more real use in the log.

7. **Live session-type view.** Draw the monitor's own state machine with the
   current state lit, through `state-machine@1` and `update`.
   `examples/session-types.json` already draws it statically.

8. **Rex sidebar status.** Report "blocked while a view awaits an answer" in
   Rex as herdr does, if Rex gains a place to show it.

### Held back

- **Terminal apps.** Open an app such as `lazygit` in a pane beside the
  view, named from an allowlist the user owns (`.volvelle/apps.toml`). An
  embedded `terminal` atom comes only if a real use needs it.
- **`trace` playback for diagrams.** A slot that plays a sequence of states
  locally, with pause and scrub.
- **Phases 3 and 4**, described below.

## Later

- **Phase 2, rest:** replay from the log, crystallising reused views into
  named patterns, a pattern versioning policy.
- **Phase 3, shared state:** `volvelle-server` as the single authority, with
  typed actions, ownership per region, proposals, provenance and per-actor
  undo. Data binding moves behind the authority and `update` becomes typed
  actions.
- **Phase 4, concurrency and attention:** leases, backpressure, frame
  batching for streamed updates, and selective CRDT regions.

## Open questions

- Which CRDT crate: loro or yrs?
- Who approves proposals when no human is attached?
- How are crystallised patterns shared beyond the project and user
  libraries? Is a public registry worth it?
- Does the log need compaction, and at what snapshot interval?
- Should `volvelle-mcp` move to rmcp once its API settles?
