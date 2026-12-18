//! Pie menus in the manner of Blender's: a key opens a ring of options around the pointer.
//!
//! - Tap the key (let go without moving the pointer away): the menu stays open until an option is clicked or it is
//!   closed (Escape, the same key again, or a click outside its options, its centre included).
//! - Hold the key and move the pointer away from the centre ("hover mode"): the option in the pointer's direction is lit
//!   and runs when the key is let go. Letting go on a number starts dragging it: the pointer's sideways movement changes
//!   it, a click keeps the value, Escape or a right click puts it back.
//! - The number keys 1–9 run the option of that number.
//!
//! The menu holds no values of its own: each frame the caller passes the options as they are now and applies the
//! `Event`s that come back.

use crate::keymap::{self, Action};
use eframe::egui;
use std::ops::RangeInclusive;

/// How far the pointer may wander from where the menu opened before holding the key means "hover mode".
pub const MOVE_TOLERANCE: f32 = 14.0;
const ITEM_HEIGHT: f32 = 26.0;
const NUMBER_WIDTH: f32 = 64.0;
const CENTRE_RADIUS: f32 = 16.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Runs something; `current`: it is the choice in effect (drawn lit).
    Button { current: bool },
    /// Opens another menu in place of this one.
    Submenu,
    Toggle(bool),
    Number { value: f64, speed: f64, range: RangeInclusive<f64>, decimals: usize },
    /// A few switches in one slot, such as the X, Y and Z of a symmetry.
    Flags(Vec<(&'static str, bool)>),
    /// A few whole numbers in one slot, such as the repeat counts along X, Y and Z.
    Counts { values: Vec<f64>, range: RangeInclusive<f64> },
}

impl Kind {
    /// Kinds whose widgets only work with the menu open (not from a release in hover mode or a number key).
    fn is_compound(&self) -> bool {
        matches!(self, Kind::Flags(_) | Kind::Counts { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: &'static str,
    pub label: String,
    pub icon: Option<&'static str>,
    pub color: Option<egui::Color32>,
    pub kind: Kind,
    pub enabled: bool,
}

impl Item {
    pub fn button(id: &'static str, label: impl Into<String>) -> Item {
        Item { id, label: label.into(), icon: None, color: None, kind: Kind::Button { current: false }, enabled: true }
    }

    pub fn submenu(id: &'static str, label: impl Into<String>) -> Item {
        Item { kind: Kind::Submenu, ..Item::button(id, label) }
    }

    pub fn toggle(id: &'static str, label: impl Into<String>, on: bool) -> Item {
        Item { kind: Kind::Toggle(on), ..Item::button(id, label) }
    }

    pub fn number(id: &'static str, label: impl Into<String>, value: f64, speed: f64, range: RangeInclusive<f64>, decimals: usize) -> Item {
        Item { kind: Kind::Number { value, speed, range, decimals }, ..Item::button(id, label) }
    }

    pub fn current(mut self, current: bool) -> Item {
        if let Kind::Button { current: c } = &mut self.kind {
            *c = current;
        }
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Item {
        self.icon = Some(icon);
        self
    }

    pub fn color(mut self, color: egui::Color32) -> Item {
        self.color = Some(color);
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Item {
        self.enabled = enabled;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A button or a submenu was chosen; the menu has closed (the caller opens the submenu).
    Picked(&'static str),
    Toggled(&'static str, bool),
    /// A number changed: dragged, typed, or put back when a drag was cancelled.
    Number(&'static str, f64),
    /// One of a `Flags` or `Counts` item's parts changed.
    Part(&'static str, usize, f64),
    /// The menu closed without a choice.
    Closed,
}

/// A number being dragged after the key was let go on it in hover mode.
#[derive(Clone, Debug)]
struct NumberDrag {
    index: usize,
    start_x: f32,
    start: f64,
}

/// An open pie menu. `M` names the menu (the caller's), `key` is the shortcut that opened it.
#[derive(Clone, Debug)]
pub struct Pie<M> {
    pub menu: M,
    pub key: Action,
    pub centre: egui::Pos2,
    /// The key is still down since the menu opened.
    holding: bool,
    /// The pointer left the centre while the key was held: the option in its direction is lit and runs on release.
    hover_mode: bool,
    dragging: Option<NumberDrag>,
    /// Where each option was drawn last frame, for "a click outside closes".
    rects: Vec<egui::Rect>,
}

/// Where option `index` of `count` sits: the angle from straight up, clockwise, in radians.
pub fn slot_angle(index: usize, count: usize) -> f32 {
    index as f32 * std::f32::consts::TAU / count.max(1) as f32
}

/// The unit direction of `slot_angle` on screen (y down).
pub fn slot_direction(index: usize, count: usize) -> egui::Vec2 {
    let a = slot_angle(index, count);
    egui::vec2(a.sin(), -a.cos())
}

/// The option whose direction is closest to `offset` from the centre, or none inside the move tolerance.
pub fn slot_toward(offset: egui::Vec2, count: usize) -> Option<usize> {
    if count == 0 || offset.length() < MOVE_TOLERANCE {
        return None;
    }
    let dir = offset.normalized();
    (0..count).max_by(|&a, &b| slot_direction(a, count).dot(dir).total_cmp(&slot_direction(b, count).dot(dir)))
}

/// The ring's radius for `count` options: wider as there are more, so neighbours do not overlap.
pub fn ring_radius(count: usize) -> f32 {
    (count as f32 * 15.0).clamp(95.0, 230.0)
}

fn number_key(index: usize) -> Option<egui::Key> {
    use egui::Key as K;
    [K::Num1, K::Num2, K::Num3, K::Num4, K::Num5, K::Num6, K::Num7, K::Num8, K::Num9].get(index).copied()
}

fn format_number(value: f64, decimals: usize) -> String {
    format!("{value:.decimals$}")
}

impl<M: Copy + PartialEq> Pie<M> {
    pub fn new(menu: M, key: Action, centre: egui::Pos2) -> Pie<M> {
        Pie { menu, key, centre, holding: true, hover_mode: false, dragging: None, rects: Vec::new() }
    }

    /// Another menu in this one's place (a submenu): open, at the same centre, and not held.
    pub fn switched(&self, menu: M, key: Action) -> Pie<M> {
        Pie { menu, key, centre: self.centre, holding: false, hover_mode: false, dragging: None, rects: Vec::new() }
    }

    /// A number is being dragged with the button up: the pointer is in use until a click.
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    /// Where each option was drawn last.
    pub fn item_rects(&self) -> &[egui::Rect] {
        &self.rects
    }

    pub fn is_hover_mode(&self) -> bool {
        self.hover_mode
    }

    /// Whether `p` is on one of the options. A click anywhere else, the ring's centre included, closes the menu.
    pub fn contains(&self, p: egui::Pos2) -> bool {
        self.rects.iter().any(|r| r.expand(2.0).contains(p))
    }

    /// The rectangle of option `index` (`count` of them, `width` wide), centred on its place on the ring.
    pub fn item_rect(&self, index: usize, count: usize, width: f32) -> egui::Rect {
        let dir = slot_direction(index, count);
        let at = self.centre + dir * ring_radius(count);
        // Sideways options hang off the ring outward, so their text starts (or ends) near it.
        egui::Rect::from_center_size(at + egui::vec2(dir.x * width * 0.5, 0.0), egui::vec2(width, ITEM_HEIGHT))
    }

    /// Draws the menu and handles its input. Returns what happened; when it includes `Picked`, `Toggled` from hover mode
    /// or `Closed`, the menu is done and the caller should drop it.
    pub fn show(&mut self, ctx: &egui::Context, title: &str, items: &[Item]) -> Vec<Event> {
        let mut events = Vec::new();
        let typing = ctx.egui_wants_keyboard_input();
        let (pointer, released, held, escape, primary, secondary, numbers) = ctx.input(|i| {
            let numbers: Vec<bool> = (0..items.len()).map(|k| number_key(k).is_some_and(|key| i.key_pressed(key))).collect();
            (
                i.pointer.latest_pos(),
                keymap::released(i, self.key),
                keymap::held(i, self.key),
                i.key_pressed(egui::Key::Escape),
                i.pointer.button_pressed(egui::PointerButton::Primary),
                i.pointer.button_pressed(egui::PointerButton::Secondary),
                numbers,
            )
        });
        let count = items.len();

        // A number dragged after a release in hover mode: the pointer's sideways movement sets it until a click.
        if let Some(drag) = self.dragging.clone() {
            let Some(item) = items.get(drag.index) else {
                return vec![Event::Closed];
            };
            if let Kind::Number { speed, range, .. } = &item.kind {
                if escape || secondary {
                    return vec![Event::Number(item.id, drag.start), Event::Closed];
                }
                if let Some(p) = pointer {
                    let value = (drag.start + (p.x - drag.start_x) as f64 * speed).clamp(*range.start(), *range.end());
                    events.push(Event::Number(item.id, value));
                }
                if primary {
                    events.push(Event::Closed);
                    return events;
                }
            }
            self.draw(ctx, title, items, Some(drag.index), &mut events, false);
            return events;
        }

        if escape && !typing {
            return vec![Event::Closed];
        }
        let lit = match pointer {
            Some(p) if self.holding => {
                if p.distance(self.centre) > MOVE_TOLERANCE {
                    self.hover_mode = true;
                }
                if self.hover_mode { slot_toward(p - self.centre, count) } else { None }
            }
            _ => None,
        };
        if self.holding && (released || !held) {
            self.holding = false;
            if self.hover_mode
                && let Some(index) = lit
            {
                return self.activate(index, items, pointer);
            }
            // Let go where it opened: the menu stays.
            self.hover_mode = false;
        }
        if !typing
            && let Some(index) = numbers.iter().position(|n| *n)
        {
            return self.activate(index, items, pointer);
        }
        if (primary || secondary)
            && !self.holding
            && let Some(p) = pointer
            && !self.contains(p)
        {
            return vec![Event::Closed];
        }
        self.draw(ctx, title, items, lit, &mut events, !self.hover_mode);
        events
    }

    /// Runs an option chosen by direction or number key.
    fn activate(&mut self, index: usize, items: &[Item], pointer: Option<egui::Pos2>) -> Vec<Event> {
        let Some(item) = items.get(index).filter(|i| i.enabled) else {
            self.hover_mode = false;
            return Vec::new();
        };
        match &item.kind {
            Kind::Button { .. } | Kind::Submenu => vec![Event::Picked(item.id)],
            Kind::Toggle(on) => vec![Event::Toggled(item.id, !on), Event::Closed],
            Kind::Number { value, .. } => {
                self.dragging = Some(NumberDrag { index, start_x: pointer.map_or(self.centre.x, |p| p.x), start: *value });
                Vec::new()
            }
            // Its parts are clicked one by one: the menu stays open.
            k if k.is_compound() => {
                self.hover_mode = false;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn item_width(ctx: &egui::Context, item: &Item) -> f32 {
        let text = ctx.fonts_mut(|f| f.layout_no_wrap(item.label.clone(), egui::FontId::proportional(13.0), egui::Color32::WHITE).size().x);
        let extra = match &item.kind {
            Kind::Number { .. } => NUMBER_WIDTH + 6.0,
            Kind::Toggle(_) => 18.0,
            Kind::Flags(parts) => parts.len() as f32 * 26.0 + 6.0,
            Kind::Counts { values, .. } => values.len() as f32 * 40.0 + 6.0,
            _ => 0.0,
        };
        let icon = if item.icon.is_some() { 20.0 } else { 0.0 };
        // Room for the number key on the right.
        text + extra + icon + 34.0
    }

    /// Draws the ring; with `interactive`, its widgets take clicks, drags and typing.
    fn draw(&mut self, ctx: &egui::Context, title: &str, items: &[Item], lit: Option<usize>, events: &mut Vec<Event>, interactive: bool) {
        let count = items.len();
        let widths: Vec<f32> = items.iter().map(|i| Self::item_width(ctx, i)).collect();
        self.rects = (0..count).map(|k| self.item_rect(k, count, widths[k])).collect();
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        let bounds = self.rects.iter().fold(egui::Rect::from_center_size(self.centre, egui::Vec2::splat(80.0)), |a, r| a.union(*r)).expand(24.0);
        egui::Area::new(egui::Id::unique("pie menu")).order(egui::Order::Foreground).fixed_pos(bounds.min).interactable(true).show(ctx, |ui| {
            ui.set_min_size(bounds.size());
            let painter = ui.painter().clone();
            let visuals = ui.visuals().clone();
            // The centre: a ring, with a notch toward the pointer once it has left the centre.
            painter.circle_stroke(self.centre, CENTRE_RADIUS, egui::Stroke::new(5.0, egui::Color32::from_black_alpha(160)));
            painter.circle_stroke(self.centre, CENTRE_RADIUS, egui::Stroke::new(2.0, egui::Color32::from_gray(90)));
            if let Some(p) = pointer.filter(|p| p.distance(self.centre) > MOVE_TOLERANCE) {
                let dir = (p - self.centre).normalized();
                let a = self.centre + dir * (CENTRE_RADIUS - 4.0);
                let b = self.centre + dir * (CENTRE_RADIUS + 4.0);
                painter.line_segment([a, b], egui::Stroke::new(4.0, visuals.selection.bg_fill));
            }
            let title_at = self.centre - egui::vec2(0.0, CENTRE_RADIUS + 14.0);
            let galley = painter.layout_no_wrap(title.to_string(), egui::FontId::proportional(12.0), egui::Color32::from_gray(175));
            let title_rect = egui::Rect::from_center_size(title_at, galley.size()).expand2(egui::vec2(6.0, 2.0));
            painter.rect_filled(title_rect, 4.0, egui::Color32::from_black_alpha(140));
            painter.galley(title_rect.min + egui::vec2(6.0, 2.0), galley, egui::Color32::from_gray(175));

            for (index, item) in items.iter().enumerate() {
                let rect = self.rects[index];
                let id = egui::Id::unique("pie item").with(item.id);
                let response = if interactive && item.enabled && !matches!(item.kind, Kind::Number { .. }) && !item.kind.is_compound() {
                    Some(ui.interact(rect, id, egui::Sense::click()))
                } else {
                    None
                };
                if let Some(r) = &response {
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, item.enabled, &item.label));
                }
                let hovered = response.as_ref().is_some_and(|r| r.hovered()) || (interactive && item.enabled && pointer.is_some_and(|p| rect.contains(p)));
                let current = matches!(item.kind, Kind::Button { current: true }) || matches!(item.kind, Kind::Toggle(true));
                let is_lit = lit == Some(index) || hovered;
                let fill = if is_lit { egui::Color32::from_gray(70) } else { egui::Color32::from_rgba_unmultiplied(28, 28, 30, 235) };
                let stroke = if is_lit {
                    egui::Stroke::new(1.5, visuals.selection.bg_fill)
                } else if current {
                    egui::Stroke::new(1.0, visuals.selection.bg_fill.gamma_multiply(0.7))
                } else {
                    egui::Stroke::new(1.0, egui::Color32::from_gray(55))
                };
                painter.rect(rect, 5.0, fill, stroke, egui::StrokeKind::Inside);
                let text_color = if !item.enabled { egui::Color32::from_gray(95) } else if current { egui::Color32::WHITE } else { egui::Color32::from_gray(215) };
                let mut x = rect.left() + 8.0;
                if let Some(icon) = item.icon {
                    let icon_rect = egui::Rect::from_center_size(egui::pos2(x + 8.0, rect.center().y), egui::Vec2::splat(16.0));
                    crate::icons::image(icon, 16.0, item.color.unwrap_or(text_color)).paint_at(ui, icon_rect);
                    x += 20.0;
                }
                if let Kind::Toggle(on) = item.kind {
                    let box_rect = egui::Rect::from_center_size(egui::pos2(x + 6.0, rect.center().y), egui::Vec2::splat(11.0));
                    painter.rect_stroke(box_rect, 2.0, egui::Stroke::new(1.0, text_color), egui::StrokeKind::Inside);
                    if on {
                        painter.rect_filled(box_rect.shrink(2.5), 1.0, visuals.selection.bg_fill);
                    }
                    x += 18.0;
                }
                let label = if matches!(item.kind, Kind::Submenu) { format!("{} ›", item.label) } else { item.label.clone() };
                let galley = painter.layout_no_wrap(label, egui::FontId::proportional(13.0), text_color);
                let label_end = x + galley.size().x;
                painter.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, text_color);
                if let Some(key) = number_key(index).filter(|_| item.enabled) {
                    let digit = key.name().trim_start_matches("Num").to_string();
                    painter.text(rect.right_center() - egui::vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, digit, egui::FontId::proportional(11.0), egui::Color32::from_gray(120));
                }
                let widget_rect = |width: f32| egui::Rect::from_min_size(egui::pos2(label_end + 6.0, rect.top() + 3.0), egui::vec2(width, rect.height() - 6.0));
                match &item.kind {
                    Kind::Number { value, speed, range, decimals } => {
                        let r = widget_rect(NUMBER_WIDTH);
                        if self.dragging.as_ref().is_some_and(|d| d.index == index) || !interactive || !item.enabled {
                            painter.rect_filled(r, 3.0, egui::Color32::from_gray(if self.dragging.is_some() { 90 } else { 45 }));
                            painter.text(r.center(), egui::Align2::CENTER_CENTER, format_number(*value, *decimals), egui::FontId::proportional(12.0), text_color);
                        } else {
                            let mut v = *value;
                            let label = item.label.clone();
                            let response = ui.put(r, egui::DragValue::new(&mut v).speed(*speed).range(range.clone()).max_decimals(*decimals).min_decimals(*decimals)).on_hover_text("Drag to change, click to type");
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, &label));
                            let changed = response.changed();
                            if changed {
                                events.push(Event::Number(item.id, v));
                            }
                        }
                    }
                    Kind::Flags(parts) => {
                        for (k, (name, on)) in parts.iter().enumerate() {
                            let r = egui::Rect::from_min_size(egui::pos2(label_end + 6.0 + k as f32 * 26.0, rect.top() + 3.0), egui::vec2(23.0, rect.height() - 6.0));
                            let response = if interactive && item.enabled { Some(ui.interact(r, id.with(k), egui::Sense::click())) } else { None };
                            let hot = response.as_ref().is_some_and(|r| r.hovered());
                            painter.rect_filled(r, 3.0, if *on { visuals.selection.bg_fill } else if hot { egui::Color32::from_gray(80) } else { egui::Color32::from_gray(48) });
                            painter.text(r.center(), egui::Align2::CENTER_CENTER, *name, egui::FontId::proportional(12.0), egui::Color32::WHITE);
                            if response.is_some_and(|r| r.clicked()) {
                                events.push(Event::Part(item.id, k, if *on { 0.0 } else { 1.0 }));
                            }
                        }
                    }
                    Kind::Counts { values, range } => {
                        for (k, value) in values.iter().enumerate() {
                            let r = egui::Rect::from_min_size(egui::pos2(label_end + 6.0 + k as f32 * 40.0, rect.top() + 3.0), egui::vec2(37.0, rect.height() - 6.0));
                            if interactive && item.enabled {
                                let mut v = *value;
                                let label = format!("{} {}", item.label, ["X", "Y", "Z"].get(k).unwrap_or(&""));
                                let response = ui.put(r, egui::DragValue::new(&mut v).speed(0.05).range(range.clone()).max_decimals(0));
                                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, &label));
                                if response.changed() {
                                    events.push(Event::Part(item.id, k, v.round()));
                                }
                            } else {
                                painter.rect_filled(r, 3.0, egui::Color32::from_gray(45));
                                painter.text(r.center(), egui::Align2::CENTER_CENTER, format_number(*value, 0), egui::FontId::proportional(12.0), text_color);
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(response) = response
                    && response.clicked()
                {
                    match &item.kind {
                        Kind::Toggle(on) => events.push(Event::Toggled(item.id, !on)),
                        _ => events.push(Event::Picked(item.id)),
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_option_is_straight_up_and_they_go_round_clockwise() {
        let up = slot_direction(0, 4);
        assert!(up.x.abs() < 1e-6 && (up.y + 1.0).abs() < 1e-6);
        let right = slot_direction(1, 4);
        assert!((right.x - 1.0).abs() < 1e-6 && right.y.abs() < 1e-6);
        assert_eq!(slot_toward(egui::vec2(0.0, 40.0), 4), Some(2));
        assert_eq!(slot_toward(egui::vec2(-40.0, 0.0), 4), Some(3));
    }

    #[test]
    fn the_option_nearest_the_pointer_direction_wins_and_the_centre_picks_nothing() {
        // Eleven options: 30° to the right of up is closest to the second one (at 32.7°).
        let dir = egui::vec2(30f32.to_radians().sin(), -30f32.to_radians().cos()) * 100.0;
        assert_eq!(slot_toward(dir, 11), Some(1));
        assert_eq!(slot_toward(egui::vec2(3.0, 4.0), 11), None);
        assert_eq!(slot_toward(egui::vec2(0.0, -100.0), 0), None);
    }

    #[test]
    fn the_ring_grows_with_the_options_within_limits() {
        assert_eq!(ring_radius(2), 95.0);
        assert!(ring_radius(12) > ring_radius(8));
        assert_eq!(ring_radius(40), 230.0);
    }
}
