//! The terminal app that places the viewer's pane: Rex or herdr. A host only
//! opens and closes the pane; all UI data moves over volvelle's own socket.

use std::process::Command;

use anyhow::{Context, bail};

pub enum Host {
    /// `block` is the agent's own pane, which the viewer opens beside.
    Rex {
        session: String,
        block: String,
    },
    Herdr {
        origin: String,
    },
}

impl Host {
    /// Rex wins when both are present, since herdr can run inside a Rex pane.
    pub fn detect() -> Option<Self> {
        let var = |k| std::env::var(k).ok().filter(|v: &String| !v.is_empty());
        if let (Some(session), Some(block)) = (var("REX_SESSION"), var("REX_BLOCK")) {
            return Some(Host::Rex { session, block });
        }
        let inside = var("HERDR_ENV").is_some_and(|v| v == "1");
        let origin = var("HERDR_PANE_ID").filter(|_| inside)?;
        Some(Host::Herdr { origin })
    }

    /// The agent's own pane, which names its socket and its session log.
    pub fn origin(&self) -> &str {
        match self {
            Host::Rex { block, .. } => block,
            Host::Herdr { origin } => origin,
        }
    }

    /// Names the agent's socket after its pane. A Rex block id is a UUID too
    /// long for `sun_path` under macOS's temp dir, so only its last group,
    /// which is random, is kept.
    pub fn socket_tag(&self) -> String {
        let id = match self {
            Host::Rex { block, .. } => block.rsplit('-').next().unwrap_or(block),
            Host::Herdr { origin } => origin,
        };
        id.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
    }

    /// Splits a pane to the right of the agent's and runs `argv` in it.
    /// Returns the new pane's id.
    pub fn open(&self, argv: &[String], focus: bool) -> anyhow::Result<String> {
        match self {
            Host::Rex { session, block } => {
                let focus = format!("--focus={focus}");
                let out = Command::new(rex_bin())
                    .args(["split", "-s", session, "-b", block, "--split=right"])
                    .args([
                        &focus,
                        "--label",
                        "volvelle",
                        "--shell=none",
                        "--json",
                        "--",
                    ])
                    .args(argv)
                    .output()
                    .context("running rex split")?;
                let reply: serde_json::Value =
                    serde_json::from_slice(&out.stdout).with_context(|| {
                        format!("rex split: {}", String::from_utf8_lossy(&out.stderr))
                    })?;
                let Some(pane) = reply["block_ids"][0].as_str() else {
                    bail!("rex split returned no block: {reply}");
                };
                Ok(pane.to_string())
            }
            Host::Herdr { origin } => {
                let focus = if focus { "--focus" } else { "--no-focus" };
                let out = Command::new("herdr")
                    .args(["pane", "split", origin, "--direction", "right", focus])
                    .output()
                    .context("running herdr pane split")?;
                let reply: serde_json::Value =
                    serde_json::from_slice(&out.stdout).with_context(|| {
                        format!("herdr pane split: {}", String::from_utf8_lossy(&out.stderr))
                    })?;
                let Some(pane) = reply["result"]["pane"]["pane_id"].as_str() else {
                    bail!("herdr pane split returned no pane: {reply}");
                };
                let quoted: Vec<String> = argv.iter().map(|a| shell_quote(a)).collect();
                let cmd = format!("exec {}", quoted.join(" "));
                let status = Command::new("herdr")
                    .args(["pane", "run", pane, &cmd])
                    .status()?;
                if !status.success() {
                    bail!("herdr pane run failed in pane {pane}");
                }
                let _ = Command::new("herdr")
                    .args(["pane", "rename", pane, "volvelle"])
                    .output();
                Ok(pane.to_string())
            }
        }
    }

    pub fn close(&self, pane: &str) {
        let _ = match self {
            Host::Rex { session, .. } => Command::new(rex_bin())
                .args(["block", "close", "-s", session, pane])
                .output(),
            Host::Herdr { .. } => Command::new("herdr").args(["pane", "close", pane]).output(),
        };
    }
}

/// `rex` from the directory Rex exports, else PATH.
fn rex_bin() -> String {
    std::env::var("REX_BIN_DIR")
        .map(|dir| format!("{dir}/rex"))
        .unwrap_or_else(|_| "rex".into())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_tags_keep_herdr_ids_whole_and_the_tail_of_rex_ids() {
        let herdr = Host::Herdr {
            origin: "w1:p2".into(),
        };
        assert_eq!(herdr.socket_tag(), "w1-p2");
        let rex = Host::Rex {
            session: "session:s".into(),
            block: "block:01a23636-55b1-7c7f-ad69-eed3830c1c11".into(),
        };
        assert_eq!(rex.socket_tag(), "eed3830c1c11");
    }
}
