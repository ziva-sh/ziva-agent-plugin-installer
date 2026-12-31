use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

use super::theme;

pub fn search_icon(ui: &Ui, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    let painter = ui.painter();
    painter.circle_stroke(center - Vec2::splat(1.5), 5.0, stroke);
    painter.line_segment(
        [center + Vec2::splat(2.0), center + Vec2::splat(6.0)],
        stroke,
    );
}

pub fn chevron(ui: &Ui, center: Pos2, up: bool, color: Color32) {
    let y = if up { 2.5 } else { -2.5 };
    let points = vec![
        center + egui::vec2(-5.0, y),
        center + egui::vec2(0.0, -y),
        center + egui::vec2(5.0, y),
    ];
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
}

pub fn folder_icon(ui: &Ui, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.7_f32, color);
    let left = center.x - 9.0;
    let top = center.y - 6.5;
    let right = center.x + 9.0;
    let bottom = center.y + 6.5;
    let painter = ui.painter();
    painter.line_segment(
        [
            egui::pos2(left, top + 3.0),
            egui::pos2(left + 6.0, top + 3.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(left + 6.0, top + 3.0),
            egui::pos2(left + 8.0, top + 5.5),
        ],
        stroke,
    );
    painter.add(egui::Shape::line(
        vec![
            egui::pos2(left + 2.0, top + 5.5),
            egui::pos2(right, top + 5.5),
            egui::pos2(right - 1.5, bottom),
            egui::pos2(left + 0.5, bottom),
            egui::pos2(left + 2.0, top + 5.5),
        ],
        stroke,
    ));
}

pub fn check_icon(ui: &Ui, center: Pos2, color: Color32) {
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(-4.0, 0.0),
            center + egui::vec2(-1.0, 3.2),
            center + egui::vec2(4.5, -3.5),
        ],
        Stroke::new(2.0_f32, color),
    ));
}

pub fn info_icon(ui: &Ui, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    let painter = ui.painter();
    painter.circle_stroke(center, 8.0, stroke);
    painter.line_segment(
        [
            center + egui::vec2(0.0, -1.5),
            center + egui::vec2(0.0, 4.0),
        ],
        stroke,
    );
    painter.circle_filled(center + egui::vec2(0.0, -4.5), 1.1, color);
}

fn text_size(ui: &Ui, text: &str, font: egui::FontId) -> Vec2 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
}

fn text_edit_in(ui: &mut Ui, rect: Rect, text: &mut String, hint: &str) -> Response {
    let row = ui.text_style_height(&egui::TextStyle::Body);
    let inner = Rect::from_center_size(rect.center(), egui::vec2(rect.width(), row));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(inner.intersect(ui.clip_rect()));
    child.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(rect.width())
            .frame(false)
            .margin(egui::Margin::ZERO),
    )
}

pub struct Field {
    pub height: f32,
    pub leading: f32,
    pub trailing: f32,
    pub focus_ring: bool,
    pub invalid: bool,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            height: theme::FORM_CONTROL_HEIGHT,
            leading: 14.0,
            trailing: 14.0,
            focus_ring: true,
            invalid: false,
        }
    }
}

pub struct FieldOut {
    pub rect: Rect,
    pub text: Response,
}

impl Field {
    pub fn show(self, ui: &mut Ui, width: f32, text: &mut String, hint: &str) -> FieldOut {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, self.height), Sense::hover());
        let frame_slot = ui.painter().add(egui::Shape::Noop);
        let inner = Rect::from_min_max(
            egui::pos2(rect.min.x + self.leading, rect.min.y),
            egui::pos2(rect.max.x - self.trailing, rect.max.y),
        );
        let response = text_edit_in(ui, inner, text, hint).on_hover_text(text.as_str());
        let stroke = if self.invalid {
            Stroke::new(2.0_f32, theme::DESTRUCTIVE)
        } else if self.focus_ring && response.has_focus() {
            Stroke::new(2.0_f32, theme::INFO)
        } else {
            Stroke::new(1.0_f32, theme::BORDER)
        };
        ui.painter().set(
            frame_slot,
            egui::epaint::RectShape::new(
                rect.shrink(stroke.width / 2.0),
                egui::Rounding::same(theme::RADIUS - stroke.width / 2.0),
                theme::BACKGROUND,
                stroke,
            ),
        );
        FieldOut {
            rect,
            text: response,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Surface,
}

