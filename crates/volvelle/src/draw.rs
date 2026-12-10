//! Rendering. The viewer owns layout: atoms take their natural height,
//! interactive lists and selects shrink first when space runs out (they
//! scroll inside), and runs of buttons are laid out as a row. A spec that
//! still does not fit is drawn off-screen at full height and the body
//! scrolls to keep focus in view, so text and tables never lose rows.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Gauge, List, ListItem, ListState, Paragraph, Row,
    StatefulWidget, Table, Widget, Wrap,
};
use volvelle_schema::{
    Align, ButtonNode, ChooseWithPreview, Clip, ConfirmDestructive, Direction, InputNode, Node,
    Pattern, Size, Tone,
};

use crate::app::{self, App, Field, Notice, Prompt};
use crate::graph::{self, layout};
use crate::markdown;
use crate::tree;

pub mod palette {
    use ratatui::style::{Color, Style};

    pub fn muted() -> Style {
        Style::new().fg(Color::DarkGray)
    }
    pub fn accent() -> Style {
        Style::new().fg(Color::Cyan)
    }
    pub fn code() -> Style {
        Style::new().fg(Color::Yellow)
    }
}

pub fn tone(t: Tone) -> Style {
    let color = match t {
        Tone::Normal => return Style::new(),
        Tone::Muted => Color::DarkGray,
        Tone::Accent => Color::Cyan,
        Tone::Success => Color::Green,
        Tone::Warning => Color::Yellow,
        Tone::Error => Color::Red,
    };
    Style::new().fg(color)
}

/// Background of a progress bar's unfilled part. `show --text` draws a
/// track over spaces in this colour, so nothing else may use it as a
/// background.
pub const TRACK: Color = Color::Black;

/// What only colour and style tell the user, recorded at each draw in screen
/// coordinates so `show --text` can spell it out. The viewer never reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    /// The focused atom or button. `name` is a button's label.
    Focus { at: Rect, name: Option<String> },
    /// An empty input's first row, whose first `len` cells show the
    /// placeholder.
    Placeholder { row: Rect, len: u16 },
    /// A tone, a disabled button or a graph's current node, said beside the
    /// first row of `at`.
    Note {
        at: Rect,
        name: Option<String>,
        what: &'static str,
    },
}

impl Mark {
    fn area(&self) -> Rect {
        match self {
            Mark::Focus { at, .. } | Mark::Note { at, .. } => *at,
            Mark::Placeholder { row, .. } => *row,
        }
    }

    fn area_mut(&mut self) -> &mut Rect {
        match self {
            Mark::Focus { at, .. } | Mark::Note { at, .. } => at,
            Mark::Placeholder { row, .. } => row,
        }
    }
}

/// The tones that carry meaning in text output. Accent and muted only
/// emphasise.
fn tone_word(t: Tone) -> Option<&'static str> {
    match t {
        Tone::Success => Some("success"),
        Tone::Warning => Some("warning"),
        Tone::Error => Some("error"),
        Tone::Normal | Tone::Muted | Tone::Accent => None,
    }
}

/// Cells between a table's columns.
const TABLE_GAP: u16 = 2;
/// Width of the `› ` marker beside a selectable row.
const MARKER: u16 = 2;
/// Shrink-first nodes never go below this height.
const MIN_FLEX: u16 = 3;
/// A multiline input grows with its text between these many rows.
const TEXT_ROWS: (u16, u16) = (3, 8);

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [body, status] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
    app.scroll.page = body.height;
    draw_body(frame, app, body, status);
    if let Some(p) = &app.prompt
        && !p.overwrite
    {
        let x = Line::from(prompt_label(p)).width() as u16;
        frame.set_cursor_position((status.x + x.min(status.width.saturating_sub(1)), status.y));
    }
}

fn draw_body(frame: &mut Frame, app: &mut App, body: Rect, status: Rect) {
    let Some(spec) = &app.spec else {
        app.layout = None;
        app.marks.clear();
        let [_, mid, _] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(body);
        frame.render_widget(
            Paragraph::new("volvelle · waiting for a spec")
                .style(palette::muted())
                .alignment(Alignment::Center),
            mid,
        );
        frame.render_widget(status_line(app), status);
        return;
    };
    let (total, cap) = plan(spec, body.width, body.height, app);
    let area = Rect::new(0, 0, body.width, total);
    let mut canvas = Canvas::new(area, cap);
    node(&mut canvas, area, spec, app);

    let target = canvas.focus.filter(|_| !app.scroll.manual).map(|r| {
        // At either end of the focus order, show the rest of that end too.
        let (mut start, mut end) = (r.y, r.bottom());
        if app.focus == 0 && end <= body.height {
            start = 0;
        }
        if app.focus + 1 == app.order.len() && total - start <= body.height {
            end = total;
        }
        (start as usize, (end - start) as usize)
    });
    let offset = follow(
        app.scroll.offset as usize,
        target,
        body.height as usize,
        total as usize,
    ) as u16;
    let rows = body.height.min(total - offset);
    let out = frame.buffer_mut();
    for y in 0..rows {
        for x in 0..body.width {
            out[(body.x + x, body.y + y)] = canvas.buf[(x, offset + y)].clone();
        }
    }
    if let Some(p) = canvas.cursor
        && (offset..offset + rows).contains(&p.y)
    {
        frame.set_cursor_position((body.x + p.x, body.y + p.y - offset));
    }
    app.scroll.offset = offset;
    app.marks = canvas
        .marks
        .into_iter()
        .filter(|m| (offset..offset + rows).contains(&m.area().y))
        .map(|mut m| {
            let r = m.area_mut();
            r.x += body.x;
            r.y = body.y + r.y - offset;
            m
        })
        .collect();
    let mut clipped = canvas.clipped;
    let more = clipped
        .len()
        .saturating_sub(volvelle_schema::Layout::MAX_CLIPPED);
    clipped.truncate(volvelle_schema::Layout::MAX_CLIPPED);
    app.layout = Some(volvelle_schema::Layout {
        pane: Size {
            width: body.width,
            height: body.height,
        },
        content_height: total,
        hidden_rows: total.saturating_sub(body.height),
        clipped,
        clipped_more: more as u16,
    });
    for (id, t) in canvas.tops {
        match app.fields.get_mut(&id) {
            Some(Field::Text { top, .. }) => *top = t,
            Some(Field::Chooser { scroll, .. }) => *scroll = t,
            _ => {}
        }
    }
    for (id, p) in canvas.pans {
        if let Some(Field::Graph(g)) = app.fields.get_mut(&id) {
            g.pan = p;
        }
    }

    let more = match (offset > 0, offset + rows < total) {
        (true, true) => "↑↓ more ",
        (true, false) => "↑ more ",
        (false, true) => "↓ more ",
        (false, false) => "",
    };
    let [hint, right] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(Line::from(more).width() as u16),
    ])
    .areas(status);
    frame.render_widget(status_line(app), hint);
    frame.render_widget(Span::styled(more, palette::muted()), right);
}

/// Rows the current spec takes at `width` when nothing has to shrink or scroll.
pub fn natural_height(app: &App, width: u16) -> u16 {
    app.spec
        .as_ref()
        .map_or(0, |spec| height(spec, width, app, u16::MAX))
}

