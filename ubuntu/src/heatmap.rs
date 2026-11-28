use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use easytz_engine::Analysis;
use gtk::cairo;
use jiff::Timestamp;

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
    duration: u16,
}

pub struct Heatmap {
    area: gtk::DrawingArea,
    state: Rc<RefCell<HeatmapState>>,
}

impl Heatmap {
    pub fn new(on_select: impl Fn(usize) + 'static) -> Self {
        let state = Rc::new(RefCell::new(HeatmapState {
            bars: Vec::new(),
            selected: None,
            hovered: None,
            duration: 60,
        }));
        let on_select = Rc::new(on_select);
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_content_height(96);
        area.set_content_width(320);
        area.set_focusable(true);
        area.set_has_tooltip(true);
        area.set_accessible_role(gtk::AccessibleRole::Slider);
        area.update_property(&[gtk::accessible::Property::Label(
            "24-hour meeting availability heatmap",
        )]);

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

        adw::StyleManager::default().connect_dark_notify({
            let area_weak = area.downgrade();
            move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            }
        });

        let drag = gtk::GestureDrag::new();
        let drag_origin = Rc::new(RefCell::new(0.0_f64));
        drag.connect_drag_begin({
            let drag_origin = drag_origin.clone();
            let state = state.clone();
            let on_select = on_select.clone();
            let area_ref = area.clone();
            move |_, start_x, _| {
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
            let area_ref = area.clone();
            move |_, offset_x, _| {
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
            let area_ref = area.clone();
            move |_, x, _| {
                let idx = index_at_x(&state.borrow(), x, f64::from(area_ref.width()));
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
            let area_ref = area.clone();
            move |_| {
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
            move |widget, x, _, _, tooltip| {
                let st = state.borrow();
                let Some(idx) = index_at_x(&st, f64::from(x), f64::from(widget.width())) else {
                    return false;
                };
                let bar = &st.bars[idx];
                let text = if let Some(score) = bar.score {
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
                };
                tooltip.set_text(Some(&text));
                true
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let state = state.clone();
            let on_select = on_select.clone();
            move |_, key, _, _| {
                let (len, current) = {
                    let st = state.borrow();
                    (st.bars.len(), st.selected)
                };
                if len == 0 {
                    return gtk::glib::Propagation::Proceed;
                }
                let next = match key {
                    adw::gdk::Key::Left => current.map(|i| i.saturating_sub(1)),
                    adw::gdk::Key::Right => current.map(|i| (i + 1).min(len - 1)),
                    adw::gdk::Key::Home => Some(0),
                    adw::gdk::Key::End => Some(len - 1),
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

        Self { area, state }
    }

    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    pub fn update(&self, analysis: Option<&Analysis>, selected: Option<usize>, duration: u16) {
        let mut st = self.state.borrow_mut();
        st.duration = duration;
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
        let value_text = st.selected.and_then(|i| st.bars.get(i)).map(|bar| {
            if let Some(score) = bar.score {
                format!("{} ({score}% fairness)", bar.local_range)
            } else if bar.start.is_none() {
                format!("{} (unavailable DST gap)", bar.label)
            } else {
                format!("{} (unscored)", bar.local_range)
            }
        });
        drop(st);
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

fn span_indices(bars: &[Bar], start_idx: usize, duration: u16) -> Vec<usize> {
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
        let steps = (usize::from(duration) / 30).max(1);
        (start_idx..(start_idx + steps).min(bars.len())).collect()
    }
}

fn draw_heatmap(
    _widget: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: f64,
    height: f64,
    state: &HeatmapState,
) {
    let dark = adw::StyleManager::default().is_dark();
    let track_bg = if dark {
        (0.11, 0.14, 0.20, 1.0)
    } else {
        (0.94, 0.96, 0.98, 1.0)
    };
    let slot_bg = if dark {
        (0.17, 0.21, 0.29, 1.0)
    } else {
        (0.86, 0.89, 0.93, 1.0)
    };
    let border_col = if dark {
        (0.24, 0.30, 0.40, 1.0)
    } else {
        (0.75, 0.80, 0.86, 1.0)
    };
    let accent = if dark {
        (0.22, 0.74, 0.97, 1.0)
    } else {
        (0.01, 0.52, 0.78, 1.0)
    };
    let text_muted = if dark {
        (0.62, 0.68, 0.78, 1.0)
    } else {
        (0.35, 0.42, 0.50, 1.0)
    };

    rounded_rect(cr, 0.5, 0.5, width - 1.0, height - 1.0, 8.0);
    cr.set_source_rgba(track_bg.0, track_bg.1, track_bg.2, track_bg.3);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(border_col.0, border_col.1, border_col.2, border_col.3);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let count = state.bars.len();
    if count == 0 {
        cr.set_source_rgba(text_muted.0, text_muted.1, text_muted.2, text_muted.3);
        cr.set_font_size(12.0);
        let msg = "Select teammates to view the 24-hour availability heatmap";
        if let Ok(ext) = cr.text_extents(msg) {
            cr.move_to((width - ext.width()) / 2.0, height / 2.0 + 4.0);
            let _ = cr.show_text(msg);
        }
        return;
    }

    let usable_w = (width - 2.0 * PAD_X).max(1.0);
    let bar_h = (height - PAD_TOP - AXIS_HEIGHT - PAD_BOTTOM).max(16.0);
    let step_w = usable_w / count as f64;
    let gap = if step_w > 10.0 { 2.0 } else { 1.0 };

    let sel_span = state
        .selected
        .map(|i| span_indices(&state.bars, i, state.duration))
        .unwrap_or_default();
    let hov_span = state
        .hovered
        .map(|i| span_indices(&state.bars, i, state.duration))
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
        cr.set_source_rgba(slot_bg.0, slot_bg.1, slot_bg.2, alpha);
        let _ = cr.fill();

        if bar.start.is_none() {
            cr.save().ok();
            rounded_rect(cr, x, bar_y, w, cur_h, 2.5);
            cr.clip();
            cr.set_source_rgba(text_muted.0, text_muted.1, text_muted.2, 0.35 * alpha);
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
            let total = bar.core + bar.stretch + bar.off;
            if total > 0 {
                let total_f = total as f64;
                let core_h = (bar.core as f64 / total_f) * cur_h;
                let stretch_h = (bar.stretch as f64 / total_f) * cur_h;
                let off_h = (bar.off as f64 / total_f) * cur_h;

                cr.save().ok();
                rounded_rect(cr, x, bar_y, w, cur_h, 2.5);
                cr.clip();

                let mut y = bar_y + cur_h;
                if core_h > 0.0 {
                    y -= core_h;
                    cr.set_source_rgba(0.063, 0.725, 0.506, alpha);
                    cr.rectangle(x, y, w, core_h);
                    let _ = cr.fill();
                }
                if stretch_h > 0.0 {
                    y -= stretch_h;
                    cr.set_source_rgba(0.961, 0.620, 0.043, 0.90 * alpha);
                    cr.rectangle(x, y, w, stretch_h);
                    let _ = cr.fill();
                }
                if off_h > 0.0 {
                    y -= off_h;
                    cr.set_source_rgba(0.882, 0.114, 0.282, 0.60 * alpha);
                    cr.rectangle(x, y, w, off_h);
                    let _ = cr.fill();
                }
                cr.restore().ok();
            }
        }

        if in_hov && !in_sel {
            rounded_rect(cr, x + 0.5, bar_y + 0.5, w - 1.0, cur_h - 1.0, 2.5);
            cr.set_source_rgba(text_muted.0, text_muted.1, text_muted.2, 0.9);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
        if in_sel {
            rounded_rect(cr, x + 0.5, bar_y + 0.5, w - 1.0, cur_h - 1.0, 2.5);
            cr.set_source_rgba(accent.0, accent.1, accent.2, 1.0);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        }
        if bar.is_now {
            let marker_w = w.max(22.0);
            let marker_x = (x + w / 2.0 - marker_w / 2.0).clamp(2.0, width - marker_w - 2.0);
            rounded_rect(cr, marker_x, 2.0, marker_w, 12.0, 3.0);
            cr.set_source_rgba(accent.0, accent.1, accent.2, 1.0);
            let _ = cr.fill();
            cr.set_source_rgba(
                if dark { 0.04 } else { 1.0 },
                if dark { 0.08 } else { 1.0 },
                if dark { 0.12 } else { 1.0 },
                1.0,
            );
            cr.set_font_size(8.5);
            if let Ok(ext) = cr.text_extents("NOW") {
                cr.move_to(marker_x + (marker_w - ext.width()) / 2.0, 11.0);
                let _ = cr.show_text("NOW");
            }
        }
    }

    let axis_y = PAD_TOP + bar_h + 13.0;
    cr.set_source_rgba(text_muted.0, text_muted.1, text_muted.2, 0.95);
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
            let hour: u32 = bar
                .label
                .get(0..2)
                .and_then(|s| s.parse().ok())
                .unwrap_or(99);
            if hour % every_hours == 0 {
                let x = PAD_X + i as f64 * step_w + 1.0;
                if x >= last_label_x + 18.0 {
                    cr.move_to(x, axis_y);
                    let _ = cr.show_text(&bar.label[0..2]);
                    last_label_x = x;
                }
            }
        }
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90.0 * deg, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 90.0 * deg);
    cr.arc(x + r, y + h - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}
