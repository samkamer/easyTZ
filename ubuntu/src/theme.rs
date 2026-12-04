#[derive(Clone, Copy)]
pub struct Rgba(pub f64, pub f64, pub f64, pub f64);

#[derive(Clone, Copy)]
pub struct Palette {
    pub working_bar: Rgba,
    pub stretch_bar: Rgba,
    pub off_bar: Rgba,
    working_bg: &'static str,
    working_border: &'static str,
    working_fg: &'static str,
    stretch_bg: &'static str,
    stretch_border: &'static str,
    stretch_fg: &'static str,
    off_bg: &'static str,
    off_border: &'static str,
    off_fg: &'static str,
    weekend_bg: &'static str,
    weekend_border: &'static str,
    weekend_fg: &'static str,
    pub dim_opacity: f64,
    border_width: u8,
}

pub fn palette(dark: bool, high_contrast: bool) -> Palette {
    match (dark, high_contrast) {
        (false, false) => Palette {
            working_bar: Rgba(0.059, 0.616, 0.420, 1.0),
            stretch_bar: Rgba(0.851, 0.467, 0.024, 0.94),
            off_bar: Rgba(0.839, 0.200, 0.361, 0.72),
            working_bg: "rgba(15, 157, 107, 0.14)",
            working_border: "rgba(15, 157, 107, 0.38)",
            working_fg: "#065f46",
            stretch_bg: "rgba(217, 119, 6, 0.15)",
            stretch_border: "rgba(217, 119, 6, 0.42)",
            stretch_fg: "#92400e",
            off_bg: "rgba(214, 51, 92, 0.13)",
            off_border: "rgba(214, 51, 92, 0.38)",
            off_fg: "#9f1239",
            weekend_bg: "rgba(124, 58, 237, 0.13)",
            weekend_border: "rgba(124, 58, 237, 0.38)",
            weekend_fg: "#5b21b6",
            dim_opacity: 0.78,
            border_width: 1,
        },
        (true, false) => Palette {
            working_bar: Rgba(0.063, 0.725, 0.506, 1.0),
            stretch_bar: Rgba(0.961, 0.620, 0.043, 0.92),
            off_bar: Rgba(0.882, 0.114, 0.282, 0.76),
            working_bg: "rgba(16, 185, 129, 0.22)",
            working_border: "rgba(52, 211, 153, 0.45)",
            working_fg: "#6ee7b7",
            stretch_bg: "rgba(245, 158, 11, 0.22)",
            stretch_border: "rgba(251, 191, 36, 0.45)",
            stretch_fg: "#fcd34d",
            off_bg: "rgba(244, 63, 94, 0.24)",
            off_border: "rgba(251, 113, 133, 0.48)",
            off_fg: "#fda4af",
            weekend_bg: "rgba(168, 85, 247, 0.24)",
            weekend_border: "rgba(192, 132, 252, 0.48)",
            weekend_fg: "#e9d5ff",
            dim_opacity: 0.80,
            border_width: 1,
        },
        (false, true) => Palette {
            working_bar: Rgba(0.024, 0.478, 0.320, 1.0),
            stretch_bar: Rgba(0.706, 0.325, 0.035, 1.0),
            off_bar: Rgba(0.745, 0.071, 0.235, 0.92),
            working_bg: "rgba(6, 122, 81, 0.14)",
            working_border: "#065f46",
            working_fg: "#043f2e",
            stretch_bg: "rgba(180, 83, 9, 0.14)",
            stretch_border: "#78350f",
            stretch_fg: "#5c280b",
            off_bg: "rgba(190, 18, 60, 0.14)",
            off_border: "#881337",
            off_fg: "#6c0f2c",
            weekend_bg: "rgba(109, 40, 217, 0.14)",
            weekend_border: "#4c1d95",
            weekend_fg: "#3b1475",
            dim_opacity: 0.94,
            border_width: 2,
        },
        (true, true) => Palette {
            working_bar: Rgba(0.204, 0.827, 0.600, 1.0),
            stretch_bar: Rgba(0.984, 0.749, 0.141, 1.0),
            off_bar: Rgba(0.984, 0.443, 0.522, 0.92),
            working_bg: "rgba(52, 211, 153, 0.26)",
            working_border: "#6ee7b7",
            working_fg: "#d1fae5",
            stretch_bg: "rgba(251, 191, 36, 0.26)",
            stretch_border: "#fde68a",
            stretch_fg: "#fef3c7",
            off_bg: "rgba(251, 113, 133, 0.28)",
            off_border: "#fecdd3",
            off_fg: "#ffe4e6",
            weekend_bg: "rgba(192, 132, 252, 0.28)",
            weekend_border: "#e9d5ff",
            weekend_fg: "#f3e8ff",
            dim_opacity: 0.94,
            border_width: 2,
        },
    }
}