/// The prompt up to its text cursor.
fn prompt_label(p: &Prompt) -> Vec<Span<'static>> {
    vec![
        Span::styled(" save as: ", palette::accent()),
        Span::raw(p.name.clone()),
    ]
}

/// The Ctrl-S prompt: `save as: <name>  [project|user]`, then any error.
fn prompt_line(p: &Prompt, app: &App) -> Line<'static> {
    let hint = |s: &'static str| Span::styled(s, palette::muted());
    if p.overwrite {
        return Line::from(vec![
            Span::styled(
                format!(" overwrite {:?}? y/n", p.name),
                Style::new().fg(Color::Yellow).bold(),
            ),
            Span::styled(format!(" · in the {} library", p.scope), palette::muted()),
        ]);
    }
    let mut spans = prompt_label(p);
    spans.push(hint("  ["));
    for (i, scope) in app.library.scopes().into_iter().enumerate() {
        if i > 0 {
            spans.push(hint("|"));
        }
        let style = if scope == p.scope {
            palette::accent().bold()
        } else {
            palette::muted()
        };
        spans.push(Span::styled(scope.as_str(), style));
    }
    spans.push(hint("]"));
    match &p.error {
        Some(e) => spans.push(Span::styled(format!(" · {e}"), Style::new().fg(Color::Red))),
        None if app.library.scopes().len() > 1 => {
            spans.push(hint(" · tab scope · enter save · esc cancel"))
        }
        None => spans.push(hint(" · enter save · esc cancel")),
    }
    Line::from(spans)
}

fn status_line(app: &App) -> Line<'static> {
    let hint = |s: &'static str| Span::styled(s, palette::muted());
    if let Some(p) = &app.prompt {
        prompt_line(p, app)
    } else if let Some((_, notice)) = &app.notice {
        match notice {
            Notice::Locked => Line::styled(
                " ✓ already sent · waiting for the agent",
                Style::new().fg(Color::Yellow).bold(),
            ),
            Notice::Saved { name, scope } => Line::styled(
                format!(" ✓ saved {name:?} to {scope} library"),
                Style::new().fg(Color::Green).bold(),
            ),
            Notice::NoLibrary => Line::styled(
                " nothing to save to: set VOLVELLE_USER_LIBRARY or HOME",
                Style::new().fg(Color::Yellow).bold(),
            ),
        }
    } else if app.answered {
        Line::from(vec![
            Span::styled(" ✓ sent", Style::new().fg(Color::Green)),
            hint(" · waiting for the agent · ctrl-s save"),
        ])
    } else if matches!(
        app.focused_field(),
        Some(Field::Text {
            multiline: true,
            ..
        })
    ) {
        Line::from(hint(
            " tab next · shift-tab back · enter newline · esc cancel",
        ))
    } else if let Some(Field::Confirm {
        require: Some(r), ..
    }) = app.focused_field()
        && !app.enabled(app.focused_id().unwrap_or_default())
    {
        Line::from(Span::styled(
            format!(" type {r:?} to enable · shift-tab back · esc cancel"),
            palette::muted(),
        ))
    } else if let Some(Field::Chooser { multi, .. }) = app.focused_field() {
        let toggle = if *multi { "space toggle · " } else { "" };
        Line::from(Span::styled(
            format!(" ↑↓ move · {toggle}J/K scroll preview · enter choose · esc cancel"),
            palette::muted(),
        ))
    } else if matches!(app.focused_field(), Some(Field::Graph(_))) {
        Line::from(hint(" ←↑↓→ move · enter choose · tab next · esc cancel"))
    } else if matches!(app.focused_field(), Some(Field::Tree(_))) {
        Line::from(hint(
            " ↑↓ move · ←→ fold · enter choose · tab next · esc cancel",
        ))
    } else if app.awaiting_input() {
        Line::from(hint(
            " tab next · shift-tab back · space toggle · enter confirm · esc cancel",
        ))
    } else {
        Line::from(hint(if app.zoom.available() {
            " ctrl-s save · ctrl-f zoom · ctrl-c close"
        } else {
            " ctrl-s save · ctrl-c close"
        }))
    }
}

/// Chooses the height to lay the tree out at, and the cap on focusable
/// leaves. A spec that fits takes its natural height. One that fits once
/// shrink-first nodes give way fills the pane. Anything taller keeps natural
/// heights, caps each focusable leaf at the pane so it can be shown whole,
/// and scrolls.
fn plan(spec: &Node, width: u16, view: u16, app: &App) -> (u16, u16) {
    let natural = height(spec, width, app, u16::MAX);
    if natural <= view {
        return (natural, u16::MAX);
    }
    if shrunk(spec, width, app) <= view {
        return (view, u16::MAX);
    }
    let cap = view.max(MIN_FLEX);
    (height(spec, width, app, cap), cap)
}

/// Scroll offset that shows `target` (start and length) in a window of
/// `view` rows over `total`, moving as little as possible from `offset`.
/// A target taller than the window shows its start.
fn follow(offset: usize, target: Option<(usize, usize)>, view: usize, total: usize) -> usize {
    let mut offset = offset;
    if let Some((start, len)) = target {
        offset = offset.max((start + len).saturating_sub(view)).min(start);
    }
    offset.min(total.saturating_sub(view))
}

/// Natural height of a node at the given width, with focusable leaves no
/// taller than `cap`.
fn height(n: &Node, width: u16, app: &App, cap: u16) -> u16 {
    let h = match n {
        Node::Box(b) => {
            let chrome = if bordered(b) { 2 } else { 0 };
            let inner = width.saturating_sub(chrome);
            let body = match b.direction {
                Direction::Column => slots(&b.children)
                    .iter()
                    .map(|s| match s {
                        Slot::One(c) => height(c, inner, app, cap),
                        Slot::Buttons(_) => 1,
                    })
                    .sum(),
                Direction::Row => {
                    let widths = row_widths(inner, b.children.len());
                    b.children
                        .iter()
                        .zip(widths)
                        .map(|(c, w)| height(c, w, app, cap))
                        .max()
                        .unwrap_or(0)
                }
            };
            body + chrome
        }
        Node::Text(t) => wrapped(&text_lines(t.text()), width),
        Node::Markdown(m) => wrapped(&markdown::lines(m.text()), width),
        Node::Table(t) => t.rows().len() as u16 + 3,
        Node::List(l) => l.items().len().max(1) as u16 + 2,
        Node::Tree(t) => {
            tree::rows(t, app).0.len().max(1) as u16 + if t.title.is_some() { 2 } else { 0 }
        }
        Node::Input(i) if i.multiline => {
            let lines = match app.fields.get(&i.id) {
                Some(Field::Text { value, .. }) => value.split('\n').count(),
                _ => i.value().split('\n').count(),
            };
            (lines as u16).clamp(TEXT_ROWS.0, TEXT_ROWS.1) + 2
        }
        Node::Input(_) => 3,
        Node::Select(s) => s.options.len() as u16 + 2,
        Node::Toggle(_) | Node::Button(_) | Node::Progress(_) | Node::Divider(_) => 1,
        Node::Graph(g) => {
            layout::layout(g).height.max(1) as u16 + if g.title.is_some() { 2 } else { 0 }
        }
        Node::Pattern(Pattern::ConfirmDestructive(c)) => {
            confirm_rows(c, width).iter().sum::<u16>() + 2
        }
        Node::Pattern(Pattern::ChooseWithPreview(c)) => {
            let [_, preview] = chooser_split(Rect::new(0, 0, width, 1));
            let inner = preview.width.saturating_sub(2);
            let tallest = c
                .items
                .iter()
                .map(|i| wrapped(&markdown::lines(&i.preview), inner))
                .max()
                .unwrap_or(0);
            (c.items.len() as u16).max(tallest).max(1) + 2
        }
        Node::Pattern(Pattern::StateMachine(s)) => {
            return height(&Node::Graph(s.graph()), width, app, cap);
        }
    };
    if capped(n) { h.min(cap) } else { h }
}

