mod app;
mod draw;
mod graph;
mod link;
mod markdown;
mod stats;
mod text;
mod tree;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use crossterm::event::{self, Event as TermEvent, KeyEventKind};
use ratatui::DefaultTerminal;
use volvelle_schema::library::Library;
use volvelle_schema::{Event, Request};

use app::App;
use link::{Herdr, Msg, Outbox};

/// Renders volvelle specs in the terminal.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve a viewer on a Unix socket. volvelle-mcp starts this in a herdr pane.
    View {
        #[arg(long)]
        socket: PathBuf,
        /// Offer Ctrl-S saves to this project's `.volvelle/library`.
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Render one spec file, print the user's answer as JSON, and exit.
    Show {
        spec: PathBuf,
        #[arg(long, default_value = "main")]
        view: String,
        /// A JSON data document for the spec's binds.
        #[arg(long)]
        data: Option<PathBuf>,
        /// Offer Ctrl-S saves to this project's `.volvelle/library`.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Print the view once as plain text and exit. Needs no terminal.
        #[arg(long)]
        text: bool,
        /// Columns of the text rendering.
        #[arg(long, requires = "text", default_value_t = 80, value_parser = clap::value_parser!(u16).range(1..))]
        width: u16,
        /// Rows of the text rendering. Defaults to the whole view.
        #[arg(long, requires = "text", value_parser = clap::value_parser!(u16).range(1..))]
        height: Option<u16>,
        /// Print the layout diagnostics that `render` returns to stderr, as JSON.
        #[arg(long, requires = "text")]
        diagnostics: bool,
    },
    /// Print the component catalog's JSON Schema.
    Schema,
    /// Inspect the session logs that volvelle-mcp writes.
    Log {
        #[command(subcommand)]
        command: LogCmd,
    },
}

#[derive(Subcommand)]
enum LogCmd {
    /// Summarise the logs: record kinds, atoms, patterns, failures and repeated spec shapes.
    Stats {
        /// The log directory. Defaults to the one volvelle-mcp writes to.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Print the report as one JSON object.
        #[arg(long)]
        json: bool,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Cmd::View { socket, project } => view(socket, viewer(project)),
        Cmd::Show {
            spec,
            view,
            data,
            project,
            text,
            width,
            height,
            diagnostics,
        } => {
            if text {
                let mut app = App::default();
                load(&mut app, &spec, view, data.as_ref())?;
                println!("{}", text::render(&mut app, width, height)?);
                if diagnostics {
                    eprintln!("{}", serde_json::to_string(&app.layout)?);
                }
                Ok(())
            } else {
                show(spec, view, data, viewer(project))
            }
        }
        Cmd::Schema => {
            println!(
                "{}",
                serde_json::to_string_pretty(&volvelle_schema::node_schema())?
            );
            Ok(())
        }
        Cmd::Log {
            command: LogCmd::Stats { dir, json },
        } => {
            let report = stats::Report::read(&dir.unwrap_or_else(stats::default_dir));
            if json {
                println!("{}", serde_json::to_string_pretty(&report.json())?);
            } else {
                print!("{report}");
            }
            Ok(())
        }
    }
}

/// An empty viewer with its libraries.
fn viewer(project: Option<PathBuf>) -> App {
    App {
        library: Library::from_env(project.as_deref()),
        pane: std::env::var("REX_BLOCK")
            .or_else(|_| std::env::var("HERDR_PANE_ID"))
            .ok(),
        zoom: link::Zoom::from_env(),
        ..App::default()
    }
}

