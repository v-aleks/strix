//! The design system of the dashboard: the palettes, the theme and the
//! reusable pieces every pane is built from.
//!
//! The theme is a custom one rather than the built-in dark: the palette,
//! the corner radii and the borders are what make the dashboard look like a
//! product instead of a set of default widgets. There are two palettes,
//! dark and light, and the application switches between them at runtime.

use iced::widget::text::Style as TextStyle;
use iced::widget::{button, checkbox, container, markdown, rule, scrollable, table, text_input};
use iced::{Background, Border, Color, Length, Shadow, Theme as CoreTheme};

/// The colour scheme of the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// The dark palette; the default.
    #[default]
    Dark,
    /// The light palette.
    Light,
}

impl ThemeMode {
    /// Parse a mode name, case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    /// The name of the mode, as written in the environment.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// The palette of the dashboard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// The color of the window.
    pub background: Color,
    /// The color of a card.
    pub surface: Color,
    /// The color of a raised element.
    pub surface_alt: Color,
    /// The color of a border.
    pub border: Color,
    /// The color of the text.
    pub text: Color,
    /// The color of secondary text.
    pub muted: Color,
    /// The accent color: Ubuntu orange.
    pub accent: Color,
    /// The color of a success.
    pub success: Color,
    /// The color of a warning.
    pub warning: Color,
    /// The color of a danger.
    pub danger: Color,
    /// The second accent, used for highlights.
    pub violet: Color,
}

impl Palette {
    /// The dark palette of the dashboard.
    pub const DARK: Palette = Palette {
        background: Color::from_rgb(0.043, 0.055, 0.078),
        surface: Color::from_rgb(0.075, 0.090, 0.122),
        surface_alt: Color::from_rgb(0.106, 0.125, 0.165),
        border: Color::from_rgb(0.165, 0.192, 0.239),
        text: Color::from_rgb(0.898, 0.922, 0.949),
        muted: Color::from_rgb(0.545, 0.588, 0.647),
        // Ubuntu Yaru orange, #E95420.
        accent: Color::from_rgb(0.914, 0.329, 0.125),
        success: Color::from_rgb(0.247, 0.725, 0.314),
        warning: Color::from_rgb(0.824, 0.600, 0.133),
        danger: Color::from_rgb(0.973, 0.32, 0.286),
        violet: Color::from_rgb(0.737, 0.549, 1.0),
    };

    /// The light palette of the dashboard, in the spirit of Yaru-light.
    pub const LIGHT: Palette = Palette {
        background: Color::from_rgb(0.980, 0.980, 0.980),
        surface: Color::WHITE,
        surface_alt: Color::from_rgb(0.949, 0.949, 0.949),
        border: Color::from_rgb(0.863, 0.863, 0.863),
        text: Color::from_rgb(0.200, 0.200, 0.200),
        muted: Color::from_rgb(0.369, 0.369, 0.369),
        // Ubuntu Yaru orange, #E95420.
        accent: Color::from_rgb(0.914, 0.329, 0.125),
        success: Color::from_rgb(0.055, 0.518, 0.125),
        warning: Color::from_rgb(0.722, 0.529, 0.039),
        danger: Color::from_rgb(0.855, 0.204, 0.314),
        // Ubuntu aubergine, #77216F.
        violet: Color::from_rgb(0.467, 0.129, 0.435),
    };

    /// The accent of the palette, lighter: the hover color of a button.
    #[must_use]
    pub fn accent_hover(self) -> Color {
        if self == Self::DARK {
            Color::from_rgb(0.953, 0.420, 0.180)
        } else {
            Color::from_rgb(0.937, 0.404, 0.176)
        }
    }

    /// The accent of the palette, darker: the pressed color of a button.
    #[must_use]
    pub fn accent_pressed(self) -> Color {
        if self == Self::DARK {
            Color::from_rgb(0.761, 0.251, 0.082)
        } else {
            Color::from_rgb(0.780, 0.263, 0.102)
        }
    }

    /// Whether this is the light palette.
    #[must_use]
    pub fn is_light(self) -> bool {
        self == Self::LIGHT
    }
}