pub struct Button<'a> {
    label: &'a str,
    style: ButtonStyle,
    icon: Option<fn(&Ui, Pos2, Color32)>,
    min_size: Vec2,
    enabled: bool,
}

impl<'a> Button<'a> {
    pub fn new(label: &'a str, style: ButtonStyle) -> Self {
        Self {
            label,
            style,
            icon: None,
            min_size: Vec2::ZERO,
            enabled: true,
        }
    }

    pub fn icon(mut self, icon: fn(&Ui, Pos2, Color32)) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn min_size(mut self, size: Vec2) -> Self {
        self.min_size = size;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn show(mut self, ui: &mut Ui) -> Response {
        self.enabled &= ui.is_enabled();
        let font = theme::medium_font(theme::SIZE_UI);
        let icon_width = if self.icon.is_some() { 24.0 } else { 0.0 };
        let available = ui.available_width().max(1.0);
        let text = ui.painter().layout(
            self.label.to_owned(),
            font,
            Color32::PLACEHOLDER,
            (available - icon_width - 24.0).max(1.0),
        );
        let width = (text.size().x + icon_width + 24.0)
            .max(self.min_size.x)
            .min(available);
        let height = (text.size().y + 16.0).max(self.min_size.y).max(36.0);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(width, height),
            if self.enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, self.enabled, self.label)
        });
        let active = self.enabled && (response.hovered() || response.is_pointer_button_down_on());
        let (fill, fg) = match (self.style, self.enabled) {
            (ButtonStyle::Primary, true) => (
                if active {
                    Color32::from_gray(218)
                } else {
                    theme::ACCENT
                },
                theme::ACCENT_TEXT,
            ),
            (ButtonStyle::Primary, false) => (theme::DISABLED_FILL, theme::DISABLED_TEXT),
            (ButtonStyle::Secondary, enabled) => (
                if active {
                    theme::SURFACE_PRESSED
                } else {
                    theme::SURFACE_SUBTLE
                },
                if enabled {
                    theme::TEXT
                } else {
                    theme::DISABLED_TEXT
                },
            ),
            (ButtonStyle::Surface, enabled) => (
                if active {
                    theme::SURFACE_PRESSED
                } else {
                    theme::SURFACE_SUBTLE
                },
                if enabled {
                    theme::TEXT
                } else {
                    theme::DISABLED_TEXT
                },
            ),
        };
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(theme::RADIUS), fill);
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                egui::Rounding::same(theme::RADIUS),
                Stroke::new(2.0_f32, theme::INFO),
            );
        }
        let mut cursor = rect.center().x - (text.size().x + icon_width) / 2.0;
        if let Some(icon) = self.icon {
            icon(ui, egui::pos2(cursor + 8.0, rect.center().y), fg);
            cursor += icon_width;
        }
        ui.painter().galley(
            egui::pos2(cursor, rect.center().y - text.size().y / 2.0),
            text,
            fg,
        );
        response
    }
}

pub fn icon_button(ui: &mut Ui, size: f32, icon: fn(&Ui, Pos2, Color32)) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let fill = if response.is_pointer_button_down_on() {
        theme::SURFACE_PRESSED
    } else if response.hovered() {
        theme::SURFACE_SUBTLE
    } else {
        theme::SURFACE
    };
    ui.painter().rect(
        rect,
        egui::Rounding::same(theme::RADIUS),
        fill,
        Stroke::NONE,
    );
    icon(ui, rect.center(), theme::TEXT_MUTED);
    response
}

pub fn checkbox(
    ui: &mut Ui,
    checked: &mut bool,
    label: &str,
    description: Option<&str>,
) -> Response {
    let width = ui.available_width();
    let text_width = (width - 52.0).max(1.0);
    let text = ui.painter().layout(
        label.into(),
        theme::medium_font(theme::SIZE_UI),
        theme::TEXT,
        text_width,
    );
    let detail = description.map(|description| {
        ui.painter().layout(
            description.into(),
            theme::body_font(theme::SIZE_LABEL),
            theme::TEXT_MUTED,
            text_width,
        )
    });
    let content_height = text.size().y
        + detail
            .as_ref()
            .map_or(0.0, |detail| theme::LABEL_GAP + detail.size().y);
    let height = (content_height + 12.0).max(36.0);
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        let label =
            description.map_or_else(|| label.to_owned(), |detail| format!("{label}. {detail}"));
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label)
    });
    let text_pos = rect.left_center() - egui::vec2(0.0, content_height / 2.0);
    if let Some(detail) = detail {
        ui.painter().galley(
            text_pos + egui::vec2(0.0, text.size().y + theme::LABEL_GAP),
            detail,
            theme::TEXT_MUTED,
        );
    }
    ui.painter().galley(text_pos, text, theme::TEXT);
    let track = Rect::from_center_size(
        rect.right_center() - egui::vec2(18.0, 0.0),
        egui::vec2(36.0, 22.0),
    );
    ui.painter().rect_filled(
        track,
        egui::Rounding::same(11.0),
        if *checked {
            theme::TEXT
        } else {
            theme::SURFACE_PRESSED
        },
    );
    let center = egui::pos2(
        if *checked {
            track.right() - 11.0
        } else {
            track.left() + 11.0
        },
        track.center().y,
    );
    ui.painter().circle_filled(
        center,
        8.0,
        if *checked {
            theme::BACKGROUND
        } else {
            theme::TEXT_MUTED
        },
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            track.expand(2.0),
            egui::Rounding::same(13.0),
            Stroke::new(2.0_f32, theme::INFO),
        );
    }
    response
}

