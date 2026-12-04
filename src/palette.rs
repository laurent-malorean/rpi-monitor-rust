//! Palette commune : le terminal lit les couleurs du thème sombre de la page Web (`web/styles.css`),
//! seule définition des couleurs du projet.

use crate::collector::Key;
use ratatui::style::Color;
use std::collections::HashMap;
use std::sync::OnceLock;

const CSS: &str = include_str!("../web/styles.css");

/// Couleurs `#rrggbb` déclarées dans le bloc du thème sombre.
fn dark_theme() -> &'static HashMap<String, Color> {
    static DARK: OnceLock<HashMap<String, Color>> = OnceLock::new();
    DARK.get_or_init(|| {
        let block = CSS.split("prefers-color-scheme: dark").nth(1).unwrap_or("");
        let block = block.split("}\n}").next().unwrap_or("");
        block
            .split(';')
            .filter_map(|decl| {
                let (name, value) = decl.split_once(':')?;
                let name = name.trim().strip_prefix("--")?;
                Some((name.to_string(), hex(value.trim())?))
            })
            .collect()
    })
}

fn hex(v: &str) -> Option<Color> {
    let h = v.strip_prefix('#').filter(|h| h.len() == 6)?;
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(Color::Rgb(byte(0)?, byte(2)?, byte(4)?))
}

/// Couleur d'une variable du thème sombre ; absente (ce qu'un test interdit) : couleur par défaut du terminal.
fn color(name: &str) -> Color {
    dark_theme().get(name).copied().unwrap_or(Color::Reset)
}

/// Couleur d'un indicateur (`--c-<id>`).
pub fn indicator(key: Key) -> Color {
    color(&format!("c-{}", key.id()))
}

/// Couleur du cœur `i` du CPU (`--c-core0` à `--c-core7`, puis on recommence).
pub fn core(i: usize) -> Color {
    color(&format!("c-core{}", i % CORES))
}

/// Nombre de couleurs de cœurs de la palette.
pub const CORES: usize = 8;

/// Niveaux d'alerte : normal, alerte, critique (`--ok`, `--warn`, `--bad`).
pub fn ok() -> Color {
    color("ok")
}
pub fn warn() -> Color {
    color("warn")
}
pub fn bad() -> Color {
    color("bad")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_read_from_the_dark_theme_of_the_web_page() {
        assert_eq!(indicator(Key::Cpu), Color::Rgb(0x60, 0xa5, 0xfa));
        assert_eq!(indicator(Key::Temp), Color::Rgb(0xf8, 0x71, 0x71));
        assert_eq!(core(1), Color::Rgb(0xf8, 0x71, 0x71));
        assert_eq!(core(9), core(1), "au-delà de 8 cœurs, les couleurs recommencent");
        assert_eq!((ok(), warn(), bad()), (Color::Rgb(0x4a, 0xde, 0x80), Color::Rgb(0xfb, 0xbf, 0x24), Color::Rgb(0xf8, 0x71, 0x71)));
    }

    #[test]
    fn every_indicator_and_core_has_a_terminal_color() {
        for k in Key::ALL {
            assert!(matches!(indicator(k), Color::Rgb(..)), "{} sans couleur", k.id());
        }
        for i in 0..8 {
            assert!(matches!(core(i), Color::Rgb(..)), "cœur {i} sans couleur");
        }
    }
}
