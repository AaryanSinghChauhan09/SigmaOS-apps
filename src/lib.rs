#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-apps — curated default applications and profiles.
//!
//! Parses `.desktop` entries (freedesktop spec subset), indexes them into
//! an application registry, resolves MIME defaults, and applies named
//! app profiles (e.g. "minimal", "developer"). Std-only.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// A parsed `.desktop` application entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub id: String, // filename, e.g. "firefox.desktop"
    pub name: String,
    pub exec: String,
    pub mime_types: Vec<String>,
    pub categories: Vec<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub terminal: bool,
}

/// Errors parsing desktop entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppError {
    Malformed(String),
    Io(std::io::ErrorKind),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "malformed desktop entry: {m}"),
            Self::Io(k) => write!(f, "io error: {k:?}"),
        }
    }
}

impl std::error::Error for AppError {}

fn split_list(v: &str) -> Vec<String> {
    v.split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parse a `.desktop` file's contents. Only `[Desktop Entry]` group keys
/// are read; localized `Name[xx]` keys are ignored in favor of `Name`.
pub fn parse_desktop_entry(id: &str, text: &str) -> Result<DesktopEntry, AppError> {
    let mut e = DesktopEntry {
        id: id.to_string(),
        name: String::new(),
        exec: String::new(),
        mime_types: Vec::new(),
        categories: Vec::new(),
        no_display: false,
        hidden: false,
        terminal: false,
    };
    let mut in_group = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| AppError::Malformed(line.to_string()))?;
        let key = k.trim();
        // Skip localized variants like Name[de]
        if key.contains('[') {
            continue;
        }
        match key {
            "Type" => {
                if v.trim() != "Application" {
                    return Err(AppError::Malformed(format!("non-Application type in {id}")));
                }
            }
            "Name" => e.name = v.trim().to_string(),
            "Exec" => e.exec = v.trim().to_string(),
            "MimeType" => e.mime_types = split_list(v),
            "Categories" => e.categories = split_list(v),
            "NoDisplay" => e.no_display = v.trim() == "true",
            "Hidden" => e.hidden = v.trim() == "true",
            "Terminal" => e.terminal = v.trim() == "true",
            _ => {}
        }
    }
    if e.name.is_empty() {
        return Err(AppError::Malformed(format!("{id}: missing Name")));
    }
    Ok(e)
}

/// Registry of desktop entries indexed by id and MIME type.
#[derive(Debug, Default)]
pub struct AppRegistry {
    entries: BTreeMap<String, DesktopEntry>,
    by_mime: BTreeMap<String, Vec<String>>,
}