/// Focusable leaves are capped at the pane so they can be shown whole. A
/// confirm-destructive is not a leaf: its parts take focus.
fn capped(n: &Node) -> bool {
    n.id().is_some() && !matches!(n, Node::Pattern(Pattern::ConfirmDestructive(_)))
}

/// Height of a node once every shrink-first node inside it has given way,
/// mirroring [`column`].
fn shrunk(n: &Node, width: u16, app: &App) -> u16 {
    let full = |c: &Node, w: u16| height(c, w, app, u16::MAX);
    match n {
        Node::Box(b) => {
            let chrome = if bordered(b) { 2 } else { 0 };
            let inner = width.saturating_sub(chrome);
            let body = match b.direction {
                Direction::Column => slots(&b.children)
                    .iter()
                    .map(|s| match s {
                        Slot::One(c) if flexible(c) => full(c, inner).min(MIN_FLEX),
                        Slot::One(c) => full(c, inner),
                        Slot::Buttons(_) => 1,
                    })
                    .sum(),
                Direction::Row => {
                    let widths = row_widths(inner, b.children.len());
                    b.children
                        .iter()
                        .zip(widths)
                        .map(|(c, w)| shrunk(c, w, app))
                        .max()
                        .unwrap_or(0)
                }
            };
            body + chrome
        }
        n if flexible(n) => full(n, width).min(MIN_FLEX),
        n => full(n, width),
    }
}

/// Shrink-first nodes: those that scroll inside, so shrinking hides nothing
/// the user cannot reach.
fn flexible(n: &Node) -> bool {
    match n {
        Node::List(l) => l.id.is_some(),
        Node::Select(_) => true,
        Node::Tree(t) => t.id.is_some(),
        Node::Graph(g) => g.id.is_some(),
        Node::Pattern(Pattern::StateMachine(s)) => s.id.is_some(),
        Node::Box(b) => b.children.iter().any(flexible),
        _ => false,
    }
}

fn bordered(b: &volvelle_schema::BoxNode) -> bool {
    b.border || b.title.is_some()
}

fn text_lines(text: &str) -> Vec<Line<'static>> {
    text.split('\n')
        .map(|l| Line::from(l.to_string()))
        .collect()
}

/// Rows `lines` take when drawn as a wrapped paragraph. Counted by the
/// wrapper `Paragraph` renders with, so the reserved height is the drawn one.
fn wrapped(lines: &[Line], width: u16) -> u16 {
    let rows = Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width.max(1));
    rows.min(u16::MAX as usize) as u16
}

fn row_widths(width: u16, n: usize) -> Vec<u16> {
    if n == 0 {
        return Vec::new();
    }
    let area = Rect::new(0, 0, width, 1);
    Layout::horizontal(vec![Constraint::Fill(1); n])
        .spacing(1)
        .split(area)
        .iter()
        .map(|r| r.width)
        .collect()
}

enum Slot<'a> {
    One(&'a Node),
    Buttons(Vec<&'a Node>),
}

fn slots(children: &[Node]) -> Vec<Slot<'_>> {
    let mut out: Vec<Slot> = Vec::new();
    for c in children {
        match (c, out.last_mut()) {
            (Node::Button(_), Some(Slot::Buttons(run))) => run.push(c),
            (Node::Button(_), _) => out.push(Slot::Buttons(vec![c])),
            _ => out.push(Slot::One(c)),
        }
    }
    out
}

/// An off-screen surface as tall as the laid-out tree. Drawing records where
/// the focused node and the cursor land, so the body can scroll to them.
struct Canvas {
    buf: Buffer,
    /// Focusable leaves are no taller than this.
    cap: u16,
    focus: Option<Rect>,
    cursor: Option<Position>,
    /// First visible line of each text field, written back to the app.
    tops: Vec<(String, usize)>,
    /// Pan of each selectable graph, written back to the app.
    pans: Vec<(String, (u16, u16))>,
    /// Child indices from the root to the node being drawn.
    path: Vec<usize>,
    /// What did not fit its area, for the layout diagnostics.
    clipped: Vec<Clip>,
    marks: Vec<Mark>,
}

impl Canvas {
    fn new(area: Rect, cap: u16) -> Self {
        Canvas {
            buf: Buffer::empty(area),
            cap,
            focus: None,
            cursor: None,
            tops: Vec::new(),
            pans: Vec::new(),
            path: Vec::new(),
            clipped: Vec::new(),
            marks: Vec::new(),
        }
    }

    /// Records that the node being drawn did not fit.
    fn clip(&mut self, reason: String) {
        let path = if self.path.is_empty() {
            "/".to_string()
        } else {
            self.path.iter().map(|i| format!("/children/{i}")).collect()
        };
        let clip = Clip { path, reason };
        if !self.clipped.contains(&clip) {
            self.clipped.push(clip);
        }
    }

    /// Records list rows wider than the `avail` cells they are drawn in.
    fn clip_rows(&mut self, kind: &str, items: &[ListItem], avail: u16) {
        let wide = items.iter().filter(|i| i.width() > avail as usize).count();
        if let Some(widest) = items.iter().map(ListItem::width).max()
            && wide > 0
        {
            self.clip(format!(
                "{kind}: {wide} of {} rows cut at {avail} cells, the widest needs {widest}",
                items.len()
            ));
        }
    }

    fn render_widget(&mut self, widget: impl Widget, area: Rect) {
        widget.render(area, &mut self.buf);
    }

    fn render_stateful_widget<W: StatefulWidget>(
        &mut self,
        widget: W,
        area: Rect,
        state: &mut W::State,
    ) {
        widget.render(area, &mut self.buf, state);
    }

    fn set_cursor_position(&mut self, position: impl Into<Position>) {
        self.cursor = Some(position.into());
    }
}

fn kind(n: &Node) -> &'static str {
    match n {
        Node::Box(_) => "box",
        Node::Text(_) => "text",
        Node::Markdown(_) => "markdown",
        Node::Table(_) => "table",
        Node::List(_) => "list",
        Node::Tree(_) => "tree",
        Node::Graph(_) => "graph",
        Node::Input(_) => "input",
        Node::Select(_) => "select",
        Node::Toggle(_) => "toggle",
        Node::Button(_) => "button",
        Node::Progress(_) => "progress",
        Node::Divider(_) => "divider",
        Node::Pattern(Pattern::ConfirmDestructive(_)) => "confirm-destructive",
        Node::Pattern(Pattern::ChooseWithPreview(_)) => "choose-with-preview",
        Node::Pattern(Pattern::StateMachine(_)) => "state-machine",
    }
}

