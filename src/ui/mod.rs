pub mod hdri_picker;
pub mod help;
pub mod material_panel;
pub mod notices;
pub mod outliner;
pub mod plugin_ui;
pub mod settings_ui;
pub mod tab_bar;
pub mod viewport_overlay;

/// Tausendertrennung der aktiven Sprache: `12.480` auf Deutsch, `12,480` auf Englisch.
pub fn format_count(n: u64) -> String {
    format_count_with(n, crate::i18n::tr().thousands_separator)
}

pub fn format_count_with(n: u64, separator: &str) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 * separator.len());
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_count_with;

    #[test]
    fn groups_thousands() {
        let format_count = |n| format_count_with(n, ".");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1.000");
        assert_eq!(format_count(12480), "12.480");
        assert_eq!(format_count(1_000_000), "1.000.000");
        assert_eq!(format_count(1_234_567), "1.234.567");
        assert_eq!(format_count_with(1_234_567, ","), "1,234,567");
    }
}
