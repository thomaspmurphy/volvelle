//! One-shot plain-text rendering, for `show --text` and snapshot tests.

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::App;
use crate::draw;

/// Draws `app` as the viewer would at `width` columns and returns the body
/// as lines. Without `height` the whole view is shown; with one, a last line
/// says how many rows were cut.
pub fn render(app: &mut App, width: u16, height: Option<u16>) -> anyhow::Result<String> {
    let natural = draw::natural_height(app, width).max(1);
    let rows = height.unwrap_or(natural).min(u16::MAX - 1);
    // One more row for the status line, which is left out: its hints depend
    // on the environment (libraries, herdr zoom) and mean nothing off a TTY.
    let mut term = Terminal::new(TestBackend::new(width, rows + 1))?;
    term.draw(|f| draw::draw(f, app))?;
    let buf = term.backend().buffer();
    let mut lines: Vec<String> = (0..rows)
        .map(|y| {
            let line: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
            line.trim_end().to_string()
        })
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if natural > rows {
        lines.push(format!("({} more rows)", natural - rows));
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(name: &str, data: Option<&str>, width: u16, height: Option<u16>) -> String {
        let read = |name: &str| -> serde_json::Value {
            let path = format!("{}/../../examples/{name}", env!("CARGO_MANIFEST_DIR"));
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let spec = volvelle_schema::parse_spec(read(name)).unwrap();
        let mut app = App::default();
        app.render_with("main".into(), spec, data.map(read));
        render(&mut app, width, height).unwrap()
    }

    #[test]
    fn deploy_matches_its_snapshot() {
        let text = example("deploy.json", None, 60, None);
        assert_eq!(text, include_str!("snapshots/deploy.txt").trim_end());
    }

    #[test]
    fn lines_have_no_trailing_whitespace_or_escapes() {
        let text = example("deploy.json", None, 80, None);
        assert!(text.lines().all(|l| l == l.trim_end()));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn tree_shows_open_branches_only() {
        let text = example("tree.json", None, 80, None);
        for shown in [
            "Open a file",
            "crates",
            "draw.rs",
            "layout and rendering",
            "README.md",
        ] {
            assert!(text.contains(shown), "{shown:?} missing from:\n{text}");
        }
        assert!(!text.contains("session.rs"), "{text}");
    }

    #[test]
    fn graph_draws_every_node_and_edge_label() {
        let text = example("graph.json", None, 100, None);
        for shown in [
            "Awaiting",
            "Display",
            "Answered",
            "Replaced",
            "Closed",
            "re-render",
        ] {
            assert!(text.contains(shown), "{shown:?} missing from:\n{text}");
        }
    }

    #[test]
    fn bound_sheet_reads_its_data() {
        let text = example("bound-sheet.json", Some("bound-sheet.data.json"), 80, None);
        assert!(text.contains("Character sheet"));
        assert!(text.contains("Ada"));
        assert!(text.contains("Inventory"));
    }

    #[test]
    fn a_short_height_reports_what_was_cut() {
        let full = example("deploy.json", None, 60, None);
        let cut = example("deploy.json", None, 60, Some(4));
        let rows = full.lines().count();
        assert_eq!(cut.lines().count(), 5);
        assert!(cut.ends_with(&format!("({} more rows)", rows - 4)), "{cut}");
    }

    fn layout(spec: serde_json::Value, width: u16, height: Option<u16>) -> volvelle_schema::Layout {
        let mut app = App::default();
        let spec = volvelle_schema::parse_spec(spec).unwrap();
        app.render_with("main".into(), spec, None);
        render(&mut app, width, height).unwrap();
        app.layout.unwrap()
    }

    #[test]
    fn a_spec_that_fits_reports_nothing_clipped() {
        let mut app = App::default();
        let spec: serde_json::Value =
            serde_json::from_str(include_str!("../../../examples/deploy.json")).unwrap();
        app.render_with(
            "main".into(),
            volvelle_schema::parse_spec(spec).unwrap(),
            None,
        );
        render(&mut app, 60, None).unwrap();
        let layout = app.layout.unwrap();
        assert_eq!(layout.pane.width, 60);
        assert_eq!(layout.content_height, layout.pane.height);
        assert_eq!(layout.hidden_rows, 0);
        assert_eq!(layout.clipped, []);
        let json = serde_json::to_value(&layout).unwrap();
        assert!(json.get("clipped").is_none() && json.get("hidden_rows").is_none());
    }

    #[test]
    fn a_wide_table_in_a_narrow_pane_reports_its_path() {
        let spec = serde_json::json!({"type": "box", "children": [
            {"type": "text", "text": "Services"},
            {"type": "table", "headers": ["Service", "Status"], "rows": [
                ["authentication-gateway-eu-west", "ok"],
                ["billing", "degraded, retrying upstream"]
            ]}
        ]});
        assert_eq!(layout(spec.clone(), 80, None).clipped, []);
        let narrow = layout(spec, 30, None);
        assert_eq!(narrow.clipped.len(), 1, "{narrow:?}");
        assert_eq!(narrow.clipped[0].path, "/children/1");
        assert_eq!(
            narrow.clipped[0].reason,
            "table: 2 of 2 columns cut (cells): \"Service\" needs 30, has 13, \"Status\" needs 27, has 13"
        );
    }

    #[test]
    fn a_tall_spec_in_a_short_pane_reports_scrolling() {
        let lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let spec = serde_json::json!({"type": "text", "text": lines.join("\n")});
        let tall = layout(spec, 40, Some(6));
        assert_eq!((tall.pane.height, tall.content_height), (6, 20));
        assert_eq!(tall.hidden_rows, 14);
        assert_eq!(tall.clipped, []);
    }

    #[test]
    fn shrunk_lists_cut_rows_and_long_reports_are_capped() {
        let items: Vec<String> = (0..10).map(|i| format!("item {i}")).collect();
        let spec = serde_json::json!({"type": "box", "children": [
            {"type": "list", "id": "pick", "items": items},
            {"type": "toggle", "id": "t", "label": "A label much wider than the pane"},
            {"type": "button", "id": "ok", "label": "OK"}
        ]});
        let l = layout(spec, 20, Some(8));
        assert_eq!(l.hidden_rows, 0);
        let got: Vec<(&str, &str)> = l
            .clipped
            .iter()
            .map(|c| (c.path.as_str(), c.reason.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "/children/0",
                    "list: shrunk to 6 of 12 rows, scrolls inside"
                ),
                ("/children/1", "toggle: label cut, needs 36 cells, has 20"),
            ]
        );

        let toggles: Vec<_> = (0..12)
            .map(|i| serde_json::json!({"type": "toggle", "id": format!("t{i}"), "label": "A label much wider than the pane"}))
            .collect();
        let many = layout(
            serde_json::json!({"type": "box", "children": toggles}),
            20,
            None,
        );
        assert_eq!((many.clipped.len(), many.clipped_more), (8, 4));
    }

    const PROSE: &str = "The viewer reserves rows for every paragraph before drawing it, and \
        wrapping at word boundaries takes more rows than cells divided by width whenever a long \
        word such as internationalisation moves to the next line.\n\n\
        Wide 日本語のテキスト characters, anunbreakablewordmuchlongerthananynarrowpanecouldeverhold, \
        and a trailing   run of spaces. LAST-WORD";

    fn wrapping() -> Vec<(&'static str, serde_json::Value)> {
        let text = serde_json::json!({"type": "text", "text": PROSE});
        let markdown = serde_json::json!({"type": "markdown", "text": format!(
            "# A heading long enough to wrap in a narrow pane\n\n**Bold** and `code`: {PROSE}\n\n\
             - a bullet that is long enough to wrap onto a second line at most widths\n\
             > a quote that is long enough to wrap onto a second line at most widths\n\
             ```\nlet fenced = \"code that is long enough to wrap in a narrow pane\";\n```"
        )});
        vec![
            (
                "alone",
                serde_json::json!({"type": "box", "children": [text, markdown]}),
            ),
            (
                "bordered",
                serde_json::json!({"type": "box", "title": "Boxed", "children": [text, markdown]}),
            ),
            (
                "row",
                serde_json::json!({"type": "box", "direction": "row", "children": [text, markdown]}),
            ),
            (
                "row in a border",
                serde_json::json!({"type": "box", "border": true, "children": [
                    {"type": "box", "direction": "row", "children": [markdown, text, text]}
                ]}),
            ),
        ]
    }

    #[test]
    fn wrapped_text_and_markdown_get_the_rows_they_need() {
        for (name, spec) in wrapping() {
            for width in 20..=100 {
                let l = layout(spec.clone(), width, None);
                assert_eq!(l.clipped, [], "{name} at width {width}");
                assert_eq!(l.hidden_rows, 0, "{name} at width {width}");
            }
        }
    }

    #[test]
    fn word_wrapped_text_keeps_its_last_word() {
        let spec = serde_json::json!({"type": "text", "text": "aaaa bbbbbbbb cc"});
        let mut app = App::default();
        app.render_with(
            "main".into(),
            volvelle_schema::parse_spec(spec).unwrap(),
            None,
        );
        let text = render(&mut app, 10, None).unwrap();
        assert_eq!(text, "aaaa\nbbbbbbbb\ncc");
        assert_eq!(app.layout.unwrap().clipped, []);
    }
}
