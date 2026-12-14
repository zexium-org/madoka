use iced::{Color, color};
use iced_m3::theme::{Mode, Palette, Theme};

/// Default seed hex for the trustworthy blue theme.
pub const DEFAULT_THEME_HEX: &str = "#1558B0";

/// Preset theme colors: `(label_key, hex)`.
pub const PRESETS: &[(&str, &str)] = &[
    ("theme_color_trust_blue", "#1558B0"),
    ("theme_color_indigo", "#3F51B5"),
    ("theme_color_teal", "#006A6A"),
    ("theme_color_emerald", "#146C2E"),
    ("theme_color_amber", "#8C5000"),
    ("theme_color_crimson", "#BA1A1A"),
];

/// Explicit Material Design 3 Light palette for Trust Blue (`#1558B0`).
pub const TRUST_BLUE_LIGHT: Palette = Palette {
    primary: color!(0x1558B0),
    on_primary: color!(0xFFFFFF),
    primary_container: color!(0xD5E3FF),
    on_primary_container: color!(0x001B3E),
    primary_fixed: color!(0xD5E3FF),
    on_primary_fixed: color!(0x001B3E),
    primary_fixed_dim: color!(0xA8C7FA),
    on_primary_fixed_variant: color!(0x00448E),
    inverse_primary: color!(0xA8C7FA),

    secondary: color!(0x535F70),
    on_secondary: color!(0xFFFFFF),
    secondary_container: color!(0xD7E3F7),
    on_secondary_container: color!(0x101C2B),
    secondary_fixed: color!(0xD7E3F7),
    on_secondary_fixed: color!(0x101C2B),
    secondary_fixed_dim: color!(0xBBC7DB),
    on_secondary_fixed_variant: color!(0x3C4858),

    tertiary: color!(0x6B5778),
    on_tertiary: color!(0xFFFFFF),
    tertiary_container: color!(0xF3DAFF),
    on_tertiary_container: color!(0x251431),
    tertiary_fixed: color!(0xF3DAFF),
    on_tertiary_fixed: color!(0x251431),
    tertiary_fixed_dim: color!(0xD7BEE4),
    on_tertiary_fixed_variant: color!(0x533F5F),

    error: color!(0xBA1A1A),
    on_error: color!(0xFFFFFF),
    error_container: color!(0xFFDAD6),
    on_error_container: color!(0x410002),

    surface: color!(0xF8F9FD),
    on_surface: color!(0x191C20),
    surface_variant: color!(0xE0E2EC),
    on_surface_variant: color!(0x44474E),
    surface_container_highest: color!(0xE1E2E8),
    surface_container_high: color!(0xE7E8EE),
    surface_container: color!(0xECEEF4),
    surface_container_low: color!(0xF2F3F9),
    surface_container_lowest: color!(0xFFFFFF),
    inverse_surface: color!(0x2E3035),
    inverse_on_surface: color!(0xF0F0F6),
    background: color!(0xF8F9FD),
    on_background: color!(0x191C20),
    surface_bright: color!(0xF8F9FD),
    surface_dim: color!(0xD9DAE0),
    scrim: color!(0x000000),
    shadow: color!(0x000000),

    outline: color!(0x74777F),
    outline_variant: color!(0xC4C6D0),
};

/// Explicit Material Design 3 Dark palette for Trust Blue (`#1558B0`).
pub const TRUST_BLUE_DARK: Palette = Palette {
    primary: color!(0xA8C7FA),
    on_primary: color!(0x002F65),
    primary_container: color!(0x00448E),
    on_primary_container: color!(0xD5E3FF),
    primary_fixed: color!(0xD5E3FF),
    on_primary_fixed: color!(0x001B3E),
    primary_fixed_dim: color!(0xA8C7FA),
    on_primary_fixed_variant: color!(0x00448E),
    inverse_primary: color!(0x1558B0),

    secondary: color!(0xBBC7DB),
    on_secondary: color!(0x253140),
    secondary_container: color!(0x3C4858),
    on_secondary_container: color!(0xD7E3F7),
    secondary_fixed: color!(0xD7E3F7),
    on_secondary_fixed: color!(0x101C2B),
    secondary_fixed_dim: color!(0xBBC7DB),
    on_secondary_fixed_variant: color!(0x3C4858),

    tertiary: color!(0xD7BEE4),
    on_tertiary: color!(0x3B2948),
    tertiary_container: color!(0x533F5F),
    on_tertiary_container: color!(0xF3DAFF),
    tertiary_fixed: color!(0xF3DAFF),
    on_tertiary_fixed: color!(0x251431),
    tertiary_fixed_dim: color!(0xD7BEE4),
    on_tertiary_fixed_variant: color!(0x533F5F),

    error: color!(0xFFB4AB),
    on_error: color!(0x690005),
    error_container: color!(0x93000A),
    on_error_container: color!(0xFFDAD6),

    surface: color!(0x111318),
    on_surface: color!(0xE2E2E8),
    surface_variant: color!(0x44474E),
    on_surface_variant: color!(0xC4C6D0),
    surface_container_highest: color!(0x33353A),
    surface_container_high: color!(0x282A2F),
    surface_container: color!(0x1E2025),
    surface_container_low: color!(0x191C20),
    surface_container_lowest: color!(0x0C0E13),
    inverse_surface: color!(0xE2E2E8),
    inverse_on_surface: color!(0x2E3035),
    background: color!(0x111318),
    on_background: color!(0xE2E2E8),
    surface_bright: color!(0x37393E),
    surface_dim: color!(0x111318),
    scrim: color!(0x000000),
    shadow: color!(0x000000),

    outline: color!(0x8E9099),
    outline_variant: color!(0x44474E),
};

