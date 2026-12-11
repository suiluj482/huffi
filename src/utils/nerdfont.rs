//! Nerd Font icon lookup.
//!
//! The full name -> codepoint map is generated from `data/nerdfont/glyphnames.json`
//! by `build.rs` (pinned, checked-in source data). Lookups are binary searches
//! over a sorted static table.

include!(concat!(env!("OUT_DIR"), "/nerdfont_icons.rs"));

/// Look up a Nerd Font glyph by its canonical name (e.g. `md-lightbulb`).
pub fn lookup(name: &str) -> Option<char> {
    ICONS
        .binary_search_by_key(&name, |icon| icon.name)
        .ok()
        .map(|idx| ICONS[idx].ch)
}

/// Look up a Material Design icon by its MDI name.
///
/// Home Assistant reports icons as `mdi:<name>` (e.g. `mdi:lightbulb`).
/// Nerd Fonts v3 uses the `md-<name>` prefix for the same icons and uses
/// underscores in names (`md-home_assistant`), while MDI uses hyphens.
pub fn mdi(name: &str) -> Option<char> {
    let name = name.strip_prefix("mdi:").unwrap_or(name).trim();
    if name.is_empty() {
        return None;
    }
    let normalized = name.replace('-', "_");
    lookup(&format!("md-{normalized}")).or_else(|| lookup(&format!("md-{name}")))
}

/// Resolve a Nerd Font icon name to a glyph string.
pub fn resolve_glyph(name: &str) -> Option<String> {
    resolve(name).map(|ch| ch.to_string())
}

/// Resolve an icon name as provided by an external source.
///
/// Currently supports MDI names (`mdi:*`) and falls back to a direct Nerd Font
/// icon name lookup.
pub fn resolve(name: &str) -> Option<char> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.starts_with("mdi:") {
        return mdi(name);
    }
    lookup(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_finds_a_known_nerd_font_icon() {
        assert_eq!(lookup("md-lightbulb"), Some('\u{f0335}'));
    }

    #[test]
    fn mdi_accepts_prefixed_and_bare_names() {
        assert_eq!(mdi("mdi:lightbulb"), lookup("md-lightbulb"));
        assert_eq!(mdi("lightbulb"), lookup("md-lightbulb"));
    }

    #[test]
    fn resolve_handles_mdi_and_direct_names() {
        assert_eq!(resolve("mdi:home-assistant"), lookup("md-home_assistant"));
        assert_eq!(resolve("cod-home"), lookup("cod-home"));
        assert_eq!(resolve(""), None);
        assert_eq!(resolve_glyph("md-lightbulb"), Some("󰌵".to_owned()));
    }

    #[test]
    fn map_is_sorted_by_name() {
        assert!(ICONS.windows(2).all(|pair| pair[0].name < pair[1].name));
        assert!(ICONS.len() > 1000);
    }
}
