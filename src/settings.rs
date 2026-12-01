//! `settings.ini` neben der Exe: die einzige Datei, die MeshInspector sich merkt — Vorlieben
//! aus dem Einstellungs-Popup. Sonst keine Projektdateien und kein Sitzungszustand.
//!
//! Format: eine Einstellung je Zeile, `key=value`. Leerzeilen und Zeilen mit `#` oder `;`
//! am Anfang sind Kommentare. Unbekannte Schlüssel, Zeilen ohne `=` und ungültige Werte
//! werden übergangen — eine kaputte Datei kostet höchstens die Einstellung, nie den Start.

use std::path::PathBuf;

use crate::i18n::Language;

pub const FILE_NAME: &str = "settings.ini";

/// Farbe von Show Wire, wie sie bis zur Einstellung fest im Shader stand: dunkles Grau,
/// linear 0,08 (sRGB 0x50), Deckkraft 0,8. sRGB mit unmultipliziertem Alpha, wie der
/// Farbwähler und die INI-Datei sie führen.
pub const DEFAULT_WIRE_COLOR: [u8; 4] = [0x50, 0x50, 0x50, 0xcc];

/// Vertikaler Öffnungswinkel der Kamera in Grad: Standard (wie bisher fest) und Grenzen.
pub const DEFAULT_FOV: f32 = 45.0;
pub const FOV_RANGE: std::ops::RangeInclusive<f32> = 20.0..=90.0;

/// Länge der Normalen-Anzeige als Faktor auf die bisherige Länge (2 % des Szenenradius).
pub const DEFAULT_NORMAL_LENGTH: f32 = 1.0;
pub const NORMAL_LENGTH_RANGE: std::ops::RangeInclusive<f32> = 0.1..=5.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub language: Language,
    /// Dateiname im HDRI-Ordner; `None` = eingebautes Studio-HDRI. Ausgewertet von der
    /// HDRI-Auswahl, hier nur gelesen und geschrieben.
    pub hdri: Option<String>,
    /// Kantenfarbe von Show Wire (alle Stufen), sRGB + Alpha.
    pub wire_color: [u8; 4],
    /// Vertikaler Öffnungswinkel in Grad, innerhalb von `FOV_RANGE`.
    pub fov: f32,
    /// Faktor auf die Standardlänge der Normalen-Anzeige, innerhalb von `NORMAL_LENGTH_RANGE`.
    pub normal_length: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            hdri: None,
            wire_color: DEFAULT_WIRE_COLOR,
            fov: DEFAULT_FOV,
            normal_length: DEFAULT_NORMAL_LENGTH,
        }
    }
}

impl Settings {
    /// Liest `settings.ini` neben der Exe. Fehlt die Datei oder ist sie unlesbar, gelten
    /// die Standardwerte. Läuft einmal im Startpfad: wenige Bytes, die Sprache muss vor
    /// dem ersten Bild feststehen.
    pub fn load() -> Settings {
        let Some(path) = path() else {
            return Settings::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(error) => {
                log::warn!("{} nicht lesbar: {error}", path.display());
                Settings::default()
            }
        }
    }

    /// Schreibt die Einstellungen in einem eigenen Thread, nie auf dem Main-Thread.
    /// Fehler (z. B. schreibgeschützter Programmordner) landen nur im Log; die
    /// Einstellung gilt dann eben nur für diese Sitzung.
    pub fn save_in_background(&self) {
        let Some(path) = path() else {
            log::warn!("{FILE_NAME}: Ordner der Exe unbekannt, nicht gespeichert");
            return;
        };
        let text = self.to_ini();
        let spawned = std::thread::Builder::new()
            .name("settings save".into())
            .spawn(move || match std::fs::write(&path, text) {
                Ok(()) => log::info!("Einstellungen gespeichert: {}", path.display()),
                Err(error) => log::warn!("{} nicht geschrieben: {error}", path.display()),
            });
        if let Err(error) = spawned {
            log::warn!("{FILE_NAME}: Speicher-Thread nicht gestartet: {error}");
        }
    }

    pub fn to_ini(&self) -> String {
        format!(
            "# MeshInspector\nlanguage={}\nhdri={}\nwire_color={}\nfov={}\n\
             normal_length={}\n",
            self.language.code(),
            self.hdri.as_deref().unwrap_or(""),
            hex_color(self.wire_color),
            self.fov,
            self.normal_length
        )
    }
}

/// `settings.ini` im Ordner der Exe.
fn path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(FILE_NAME))
}

pub fn parse(text: &str) -> Settings {
    let mut settings = Settings::default();
    // Ein BOM am Dateianfang (Windows-Editoren) gehört nicht zum ersten Schlüssel.
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "language" => settings.language = Language::from_code(value).unwrap_or_default(),
            "hdri" => settings.hdri = valid_hdri(value),
            "wire_color" => settings.wire_color = parse_color(value).unwrap_or(DEFAULT_WIRE_COLOR),
            "fov" => settings.fov = parse_in(value, FOV_RANGE).unwrap_or(DEFAULT_FOV),
            "normal_length" => {
                settings.normal_length =
                    parse_in(value, NORMAL_LENGTH_RANGE).unwrap_or(DEFAULT_NORMAL_LENGTH)
            }
            _ => {}
        }
    }
    settings
}

