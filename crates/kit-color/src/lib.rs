//! `kit-color`: UI-Framework-freie Farb-Utilities (`Rgba`, Hex-Parsing, WCAG-Kontrast, `ColorCache`)
//! sowie [`ThemeMode`] (`System | Light | Dark`).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

/// UI-agnostische 8-Bit-RGBA-Farbe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Self = Self { r: 255, g: 255, b: 255, a: 255 };

    #[inline]
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[inline]
    pub const fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    #[inline]
    pub const fn from_argb(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a }
    }

    #[inline]
    pub const fn with_alpha(self, alpha: u8) -> Self {
        Self { a: alpha, ..self }
    }

    #[inline]
    pub const fn with_alpha_f32(self, alpha: f32) -> Self {
        let clamped = if alpha <= 0.0 {
            0.0
        } else if alpha >= 1.0 {
            1.0
        } else {
            alpha
        };
        Self {
            a: (clamped * 255.0 + 0.5) as u8,
            ..self
        }
    }

    #[inline]
    pub fn to_f32_array(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }
}

/// Gibt eine vollständig transparente Farbe (Alpha = 0) zurück.
#[inline]
pub const fn transparent() -> Rgba {
    Rgba::TRANSPARENT
}

/// Ändert die Transparenz (Alpha: 0..=255) einer bestehenden [`Rgba`].
#[inline]
pub const fn with_alpha(color: Rgba, alpha: u8) -> Rgba {
    color.with_alpha(alpha)
}

/// Berechnet die relative Luminanz (0.0 ..= 1.0) gemäß WCAG 2.x.
pub fn relative_luminance(c: Rgba) -> f32 {
    fn linearize(channel: u8) -> f32 {
        let v = channel as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linearize(c.r) + 0.7152 * linearize(c.g) + 0.0722 * linearize(c.b)
}

/// Wählt für eine gegebene Hintergrundfarbe die kontrastreichere Textfarbe:
/// entweder dunkles Slate (`#0f172a`) oder reines Weiß (`#ffffff`).
///
/// Bei halbtransparentem oder transparentem Hintergrund (`alpha < 128`) wird
/// `fallback` zurückgegeben, da der effektive Hintergrund vom darunterliegenden
/// Theme bestimmt wird.
pub fn contrast_text(bg: Rgba, fallback: Rgba) -> Rgba {
    if bg.a < 128 {
        return fallback;
    }
    let dark = Rgba::from_rgb(0x0f, 0x17, 0x2a);
    let light = Rgba::WHITE;

    let l_bg = relative_luminance(bg);
    let l_dark = relative_luminance(dark);
    let l_light = 1.0_f32;

    let contrast_dark = (l_bg.max(l_dark) + 0.05) / (l_bg.min(l_dark) + 0.05);
    let contrast_light = (l_light + 0.05) / (l_bg + 0.05);

    if contrast_dark >= contrast_light {
        dark
    } else {
        light
    }
}

/// Formatiert eine [`Rgba`] als 6-stelligen Hex-String `#RRGGBB`.
pub fn to_hex(color: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

/// Formatiert eine [`Rgba`] als 8-stelligen Hex-String `#AARRGGBB`.
pub fn to_hex_argb(color: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", color.a, color.r, color.g, color.b)
}

/// Parst einen Hex-Farbstring (`#RGB`, `#RRGGBB` oder `#AARRGGBB`) mit vollem Alpha (255).
pub fn parse_hex(hex: &str) -> Option<Rgba> {
    parse_hex_with_alpha(hex, 255)
}

/// Parst einen Hex-Farbstring mit vorgegebenem Alpha (0..=255).
///
/// Unterstützte Formate (mit oder ohne `#`):
/// - 3 Zeichen (`#RGB`): RGB verdoppelt (`#f00` -> `#ff0000`), Alpha wird übernommen.
/// - 6 Zeichen (`#RRGGBB`): Standard-RGB, Alpha wird übernommen.
/// - 8 Zeichen (`#AARRGGBB`): Volles ARGB; das im Hex angegebene Alpha wird verwendet,
///   sofern `default_alpha == 255`, andernfalls überschreibt `default_alpha`.
pub fn parse_hex_with_alpha(hex: &str, default_alpha: u8) -> Option<Rgba> {
    let clean = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    match clean.len() {
        3 => {
            let r = u8::from_str_radix(&clean[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&clean[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&clean[2..3], 16).ok()? * 17;
            Some(Rgba::from_argb(default_alpha, r, g, b))
        }
        6 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            Some(Rgba::from_argb(default_alpha, r, g, b))
        }
        8 => {
            let a = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let r = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let g = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let b = u8::from_str_radix(&clean[6..8], 16).ok()?;
            let final_a = if default_alpha != 255 {
                default_alpha
            } else {
                a
            };
            Some(Rgba::from_argb(final_a, r, g, b))
        }
        _ => None,
    }
}

/// In-Memory Cache für Farben und Brushes.
#[derive(Debug, Clone, Default)]
pub struct ColorCache {
    cache: HashMap<String, Rgba>,
}

impl ColorCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, key: impl Into<String>, color: Rgba) {
        let k = key.into().to_lowercase();
        self.cache.insert(k, color);
    }

    pub fn register_hex(&mut self, key: impl Into<String>, hex: &str, alpha: u8) -> Option<Rgba> {
        let c = parse_hex_with_alpha(hex, alpha)?;
        self.register(key, c);
        Some(c)
    }

    pub fn get(&self, key: &str) -> Option<Rgba> {
        self.cache.get(&key.to_lowercase()).copied()
    }

    pub fn get_or_parse(&mut self, key_or_hex: &str, alpha: u8) -> Rgba {
        let trimmed = key_or_hex.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("keine")
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("transparent")
        {
            return transparent();
        }

        let lower = trimmed.to_lowercase();
        let cache_key = if alpha == 255 {
            lower.clone()
        } else {
            format!("{lower}_{alpha}")
        };

        if let Some(&c) = self.cache.get(&cache_key) {
            return c;
        }

        if alpha != 255 {
            if let Some(&base) = self.cache.get(&lower) {
                if base.a > 0 {
                    let derived = with_alpha(base, alpha);
                    self.cache.insert(cache_key, derived);
                    return derived;
                }
            }
        }

        let parsed = parse_hex_with_alpha(trimmed, alpha).unwrap_or_else(transparent);
        self.cache.insert(cache_key, parsed);
        parsed
    }
}

/// Unterstützte Theme-Modi für alle Desktop-Anwendungen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// Kanonische String-Repräsentation (`"system"`, `"light"`, `"dark"`).
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Deutsche Anzeige-Beschriftung.
    pub const fn label_de(&self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Hell",
            Self::Dark => "Dunkel",
        }
    }

    /// Tolerantes Parsen; unbekannte Werte fallen auf [`ThemeMode::System`] zurück.
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" | "hell" => Self::Light,
            "dark" | "dunkel" => Self::Dark,
            _ => Self::System,
        }
    }
}

