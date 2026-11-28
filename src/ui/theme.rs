use domain::ThemeMode;
use gpui_kit::assets::IconName;
use gpui_kit::*;

/// Pure monochrome planar palette (soft off-white for Light, pure charcoal-black for Dark).
/// Zero borders anywhere — containers are separated purely via subtle surface opacity & tone.
/// Restrained healthy green/blue accents are reserved strictly for specific interactive CTAs & indicators.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_rail: Rgba,
    pub bg_list: Rgba,
    pub bg_surface: Rgba,
    pub bg_subtle: Rgba,
    pub bg_field: Rgba,
    pub bg_hover: Rgba,
    pub bg_selected: Rgba,
    pub bg_modal_scrim: Rgba,

    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,

    // Reserved strictly for key CTA / status indicators — never applied as global chrome
    pub accent_green: Rgba,
    pub accent_green_hover: Rgba,
    pub accent_green_soft: Rgba,
    pub accent_blue: Rgba,
    pub warning: Rgba,
    pub warning_soft: Rgba,
    pub danger: Rgba,
    pub danger_soft: Rgba,
    pub star_gold: Rgba,
}

impl Palette {
    pub fn resolve(mode: ThemeMode, appearance: WindowAppearance) -> (Self, bool) {
        let is_dark = match mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::Auto => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        (
            if is_dark {
                Self::dark()
            } else {
                Self::light()
            },
            is_dark,
        )
    }

    pub fn light() -> Self {
        Self {
            bg_rail: rgb(0xF2F2F3),
            bg_list: rgb(0xF8F8F9),
            bg_surface: rgb(0xFFFFFF),
            bg_subtle: rgba(0x00000007),
            bg_field: rgba(0x0000000A),
            bg_hover: rgba(0x0000000D),
            bg_selected: rgba(0x00000014),
            bg_modal_scrim: rgba(0x00000038),

            text_primary: rgb(0x141416),
            text_secondary: rgb(0x5A5A62),
            text_muted: rgb(0x909098),

            accent_green: rgb(0x168A5B),
            accent_green_hover: rgb(0x12734B),
            accent_green_soft: rgba(0x168A5B18),
            accent_blue: rgb(0x2563EB),
            warning: rgb(0xB45309),
            warning_soft: rgba(0xB4530916),
            danger: rgb(0xDC2626),
            danger_soft: rgba(0xDC262616),
            star_gold: rgb(0xD99B16),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg_rail: rgb(0x0E0E10),
            bg_list: rgb(0x141416),
            bg_surface: rgb(0x1B1B1E),
            bg_subtle: rgba(0xFFFFFF08),
            bg_field: rgba(0xFFFFFF0C),
            bg_hover: rgba(0xFFFFFF10),
            bg_selected: rgba(0xFFFFFF18),
            bg_modal_scrim: rgba(0x00000078),

            text_primary: rgb(0xF2F2F4),
            text_secondary: rgb(0x9D9DA5),
            text_muted: rgb(0x63636B),

            accent_green: rgb(0x22B573),
            accent_green_hover: rgb(0x1CA064),
            accent_green_soft: rgba(0x22B57320),
            accent_blue: rgb(0x60A5FA),
            warning: rgb(0xF59E0B),
            warning_soft: rgba(0xF59E0B1E),
            danger: rgb(0xF87171),
            danger_soft: rgba(0xF871711E),
            star_gold: rgb(0xF2B84B),
        }
    }
}

pub fn lucide_icon(name: IconName, sz: f32, color: Rgba) -> Svg {
    svg()
        .path(name.path())
        .size(px(sz))
        .flex_shrink_0()
        .text_color(color)
}