/// The theme of the dashboard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppTheme {
    /// The palette the theme draws from.
    pub palette: Palette,
    /// The mode the theme was built for.
    pub mode: ThemeMode,
}

impl AppTheme {
    /// The dark theme of the dashboard.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            palette: Palette::DARK,
            mode: ThemeMode::Dark,
        }
    }

    /// The light theme of the dashboard.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            palette: Palette::LIGHT,
            mode: ThemeMode::Light,
        }
    }

    /// The theme of a mode.
    #[must_use]
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }
}

impl iced::theme::Base for AppTheme {
    fn default(preference: iced::theme::Mode) -> Self {
        match preference {
            iced::theme::Mode::Light => Self::light(),
            _ => Self::dark(),
        }
    }

    fn mode(&self) -> iced::theme::Mode {
        match self.mode {
            ThemeMode::Dark => iced::theme::Mode::Dark,
            ThemeMode::Light => iced::theme::Mode::Light,
        }
    }

    fn base(&self) -> iced::theme::Style {
        iced::theme::Style {
            background_color: self.palette.background,
            text_color: self.palette.text,
        }
    }

    fn palette(&self) -> Option<iced::theme::Palette> {
        None
    }

    fn name(&self) -> &'static str {
        match self.mode {
            ThemeMode::Dark => "Strix Dark",
            ThemeMode::Light => "Strix Light",
        }
    }
}

/// The corner radius of the cards.
const RADIUS: f32 = 10.0;

/// The corner radius of the small elements.
const RADIUS_SMALL: f32 = 7.0;

impl button::Catalog for AppTheme {
    type Class<'a> = button::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme, status| {
            let palette = &theme.palette;
            let background = match status {
                button::Status::Active => palette.accent,
                button::Status::Hovered => palette.accent_hover(),
                button::Status::Pressed => palette.accent_pressed(),
                button::Status::Disabled => palette.surface_alt,
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color: Color::WHITE,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: RADIUS_SMALL.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 6.0,
                },
                snap: false,
            }
        })
    }

    fn style(&self, class: &Self::Class<'_>, status: button::Status) -> button::Style {
        class(self, status)
    }
}

impl iced::widget::text::Catalog for AppTheme {
    type Class<'a> = iced::widget::text::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        // No explicit color: the text inherits it from its context, so a
        // button or a container can color its label through its own style.
        Box::new(|_theme| TextStyle { color: None })
    }

    fn style(&self, class: &Self::Class<'_>) -> TextStyle {
        class(self)
    }
}

impl container::Catalog for AppTheme {
    type Class<'a> = container::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme| container::Style {
            text_color: Some(theme.palette.text),
            background: None,
            border: Border::default(),
            shadow: Shadow::default(),
            snap: false,
        })
    }

    fn style(&self, class: &Self::Class<'_>) -> container::Style {
        class(self)
    }
}

impl scrollable::Catalog for AppTheme {
    type Class<'a> = scrollable::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme, _status| {
            let palette = &theme.palette;
            scrollable::Style {
                container: container::Style {
                    text_color: Some(palette.text),
                    background: None,
                    border: Border::default(),
                    shadow: Shadow::default(),
                    snap: false,
                },
                vertical_rail: scrollable::Rail {
                    background: None,
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 4.0.into(),
                    },
                    scroller: scrollable::Scroller {
                        background: Background::Color(palette.border),
                        border: Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 4.0.into(),
                        },
                    },
                },
                horizontal_rail: scrollable::Rail {
                    background: None,
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 4.0.into(),
                    },
                    scroller: scrollable::Scroller {
                        background: Background::Color(palette.border),
                        border: Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 4.0.into(),
                        },
                    },
                },
                gap: None,
                auto_scroll: scrollable::AutoScroll {
                    background: Background::Color(palette.surface_alt),
                    border: Border {
                        color: palette.border,
                        width: 1.0,
                        radius: RADIUS_SMALL.into(),
                    },
                    shadow: Shadow::default(),
                    icon: palette.muted,
                },
            }
        })
    }

    fn style(&self, class: &Self::Class<'_>, status: scrollable::Status) -> scrollable::Style {
        class(self, status)
    }
}

