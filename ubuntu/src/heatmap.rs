use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use easytz_engine::Analysis;
use gtk::cairo;
use jiff::Timestamp;

use crate::theme::{self, Rgba, rounded_rect};

const PAD_X: f64 = 8.0;
const PAD_TOP: f64 = 16.0;
const AXIS_HEIGHT: f64 = 18.0;
const PAD_BOTTOM: f64 = 4.0;

struct Bar {
    label: String,
    local_range: String,
    start: Option<Timestamp>,
    end: Option<Timestamp>,
    is_past: bool,
    is_now: bool,
    core: usize,
    stretch: usize,
    off: usize,
    weekend: usize,
    score: Option<u8>,
}

struct HeatmapState {
    bars: Vec<Bar>,
    selected: Option<usize>,
    hovered: Option<usize>,
}

pub struct Heatmap {
    overlay: gtk::Overlay,
    area: gtk::DrawingArea,
    empty_label: gtk::Label,
    state: Rc<RefCell<HeatmapState>>,
}

impl Heatmap {
    pub fn new(on_select: impl Fn(usize) + 'static) -> Self {
        let state = Rc::new(RefCell::new(HeatmapState {
            bars: Vec::new(),
            selected: None,
            hovered: None,
        }));
        let on_select = Rc::new(on_select);
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_content_height(96);
        area.set_content_width(240);
        area.set_focusable(true);
        area.set_has_tooltip(true);
        area.set_accessible_role(gtk::AccessibleRole::Slider);
        area.update_property(&[gtk::accessible::Property::Label(
            "24-hour meeting availability heatmap",
        )]);

        let empty_label = gtk::Label::builder()
            .label("Select teammates to view the 24-hour availability heatmap")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .margin_start(12)
            .margin_end(12)
            .can_target(false)
            .build();
        empty_label.add_css_class("dim-label");
        let overlay = gtk::Overlay::new();
        overlay.set_hexpand(true);
        overlay.set_child(Some(&area));
        overlay.add_overlay(&empty_label);

        area.set_draw_func({
            let state = state.clone();
            move |widget, cr, width, height| {
                draw_heatmap(
                    widget,
                    cr,
                    f64::from(width),
                    f64::from(height),
                    &state.borrow(),
                );
            }
        });

        let style = adw::StyleManager::default();
        let dark_id = style.connect_dark_notify({
            let area_weak = area.downgrade();
            move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            }
        });
        let hc_id = style.connect_high_contrast_notify({
            let area_weak = area.downgrade();
            move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            }
        });
        let style_handlers = RefCell::new(Some((dark_id, hc_id)));
        area.connect_destroy(move |_| {
            if let Some((dark_id, hc_id)) = style_handlers.borrow_mut().take() {
                let style = adw::StyleManager::default();
                style.disconnect(dark_id);
                style.disconnect(hc_id);
            }
        });

        let drag = gtk::GestureDrag::new();
        let drag_origin = Rc::new(RefCell::new(0.0_f64));
        drag.connect_drag_begin({
            let drag_origin = drag_origin.clone();
            let state = state.clone();
            let on_select = on_select.clone();
            let area_weak = area.downgrade();
            move |_, start_x, _| {
                let Some(area_ref) = area_weak.upgrade() else {
                    return;
                };
                area_ref.grab_focus();
                *drag_origin.borrow_mut() = start_x;
                let idx = index_at_x(&state.borrow(), start_x, f64::from(area_ref.width()));
                if let Some(idx) = idx {
                    on_select(idx);
                }
            }
        });
        drag.connect_drag_update({
            let drag_origin = drag_origin.clone();
            let state = state.clone();
            let on_select = on_select.clone();
            let area_weak = area.downgrade();
            move |_, offset_x, _| {
                let Some(area_ref) = area_weak.upgrade() else {
                    return;
                };
                let x = *drag_origin.borrow() + offset_x;
                let idx = index_at_x(&state.borrow(), x, f64::from(area_ref.width()));
                let should_select = match (idx, state.borrow().selected) {
                    (Some(idx), Some(selected)) => selected != idx,
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                if let (Some(idx), true) = (idx, should_select) {
                    on_select(idx);
                }
            }
        });
        area.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let state = state.clone();
            let area_weak = area.downgrade();
            move |_, x, y| {
                let Some(area_ref) = area_weak.upgrade() else {
                    return;
                };
                let idx = hit_index_at(
                    &state.borrow(),
                    x,
                    y,
                    f64::from(area_ref.width()),
                    f64::from(area_ref.height()),
                );
                let changed = {
                    let mut st = state.borrow_mut();
                    if st.hovered != idx {
                        st.hovered = idx;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    area_ref.queue_draw();
                }
            }
        });
        motion.connect_leave({
            let state = state.clone();
            let area_weak = area.downgrade();
            move |_| {
                let Some(area_ref) = area_weak.upgrade() else {
                    return;
                };
                let changed = {
                    let mut st = state.borrow_mut();
                    if st.hovered.is_some() {
                        st.hovered = None;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    area_ref.queue_draw();
                }
            }
        });
        area.add_controller(motion);

        area.connect_query_tooltip({
            let state = state.clone();
            move |widget, x, y, _, tooltip| {
                let st = state.borrow();
                let Some(idx) = hit_index_at(
                    &st,
                    f64::from(x),
                    f64::from(y),
                    f64::from(widget.width()),
                    f64::from(widget.height()),
                ) else {
                    return false;
                };
                let bar = &st.bars[idx];
                tooltip.set_text(Some(&bar_tooltip_text(bar)));
                true
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let state = state.clone();
            let on_select = on_select.clone();
            move |_, key, _, modifiers| {
                let blocked = adw::gdk::ModifierType::CONTROL_MASK
                    | adw::gdk::ModifierType::ALT_MASK
                    | adw::gdk::ModifierType::SUPER_MASK
                    | adw::gdk::ModifierType::META_MASK;
                if modifiers.intersects(blocked) {
                    return gtk::glib::Propagation::Proceed;
                }
                let (len, current) = {
                    let st = state.borrow();
                    (st.bars.len(), st.selected)
                };
                if len == 0 {
                    return gtk::glib::Propagation::Proceed;
                }
                let next = match key {
                    adw::gdk::Key::Left | adw::gdk::Key::KP_Left => {
                        Some(current.map_or(len - 1, |i| i.saturating_sub(1)))
                    }
                    adw::gdk::Key::Right | adw::gdk::Key::KP_Right => {
                        Some(current.map_or(0, |i| (i + 1).min(len - 1)))
                    }
                    adw::gdk::Key::Home | adw::gdk::Key::KP_Home => Some(0),
                    adw::gdk::Key::End | adw::gdk::Key::KP_End => Some(len - 1),
                    _ => None,
                };
                if let Some(idx) = next {
                    on_select(idx);
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            }
        });
        area.add_controller(keys);

        Self {
            overlay,
            area,
            empty_label,
            state,
        }
    }

    pub fn widget(&self) -> &gtk::Overlay {
        &self.overlay
    }

    pub fn set_compact(&self, compact: bool) {
        self.area.set_content_height(if compact { 76 } else { 96 });
    }

    pub fn set_slate(&self, slate: bool) {
        if slate {
            self.area.add_css_class("slate-heatmap");
        } else {
            self.area.remove_css_class("slate-heatmap");
        }
        self.area.queue_draw();
    }

    pub fn update(&self, analysis: Option<&Analysis>, selected: Option<usize>) {
        let mut st = self.state.borrow_mut();
        st.selected = selected;
        st.bars = analysis
            .map(|analysis| {
                analysis
                    .slots
                    .iter()
                    .map(|slot| match &slot.meeting {
                        Some(meeting) => Bar {
                            label: slot.label.clone(),
                            local_range: meeting.local_range.clone(),
                            start: Some(meeting.start),
                            end: Some(meeting.end),
                            is_past: slot.is_past,
                            is_now: slot.is_now,
                            core: meeting.totals.core,
                            stretch: meeting.totals.stretch,
                            off: meeting.totals.off,
                            weekend: meeting.totals.weekend,
                            score: meeting.totals.score(),
                        },
                        None => Bar {
                            label: slot.label.clone(),
                            local_range: String::new(),
                            start: None,
                            end: None,
                            is_past: slot.is_past,
                            is_now: slot.is_now,
                            core: 0,
                            stretch: 0,
                            off: 0,
                            weekend: 0,
                            score: None,
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        if st.hovered.is_some_and(|idx| idx >= st.bars.len()) {
            st.hovered = None;
        }
        let max_val = st.bars.len().saturating_sub(1) as f64;
        let cur_val = st.selected.unwrap_or(0) as f64;
        let value_text = st
            .selected
            .and_then(|i| st.bars.get(i))
            .map(bar_accessible_value_text);
        let empty = st.bars.is_empty();
        drop(st);
        self.empty_label.set_visible(empty);
        self.area.update_property(&[
            gtk::accessible::Property::ValueMin(0.0),
            gtk::accessible::Property::ValueMax(max_val),
            gtk::accessible::Property::ValueNow(cur_val),
            gtk::accessible::Property::ValueText(
                value_text.as_deref().unwrap_or("No slot selected"),
            ),
        ]);
        self.area.queue_draw();
    }
}

fn bar_tooltip_text(bar: &Bar) -> String {
    if let Some(score) = bar.score {
        let total = bar.core + bar.stretch + bar.off;
        let prefix = if bar.is_now {
            "[Now] "
        } else if bar.is_past {
            "[Elapsed] "
        } else {
            ""
        };
        format!(
            "{prefix}{} — {score}% · Working {}/{total}, Stretch {}/{total}, Off-Hours {}/{total}{}",
            bar.local_range,
            bar.core,
            bar.stretch,
            bar.off,
            if bar.weekend > 0 {
                format!(", Weekend {}", bar.weekend)
            } else {
                String::new()
            }
        )
    } else if bar.start.is_none() {
        format!("{} — Unavailable (DST gap)", bar.label)
    } else {
        format!("{} — Unscored", bar.local_range)
    }
}

fn bar_accessible_value_text(bar: &Bar) -> String {
    if let Some(score) = bar.score {
        format!("{} ({score}% fairness)", bar.local_range)
    } else if bar.start.is_none() {
        format!("{} (unavailable DST gap)", bar.label)
    } else {
        format!("{} (unscored)", bar.local_range)
    }
}

fn hit_index_at(state: &HeatmapState, x: f64, y: f64, width: f64, height: f64) -> Option<usize> {
    let count = state.bars.len();
    if count == 0 {
        return None;
    }
    let bar_bottom = (height - AXIS_HEIGHT - PAD_BOTTOM).max(PAD_TOP);
    if y < PAD_TOP || y > bar_bottom {
        return None;
    }
    let usable = width - 2.0 * PAD_X;
    if usable <= 0.0 || x < PAD_X || x >= PAD_X + usable {
        return None;
    }
    let idx = (((x - PAD_X) / usable) * count as f64).floor() as usize;
    Some(idx.min(count - 1))
}

fn index_at_x(state: &HeatmapState, x: f64, width: f64) -> Option<usize> {
    let count = state.bars.len();
    if count == 0 {
        return None;
    }
    let usable = (width - 2.0 * PAD_X).max(1.0);
    let rel = (x - PAD_X).clamp(0.0, usable - 0.001);
    let idx = ((rel / usable) * count as f64).floor() as usize;
    Some(idx.min(count - 1))
}

fn span_indices(bars: &[Bar], start_idx: usize) -> Vec<usize> {
    let Some(bar) = bars.get(start_idx) else {
        return Vec::new();
    };
    if let (Some(start), Some(end)) = (bar.start, bar.end) {
        let mut indices: Vec<usize> = bars
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let ts = b.start?;
                if ts >= start && ts < end {
                    Some(i)
                } else {
                    None
                }
            })
            .collect();
        if !indices.contains(&start_idx) {
            indices.insert(0, start_idx);
        }
        indices
    } else {
        vec![start_idx]
    }
}

#[allow(deprecated)]
fn lookup_rgba(widget: &gtk::DrawingArea, name: &str, fallback: Rgba) -> Rgba {
    widget
        .style_context()
        .lookup_color(name)
        .map(|c| {
            Rgba(
                f64::from(c.red()),
                f64::from(c.green()),
                f64::from(c.blue()),
                f64::from(c.alpha()),
            )
        })
        .unwrap_or(fallback)
}

fn draw_heatmap(
    widget: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: f64,
    height: f64,
    state: &HeatmapState,
) {
    let style = adw::StyleManager::default();
    let dark = style.is_dark();
    let high_contrast = style.is_high_contrast();
    let slate = widget.has_css_class("slate-heatmap") && !high_contrast;
    let palette = theme::palette(dark || slate, high_contrast);

    let fg = if slate {
        Rgba(0.945, 0.961, 0.976, 1.0)
    } else {
        lookup_rgba(
            widget,
            "window_fg_color",
            if dark {
                Rgba(0.95, 0.95, 0.95, 1.0)
            } else {
                Rgba(0.12, 0.12, 0.12, 1.0)
            },
        )
    };
    let track_bg = if slate {
        Rgba(0.102, 0.137, 0.200, 1.0)
    } else {
        lookup_rgba(
            widget,
            "window_bg_color",
            if dark {
                Rgba(0.14, 0.14, 0.14, 1.0)
            } else {
                Rgba(0.96, 0.96, 0.96, 1.0)
            },
        )
    };
    let slot_bg = if slate {
        Rgba(0.141, 0.188, 0.275, 1.0)
    } else {
        Rgba(fg.0, fg.1, fg.2, if dark { 0.10 } else { 0.08 })
    };
    let border_col = if slate {
        Rgba(0.149, 0.196, 0.282, 1.0)
    } else {
        Rgba(
            fg.0,
            fg.1,
            fg.2,
            if high_contrast {
                0.48
            } else if dark {
                0.18
            } else {
                0.16
            },
        )
    };
    let accent = if slate {
        Rgba(0.220, 0.741, 0.973, 1.0)
    } else {
        lookup_rgba(
            widget,
            "accent_bg_color",
            if dark {
                Rgba(0.914, 0.329, 0.125, 1.0)
            } else {
                Rgba(0.847, 0.282, 0.094, 1.0)
            },
        )
    };
    let accent_fg = if slate {
        Rgba(0.024, 0.063, 0.110, 1.0)
    } else {
        lookup_rgba(widget, "accent_fg_color", Rgba(1.0, 1.0, 1.0, 1.0))
    };
    let text_muted = Rgba(fg.0, fg.1, fg.2, palette.dim_opacity);

    rounded_rect(cr, 0.5, 0.5, width - 1.0, height - 1.0, 8.0);
    cr.set_source_rgba(track_bg.0, track_bg.1, track_bg.2, track_bg.3);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(border_col.0, border_col.1, border_col.2, border_col.3);
    cr.set_line_width(if high_contrast { 1.5 } else { 1.0 });
    let _ = cr.stroke();

    let count = state.bars.len();
    if count == 0 {
        return;
    }

    let usable_w = (width - 2.0 * PAD_X).max(1.0);
    let bar_h = (height - PAD_TOP - AXIS_HEIGHT - PAD_BOTTOM).max(16.0);
    let step_w = usable_w / count as f64;
    let gap = if step_w > 10.0 { 2.0 } else { 1.0 };

    let sel_span = state
        .selected
        .map(|i| span_indices(&state.bars, i))
        .unwrap_or_default();
    let hov_span = state
        .hovered
        .map(|i| span_indices(&state.bars, i))
        .unwrap_or_default();

    for (i, bar) in state.bars.iter().enumerate() {
        let x = PAD_X + i as f64 * step_w + gap / 2.0;
        let w = (step_w - gap).max(2.0);
        let in_sel = sel_span.contains(&i);
        let in_hov = hov_span.contains(&i);
        let alpha = if bar.is_past && !in_sel && !in_hov {
            0.34
        } else if bar.is_past {
            0.85
        } else {
            1.0
        };

        let bar_y = if in_sel { PAD_TOP - 2.0 } else { PAD_TOP };
        let cur_h = if in_sel { bar_h + 2.0 } else { bar_h };

        rounded_rect(cr, x, bar_y, w, cur_h, 2.5);
        cr.set_source_rgba(slot_bg.0, slot_bg.1, slot_bg.2, slot_bg.3 * alpha);
        let _ = cr.fill();

        if bar.start.is_none() {
            cr.save().ok();
            rounded_rect(cr, x, bar_y, w, cur_h, 2.5);
            cr.clip();
            cr.set_source_rgba(fg.0, fg.1, fg.2, 0.36 * alpha);
            cr.set_line_width(1.2);
            let mut offset = -cur_h;
            while offset < w + cur_h {
                cr.move_to(x + offset, bar_y + cur_h);
                cr.line_to(x + offset + cur_h, bar_y);
                offset += 6.0;
            }
            let _ = cr.stroke();
            cr.restore().ok();
        } else {
            theme::draw_stacked_bar(
                cr,
                x,
                bar_y,
                w,
                cur_h,
                2.5,
                (bar.core, bar.stretch, bar.off),
                &palette,
                alpha,
            );
        }

        if in_hov && !in_sel {
            rounded_rect(cr, x + 0.5, bar_y + 0.5, w - 1.0, cur_h - 1.0, 2.5);
            cr.set_source_rgba(fg.0, fg.1, fg.2, 0.72);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
        if in_sel {
            rounded_rect(cr, x + 0.5, bar_y + 0.5, w - 1.0, cur_h - 1.0, 2.5);
            cr.set_source_rgba(accent.0, accent.1, accent.2, 1.0);
            cr.set_line_width(2.2);
            let _ = cr.stroke();
        }
        if bar.is_now {
            let marker_w = w.max(24.0);
            let max_x = (width - marker_w - 2.0).max(2.0);
            let marker_x = (x + w / 2.0 - marker_w / 2.0).clamp(2.0, max_x);
            rounded_rect(cr, marker_x, 2.0, marker_w, 12.0, 3.0);
            cr.set_source_rgba(accent.0, accent.1, accent.2, 1.0);
            let _ = cr.fill();
            cr.set_source_rgba(accent_fg.0, accent_fg.1, accent_fg.2, 1.0);
            cr.set_font_size(8.5);
            if let Ok(ext) = cr.text_extents("NOW") {
                cr.move_to(marker_x + (marker_w - ext.width()) / 2.0, 11.0);
                let _ = cr.show_text("NOW");
            }
        }
    }

    let axis_y = PAD_TOP + bar_h + 13.0;
    cr.set_source_rgba(text_muted.0, text_muted.1, text_muted.2, text_muted.3);
    cr.set_font_size(10.0);
    let every_hours = if width >= 760.0 {
        1
    } else if width >= 460.0 {
        2
    } else {
        4
    };
    let mut last_label_x = f64::NEG_INFINITY;
    for (i, bar) in state.bars.iter().enumerate() {
        if bar.label.ends_with(":00") || bar.label.contains(":00 ") {
            let Some(hour_str) = bar.label.get(0..2) else {
                continue;
            };
            let Ok(hour) = hour_str.parse::<u32>() else {
                continue;
            };
            if hour % every_hours == 0 {
                let x = PAD_X + i as f64 * step_w + 1.0;
                if x >= last_label_x + 18.0 {
                    cr.move_to(x, axis_y);
                    let _ = cr.show_text(hour_str);
                    last_label_x = x;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(label: &str, start: Option<&str>, end: Option<&str>) -> Bar {
        Bar {
            label: label.to_owned(),
            local_range: String::new(),
            start: start.map(|s| s.parse().unwrap()),
            end: end.map(|s| s.parse().unwrap()),
            is_past: false,
            is_now: false,
            core: 1,
            stretch: 0,
            off: 0,
            weekend: 0,
            score: Some(100),
        }
    }

    #[test]
    fn span_indices_keeps_dst_gap_isolated_and_spans_valid_meetings() {
        let bars = vec![
            bar("02:00", None, None),
            bar(
                "03:00",
                Some("2026-03-08T07:00:00Z"),
                Some("2026-03-08T08:00:00Z"),
            ),
            bar(
                "03:30",
                Some("2026-03-08T07:30:00Z"),
                Some("2026-03-08T08:30:00Z"),
            ),
            bar(
                "04:00",
                Some("2026-03-08T08:00:00Z"),
                Some("2026-03-08T09:00:00Z"),
            ),
        ];
        assert_eq!(span_indices(&bars, 0), vec![0]);
        assert_eq!(span_indices(&bars, 1), vec![1, 2]);
    }

    #[test]
    fn hit_index_at_ignores_padding_and_axis_margins() {
        let state = HeatmapState {
            bars: vec![
                bar("00:00", None, None),
                bar("00:30", None, None),
                bar("01:00", None, None),
                bar("01:30", None, None),
            ],
            selected: None,
            hovered: None,
        };
        assert_eq!(hit_index_at(&state, 2.0, 40.0, 216.0, 96.0), None);
        assert_eq!(hit_index_at(&state, 212.0, 40.0, 216.0, 96.0), None);
        assert_eq!(hit_index_at(&state, 40.0, 4.0, 216.0, 96.0), None);
        assert_eq!(hit_index_at(&state, 40.0, 88.0, 216.0, 96.0), None);
        assert_eq!(hit_index_at(&state, 10.0, 40.0, 216.0, 96.0), Some(0));
        assert_eq!(hit_index_at(&state, 200.0, 40.0, 216.0, 96.0), Some(3));
    }

    #[test]
    fn tooltip_and_accessible_text_omit_redundant_offset_and_keep_dst_offsets() {
        let mut normal = bar(
            "10:00",
            Some("2026-11-27T10:00:00Z"),
            Some("2026-11-27T11:00:00Z"),
        );
        normal.local_range = "Fri 10:00–11:00".to_owned();
        let tip = bar_tooltip_text(&normal);
        assert!(tip.starts_with("Fri 10:00–11:00 — 100%"));
        assert!(!tip.contains("Offset +00:00"));
        assert!(!tip.contains(crate::OFFSET_TOOLTIP));
        assert_eq!(
            bar_accessible_value_text(&normal),
            "Fri 10:00–11:00 (100% fairness)"
        );

        let mut fold = bar(
            "01:00 -04:00",
            Some("2026-11-01T05:00:00Z"),
            Some("2026-11-01T05:30:00Z"),
        );
        fold.local_range = "Sun 01:00–01:30 (UTC-04:00)".to_owned();
        assert!(bar_tooltip_text(&fold).contains("UTC-04:00"));
        assert_eq!(
            bar_accessible_value_text(&fold),
            "Sun 01:00–01:30 (UTC-04:00) (100% fairness)"
        );

        let mut gap = bar("02:00", None, None);
        gap.score = None;
        assert_eq!(bar_tooltip_text(&gap), "02:00 — Unavailable (DST gap)");
        assert_eq!(
            bar_accessible_value_text(&gap),
            "02:00 (unavailable DST gap)"
        );

        let mut unscored = bar(
            "12:00",
            Some("2026-11-27T12:00:00Z"),
            Some("2026-11-27T13:00:00Z"),
        );
        unscored.local_range = "Fri 12:00–13:00".to_owned();
        unscored.score = None;
        assert_eq!(bar_tooltip_text(&unscored), "Fri 12:00–13:00 — Unscored");
        assert_eq!(
            bar_accessible_value_text(&unscored),
            "Fri 12:00–13:00 (unscored)"
        );
    }
}
