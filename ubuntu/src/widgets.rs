use adw::prelude::*;
use gtk::pango;

use crate::i18n::{gettext, interpolate};

pub(crate) fn plain_action_row() -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row
}

pub(crate) fn plain_expander_row() -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_use_markup(false);
    row
}

pub(crate) fn left_pane_target_width(total_width: i32) -> i32 {
    (total_width / 3).clamp(280, 420)
}

pub(crate) fn vertical_box(spacing: i32) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    container.set_hexpand(true);
    container
}

pub(crate) fn horizontal_box(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub(crate) fn max_width_breakpoint(width: f64) -> adw::Breakpoint {
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        width,
        adw::LengthUnit::Sp,
    ))
}

pub(crate) fn stack_at(breakpoint: &adw::Breakpoint, container: &gtk::Box) {
    breakpoint.add_setter(
        container,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
}

pub(crate) fn compact_dropdown(dropdown: &gtk::DropDown) {
    dropdown.set_list_factory(dropdown.factory().as_ref());
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .hexpand(true)
            .build();
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        if let Some(value) = item.item().and_downcast::<gtk::StringObject>() {
            label.set_text(&value.string());
            label.set_tooltip_text(Some(&value.string()));
        }
    });
    dropdown.set_factory(Some(&factory));
}

pub(crate) fn legend_item(swatch_class: &str, text: &str) -> gtk::Box {
    let item = horizontal_box(5);
    item.set_valign(gtk::Align::Center);
    let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    swatch.add_css_class("legend-swatch");
    swatch.add_css_class(swatch_class);
    swatch.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(text));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    item.append(&swatch);
    item.append(&label);
    item
}

pub(crate) fn metric_tile(value: &str, label: &str, css_class: Option<&str>) -> gtk::Box {
    let tile = vertical_box(2);
    tile.add_css_class("metric-tile");
    if let Some(class) = css_class {
        tile.add_css_class(class);
    }
    let val = gtk::Label::new(Some(value));
    val.set_xalign(0.0);
    val.add_css_class("title-3");
    let lbl = wrapping_label(label);
    lbl.add_css_class("caption");
    lbl.add_css_class("dim-label");
    tile.append(&val);
    tile.append(&lbl);
    tile
}

pub(crate) fn control_box<W: IsA<gtk::Widget>>(title: &str, widget: &W) -> gtk::Box {
    control_box_labeled(title, widget, widget)
}

pub(crate) fn control_box_labeled<C: IsA<gtk::Widget>, T: IsA<gtk::Widget>>(
    title: &str,
    content: &C,
    target: &T,
) -> gtk::Box {
    let container = vertical_box(5);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("caption-heading");
    label.set_mnemonic_widget(Some(target));
    target
        .as_ref()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
    container.append(&label);
    container.append(content);
    container
}

pub(crate) fn wrapping_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label
}

pub(crate) fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub(crate) fn clear_flow(container: &gtk::FlowBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub(crate) fn update_squad_label(
    check: &gtk::CheckButton,
    squad: &str,
    count: usize,
    total: usize,
) {
    let text = interpolate(
        &gettext("{squad} · {count}/{total}"),
        &[
            ("squad", squad),
            ("count", &count.to_string()),
            ("total", &total.to_string()),
        ],
    );
    check
        .child()
        .and_downcast::<gtk::Label>()
        .unwrap()
        .set_text(&text);
    check.update_property(&[gtk::accessible::Property::Label(&text)]);
}