impl table::Catalog for AppTheme {
    type Class<'a> = table::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme| table::Style {
            separator_x: Background::Color(Color::TRANSPARENT),
            separator_y: Background::Color(theme.palette.border),
        })
    }

    fn style(&self, class: &Self::Class<'_>) -> table::Style {
        class(self)
    }
}

impl text_input::Catalog for AppTheme {
    type Class<'a> = text_input::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme, status| {
            let palette = &theme.palette;
            let border = Border {
                color: match status {
                    text_input::Status::Focused { .. } => palette.accent,
                    _ => palette.border,
                },
                width: 1.0,
                radius: RADIUS_SMALL.into(),
            };
            text_input::Style {
                background: Background::Color(palette.surface_alt),
                border,
                icon: palette.muted,
                placeholder: palette.muted,
                value: palette.text,
                selection: palette.accent,
            }
        })
    }

    fn style(&self, class: &Self::Class<'_>, status: text_input::Status) -> text_input::Style {
        class(self, status)
    }
}

impl checkbox::Catalog for AppTheme {
    type Class<'a> = checkbox::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme, status| {
            let palette = &theme.palette;
            let background = match status {
                checkbox::Status::Active { is_checked: true }
                | checkbox::Status::Hovered { is_checked: true } => {
                    Background::Color(palette.accent)
                }
                _ => Background::Color(palette.surface_alt),
            };
            checkbox::Style {
                background,
                icon_color: Color::WHITE,
                border: Border {
                    color: palette.border,
                    width: 1.0,
                    radius: 5.0.into(),
                },
                text_color: Some(palette.text),
            }
        })
    }

    fn style(&self, class: &Self::Class<'_>, status: checkbox::Status) -> checkbox::Style {
        class(self, status)
    }
}

impl rule::Catalog for AppTheme {
    type Class<'a> = rule::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme| rule::Style {
            color: theme.palette.border,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
            snap: false,
        })
    }

    fn style(&self, class: &Self::Class<'_>) -> rule::Style {
        class(self)
    }
}

impl markdown::Catalog for AppTheme {
    fn code_block<'a>() -> <Self as container::Catalog>::Class<'a> {
        Box::new(|theme| container::Style {
            text_color: Some(theme.palette.text),
            background: Some(Background::Color(theme.palette.surface_alt)),
            border: Border {
                color: theme.palette.border,
                width: 1.0,
                radius: RADIUS_SMALL.into(),
            },
            shadow: Shadow::default(),
            snap: false,
        })
    }
}

/// The color of a run status.
#[must_use]
pub fn status_color(palette: &Palette, status: &str) -> Color {
    match status {
        "running" => palette.success,
        "paused" | "stopping" => palette.warning,
        "starting" | "completed" => palette.accent,
        "failed" => palette.danger,
        _ => palette.muted,
    }
}

/// The color of a finding severity.
#[must_use]
pub fn severity_color(palette: &Palette, severity: &str) -> Color {
    match severity {
        "critical" => Color::from_rgb(1.0, 0.35, 0.42),
        "high" => Color::from_rgb(1.0, 0.52, 0.30),
        "medium" => Color::from_rgb(1.0, 0.78, 0.32),
        "low" if palette.is_light() => Color::from_rgb(0.20, 0.45, 0.70),
        "low" => Color::from_rgb(0.55, 0.80, 0.95),
        _ => palette.muted,
    }
}

/// The muted color of the secondary text.
#[must_use]
pub const fn muted(palette: &Palette) -> Color {
    palette.muted
}

/// A card: a titled surface with a border.
#[must_use]
pub fn card<'a>(palette: &Palette, title: &str, body: AppElement<'a>) -> AppElement<'a> {
    app_container(
        app_column(vec![
            text(title.to_owned()).size(13).color(palette.muted).into(),
            body,
        ])
        .spacing(10),
    )
    .padding(16)
    .style(card_style(palette))
    .width(Length::Fill)
    .into()
}

/// The style of a card.
fn card_style(palette: &Palette) -> impl Fn(&AppTheme) -> container::Style + 'static {
    let palette = *palette;
    move |_theme| container::Style {
        text_color: Some(palette.text),
        background: Some(Background::Color(palette.surface)),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: RADIUS.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.25),
            offset: iced::Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
        snap: false,
    }
}