/// Records a leaf given fewer rows than it needs. Boxes are left to their
/// children, and graphs report both axes in [`graph_view`].
fn clip_height(f: &mut Canvas, area: Rect, n: &Node, app: &App) {
    if matches!(
        n,
        Node::Box(_) | Node::Graph(_) | Node::Pattern(Pattern::StateMachine(_))
    ) {
        return;
    }
    let want = height(n, area.width, app, u16::MAX);
    if area.height >= want {
        return;
    }
    let inside = flexible(n)
        || matches!(
            n,
            Node::Input(_) | Node::Pattern(Pattern::ChooseWithPreview(_))
        );
    f.clip(if inside {
        format!(
            "{}: shrunk to {} of {want} rows, scrolls inside",
            kind(n),
            area.height
        )
    } else {
        format!("{}: cut to {} of {want} rows", kind(n), area.height)
    });
}

/// Records wrapped text that takes more rows than its area, by drawing it
/// into a taller probe.
fn clip_wrap(f: &mut Canvas, area: Rect, name: &str, p: &Paragraph, lines: &[Line]) {
    const PROBE: u16 = 8;
    if lines.iter().all(|l| l.width() <= area.width as usize) {
        return;
    }
    let probe = Rect::new(0, 0, area.width, area.height.saturating_add(PROBE));
    let mut buf = Buffer::empty(probe);
    p.render(probe, &mut buf);
    let used = (area.height..probe.height)
        .rev()
        .find(|&y| (0..probe.width).any(|x| buf[(x, y)].symbol() != " "))
        .map_or(0, |y| y + 1 - area.height);
    if used > 0 {
        let least = if used == PROBE { "at least " } else { "" };
        let rows = if used == 1 { "row" } else { "rows" };
        f.clip(format!(
            "{name}: {least}{used} wrapped {rows} cut at the end"
        ));
    }
}