impl AppRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load all `*.desktop` files in a directory (non-recursive).
    pub fn load_dir(&mut self, dir: &Path) -> Result<usize, AppError> {
        let rd = std::fs::read_dir(dir).map_err(|e| AppError::Io(e.kind()))?;
        let mut n = 0;
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let id = p.file_name().unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&p).map_err(|e| AppError::Io(e.kind()))?;
            match parse_desktop_entry(&id, &text) {
                Ok(e) => {
                    self.index(e);
                    n += 1;
                }
                Err(AppError::Malformed(_)) => continue, // skip broken entries
                Err(e) => return Err(e),
            }
        }
        Ok(n)
    }

    fn index(&mut self, e: DesktopEntry) {
        for m in &e.mime_types {
            self.by_mime
                .entry(m.clone())
                .or_default()
                .push(e.id.clone());
        }
        self.entries.insert(e.id.clone(), e);
    }

    /// Insert a pre-parsed entry.
    pub fn insert(&mut self, e: DesktopEntry) {
        self.index(e);
    }

    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.entries.get(id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Visible applications (not Hidden, not NoDisplay), sorted by name.
    pub fn visible_apps(&self) -> Vec<&DesktopEntry> {
        let mut v: Vec<_> = self
            .entries
            .values()
            .filter(|e| !e.hidden && !e.no_display)
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Candidate apps for a MIME type (registry order = priority).
    pub fn apps_for_mime(&self, mime: &str) -> &[String] {
        self.by_mime.get(mime).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Search visible apps by name substring (case-insensitive).
    pub fn search(&self, query: &str) -> Vec<&DesktopEntry> {
        let q = query.to_lowercase();
        self.visible_apps()
            .into_iter()
            .filter(|e| e.name.to_lowercase().contains(&q) || e.id.to_lowercase().contains(&q))
            .collect()
    }
}

/// A named set of preferred applications for common roles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppProfile {
    pub name: String,
    /// role → desktop-entry id
    pub roles: BTreeMap<String, String>,
}

/// Built-in profiles mirroring common desktop defaults.
pub fn builtin_profiles() -> Vec<AppProfile> {
    let mk = |name: &str, roles: &[(&str, &str)]| AppProfile {
        name: name.into(),
        roles: roles
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    vec![
        mk(
            "base",
            &[
                ("browser", "firefox.desktop"),
                ("terminal", "org.gnome.Terminal.desktop"),
                ("editor", "org.gnome.TextEditor.desktop"),
                ("files", "org.gnome.Nautilus.desktop"),
            ],
        ),
        mk(
            "developer",
            &[
                ("browser", "firefox.desktop"),
                ("terminal", "org.gnome.Terminal.desktop"),
                ("editor", "code.desktop"),
                ("files", "org.gnome.Nautilus.desktop"),
                ("git", "gitg.desktop"),
            ],
        ),
    ]
}

/// Resolve a profile role to a concrete entry present in the registry.
pub fn resolve_profile<'a>(
    profile: &AppProfile,
    registry: &'a AppRegistry,
    role: &str,
) -> Option<&'a DesktopEntry> {
    profile
        .roles
        .get(role)
        .and_then(|id| registry.get(id))
        .filter(|e| !e.hidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nMimeType=text/html;application/xhtml+xml;\nCategories=Network;WebBrowser;\n";
    const HIDDEN_APP: &str =
        "[Desktop Entry]\nType=Application\nName=Helper\nExec=helper\nNoDisplay=true\n";

    #[test]
    fn arrange_act_assert_parse_entry() {
        // Arrange / Act
        let e = parse_desktop_entry("firefox.desktop", FIREFOX).unwrap();
        // Assert
        assert_eq!(e.name, "Firefox");
        assert_eq!(e.mime_types, vec!["text/html", "application/xhtml+xml"]);
        assert_eq!(e.categories, vec!["Network", "WebBrowser"]);
        assert!(!e.no_display);
    }

    #[test]
    fn registry_index_search_and_mime() {
        // Arrange
        let mut r = AppRegistry::new();
        r.insert(parse_desktop_entry("firefox.desktop", FIREFOX).unwrap());
        r.insert(parse_desktop_entry("helper.desktop", HIDDEN_APP).unwrap());
        // Act / Assert
        assert_eq!(r.len(), 2);
        assert_eq!(r.visible_apps().len(), 1);
        assert_eq!(
            r.apps_for_mime("text/html"),
            &["firefox.desktop".to_string()]
        );
        assert_eq!(r.search("fire").len(), 1);
        assert!(r.search("helper").is_empty()); // NoDisplay filtered
    }

    #[test]
    fn malformed_entries_rejected() {
        // Arrange / Act / Assert
        assert!(parse_desktop_entry("x.desktop", "[Desktop Entry]\nExec=foo\n").is_err()); // no Name
        assert!(parse_desktop_entry("x.desktop", "[Desktop Entry]\nType=Link\nName=X\n").is_err());
        assert!(parse_desktop_entry("x.desktop", "not a desktop file\n").is_err());
    }

    #[test]
    fn profiles_resolve_against_registry() {
        // Arrange
        let mut r = AppRegistry::new();
        r.insert(parse_desktop_entry("firefox.desktop", FIREFOX).unwrap());
        let profiles = builtin_profiles();
        // Act / Assert
        assert!(resolve_profile(&profiles[0], &r, "browser").is_some());
        assert!(resolve_profile(&profiles[0], &r, "editor").is_none()); // not installed
    }
}
