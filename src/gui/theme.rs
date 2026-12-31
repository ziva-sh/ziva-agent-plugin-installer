use eframe::egui::{self, Color32};

pub const BACKGROUND: Color32 = Color32::from_rgb(40, 40, 40);
pub const SURFACE: Color32 = Color32::from_rgb(53, 53, 53);
pub const SURFACE_SUBTLE: Color32 = Color32::from_rgb(64, 64, 64);
pub const SURFACE_PRESSED: Color32 = Color32::from_rgb(77, 77, 77);
pub const OVERLAY: Color32 = Color32::from_rgb(57, 57, 57);
pub const TEXT: Color32 = Color32::from_rgb(242, 242, 242);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(181, 181, 181);
pub const TEXT_SUBTLE: Color32 = Color32::from_rgb(153, 153, 153);
pub const BORDER: Color32 = Color32::from_rgb(74, 74, 74);
pub const LINE: Color32 = Color32::from_rgb(57, 57, 57);
pub const ACCENT: Color32 = TEXT;
pub const ACCENT_TEXT: Color32 = BACKGROUND;
pub const DESTRUCTIVE: Color32 = Color32::from_rgb(255, 170, 170);
pub const SUCCESS: Color32 = Color32::from_rgb(155, 214, 175);
pub const WARNING: Color32 = Color32::from_rgb(233, 195, 141);
pub const INFO: Color32 = Color32::from_rgb(167, 199, 239);
pub const DISABLED_FILL: Color32 = SURFACE_SUBTLE;
pub const DISABLED_TEXT: Color32 = TEXT_SUBTLE;

pub const PADDING: f32 = 24.0;
pub const SECTION_GAP: f32 = 24.0;
pub const LABEL_GAP: f32 = 4.0;
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [680.0, 600.0];
pub const FOOTER_PADDING: f32 = 8.0;
pub const FOOTER_CONTROL_HEIGHT: f32 = 24.0;
pub const ACTION_PADDING: f32 = 12.0;
pub const CONTROL_HEIGHT: f32 = 40.0;
pub const FORM_CONTROL_HEIGHT: f32 = 40.0;
pub const RADIUS: f32 = 10.0;
pub const RADIUS_SMALL: f32 = 6.0;
pub const RADIUS_LARGE: f32 = 16.0;
const STROKE_WIDTH: f32 = 1.0;
const INTER_REGULAR: &[u8] = include_bytes!("../../resources/fonts/Inter-Regular.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../resources/fonts/Inter-Bold.ttf");
const BOLD_FAMILY: &str = "bold";
pub const SIZE_TITLE: f32 = 22.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_UI: f32 = 13.0;
pub const SIZE_LABEL: f32 = 12.0;

pub fn bold(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).family(egui::FontFamily::Name(BOLD_FAMILY.into()))
}
pub fn bold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(BOLD_FAMILY.into()))
}
pub fn medium_font(size: f32) -> egui::FontId {
    body_font(size)
}
pub fn body_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Proportional)
}
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".into(),
        std::sync::Arc::new(egui::FontData::from_static(INTER_REGULAR)),
    );
    fonts.font_data.insert(
        "inter-bold".into(),
        std::sync::Arc::new(egui::FontData::from_static(INTER_BOLD)),
    );

    let fallbacks = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".into());

    let mut bold_family = vec!["inter-bold".to_string()];
    bold_family.extend(fallbacks);
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD_FAMILY.into()), bold_family);

    super::system_fonts::append_cjk_fallbacks(&mut fonts);

    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = OVERLAY;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = SURFACE_SUBTLE;
    visuals.selection.bg_fill = INFO.linear_multiply(0.4);
    visuals.selection.stroke = egui::Stroke::new(STROKE_WIDTH, INFO);
    visuals.hyperlink_color = INFO;
    visuals.warn_fg_color = WARNING;
    visuals.error_fg_color = DESTRUCTIVE;
    visuals.window_rounding = egui::Rounding::same(RADIUS_LARGE);
    visuals.menu_rounding = egui::Rounding::same(RADIUS_LARGE);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 6.0),
        blur: 18.0,
        spread: 0.0,
        color: Color32::from_black_alpha(120),
    };
    visuals.window_stroke = egui::Stroke::NONE;

    let rounding = egui::Rounding::same(RADIUS);
    for (widget, fill) in [
        (&mut visuals.widgets.noninteractive, SURFACE),
        (&mut visuals.widgets.inactive, SURFACE),
        (&mut visuals.widgets.hovered, SURFACE_SUBTLE),
        (&mut visuals.widgets.active, SURFACE_PRESSED),
        (&mut visuals.widgets.open, SURFACE_SUBTLE),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = egui::Stroke::NONE;
        widget.fg_stroke = egui::Stroke::new(STROKE_WIDTH, TEXT);
        widget.rounding = rounding;
        widget.expansion = 0.0;
    }
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, LINE);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(STROKE_WIDTH, TEXT_MUTED);

    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);

    let mut style = (*ctx.style()).clone();
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    style.text_styles = [
        (TextStyle::Heading, FontId::new(SIZE_TITLE, Proportional)),
        (TextStyle::Body, FontId::new(SIZE_BODY, Proportional)),
        (TextStyle::Button, medium_font(SIZE_UI)),
        (TextStyle::Small, FontId::new(SIZE_LABEL, Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(SIZE_LABEL, egui::FontFamily::Monospace),
        ),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 4.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.menu_margin = egui::Margin::same(6.0);
    style.visuals.button_frame = true;
    let style: std::sync::Arc<egui::Style> = style.into();
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

pub fn use_small_text(ui: &mut egui::Ui) {
    let style = ui.style_mut();
    style.spacing.interact_size.y = FOOTER_CONTROL_HEIGHT;
    for text_style in [egui::TextStyle::Body, egui::TextStyle::Button] {
        if let Some(font) = style.text_styles.get_mut(&text_style) {
            font.size = SIZE_LABEL;
        }
    }
}

pub fn card(status: Color32) -> egui::Frame {
    let fill = if status == BORDER {
        SURFACE
    } else {
        Color32::from_rgb(
            (BACKGROUND.r() as f32 * 0.86 + status.r() as f32 * 0.14) as u8,
            (BACKGROUND.g() as f32 * 0.86 + status.g() as f32 * 0.14) as u8,
            (BACKGROUND.b() as f32 * 0.86 + status.b() as f32 * 0.14) as u8,
        )
    };
    egui::Frame::none()
        .fill(fill)
        .rounding(egui::Rounding::same(RADIUS))
        .inner_margin(egui::Margin::same(12.0))
}

pub fn settings_card() -> egui::Frame {
    card(BORDER).inner_margin(egui::Margin::same(8.0))
}