/// Builds a `Theme` from an optional `#RRGGBB` hex string, falling back to `TRUST_BLUE`.
pub fn theme_from_hex(mode: Mode, hex: Option<&str>) -> Theme {
    let Some(rgb) = hex.and_then(parse_hex_color) else {
        return Theme {
            dark: TRUST_BLUE_DARK,
            light: TRUST_BLUE_LIGHT,
            mode,
        };
    };
    if format_hex_color(rgb).eq_ignore_ascii_case(DEFAULT_THEME_HEX) {
        return Theme {
            dark: TRUST_BLUE_DARK,
            light: TRUST_BLUE_LIGHT,
            mode,
        };
    }
    let seed = Color::from_rgb8(rgb[0], rgb[1], rgb[2]);
    Theme {
        dark: palette_from_seed(seed, true),
        light: palette_from_seed(seed, false),
        mode,
    }
}

/// Parses `#RRGGBB` or `RRGGBB` into `[r, g, b]`.
pub fn parse_hex_color(input: &str) -> Option<[u8; 3]> {
    let s = input.trim().strip_prefix('#').unwrap_or(input.trim());
    if s.len() != 6 || !s.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Formats `[r, g, b]` as `#RRGGBB`.
pub fn format_hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

fn palette_from_seed(seed: Color, dark: bool) -> Palette {
    let base = if dark {
        TRUST_BLUE_DARK
    } else {
        TRUST_BLUE_LIGHT
    };
    let white = Color::WHITE;
    let black = Color::BLACK;

    let (primary, on_primary, primary_container, on_primary_container, inverse_primary) = if dark {
        let p = mix(seed, white, 0.55);
        let on_p = mix(seed, black, 0.72);
        let pc = mix(seed, black, 0.35);
        let on_pc = mix(seed, white, 0.82);
        (p, on_p, pc, on_pc, mix(seed, black, 0.15))
    } else {
        let p = mix(seed, black, 0.10);
        let on_p = if relative_luminance(p) > 0.45 {
            color!(0x111318)
        } else {
            white
        };
        let pc = mix(seed, white, 0.80);
        let on_pc = mix(seed, black, 0.78);
        (p, on_p, pc, on_pc, mix(seed, white, 0.55))
    };

    let primary_fixed = mix(seed, white, 0.80);
    let on_primary_fixed = mix(seed, black, 0.78);
    let primary_fixed_dim = mix(seed, white, 0.55);
    let on_primary_fixed_variant = mix(seed, black, 0.35);

    Palette {
        primary,
        on_primary,
        primary_container,
        on_primary_container,
        primary_fixed,
        on_primary_fixed,
        primary_fixed_dim,
        on_primary_fixed_variant,
        inverse_primary,
        ..base
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

fn relative_luminance(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_accepts_with_and_without_hash() {
        assert_eq!(parse_hex_color("#1558B0"), Some([0x15, 0x58, 0xB0]));
        assert_eq!(parse_hex_color(" 1558b0 "), Some([0x15, 0x58, 0xB0]));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("zzzzzz"), None);
    }

    #[test]
    fn default_hex_uses_trust_blue_constants() {
        let theme = theme_from_hex(Mode::Light, None);
        assert_eq!(theme.light.primary, TRUST_BLUE_LIGHT.primary);
        assert_eq!(theme.dark.primary, TRUST_BLUE_DARK.primary);

        let explicit = theme_from_hex(Mode::Dark, Some("#1558b0"));
        assert_eq!(explicit.dark.primary, TRUST_BLUE_DARK.primary);
    }
}