/// Eine Zahl innerhalb von `range`; außerhalb, NaN oder unlesbar ergibt `None` (Standard).
/// Ein Komma als Dezimaltrenner wird angenommen — die Datei ist von Hand editierbar.
fn parse_in(value: &str, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    let number: f32 = value.replace(',', ".").parse().ok()?;
    range.contains(&number).then_some(number)
}

/// `#rrggbbaa`, immer mit Alpha, damit die Datei eindeutig bleibt.
fn hex_color([r, g, b, a]: [u8; 4]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

/// `#rrggbb` (deckend) oder `#rrggbbaa`, Groß- oder Kleinschreibung, `#` optional.
fn parse_color(value: &str) -> Option<[u8; 4]> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    let alpha = if hex.len() == 8 { byte(6)? } else { 0xff };
    Some([byte(0)?, byte(2)?, byte(4)?, alpha])
}

/// Nur ein schlichter Dateiname: Ein Eintrag soll nicht aus dem HDRI-Ordner hinauszeigen.
fn valid_hdri(value: &str) -> Option<String> {
    let plain =
        !value.is_empty() && !value.contains(['/', '\\', ':']) && value != "." && value != "..";
    plain.then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_empty_file_gives_defaults() {
        assert_eq!(parse(""), Settings::default());
        assert_eq!(Settings::default().language, Language::En);
        assert_eq!(Settings::default().hdri, None);
    }

    #[test]
    fn reads_display_values_within_their_ranges() {
        let settings = parse("fov=30\nnormal_length=0,5\n");
        assert_eq!(settings.fov, 30.0);
        assert_eq!(settings.normal_length, 0.5);
        // Grenzen gehören dazu, alles jenseits fällt auf den Standard.
        assert_eq!(parse("fov=20").fov, 20.0);
        assert_eq!(parse("fov=90").fov, 90.0);
        for broken in ["19.9", "90.1", "NaN", "inf", "-45", "abc", ""] {
            assert_eq!(parse(&format!("fov={broken}")).fov, DEFAULT_FOV, "{broken}");
            assert_eq!(
                parse(&format!("normal_length={broken}")).normal_length,
                DEFAULT_NORMAL_LENGTH,
                "{broken}"
            );
        }
        assert_eq!(
            parse("normal_length=0.09").normal_length,
            DEFAULT_NORMAL_LENGTH
        );
        assert_eq!(parse("normal_length=5").normal_length, 5.0);
    }

    #[test]
    fn reads_wire_color_and_falls_back_on_garbage() {
        assert_eq!(Settings::default().wire_color, DEFAULT_WIRE_COLOR);
        assert_eq!(
            parse("wire_color=#FF8000\n").wire_color,
            [0xff, 0x80, 0x00, 0xff]
        );
        assert_eq!(
            parse("wire_color = 10203040").wire_color,
            [0x10, 0x20, 0x30, 0x40]
        );
        for broken in ["#12345", "#gg0000", "red", "", "#1234567890", "#ä12345"] {
            assert_eq!(
                parse(&format!("wire_color={broken}")).wire_color,
                DEFAULT_WIRE_COLOR,
                "{broken}"
            );
        }
    }

    #[test]
    fn reads_known_keys() {
        let settings = parse("\u{feff}# Kommentar\n language = de \nhdri=studio_small.hdr\n");
        assert_eq!(settings.language, Language::De);
        assert_eq!(settings.hdri.as_deref(), Some("studio_small.hdr"));
    }

    #[test]
    fn unknown_values_fall_back_to_defaults() {
        let settings = parse("language=fr\nhdri=\n");
        assert_eq!(settings, Settings::default());
        // Nichts außerhalb des HDRI-Ordners.
        assert_eq!(parse("hdri=..\\evil.hdr").hdri, None);
        assert_eq!(parse("hdri=C:/x.hdr").hdri, None);
    }

    #[test]
    fn broken_lines_and_unknown_keys_are_skipped() {
        let settings = parse("garbage\n=de\nfuture_key=1\n;language=en\nLANGUAGE=de\n\0\0\n");
        assert_eq!(settings.language, Language::De);
        assert_eq!(settings.hdri, None);
    }

    #[test]
    fn round_trip() {
        for settings in [
            Settings::default(),
            Settings {
                language: Language::De,
                hdri: Some("sunset.hdr".to_owned()),
                wire_color: [1, 2, 254, 128],
                fov: 37.5,
                normal_length: 0.123,
            },
        ] {
            assert_eq!(parse(&settings.to_ini()), settings);
        }
    }
}