pub fn segment(ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> Response {
    let font = theme::medium_font(theme::SIZE_UI);
    let text = text_size(ui, label, font.clone());
    let width = (text.x + 24.0).min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, 36.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, enabled, selected, label)
    });
    let fill = if response.hovered() && enabled {
        theme::SURFACE_PRESSED
    } else if selected {
        theme::SURFACE_SUBTLE
    } else {
        Color32::TRANSPARENT
    };
    let fg = if !enabled {
        theme::DISABLED_TEXT
    } else if selected {
        theme::TEXT
    } else {
        theme::TEXT_MUTED
    };
    ui.painter()
        .rect_filled(rect, egui::Rounding::same(theme::RADIUS_SMALL), fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            egui::Rounding::same(theme::RADIUS_SMALL),
            Stroke::new(2.0_f32, theme::INFO),
        );
    }
    ui.painter()
        .text(rect.center(), egui::Align2::CENTER_CENTER, label, font, fg);
    response
}

pub fn disclosure(ui: &mut Ui, open: &mut bool, label: &str) -> Response {
    let font = theme::medium_font(theme::SIZE_UI);
    let text = text_size(ui, label, font.clone());
    let chevron_slot = 26.0;
    let (rect, mut response) = ui.allocate_exact_size(
        egui::vec2(chevron_slot + text.x, text.y.max(22.0)),
        Sense::click(),
    );
    if response.clicked() {
        *open = !*open;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, *open, label)
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            egui::Rounding::same(theme::RADIUS_SMALL),
            Stroke::new(2.0_f32, theme::INFO),
        );
    }
    let color = if response.hovered() {
        theme::TEXT
    } else {
        theme::TEXT_MUTED
    };
    chevron(
        ui,
        egui::pos2(rect.min.x + 7.0, rect.center().y),
        *open,
        color,
    );
    ui.painter().text(
        egui::pos2(rect.min.x + chevron_slot, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    response
}

pub fn field_error(ui: &mut Ui, message: Option<&str>) {
    let Some(message) = message.filter(|text| !text.is_empty()) else {
        return;
    };
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(message)
            .size(theme::SIZE_LABEL)
            .color(theme::DESTRUCTIVE),
    );
}

pub fn link(ui: &mut Ui, label: &str) -> Response {
    ui.add(egui::Link::new(
        egui::RichText::new(label)
            .size(theme::SIZE_LABEL)
            .color(theme::INFO),
    ))
}

pub fn progress_bar(ui: &mut Ui, width: f32, fraction: Option<f32>) {
    let height = 4.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let rounding = egui::Rounding::same(height / 2.0);
    ui.painter()
        .rect_filled(rect, rounding, theme::SURFACE_PRESSED);
    let (start, span) = match fraction {
        Some(fraction) => (0.0, fraction.clamp(0.0, 1.0)),
        None => {
            ui.ctx().request_repaint();
            let t = ui.input(|i| i.time as f32 * 0.6).rem_euclid(1.0);
            (t * 0.75, 0.25)
        }
    };
    if span <= 0.0 {
        return;
    }
    let filled = Rect::from_min_size(
        egui::pos2(rect.min.x + rect.width() * start, rect.min.y),
        egui::vec2(rect.width() * span, height),
    );
    ui.painter().rect_filled(filled, rounding, theme::ACCENT);
}

pub fn spinner(ui: &mut Ui, size: f32) {
    ui.add(egui::Spinner::new().size(size).color(theme::TEXT));
}