impl FromStr for ThemeMode {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" => Ok(Self::System),
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            _ => Err(()),
        }
    }
}

impl fmt::Display for ThemeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Konkrete Theme-Variante (Hell oder Dunkel) für pro-App Farb-Overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ThemeVariant {
    #[default]
    Light,
    Dark,
}

impl ThemeVariant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// App-spezifische Farb-Überschreibungen für die Default-Themes aus dem Kit.
///
/// Jeder Eintrag ordnet einem semantischen Slot-Key (z. B. `"accent"`, `"bg_canvas"`)
/// einen eigenen Hex-Farbwert (`"#RRGGBB"`) zu. Fehlende Keys nutzen automatisch
/// den zentral gepflegten Kit-Default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ThemeOverrides {
    #[cfg_attr(feature = "serde", serde(default))]
    pub light: BTreeMap<String, String>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub dark: BTreeMap<String, String>,
}

impl ThemeOverrides {
    pub fn map_for(&self, variant: ThemeVariant) -> &BTreeMap<String, String> {
        match variant {
            ThemeVariant::Light => &self.light,
            ThemeVariant::Dark => &self.dark,
        }
    }

    pub fn map_for_mut(&mut self, variant: ThemeVariant) -> &mut BTreeMap<String, String> {
        match variant {
            ThemeVariant::Light => &mut self.light,
            ThemeVariant::Dark => &mut self.dark,
        }
    }

    pub fn get(&self, variant: ThemeVariant, slot: &str) -> Option<&str> {
        self.map_for(variant).get(slot).map(|s| s.as_str())
    }