fn view(socket: PathBuf, mut app: App) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    link::listen(&socket, tx).with_context(|| format!("binding {}", socket.display()))?;
    // Both callbacks deliver through the outbox.
    let out = RefCell::new(Outbox::default());
    // Acknowledgements wait for the draw, so they can say how it came out.
    let acks = RefCell::new(Vec::new());
    let mut herdr = Herdr::from_env();
    let mut terminal = ratatui::init();
    let result = run(
        &mut terminal,
        &mut app,
        |app| {
            let mut dirty = false;
            while let Ok(msg) = rx.try_recv() {
                dirty = true;
                match msg {
                    Msg::Request(req) => match *req {
                        Request::Render {
                            view,
                            spec,
                            data,
                            zoom,
                            ack,
                        } => {
                            app.zoom.render(&view, zoom);
                            if let Some(ack) = ack {
                                let view = view.clone();
                                acks.borrow_mut().push(Event::Rendered {
                                    view,
                                    ack,
                                    layout: None,
                                });
                            }
                            app.render_with(view, spec, data);
                        }
                        Request::Update { view, patch } => {
                            let kept = app.update(&view, &patch);
                            acks.borrow_mut().push(Event::Updated {
                                view,
                                kept,
                                layout: None,
                            });
                        }
                        Request::Close => app.quit = true,
                    },
                    Msg::Connected(id, stream) => out.borrow_mut().connect(id, stream),
                    Msg::Disconnected(id) => out.borrow_mut().disconnect(id),
                }
            }
            herdr.report(app.awaiting_input(), &app.view);
            dirty
        },
        |app| {
            for mut ev in acks.borrow_mut().drain(..) {
                if let Event::Rendered { view, layout, .. } | Event::Updated { view, layout, .. } =
                    &mut ev
                    && *view == app.view
                {
                    *layout = app.layout.clone();
                }
                out.borrow_mut().send(ev);
            }
        },
        |ev| {
            out.borrow_mut().send(ev);
            false
        },
    );
    ratatui::restore();
    std::mem::take(&mut app.zoom).finish();
    out.borrow_mut().send(Event::Closed);
    herdr.release();
    let _ = std::fs::remove_file(&socket);
    result
}

/// Reads a spec file and its optional data document into `app`.
fn load(app: &mut App, path: &Path, view: String, data: Option<&PathBuf>) -> anyhow::Result<()> {
    let read = |path: &Path| -> anyhow::Result<serde_json::Value> {
        let raw =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(serde_json::from_str(&raw)?)
    };
    let spec = volvelle_schema::parse_spec(read(path)?).map_err(anyhow::Error::msg)?;
    let data = data.map(|p| read(p)).transpose()?;
    volvelle_schema::bind(&spec, data.as_ref()).map_err(anyhow::Error::msg)?;
    app.render_with(view, spec, data);
    Ok(())
}

fn show(path: PathBuf, view: String, data: Option<PathBuf>, mut app: App) -> anyhow::Result<()> {
    load(&mut app, &path, view, data.as_ref())?;
    let mut answer = None;
    let mut terminal = ratatui::init();
    let result = run(
        &mut terminal,
        &mut app,
        |_| false,
        |_| {},
        |ev| {
            if matches!(ev, Event::Saved { .. }) {
                return false;
            }
            answer = Some(ev);
            true
        },
    );
    ratatui::restore();
    result?;
    let answer = answer.unwrap_or(Event::Closed);
    println!("{}", serde_json::to_string(&answer)?);
    Ok(())
}

/// The UI loop. `poll` drains outside messages and says whether to redraw;
/// `drawn` runs after each draw; `emit` receives each answer and says whether
/// to quit.
fn run(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    mut poll: impl FnMut(&mut App) -> bool,
    mut drawn: impl FnMut(&App),
    mut emit: impl FnMut(Event) -> bool,
) -> anyhow::Result<()> {
    let mut dirty = true;
    while !app.quit {
        dirty |= poll(app);
        dirty |= app.expire(Instant::now());
        if dirty {
            terminal.draw(|f| draw::draw(f, app))?;
            drawn(app);
            dirty = false;
        }
        if !event::poll(Duration::from_millis(33))? {
            continue;
        }
        match event::read()? {
            TermEvent::Key(key) if key.kind == KeyEventKind::Press => {
                if let Some(ev) = app.key(key) {
                    app.quit |= emit(ev);
                }
                dirty = true;
            }
            TermEvent::Resize(..) => dirty = true,
            _ => {}
        }
    }
    Ok(())
}
