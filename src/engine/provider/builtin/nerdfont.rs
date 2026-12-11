//! Nerd Font icons, looked up by name or code point.

use std::sync::Arc;

use crate::engine::provider::MatchField;
use crate::engine::provider::{
    Entry, InitContext, Provider, ProviderMeta, ProviderResult, QueryContext, entry,
};
use crate::utils::nerdfont;

/// Trigger prefix: `%home` copies a Nerd Font glyph to the clipboard.
const PREFIX: &str = "%";

/// Fuzzy-match weight for the icon name.
const WEIGHT_NAME: f32 = 1.0;
/// Fuzzy-match weight for the hex code point.
const WEIGHT_CODE_POINT: f32 = 0.2;

/// Nerd Font icon provider.
pub struct NerdfontProvider {
    rows: Option<Arc<[Entry]>>,
}

impl NerdfontProvider {
    pub fn new() -> Self {
        Self { rows: None }
    }
}

impl Default for NerdfontProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for NerdfontProvider {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta::builder("nerdfont")
            .name("Nerd Fonts")
            .prefixes(vec![PREFIX])
            .prefix_only(true)
            .build()
    }

    fn init(&mut self, _ctx: InitContext) -> ProviderResult {
        self.rows = Some(Arc::from(build_rows()));
        ProviderResult::Ok
    }

    fn query(&mut self, ctx: QueryContext) -> Arc<[Entry]> {
        let Some(rows) = &self.rows else {
            return Arc::from([]);
        };

        if let Some(code) = parse_code_point(ctx.query)
            && let Some(hits) = rows_for_code_point(rows, code)
        {
            return Arc::from(hits);
        }

        Arc::clone(rows)
    }
}

fn build_rows() -> Vec<Entry> {
    nerdfont::ICONS
        .iter()
        .map(|icon| {
            let glyph = icon.ch.to_string();
            let code_point = format!("{:x}", icon.ch as u32);
            let display_code_point = format!("U+{:04X}", icon.ch as u32);
            entry(format!("nerdfont-{}", icon.name), icon.name.to_owned())
                .subtitle(display_code_point)
                .icon_glyph(glyph.clone())
                .clipboard(glyph)
                .history_key(format!("nerdfont-{}", icon.name))
                .set_query_keeping_prefix(format!("u+{code_point}"))
                .match_fields(vec![
                    MatchField {
                        text: icon.name.to_owned(),
                        weight: WEIGHT_NAME,
                    },
                    MatchField {
                        text: code_point.clone(),
                        weight: WEIGHT_CODE_POINT,
                    },
                    MatchField {
                        text: format!("u+{code_point}"),
                        weight: WEIGHT_CODE_POINT,
                    },
                ])
        })
        .collect()
}

fn rows_for_code_point(rows: &[Entry], code: u32) -> Option<Vec<Entry>> {
    let ch = char::from_u32(code)?;
    let glyph = ch.to_string();
    let number = format!("{code:x}");
    let hits: Vec<Entry> = rows
        .iter()
        .filter(
            |row| matches!(&row.icon, Some(crate::engine::provider::Icon::Glyph(g)) if g == &glyph),
        )
        .map(|row| {
            entry(row.id.clone(), row.title.clone())
                .subtitle(format!("U+{:04X}", code))
                .icon_glyph(glyph.clone())
                .clipboard(number.clone())
                .history_key(row.id.clone())
                .set_query_keeping_prefix(row.title.clone())
                .score(1.0)
        })
        .collect();
    if hits.is_empty() { None } else { Some(hits) }
}

/// Parse a code point query: `f0335`, `u+f0335`, `0xf0335`.
fn parse_code_point(query: &str) -> Option<u32> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let hex = if let Some(rest) = query.strip_prefix("u+") {
        rest
    } else if let Some(rest) = query.strip_prefix("U+") {
        rest
    } else if let Some(rest) = query.strip_prefix("0x") {
        rest
    } else if let Some(rest) = query.strip_prefix("0X") {
        rest
    } else if query.len() >= 4 && query.chars().all(|c| c.is_ascii_hexdigit()) {
        query
    } else {
        return None;
    };
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::provider::{Action, Generation, Icon, Rank};
    use crate::engine::scoring::history::{KnownHistory, QueryHistory};

    fn provider() -> NerdfontProvider {
        let mut provider = NerdfontProvider::new();
        provider.init(InitContext {
            data_dir: std::path::Path::new("/tmp"),
            extra: None,
            debug: false,
        });
        provider
    }

    fn query(provider: &mut NerdfontProvider, text: &str) -> Arc<[Entry]> {
        provider.query(QueryContext {
            prefix: Some(PREFIX),
            query: text,
            original: text,
            history: &QueryHistory::EMPTY,
            known_history_keys: &KnownHistory::EMPTY,
            generation: Generation::default(),
        })
    }

    #[test]
    fn meta_is_prefix_only() {
        let meta = NerdfontProvider::new().meta();
        assert_eq!(meta.id, "nerdfont");
        assert_eq!(meta.name, "Nerd Fonts");
        assert_eq!(meta.prefixes, vec!["%"]);
        assert!(meta.prefix_only);
    }

    #[test]
    fn empty_query_returns_full_icon_set() {
        let mut provider = provider();
        let rows = query(&mut provider, "");
        assert_eq!(rows.len(), nerdfont::ICONS.len());
    }

    #[test]
    fn name_query_returns_full_set_for_fuzzy_ranking() {
        let mut provider = provider();
        let rows = query(&mut provider, "lightbulb");
        assert_eq!(rows.len(), nerdfont::ICONS.len());
        let row = rows
            .iter()
            .find(|row| row.title == "md-lightbulb")
            .expect("md-lightbulb row");
        assert_eq!(row.subtitle.as_deref(), Some("U+F0335"));
        assert_eq!(row.icon, Some(Icon::Glyph("󰌵".to_owned())));
        assert_eq!(
            row.action,
            Action::Clipboard {
                value: "󰌵".to_owned()
            }
        );
        assert_eq!(row.history_key.as_deref(), Some("nerdfont-md-lightbulb"));
        assert_eq!(row.set_query.as_ref().unwrap().query, "u+f0335");
        assert!(row.set_query.as_ref().unwrap().keep_prefix);
    }

    #[test]
    fn code_point_query_returns_matching_icon() {
        let mut provider = provider();
        let rows = query(&mut provider, "f0335");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "md-lightbulb");
        assert_eq!(rows[0].icon, Some(Icon::Glyph("󰌵".to_owned())));
        assert!(matches!(rows[0].rank, Rank::Score(1.0)));
        assert_eq!(rows[0].set_query.as_ref().unwrap().query, "md-lightbulb");
    }

    #[test]
    fn prefixed_code_point_query_is_supported() {
        let mut provider = provider();
        let rows = query(&mut provider, "u+f0335");
        assert_eq!(rows[0].title, "md-lightbulb");

        let rows = query(&mut provider, "0xF0335");
        assert_eq!(rows[0].title, "md-lightbulb");
    }

    #[test]
    fn unknown_code_point_falls_back_to_full_set() {
        let mut provider = provider();
        let rows = query(&mut provider, "ffffff");
        assert_eq!(rows.len(), nerdfont::ICONS.len());
    }
}