fn css_rgba(color: Rgba) -> String {
    format!(
        "rgba({}, {}, {}, {:.2})",
        (color.0 * 255.0).round() as u8,
        (color.1 * 255.0).round() as u8,
        (color.2 * 255.0).round() as u8,
        color.3
    )
}

pub fn is_slate(theme: &str, high_contrast: bool) -> bool {
    theme == "slate" && !high_contrast
}

pub fn stylesheet(theme: &str, dark: bool, high_contrast: bool) -> String {
    let slate = is_slate(theme, high_contrast);
    let p = palette(dark || slate, high_contrast);
    let working_swatch = css_rgba(p.working_bar);
    let stretch_swatch = css_rgba(p.stretch_bar);
    let off_swatch = css_rgba(p.off_bar);
    let bw = p.border_width;
    let dim = p.dim_opacity;
    let supports_css_vars = adw::major_version() > 1 || adw::minor_version() >= 6;
    let slate_css = if slate {
        let vars = if supports_css_vars {
            "
window.theme-slate,
dialog.theme-slate {
  --window-bg-color: #0b0f17;
  --window-fg-color: #f1f5f9;
  --view-bg-color: #111827;
  --view-fg-color: #f1f5f9;
  --headerbar-bg-color: #111827;
  --headerbar-fg-color: #f1f5f9;
  --headerbar-border-color: #263248;
  --card-bg-color: #111827;
  --card-fg-color: #f1f5f9;
  --popover-bg-color: #1a2333;
  --popover-fg-color: #f1f5f9;
  --dialog-bg-color: #111827;
  --dialog-fg-color: #f1f5f9;
  --accent-bg-color: #38bdf8;
  --accent-fg-color: #06101c;
  --accent-color: #38bdf8;
}"
        } else {
            ""
        };
        let mut css = format!(
            "@define-color window_bg_color #0b0f17;
@define-color window_fg_color #f1f5f9;
@define-color view_bg_color #111827;
@define-color view_fg_color #f1f5f9;
@define-color headerbar_bg_color #111827;
@define-color headerbar_fg_color #f1f5f9;
@define-color headerbar_border_color #263248;
@define-color card_bg_color #111827;
@define-color card_fg_color #f1f5f9;
@define-color popover_bg_color #1a2333;
@define-color popover_fg_color #f1f5f9;
@define-color dialog_bg_color #111827;
@define-color dialog_fg_color #f1f5f9;
@define-color accent_bg_color #38bdf8;
@define-color accent_fg_color #06101c;
@define-color accent_color #38bdf8;
{vars}
window.theme-slate,
dialog.theme-slate {{
  background-color: #0b0f17;
  color: #f1f5f9;
}}
.theme-slate headerbar {{
  background-color: #111827;
  border-bottom: 1px solid #263248;
}}
.theme-slate expanderrow list.nested,
.theme-slate expanderrow .header {{
  background-color: #111827;
}}
.theme-slate .hero-time-big,
.theme-slate .qm-axis-day,
.theme-slate .organizer-header label.title {{
  color: #38bdf8;
}}
.theme-slate switch:checked {{
  background-color: #38bdf8;
}}
.theme-slate .card,
.theme-slate boxedlist,
.theme-slate list.boxed-list {{
  background-color: #111827;
  border-color: #263248;
}}
.theme-slate list.boxed-list.organizer-card {{
  border-color: rgba(56, 189, 248, 0.45);
}}
.theme-slate .participants-panel {{
  background-color: #1a2333;
  border: 1px solid #263248;
}}
.theme-slate .metric-tile {{
  background-color: #1a2333;
  border-color: #263248;
}}
.theme-slate .metric-tile.metric-core {{
  background-color: {working_bg};
  border-color: {working_border};
}}
.theme-slate .metric-tile.metric-stretch {{
  background-color: {stretch_bg};
  border-color: {stretch_border};
}}
.theme-slate .metric-tile.metric-off {{
  background-color: {off_bg};
  border-color: {off_border};
}}
.theme-slate .privacy-footer {{
  background-color: #1a2333;
  border-color: #263248;
}}
.theme-slate button.suggested-action {{
  background-color: #38bdf8;
  color: #06101c;
}}
.theme-slate button.suggested-action:hover {{
  background-color: #0ea5e9;
}}
.theme-slate windowcontrols button:hover,
.theme-slate headerbar button:hover,
.theme-slate .linked button:checked {{
  background-color: #243046;
}}
.theme-slate dropdown > popover > contents,
.theme-slate popover > contents {{
  background-color: #1a2333;
  color: #f1f5f9;
  border: 1px solid #374766;
}}
.theme-slate checkbutton check:checked {{
  background-color: #38bdf8;
  border-color: #38bdf8;
  color: #06101c;
}}
",
            working_bg = p.working_bg,
            working_border = p.working_border,
            stretch_bg = p.stretch_bg,
            stretch_border = p.stretch_border,
            off_bg = p.off_bg,
            off_border = p.off_border,
        );
        css.shrink_to_fit();
        css
    } else {
        String::new()
    };
    format!(
        "{slate_css}
.dim-label,
row label.subtitle,
headerbar .subtitle,
preferencesgroup label.description {{
  opacity: {dim:.2};
}}
.metric-tile {{
  padding: 9px 10px;
  border-radius: 8px;
  background-color: alpha(currentColor, 0.05);
  border: {bw}px solid alpha(currentColor, 0.14);
}}
.metric-core {{
  background-color: {working_bg};
  border-color: {working_border};
}}
.metric-core .title-3 {{
  color: {working_fg};
}}
.metric-stretch {{
  background-color: {stretch_bg};
  border-color: {stretch_border};
}}
.metric-stretch .title-3 {{
  color: {stretch_fg};
}}
.metric-off {{
  background-color: {off_bg};
  border-color: {off_border};
}}
.metric-off .title-3 {{
  color: {off_fg};
}}
.hero-time-big {{
  font-family: monospace;
  font-size: 1.55em;
  font-weight: 700;
  color: @accent_color;
}}
.participants-panel {{
  padding: 10px 12px;
  border-radius: 8px;
  background-color: alpha(currentColor, 0.04);
  border: 1px solid alpha(currentColor, 0.08);
}}
.impact-group-row row.header label.title {{
  font-size: 0.96em;
  font-weight: 600;
}}
.impact-person .person-name,
.organizer-person .person-name {{
  font-size: 1.04em;
  font-weight: 700;
}}
.impact-person .person-meta,
.organizer-person .person-meta {{
  font-size: 0.92em;
  opacity: 0.78;
}}
.impact-person .person-line2,
.organizer-person .person-line2 {{
  font-size: 0.94em;
  opacity: 0.88;
}}
.organizer-card {{
  border: 1px solid alpha(@accent_color, 0.45);
}}
.current-selection-row {{
  border-left: 3px solid @accent_color;
}}
.ranked-current-match {{
  background-color: alpha(@accent_color, 0.08);
}}
.organizer-header label.title {{
  font-size: 0.92em;
  font-weight: 700;
  color: @accent_color;
}}
.tier-pill {{
  padding: 2px 9px;
  border-radius: 999px;
  font-size: 0.85em;
  font-weight: 700;
  border: {bw}px solid transparent;
}}
.tier-core {{
  background-color: {working_bg};
  border-color: {working_border};
  color: {working_fg};
}}
.tier-stretch {{
  background-color: {stretch_bg};
  border-color: {stretch_border};
  color: {stretch_fg};
}}
.tier-off {{
  background-color: {off_bg};
  border-color: {off_border};
  color: {off_fg};
}}
.tier-wknd {{
  background-color: {weekend_bg};
  border-color: {weekend_border};
  color: {weekend_fg};
}}
.participant-pill {{
  padding: 2px 7px;
  border: 1px solid transparent;
  border-radius: 999px;
  font-size: 0.82em;
  font-weight: 600;
  opacity: 0.9;
}}
.legend-swatch {{
  min-width: 11px;
  min-height: 11px;
  border-radius: 2px;
  border: 1px solid alpha(currentColor, 0.25);
}}
.swatch-core {{ background-color: {working_swatch}; }}
.swatch-stretch {{ background-color: {stretch_swatch}; }}
.swatch-off {{ background-color: {off_swatch}; }}
.swatch-gap {{
  background-image: repeating-linear-gradient(
    -45deg,
    alpha(currentColor, 0.34),
    alpha(currentColor, 0.34) 2px,
    alpha(currentColor, 0.08) 2px,
    alpha(currentColor, 0.08) 5px
  );
}}
.planner-card {{
  padding: 14px 16px;
}}
.privacy-footer {{
  padding: 8px 12px;
  border-radius: 8px;
  background-color: alpha(currentColor, 0.045);
  border: 1px solid alpha(currentColor, 0.12);
}}
.roster-member-name {{
  font-weight: 700;
}}
.roster-member-clock {{
  font-size: 0.94em;
  opacity: 0.90;
}}
.roster-member-hours {{
  font-size: 0.86em;
  opacity: {dim:.2};
}}
.roster-remove-btn:hover {{
  color: @error_color;
}}
.qm-slot-btn {{
  padding: 2px 1px;
  min-width: 0;
  min-height: 0;
  border-radius: 6px;
}}
.qm-axis-label {{
  font-size: 0.74em;
  font-variant-numeric: tabular-nums;
}}
.qm-axis-day {{
  font-weight: 700;
  color: @accent_color;
}}
.qm-empty-prompt {{
  padding: 10px 14px;
}}
",
        working_bg = p.working_bg,
        working_border = p.working_border,
        working_fg = p.working_fg,
        stretch_bg = p.stretch_bg,
        stretch_border = p.stretch_border,
        stretch_fg = p.stretch_fg,
        off_bg = p.off_bg,
        off_border = p.off_border,
        off_fg = p.off_fg,
        weekend_bg = p.weekend_bg,
        weekend_border = p.weekend_border,
        weekend_fg = p.weekend_fg,
    )
}

pub fn rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 3.0 * pi / 2.0);
    cr.close_path();
}

#[allow(clippy::too_many_arguments)]
pub fn draw_stacked_bar(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    counts: (usize, usize, usize),
    palette: &Palette,
    alpha: f64,
) {
    let (core, stretch, off) = counts;
    let total = core + stretch + off;
    if total == 0 {
        return;
    }
    let total_f = total as f64;
    let core_h = (core as f64 / total_f) * h;
    let stretch_h = (stretch as f64 / total_f) * h;
    let off_h = (off as f64 / total_f) * h;

    cr.save().ok();
    rounded_rect(cr, x, y, w, h, radius);
    cr.clip();

    let mut cur_y = y + h;
    for (seg_h, color) in [
        (core_h, palette.working_bar),
        (stretch_h, palette.stretch_bar),
        (off_h, palette.off_bar),
    ] {
        if seg_h > 0.0 {
            cur_y -= seg_h;
            cr.set_source_rgba(color.0, color.1, color.2, color.3 * alpha);
            cr.rectangle(x, cur_y, w, seg_h);
            let _ = cr.fill();
        }
    }
    cr.restore().ok();
}