/// A small colored pill.
#[must_use]
pub fn badge<'a>(label: &str, color: Color) -> AppElement<'a> {
    app_container(text(label.to_owned()).size(11).color(color))
        .padding(iced::padding::horizontal(8).vertical(3))
        .style(move |_theme| container::Style {
            text_color: Some(color),
            background: Some(Background::Color(color)),
            border: Border::default(),
            shadow: Shadow::default(),
            snap: false,
        })
        .into()
}

/// A pill with a tinted background and a colored label.
#[must_use]
pub fn pill<'a>(label: &str, color: Color) -> AppElement<'a> {
    app_container(text(label.to_owned()).size(11).color(color))
        .padding(iced::padding::horizontal(8).vertical(3))
        .style(move |_theme| container::Style {
            text_color: Some(color),
            background: Some(Background::Color(Color::from_rgba(
                color.r, color.g, color.b, 0.14,
            ))),
            border: Border {
                color: Color::from_rgba(color.r, color.g, color.b, 0.35),
                width: 1.0,
                radius: 20.0.into(),
            },
            shadow: Shadow::default(),
            snap: false,
        })
        .into()
}

/// A key/value tile for the dashboard header.
#[must_use]
pub fn stat<'a>(palette: &'a Palette, label: &str, value: &str, color: Color) -> AppElement<'a> {
    let palette = *palette;
    app_container(
        app_column(vec![
            text(value.to_owned()).size(20).color(color).into(),
            text(label.to_owned()).size(11).color(palette.muted).into(),
        ])
        .spacing(2),
    )
    .padding(iced::padding::horizontal(14).vertical(10))
    .style(move |_theme| container::Style {
        text_color: Some(palette.text),
        background: Some(Background::Color(palette.surface)),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: RADIUS_SMALL.into(),
        },
        shadow: Shadow::default(),
        snap: false,
    })
    .into()
}

/// A section heading inside a card.
#[must_use]
pub fn heading<'a>(palette: &Palette, label: &str) -> AppElement<'a> {
    text(label.to_owned()).size(13).color(palette.text).into()
}

/// A muted label.
#[must_use]
pub fn label<'a>(palette: &Palette, content: &str) -> AppElement<'a> {
    text(content.to_owned())
        .size(11)
        .color(palette.muted)
        .into()
}

/// A container drawn with the theme of the dashboard.
#[must_use]
pub fn app_container<'a>(
    content: impl Into<AppElement<'a>>,
) -> iced::widget::Container<'a, crate::app::Message, AppTheme, iced::Renderer> {
    iced::widget::container::<crate::app::Message, AppTheme, iced::Renderer>(content)
}

/// A button drawn with the theme of the dashboard.
#[must_use]
pub fn app_button<'a>(
    content: impl Into<AppElement<'a>>,
) -> iced::widget::Button<'a, crate::app::Message, AppTheme, iced::Renderer> {
    iced::widget::button::<crate::app::Message, AppTheme, iced::Renderer>(content)
}

/// A row drawn with the theme of the dashboard.
#[must_use]
pub fn app_row<'a>(children: impl IntoIterator<Item = AppElement<'a>>) -> AppRow<'a> {
    iced::widget::row::<crate::app::Message, AppTheme, iced::Renderer>(children)
}

/// A column drawn with the theme of the dashboard.
#[must_use]
pub fn app_column<'a>(children: impl IntoIterator<Item = AppElement<'a>>) -> AppColumn<'a> {
    iced::widget::column::<crate::app::Message, AppTheme, iced::Renderer>(children)
}

/// Text drawn with the theme of the dashboard.
#[must_use]
pub fn text<'a>(
    content: impl iced::widget::text::IntoFragment<'a>,
) -> iced::widget::Text<'a, AppTheme, iced::Renderer> {
    iced::widget::text::<AppTheme, iced::Renderer>(content)
}

/// An element of the dashboard, drawn with the custom theme.
pub type AppElement<'a> = iced::Element<'a, crate::app::Message, AppTheme, iced::Renderer>;