    pub fn is_custom(&self, variant: ThemeVariant, slot: &str) -> bool {
        self.map_for(variant).contains_key(slot)
    }

    pub fn set(&mut self, variant: ThemeVariant, slot: impl Into<String>, hex: impl Into<String>) {
        self.map_for_mut(variant).insert(slot.into(), hex.into());
    }

    pub fn clear(&mut self, variant: ThemeVariant, slot: &str) {
        self.map_for_mut(variant).remove(slot);
    }

    pub fn clear_variant(&mut self, variant: ThemeVariant) {
        self.map_for_mut(variant).clear();
    }

    pub fn custom_count(&self, variant: ThemeVariant) -> usize {
        self.map_for(variant).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hex_rgb() {
        let c = parse_hex("#ff0000").unwrap();
        assert_eq!(c, Rgba::from_rgb(255, 0, 0));

        let c_short = parse_hex("#0f0").unwrap();
        assert_eq!(c_short, Rgba::from_rgb(0, 255, 0));
    }

    #[test]
    fn test_parse_hex_with_alpha() {
        let c = parse_hex_with_alpha("#123456", 200).unwrap();
        assert_eq!(c, Rgba::from_argb(200, 0x12, 0x34, 0x56));

        let c_argb = parse_hex("#80123456").unwrap();
        assert_eq!(c_argb, Rgba::from_argb(0x80, 0x12, 0x34, 0x56));
    }

    #[test]
    fn test_to_hex() {
        let c = Rgba::from_argb(255, 0x1a, 0x2b, 0x3c);
        assert_eq!(to_hex(c), "#1a2b3c");
        assert_eq!(to_hex_argb(c), "#ff1a2b3c");
    }

    #[test]
    fn test_color_cache() {
        let mut cache = ColorCache::new();
        cache.register("primary", Rgba::from_rgb(10, 20, 30));

        let c1 = cache.get_or_parse("primary", 255);
        assert_eq!(c1, Rgba::from_rgb(10, 20, 30));

        let c1_alpha = cache.get_or_parse("primary", 128);
        assert_eq!(c1_alpha, Rgba::from_argb(128, 10, 20, 30));

        let transparent_c = cache.get_or_parse("Keine", 255);
        assert_eq!(transparent_c.a, 0);

        let hex_c = cache.get_or_parse("#aabbcc", 200);
        assert_eq!(hex_c, Rgba::from_argb(200, 0xaa, 0xbb, 0xcc));
    }

    #[test]
    fn test_relative_luminance_and_contrast_text() {
        let dark_expected = Rgba::from_rgb(0x0f, 0x17, 0x2a);
        let light_expected = Rgba::WHITE;
        let fallback = Rgba::from_rgb(0x94, 0xa3, 0xb8);

        assert!((relative_luminance(Rgba::BLACK) - 0.0).abs() < 1e-6);
        assert!((relative_luminance(Rgba::WHITE) - 1.0).abs() < 1e-5);
        assert_eq!(contrast_text(Rgba::WHITE, fallback), dark_expected);
        assert_eq!(contrast_text(Rgba::BLACK, fallback), light_expected);
        assert_eq!(contrast_text(parse_hex("#fde047").unwrap(), fallback), dark_expected);
        assert_eq!(contrast_text(parse_hex("#1e3a8a").unwrap(), fallback), light_expected);
        assert_eq!(contrast_text(Rgba::from_argb(100, 255, 255, 255), fallback), fallback);
    }

    #[test]
    fn test_theme_mode_roundtrip() {
        assert_eq!(ThemeMode::default(), ThemeMode::System);
        assert_eq!(ThemeMode::System.as_str(), "system");
        assert_eq!(ThemeMode::Light.as_str(), "light");
        assert_eq!(ThemeMode::Dark.as_str(), "dark");
        assert_eq!(ThemeMode::from_str_lossy("dunkel"), ThemeMode::Dark);
        assert_eq!(ThemeMode::from_str_lossy("HELL"), ThemeMode::Light);
        assert_eq!(ThemeMode::from_str_lossy("unknown"), ThemeMode::System);
        assert_eq!("dark".parse::<ThemeMode>(), Ok(ThemeMode::Dark));
        assert!("invalid".parse::<ThemeMode>().is_err());
        assert_eq!(ThemeMode::Dark.to_string(), "dark");
    }
}