fn node(f: &mut Canvas, area: Rect, n: &Node, app: &App) {
    if area.width == 0 || area.height == 0 {
        if height(n, area.width.max(1), app, u16::MAX) > 0 {
            f.clip(format!("{}: not drawn, no room left", kind(n)));
        }
        return;
    }
    if n.id().is_some_and(|id| app.is_focused(id)) {
        f.focus = Some(area);
        if !matches!(n, Node::Button(_)) {
            f.marks.push(Mark::Focus {
                at: area,
                name: None,
            });
        }
    }
    clip_height(f, area, n, app);
    match n {
        Node::Box(b) => {
            let inner = if bordered(b) {
                let mut block = Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(palette::muted());
                if let Some(t) = &b.title {
                    block = block.title(Span::styled(format!(" {t} "), Style::new().bold()));
                }
                let inner = block.inner(area);
                f.render_widget(block, area);
                inner
            } else {
                area
            };
            match b.direction {
                Direction::Column => column(f, inner, &b.children, app),
                Direction::Row => {
                    let rects = Layout::horizontal(vec![Constraint::Fill(1); b.children.len()])
                        .spacing(1)
                        .split(inner);
                    for (i, (c, r)) in b.children.iter().zip(rects.iter()).enumerate() {
                        f.path.push(i);
                        node(f, *r, c, app);
                        f.path.pop();
                    }
                }
            }
        }
        Node::Text(t) => {
            let align = match t.align {
                Align::Left => Alignment::Left,
                Align::Center => Alignment::Center,
                Align::Right => Alignment::Right,
            };
            let mut style = tone(t.tone);
            if t.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            let lines = text_lines(t.text());
            let p = Paragraph::new(Text::from(lines.clone()))
                .style(style)
                .alignment(align)
                .wrap(Wrap { trim: false });
            clip_wrap(f, area, "text", &p, &lines);
            f.render_widget(p, area);
            note_tone(f, area, None, t.tone);
        }
        Node::Markdown(m) => {
            let lines = markdown::lines(m.text());
            let p = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
            clip_wrap(f, area, "markdown", &p, &lines);
            f.render_widget(p, area);
        }
        Node::Table(t) => {
            let widths: Vec<Constraint> = match &t.widths {
                Some(w) => w.iter().map(|&w| Constraint::Fill(w)).collect(),
                None => vec![Constraint::Fill(1); t.headers.len()],
            };
            clip_table(f, area, t, &widths);
            let header = Row::new(t.headers.iter().map(|h| Cell::from(h.clone())))
                .style(Style::new().bold().fg(Color::Cyan));
            let rows = t
                .rows()
                .iter()
                .map(|r| Row::new(r.iter().map(|c| Cell::from(c.clone()))));
            let table = Table::new(rows, widths)
                .header(header)
                .column_spacing(TABLE_GAP)
                .block(frame_block(t.title.as_deref(), false));
            f.render_widget(table, area);
        }
        Node::List(l) => {
            let focused = l.id.as_deref().is_some_and(|id| app.is_focused(id));
            let items: Vec<ListItem> = l
                .items()
                .iter()
                .map(|i| {
                    let mut spans = vec![Span::raw(i.label().to_string())];
                    if let Some(d) = i.detail() {
                        spans.push(Span::styled(format!("  {d}"), palette::muted()));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            let field = l.id.as_ref().and_then(|id| app.fields.get(id));
            let marker = if matches!(field, Some(Field::List { .. })) {
                MARKER
            } else {
                0
            };
            f.clip_rows("list", &items, area.width.saturating_sub(2 + marker));
            let mut list = List::new(items).block(frame_block(l.title.as_deref(), focused));
            let mut state = ListState::default();
            if let Some(Field::List { cursor, .. }) = field {
                state.select(Some(*cursor));
                let marker = if focused {
                    palette::accent().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new().add_modifier(Modifier::BOLD)
                };
                list = list.highlight_style(marker).highlight_symbol("› ");
            }
            f.render_stateful_widget(list, area, &mut state);
        }
        Node::Tree(t) => {
            let focused = t.id.as_deref().is_some_and(|id| app.is_focused(id));
            let (items, cursor) = tree::rows(t, app);
            let chrome =
                if t.title.is_some() { 2 } else { 0 } + if cursor.is_some() { MARKER } else { 0 };
            f.clip_rows("tree", &items, area.width.saturating_sub(chrome));
            let mut list = List::new(items);
            if t.title.is_some() {
                list = list.block(frame_block(t.title.as_deref(), focused));
            }
            let mut state = ListState::default().with_selected(cursor);
            if cursor.is_some() {
                let marker = if focused {
                    palette::accent().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new().add_modifier(Modifier::BOLD)
                };
                list = list.highlight_style(marker).highlight_symbol("› ");
            }
            f.render_stateful_widget(list, area, &mut state);
        }
        Node::Input(i) => {
            let focused = app.is_focused(&i.id);
            let block = frame_block(i.label.as_deref(), focused);
            let inner = block.inner(area);
            f.render_widget(block, area);
            if let Some(Field::Text {
                value, cursor, top, ..
            }) = app.fields.get(&i.id)
            {
                text_field(f, inner, i, value, *cursor, *top, focused);
            }
        }
        Node::Select(s) => {
            let focused = app.is_focused(&s.id);
            let block = frame_block(s.label.as_deref(), focused);
            let Some(Field::Choice { cursor, chosen, .. }) = app.fields.get(&s.id) else {
                return;
            };
            let items: Vec<ListItem> = s
                .options
                .iter()
                .map(|o| {
                    let on = chosen.iter().any(|c| c == o.value());
                    let mark = match (s.multi, on) {
                        (true, true) => "[x] ",
                        (true, false) => "[ ] ",
                        (false, true) => "◉ ",
                        (false, false) => "○ ",
                    };
                    let mut spans = vec![Span::raw(mark), Span::raw(o.label().to_string())];
                    if let Some(d) = o.detail() {
                        spans.push(Span::styled(format!("  {d}"), palette::muted()));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            f.clip_rows("select", &items, area.width.saturating_sub(2));
            let mut list = List::new(items).block(block);
            let mut state = ListState::default().with_selected(Some(*cursor));
            if focused {
                list = list.highlight_style(palette::accent().add_modifier(Modifier::BOLD));
            }
            f.render_stateful_widget(list, area, &mut state);
        }
        Node::Toggle(t) => {
            let on = matches!(app.fields.get(&t.id), Some(Field::Toggle(true)));
            let style = if app.is_focused(&t.id) {
                palette::accent().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let mark = if on { "[x] " } else { "[ ] " };
            let line = Line::from(vec![Span::raw(mark), Span::raw(t.label.clone())]);
            if line.width() > area.width as usize {
                f.clip(format!(
                    "toggle: label cut, needs {} cells, has {}",
                    line.width(),
                    area.width
                ));
            }
            f.render_widget(Paragraph::new(line).style(style), area);
        }
        Node::Button(_) => buttons(f, area, &[n], app),
        Node::Progress(p) => {
            let pct = (p.value() * 100.0).round();
            let label = match &p.label {
                Some(l) => format!("{l} {pct}%"),
                None => format!("{pct}%"),
            };
            let color = tone(p.tone).fg.unwrap_or(Color::Cyan);
            let gauge = Gauge::default()
                .ratio(p.value().clamp(0.0, 1.0))
                .label(label)
                .gauge_style(Style::new().fg(color).bg(TRACK));
            f.render_widget(gauge, Rect { height: 1, ..area });
            note_tone(f, area, p.label.clone(), p.tone);
        }
        Node::Divider(d) => {
            let mut block = Block::new()
                .borders(Borders::TOP)
                .border_style(palette::muted());
            if let Some(t) = &d.title {
                block = block.title(Span::styled(format!(" {t} "), palette::muted()));
            }
            f.render_widget(block, area);
        }
        Node::Pattern(Pattern::ConfirmDestructive(c)) => confirm(f, area, c, app),
        Node::Pattern(Pattern::ChooseWithPreview(c)) => chooser(f, area, c, app),
        Node::Pattern(Pattern::StateMachine(s)) => graph_view(f, area, &s.graph(), app),
        Node::Graph(g) => graph_view(f, area, g, app),
    }
}

/// A graph at its natural size, clipped to its area. A selectable graph
/// pans to keep the node under its focus marker in sight.
fn graph_view(f: &mut Canvas, area: Rect, g: &volvelle_schema::GraphNode, app: &App) {
    let focused = g.id.as_deref().is_some_and(|id| app.is_focused(id));
    let block = g
        .title
        .is_some()
        .then(|| frame_block(g.title.as_deref(), focused));
    let inner = block.as_ref().map_or(area, |b| b.inner(area));
    if let Some(b) = block {
        f.render_widget(b, area);
    }
    let p = layout::layout(g);
    if p.width > inner.width as usize || p.height > inner.height as usize {
        let rest = if g.id.is_some() {
            "pans to follow the focus"
        } else {
            "the rest is cut"
        };
        f.clip(format!(
            "graph: {}x{} cells in an area of {}x{}, {rest}",
            p.width, p.height, inner.width, inner.height
        ));
    }
    let mut pan = (0, 0);
    if let (Some(id), Some(Field::Graph(state))) =
        (&g.id, g.id.as_ref().and_then(|id| app.fields.get(id)))
    {
        pan = state.pan;
        if let Some(b) = graph::focus(g, &p, app) {
            let x = follow(
                pan.0 as usize,
                Some((b.x, b.width)),
                inner.width as usize,
                p.width,
            );
            let y = follow(
                pan.1 as usize,
                Some((b.y, b.height)),
                inner.height as usize,
                p.height,
            );
            pan = (x as u16, y as u16);
        }
        f.pans.push((id.clone(), pan));
    }
    let lines = graph::lines(g, &p, app);
    f.render_widget(Paragraph::new(lines).scroll((pan.1, pan.0)), inner);
    for (v, b) in g.nodes.iter().zip(&p.boxes) {
        let (cx, cy) = b.center();
        let (Some(x), Some(y)) = (
            cx.checked_sub(pan.0 as usize),
            cy.checked_sub(pan.1 as usize),
        ) else {
            continue;
        };
        if x >= inner.width as usize || y >= inner.height as usize {
            continue;
        }
        let at = Rect::new(inner.x + x as u16, inner.y + y as u16, 1, 1);
        if !v.inert && g.current.as_deref() == Some(v.id.as_str()) {
            f.marks.push(Mark::Note {
                at,
                name: Some(v.label().to_string()),
                what: "current",
            });
        }
        note_tone(f, at, Some(v.label().to_string()), v.tone);
    }
}

/// The list takes a third of the width, the preview the rest.
fn chooser_split(area: Rect) -> [Rect; 2] {
    Layout::horizontal([Constraint::Fill(1), Constraint::Fill(2)])
        .spacing(1)
        .areas(area)
}

/// choose-with-preview: the list scrolls to its cursor and the preview
/// follows the cursor locally. A preview taller than its box scrolls with
/// J and K.
fn chooser(f: &mut Canvas, area: Rect, c: &ChooseWithPreview, app: &App) {
    let Some(Field::Chooser {
        cursor,
        chosen,
        multi,
        scroll,
        ..
    }) = app.fields.get(&c.id)
    else {
        return;
    };
    let focused = app.is_focused(&c.id);
    let [left, right] = chooser_split(area);
    let items: Vec<ListItem> = c
        .items
        .iter()
        .map(|i| {
            let mut spans = Vec::new();
            if *multi {
                let on = chosen.iter().any(|v| v == i.value());
                spans.push(Span::raw(if on { "[x] " } else { "[ ] " }));
            }
            spans.push(Span::raw(i.label.clone()));
            if let Some(d) = &i.detail {
                spans.push(Span::styled(format!("  {d}"), palette::muted()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let marker = if focused {
        palette::accent().add_modifier(Modifier::REVERSED)
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    };
    f.clip_rows(
        "choose-with-preview",
        &items,
        left.width.saturating_sub(2 + MARKER),
    );
    let list = List::new(items)
        .block(frame_block(c.title.as_deref(), focused))
        .highlight_style(marker)
        .highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(*cursor));
    f.render_stateful_widget(list, left, &mut state);

    let Some(item) = c.items.get(*cursor) else {
        return;
    };
    let lines = markdown::lines(&item.preview);
    let mut block = frame_block(Some(&item.label), false);
    let inner = block.inner(right);
    let last = wrapped(&lines, inner.width).saturating_sub(inner.height);
    let top = (*scroll).min(last as usize) as u16;
    f.tops.push((c.id.clone(), top as usize));
    let more = match (top > 0, top < last) {
        (true, true) => " ↑↓ more ",
        (true, false) => " ↑ more ",
        (false, true) => " ↓ more ",
        (false, false) => "",
    };
    if !more.is_empty() {
        block = block.title_bottom(Line::styled(more, palette::muted()).right_aligned());
    }
    f.render_widget(block, right);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((top, 0)),
        inner,
    );
}

/// Rows inside a confirm-destructive's border: summary, consequence, a gap,
/// the typing field if any, and the buttons.
fn confirm_rows(c: &ConfirmDestructive, width: u16) -> [u16; 5] {
    let inner = width.saturating_sub(2);
    [
        wrapped(&markdown::lines(&c.summary), inner),
        wrapped(&text_lines(&c.consequence), inner),
        1,
        if c.require_typing.is_some() { 3 } else { 0 },
        1,
    ]
}

/// The renderer owns the safe defaults: an error-toned frame, Cancel first
/// and focused, Confirm in the error tone and disabled until typed.
fn confirm(f: &mut Canvas, area: Rect, c: &ConfirmDestructive, app: &App) {
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(tone(Tone::Error));
    if let Some(t) = &c.title {
        block = block.title(Span::styled(format!(" {t} "), Style::new().bold()));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let rows = confirm_rows(c, area.width).map(Constraint::Length);
    let [summary, consequence, _, typing, row] = Layout::vertical(rows).areas(inner);
    f.render_widget(
        Paragraph::new(markdown::lines(&c.summary)).wrap(Wrap { trim: false }),
        summary,
    );
    f.render_widget(
        Paragraph::new(text_lines(&c.consequence))
            .style(tone(Tone::Error).bold())
            .wrap(Wrap { trim: false }),
        consequence,
    );
    note_tone(f, consequence, None, Tone::Error);
    if let Some(r) = &c.require_typing {
        let input = Node::Input(InputNode {
            id: app::part(&c.id, "typing"),
            label: Some(format!("Type {r:?} to confirm")),
            placeholder: None,
            value: None,
            bind: None,
            secret: false,
            multiline: false,
        });
        node(f, typing, &input, app);
    }
    let button = |name, label: &str, tone| {
        Node::Button(ButtonNode {
            id: app::part(&c.id, name),
            label: label.to_string(),
            tone,
        })
    };
    let cancel = button("cancel", &c.cancel_label, Tone::Normal);
    let confirm = button("confirm", &c.confirm_label, Tone::Error);
    buttons(f, row, &[&cancel, &confirm], app);
    // Keep the whole question in view while one of its parts has focus.
    let prefix = format!("{}:", c.id);
    if area.height <= f.cap
        && app.focused_id().is_some_and(|id| id.starts_with(&prefix))
        && !app.answered
    {
        f.focus = Some(area);
    }
}

/// The text of an input. It scrolls sideways to the cursor's column and,
/// when multiline, down to its line.
fn text_field(
    f: &mut Canvas,
    area: Rect,
    i: &InputNode,
    value: &str,
    cursor: usize,
    top: usize,
    focused: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (line, col) = app::line_col(value, cursor);
    let rows = area.height as usize;
    let top = follow(top, Some((line, 1)), rows, value.split('\n').count());
    f.tops.push((i.id.clone(), top));
    let skip = (col + 1).saturating_sub(area.width as usize);
    let placeholder = i.placeholder.as_deref().unwrap_or_default();
    if value.is_empty() && !placeholder.is_empty() {
        f.marks.push(Mark::Placeholder {
            row: Rect { height: 1, ..area },
            len: (Line::from(placeholder).width() as u16).min(area.width),
        });
    }
    let lines: Vec<Line> = if value.is_empty() {
        vec![Line::styled(
            i.placeholder.clone().unwrap_or_default(),
            palette::muted(),
        )]
    } else {
        value
            .split('\n')
            .skip(top)
            .take(rows)
            .map(|l| {
                let shown: String = if i.secret {
                    "•".repeat(l.chars().count())
                } else {
                    l.to_string()
                };
                Line::from(shown.chars().skip(skip).collect::<String>())
            })
            .collect()
    };
    f.render_widget(Paragraph::new(lines), area);
    if focused {
        f.set_cursor_position((area.x + (col - skip) as u16, area.y + (line - top) as u16));
    }
}

fn note_tone(f: &mut Canvas, at: Rect, name: Option<String>, t: Tone) {
    if let Some(what) = tone_word(t)
        && at.width > 0
        && at.height > 0
    {
        f.marks.push(Mark::Note { at, name, what });
    }
}

fn frame_block(title: Option<&str>, focused: bool) -> Block<'static> {
    let border = if focused {
        palette::accent()
    } else {
        palette::muted()
    };
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border);
    if let Some(t) = title {
        let style = if focused {
            palette::accent().add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        block = block.title(Span::styled(format!(" {t} "), style));
    }
    block
}

/// Lays children top to bottom at natural height. When they overflow,
/// shrink-first children give up space from the bottom up; anything that
/// still does not fit is clipped.
fn column(f: &mut Canvas, area: Rect, children: &[Node], app: &App) {
    let slots = slots(children);
    let mut heights: Vec<u16> = slots
        .iter()
        .map(|s| match s {
            Slot::One(c) => height(c, area.width, app, f.cap),
            Slot::Buttons(_) => 1,
        })
        .collect();
    let mut over = heights.iter().sum::<u16>().saturating_sub(area.height);
    for (slot, h) in slots.iter().zip(heights.iter_mut()).rev() {
        if over == 0 {
            break;
        }
        if let Slot::One(c) = slot
            && flexible(c)
        {
            let give = over.min(h.saturating_sub(MIN_FLEX));
            *h -= give;
            over -= give;
        }
    }
    let mut y = area.y;
    let bottom = area.y + area.height;
    let mut index = 0;
    for (slot, h) in slots.iter().zip(heights) {
        f.path.push(index);
        let (first, len) = match slot {
            Slot::One(c) => (*c, 1),
            Slot::Buttons(run) => (run[0], run.len()),
        };
        index += len;
        if y >= bottom {
            if h > 0 {
                f.clip(format!("{}: not drawn, no rows left", kind(first)));
            }
        } else {
            let rect = Rect::new(area.x, y, area.width, h.min(bottom - y));
            match slot {
                Slot::One(c) => node(f, rect, c, app),
                Slot::Buttons(run) => buttons(f, rect, run, app),
            }
        }
        f.path.pop();
        y = y.saturating_add(h);
    }
}

/// The cells ratatui's `Table` gives each column, and what its cells need.
fn clip_table(f: &mut Canvas, area: Rect, t: &volvelle_schema::TableNode, widths: &[Constraint]) {
    let inner = Rect::new(0, 0, area.width.saturating_sub(2), 1);
    let cols = Layout::horizontal(widths.to_vec())
        .spacing(TABLE_GAP)
        .split(inner);
    let need = |c: usize| {
        let cells = t.rows().iter().filter_map(|r| r.get(c));
        cells
            .chain(t.headers.get(c))
            .map(|s| Text::from(s.as_str()).width())
            .max()
            .unwrap_or(0)
    };
    let cut: Vec<String> = cols
        .iter()
        .enumerate()
        .filter(|(c, r)| need(*c) > r.width as usize)
        .map(|(c, r)| {
            let name = t.headers.get(c).map_or("", String::as_str);
            format!("{name:?} needs {}, has {}", need(c), r.width)
        })
        .collect();
    if !cut.is_empty() {
        let shown = cut.len().min(3);
        let rest = match cut.len() - shown {
            0 => String::new(),
            n => format!(", and {n} more"),
        };
        f.clip(format!(
            "table: {} of {} columns cut (cells): {}{rest}",
            cut.len(),
            cols.len(),
            cut[..shown].join(", ")
        ));
    }
    let extra = t.rows().iter().filter(|r| r.len() > cols.len()).count();
    if extra > 0 {
        f.clip(format!(
            "table: {extra} rows have more cells than the {} columns, the extra cells are not drawn",
            cols.len()
        ));
    }
}

fn buttons(f: &mut Canvas, area: Rect, run: &[&Node], app: &App) {
    if run
        .iter()
        .any(|n| n.id().is_some_and(|id| app.is_focused(id)))
    {
        f.focus = Some(Rect { height: 1, ..area });
    }
    let mut spans = Vec::new();
    let mut x = area.x;
    for (i, n) in run.iter().enumerate() {
        let Node::Button(b) = n else { continue };
        if i > 0 {
            spans.push(Span::raw("  "));
            x = x.saturating_add(2);
        }
        let shown = format!("[ {} ]", b.label);
        let width = Line::from(shown.as_str()).width() as u16;
        if x < area.right() {
            let at = Rect::new(x, area.y, width.min(area.right() - x), 1);
            let name = Some(b.label.clone());
            if app.is_focused(&b.id) {
                f.marks.push(Mark::Focus {
                    at,
                    name: name.clone(),
                });
            }
            note_tone(f, at, name.clone(), b.tone);
            if !app.enabled(&b.id) {
                f.marks.push(Mark::Note {
                    at,
                    name,
                    what: "disabled",
                });
            }
        }
        x = x.saturating_add(width);
        let base = tone(b.tone);
        let span = if !app.enabled(&b.id) {
            let style = if app.is_focused(&b.id) {
                Style::new().fg(Color::Black).bg(Color::DarkGray)
            } else {
                palette::muted()
            };
            Span::styled(format!("[ {} ]", b.label), style)
        } else if app.is_focused(&b.id) {
            let bg = base.fg.unwrap_or(Color::Cyan);
            Span::styled(
                format!("[ {} ]", b.label),
                Style::new().fg(Color::Black).bg(bg).bold(),
            )
        } else {
            Span::styled(format!("[ {} ]", b.label), base)
        };
        spans.push(span);
    }
    let line = Line::from(spans);
    if line.width() > area.width as usize {
        f.clip(format!(
            "button: row cut, needs {} cells, has {}",
            line.width(),
            area.width
        ));
    }
    f.render_widget(Paragraph::new(line), Rect { height: 1, ..area });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    fn app(spec: serde_json::Value) -> App {
        let mut app = App::default();
        app.render("t".into(), volvelle_schema::parse_spec(spec).unwrap());
        app
    }

    fn screen(term: &mut Terminal<TestBackend>, app: &mut App) -> Vec<String> {
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    /// Twelve toggles, then a row holding an input and a select, then buttons.
    fn long() -> serde_json::Value {
        let mut children: Vec<_> = (0..12).map(|i| json!({"type": "toggle", "id": format!("t{i}"), "label": format!("toggle {i}")})).collect();
        children.push(json!({"type": "box", "direction": "row", "children": [
            {"type": "input", "id": "name", "label": "Name"},
            {"type": "select", "id": "env", "label": "Env", "options": ["dev", "prod"]}
        ]}));
        children.push(json!({"type": "button", "id": "ok", "label": "OK"}));
        children.push(json!({"type": "button", "id": "no", "label": "No"}));
        json!({"type": "box", "title": "Long", "children": children})
    }

    #[test]
    fn follow_moves_only_as_needed() {
        assert_eq!(follow(0, Some((3, 2)), 10, 40), 0);
        assert_eq!(follow(0, Some((12, 3)), 10, 40), 5);
        assert_eq!(follow(5, Some((8, 1)), 10, 40), 5);
        assert_eq!(follow(5, Some((2, 1)), 10, 40), 2);
        assert_eq!(follow(0, Some((20, 15)), 10, 40), 20);
        assert_eq!(follow(35, None, 10, 40), 30);
        assert_eq!(follow(7, None, 10, 4), 0);
    }

    #[test]
    fn plan_shrinks_before_it_scrolls() {
        let a = app(json!({"type": "box", "children": [
            {"type": "list", "id": "l", "items": ["a", "b", "c", "d", "e", "f"]},
            {"type": "toggle", "id": "x", "label": "X"}
        ]}));
        let spec = a.spec.as_ref().unwrap();
        assert_eq!(plan(spec, 20, 20, &a), (9, u16::MAX));
        assert_eq!(plan(spec, 20, 5, &a), (5, u16::MAX));
        assert_eq!(plan(spec, 20, 3, &a), (4, 3));
    }

    #[test]
    fn text_and_tables_keep_their_rows_and_scroll() {
        let a = app(json!({"type": "box", "children": [
            {"type": "markdown", "text": "1\n2\n3\n4\n5\n6"},
            {"type": "list", "items": ["a", "b", "c"]},
            {"type": "table", "headers": ["h"], "rows": [["r1"], ["r2"]]},
            {"type": "toggle", "id": "x", "label": "X"}
        ]}));
        let spec = a.spec.as_ref().unwrap();
        assert_eq!(plan(spec, 20, 30, &a), (17, u16::MAX));
        assert_eq!(plan(spec, 20, 8, &a), (17, 8));
        let mut term = Terminal::new(TestBackend::new(20, 9)).unwrap();
        let mut a = a;
        let rows = screen(&mut term, &mut a);
        assert!(rows[5].contains("r2") && rows[7].contains("X"), "{rows:#?}");
        a.key(KeyEvent::from(KeyCode::PageUp));
        a.key(KeyEvent::from(KeyCode::PageUp));
        let rows = screen(&mut term, &mut a);
        assert_eq!(rows[..6].concat().replace(' ', ""), "123456");
    }

    #[test]
    fn overflow_scrolls_to_keep_focus_visible() {
        let mut term = Terminal::new(TestBackend::new(40, 10)).unwrap();
        let mut a = app(long());
        let key = |a: &mut App, code, n| (0..n).for_each(|_| _ = a.key(KeyEvent::from(code)));
        let rows = screen(&mut term, &mut a);
        assert!(rows[0].contains("Long") && rows[1].contains("toggle 0"));
        assert!(rows[9].ends_with("↓ more "));

        key(&mut a, KeyCode::BackTab, 1);
        let rows = screen(&mut term, &mut a);
        assert!(rows[7].contains("[ OK ]  [ No ]"), "{rows:#?}");
        assert!(rows[8].starts_with("╰"), "last field shows the end");
        assert!(rows[9].ends_with("↑ more "));
        let offset = a.scroll.offset;

        key(&mut a, KeyCode::BackTab, 4);
        let rows = screen(&mut term, &mut a);
        assert_eq!(a.scroll.offset, offset, "focus moved within view");
        assert!(rows[0].contains("toggle 9"));

        key(&mut a, KeyCode::BackTab, 4);
        let rows = screen(&mut term, &mut a);
        assert!(rows[0].contains("toggle 7"));
        assert!(rows[9].ends_with("↑↓ more "));

        key(&mut a, KeyCode::PageUp, 3);
        let rows = screen(&mut term, &mut a);
        assert_eq!(a.scroll.offset, 0);
        assert!(rows[9].ends_with("↓ more "));

        key(&mut a, KeyCode::Tab, 1);
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[8].contains("toggle 8"),
            "a key brings focus back into view"
        );
    }

    #[test]
    fn long_example_overflows_a_30_row_pane() {
        let mut a = app(serde_json::from_str(include_str!("../../../examples/long.json")).unwrap());
        let (total, cap) = plan(a.spec.as_ref().unwrap(), 80, 29, &a);
        assert!(total > 29 && cap == 29);
        let mut term = Terminal::new(TestBackend::new(80, 30)).unwrap();
        a.focus = a.order.iter().position(|id| id == "body").unwrap();
        let rows = screen(&mut term, &mut a);
        assert!(rows.iter().any(|r| r.contains("Description")));
        assert!(rows[29].contains("enter newline"));
    }

    #[test]
    fn confirm_draws_safe_defaults() {
        let mut a = app(
            json!({"type": "pattern", "name": "confirm-destructive@1", "id": "drop",
            "title": "Drop table", "summary": "Drop **users**", "consequence": "All rows are lost",
            "confirm_label": "Drop", "require_typing": "users"}),
        );
        let mut term = Terminal::new(TestBackend::new(40, 11)).unwrap();
        let rows = screen(&mut term, &mut a);
        assert!(rows[0].contains("Drop table"), "{rows:#?}");
        assert!(rows[1].contains("Drop users") && rows[2].contains("All rows are lost"));
        assert!(rows[4].contains("Type \"users\" to confirm"));
        assert!(rows[7].contains("[ Cancel ]  [ Drop ]"));
        let buf = term.backend().buffer();
        let at = |s: &str| rows[7].find(s).unwrap() as u16;
        let (cancel, drop) = (&buf[(at("Cancel"), 7)], &buf[(at("Drop"), 7)]);
        assert_eq!(cancel.bg, Color::Cyan, "focus starts on Cancel");
        assert_eq!(
            (drop.fg, drop.bg),
            (Color::DarkGray, Color::Reset),
            "disabled"
        );
        assert_eq!(buf[(0, 0)].fg, Color::Red);

        for c in "users".chars() {
            a.key(KeyEvent::from(KeyCode::BackTab));
            a.key(KeyEvent::from(KeyCode::Char(c)));
            a.key(KeyEvent::from(KeyCode::Tab));
        }
        a.key(KeyEvent::from(KeyCode::Tab));
        let rows = screen(&mut term, &mut a);
        assert!(rows[5].contains("users"), "{rows:#?}");
        let drop = &term.backend().buffer()[(at("Drop"), 7)];
        assert_eq!(
            (drop.fg, drop.bg),
            (Color::Black, Color::Red),
            "enabled and focused"
        );
    }

    fn chooser_spec(n: usize, preview_lines: usize) -> serde_json::Value {
        let items: Vec<_> = (0..n)
            .map(|i| {
                let preview: Vec<String> = (0..preview_lines).map(|l| format!("item {i} line {l}")).collect();
                json!({"label": format!("item {i}"), "value": format!("v{i}"), "preview": preview.join("\n")})
            })
            .collect();
        json!({"type": "box", "children": [
            {"type": "markdown", "text": "# Pick a branch"},
            {"type": "pattern", "name": "choose-with-preview@1", "id": "pick", "title": "Branches", "items": items}
        ]})
    }

    #[test]
    fn chooser_preview_follows_the_cursor() {
        let mut a = app(chooser_spec(3, 2));
        let mut term = Terminal::new(TestBackend::new(60, 8)).unwrap();
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[1].contains("Branches") && rows[1].contains("item 0"),
            "{rows:#?}"
        );
        assert!(rows[2].contains("› item 0") && rows[2].contains("item 0 line 0"));
        assert!(rows[7].contains("J/K scroll preview"));
        a.key(KeyEvent::from(KeyCode::Down));
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[3].contains("› item 1") && rows[2].contains("item 1 line 0"),
            "{rows:#?}"
        );
    }

    #[test]
    fn long_chooser_scrolls_its_list_and_preview() {
        let mut a = app(chooser_spec(20, 30));
        let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
        let (total, cap) = plan(a.spec.as_ref().unwrap(), 60, 11, &a);
        assert_eq!((total, cap), (12, 11), "capped at the pane, not shrunk");
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[0].contains("Branches"),
            "focus pulls the chooser into view: {rows:#?}"
        );
        assert!(rows[10].contains("↓ more"));
        for _ in 0..15 {
            a.key(KeyEvent::from(KeyCode::Down));
        }
        for _ in 0..25 {
            a.key(KeyEvent::from(KeyCode::Char('J')));
        }
        let rows = screen(&mut term, &mut a);
        assert!(rows.iter().any(|r| r.contains("› item 15")), "{rows:#?}");
        assert!(
            rows[9].contains("item 15 line 29"),
            "preview scrolled to its end"
        );
        assert!(rows[10].contains("↑ more"));
        assert!(
            matches!(a.fields["pick"], Field::Chooser { scroll: 21, .. }),
            "clamped"
        );
    }

    #[test]
    fn multiline_input_scrolls_to_its_cursor() {
        let text: Vec<String> = (1..=12).map(|i| format!("line {i}")).collect();
        let mut a =
            app(json!({"type": "input", "id": "m", "multiline": true, "value": text.join("\n")}));
        let mut term = Terminal::new(TestBackend::new(30, 12)).unwrap();
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[1].contains("line 5") && rows[8].contains("line 12"),
            "{rows:#?}"
        );
        assert_eq!(term.get_cursor_position().unwrap(), Position::new(8, 8));
        for _ in 0..7 {
            a.key(KeyEvent::from(KeyCode::Up));
        }
        let rows = screen(&mut term, &mut a);
        assert!(rows[1].contains("line 5"), "cursor stayed in view");
        a.key(KeyEvent::from(KeyCode::Up));
        let rows = screen(&mut term, &mut a);
        assert!(rows[1].contains("line 4"));
    }

    #[test]
    fn save_prompt_takes_the_status_line() {
        let mut a = app(json!({"type": "button", "id": "ok", "label": "OK"}));
        a.library = volvelle_schema::library::Library {
            project: Some("/nonexistent/p".into()),
            user: Some("/nonexistent/u".into()),
        };
        let mut term = Terminal::new(TestBackend::new(70, 6)).unwrap();
        a.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        for c in "map".chars() {
            a.key(KeyEvent::from(KeyCode::Char(c)));
        }
        let rows = screen(&mut term, &mut a);
        assert!(
            rows[5].starts_with(" save as: map  [project|user] · tab scope"),
            "{}",
            rows[5]
        );
        term.backend_mut().assert_cursor_position((13, 5));
        a.key(KeyEvent::from(KeyCode::Char('!')));
        a.key(KeyEvent::from(KeyCode::Enter));
        let rows = screen(&mut term, &mut a);
        assert!(rows[5].contains("[project|user] · use a-z"), "{}", rows[5]);
    }
}