/// A row of the dashboard.
pub type AppRow<'a> = iced::widget::Row<'a, crate::app::Message, AppTheme, iced::Renderer>;

/// A column of the dashboard.
pub type AppColumn<'a> = iced::widget::Column<'a, crate::app::Message, AppTheme, iced::Renderer>;

/// The theme the application runs with.
#[must_use]
pub const fn theme(mode: ThemeMode) -> AppTheme {
    AppTheme::for_mode(mode)
}

/// The built-in theme, kept for the parts that ask for it.
#[must_use]
pub fn core_theme(palette: &Palette) -> CoreTheme {
    CoreTheme::custom(
        if palette.is_light() {
            "Strix Light"
        } else {
            "Strix Dark"
        },
        iced::theme::Palette {
            background: palette.background,
            text: palette.text,
            primary: palette.accent,
            success: palette.success,
            warning: palette.warning,
            danger: palette.danger,
        },
    )
}

/// The style of a navigation entry.
pub fn nav_style(active: bool) -> impl Fn(&AppTheme, button::Status) -> button::Style + 'static {
    move |theme, _status| {
        let palette = &theme.palette;
        button::Style {
            background: if active {
                Some(Background::Color(Color::from_rgba(
                    palette.accent.r,
                    palette.accent.g,
                    palette.accent.b,
                    0.16,
                )))
            } else {
                None
            },
            text_color: if active {
                palette.accent
            } else {
                palette.muted
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_SMALL.into(),
            },
            shadow: Shadow::default(),
            snap: false,
        }
    }
}

/// The style of a primary button.
pub fn primary_style() -> impl Fn(&AppTheme, button::Status) -> button::Style + 'static {
    move |theme, status| {
        let palette = &theme.palette;
        let background = match status {
            button::Status::Hovered => palette.accent_hover(),
            button::Status::Pressed => palette.accent_pressed(),
            button::Status::Disabled => palette.surface_alt,
            button::Status::Active => palette.accent,
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_SMALL.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.3),
                offset: iced::Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            snap: false,
        }
    }
}

/// The style of a quiet button.
pub fn ghost_style() -> impl Fn(&AppTheme, button::Status) -> button::Style + 'static {
    move |theme, status| {
        let palette = &theme.palette;
        button::Style {
            background: Some(Background::Color(match status {
                button::Status::Hovered => palette.border,
                _ => palette.surface_alt,
            })),
            text_color: palette.text,
            border: Border {
                color: palette.border,
                width: 1.0,
                radius: RADIUS_SMALL.into(),
            },
            shadow: Shadow::default(),
            snap: false,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use iced::theme::Base as _;

    #[test]
    fn a_mode_name_parses_case_insensitively() {
        assert_eq!(ThemeMode::parse("light"), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse("DARK"), Some(ThemeMode::Dark));
        assert_eq!(ThemeMode::parse("  Light "), Some(ThemeMode::Light));
    }

    #[test]
    fn an_unknown_mode_is_rejected() {
        assert_eq!(ThemeMode::parse("teal"), None);
        assert_eq!(ThemeMode::parse(""), None);
    }

    #[test]
    fn a_mode_round_trips_through_its_name() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            assert_eq!(ThemeMode::parse(mode.as_str()), Some(mode));
        }
    }

    #[test]
    fn the_default_mode_is_dark() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
    }

    #[test]
    fn the_accent_is_the_ubuntu_orange() {
        // #E95420 in both palettes.
        for palette in [Palette::DARK, Palette::LIGHT] {
            let accent = palette.accent;
            assert!((accent.r - 0.914).abs() < 0.01, "red: {}", accent.r);
            assert!((accent.g - 0.329).abs() < 0.01, "green: {}", accent.g);
            assert!((accent.b - 0.125).abs() < 0.01, "blue: {}", accent.b);
        }
    }

    #[test]
    fn a_theme_follows_its_mode() {
        assert_eq!(AppTheme::for_mode(ThemeMode::Dark), AppTheme::dark());
        assert_eq!(AppTheme::for_mode(ThemeMode::Light), AppTheme::light());
        assert_eq!(AppTheme::light().name(), "Strix Light");
        assert_eq!(AppTheme::dark().name(), "Strix Dark");
    }
}
