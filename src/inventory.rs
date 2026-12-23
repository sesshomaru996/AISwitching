// Read names and locations only; never execute a configured server or expose its arguments.
use super::*;
use anyhow::Result;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Inventory {
    entries: BTreeMap<(&'static str, String), Vec<PathBuf>>,
    errors: Vec<PathBuf>,
}

impl Inventory {
    fn add(&mut self, kind: &'static str, name: &str, path: &Path) {
        let key = (kind, logs::mask_secrets(name));
        self.entries.entry(key).or_default().push(path.to_owned());
    }

    fn servers(&mut self, path: &Path) -> Result<()> {
        let Some(bytes) = fsutil::read(path)? else {
            return Ok(());
        };
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if path.extension().is_some_and(|e| e == "toml") {
            let doc = std::str::from_utf8(&bytes)?.parse::<toml_edit::DocumentMut>()?;
            if let Some(servers) = doc.get("mcp_servers").and_then(|s| s.as_table_like()) {
                for (name, _) in servers.iter() {
                    self.add("MCP", name, path);
                }
            }
        } else {
            let data: serde_json::Value = serde_json::from_slice(&bytes)?;
            if let Some(servers) = data["mcpServers"].as_object() {
                for name in servers.keys() {
                    self.add("MCP", name, path);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn scan(paths: &AppPaths) -> Self {
        let mut result = Self::default();
        for file in [
            paths.codex_home.join("config.toml"),
            Claude { config: paths.claude_config.clone(), home: paths.user_home.clone() }
                .global().unwrap_or_else(|_| paths.user_home.join(".claude.json")),
            paths.gemini_dir.join("config/mcp_config.json"),
            paths.claude_config.join("settings.json"),
            paths.gemini_dir.join("settings.json"),
            paths.gemini_dir.join("antigravity/mcp_config.json"),
        ] {
            if result.servers(&file).is_err() {
                result.errors.push(file);
            }
        }
        for file in [
            paths.codex_home.join("AGENTS.md"),
            paths.claude_config.join("CLAUDE.md"),
            paths.gemini_dir.join("GEMINI.md"),
        ] {
            if file.is_file() {
                result.add(
                    "Instructions",
                    &file.file_name().unwrap().to_string_lossy(),
                    &file,
                );
            }
        }
        for dir in [
            paths.codex_home.join("skills"),
            paths.codex_home.join("skills/.system"),
            paths.user_home.join(".agents/skills"),
            paths.claude_config.join("skills"),
            paths.gemini_dir.join("antigravity/skills"),
        ] {
            match std::fs::read_dir(&dir) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        if entry.file_name().to_string_lossy().starts_with('.') {
                            continue;
                        }
                        let path = entry.path().join("SKILL.md");
                        if path.is_file() {
                            result.add("Skill", &entry.file_name().to_string_lossy(), &path);
                        } else if entry.path().is_dir() {
                            result.errors.push(path);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => result.errors.push(dir),
            }
        }
        result
    }

    pub(crate) fn summary(&self) -> serde_json::Value {
        let count = |kind| self.entries.keys().filter(|(k, _)| *k == kind).count();
        serde_json::json!({"mcp":count("MCP"), "skills":count("Skill"), "instructions":count("Instructions"),
            "duplicates":self.entries.values().filter(|v| v.len() > 1).count(), "errors":self.errors.len()})
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui) {
        crate::ui_theme::section(ui, t("inv.title"), t("inv.title"), "", false, |ui| {
            if crate::ui_theme::button(ui, t("ui.refresh_now")).clicked() {
                *self = Self::scan(&AppPaths::from_env());
            }
            ui.small(t("inv.hint"));
            for path in &self.errors {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("{}: {}", t("inv.issue"), path.display()),
                );
            }
            for ((kind, name), files) in &self.entries {
                crate::ui_theme::section(ui, (kind, name),
                    &format!(
                        "{kind} · {name}{}",
                        if files.len() > 1 { t("inv.repeat") } else { "" }
                    ), &crate::numbers::integer(files.len()), false,
                    |ui| {
                        for path in files {
                            ui.label(path.display().to_string());
                            if crate::ui_theme::button(ui, t("ui.open_folder")).clicked()
                                && let Some(parent) = path.parent()
                                && Command::new("explorer.exe").arg(parent).spawn().is_err()
                            {
                                ui.label(t("inv.issue"));
                            }
                        }
                    },
                );
            }
        });
    }
}

#[test]
fn inventory_never_displays_server_credentials() {
    let dir = fsutil::TestDir::new();
    let mut inventory = Inventory::default();
    for (file, data) in [
        ("config.toml", "[mcp_servers.example]\ncommand='secret'"),
        (
            "settings.json",
            r#"{"mcpServers":{"example":{"env":{"TOKEN":"secret"}}}}"#,
        ),
    ] {
        let path = dir.0.join(file);
        std::fs::write(&path, data).unwrap();
        inventory.servers(&path).unwrap();
    }
    let summary = inventory.summary();
    assert_eq!(summary["duplicates"], 1);
    assert_eq!(summary["mcp"], 1);
    assert!(!summary.to_string().contains("secret"));
}
