use chrono::{Local, NaiveDate};

use crate::relay::models::Line;

pub(in crate::fork) fn local_date(line: &Line) -> NaiveDate {
    line.timestamp.with_timezone(&Local).date_naive()
}

pub(in crate::fork) fn change(previous: &mut Option<NaiveDate>, line: &Line) -> Option<NaiveDate> {
    let day = local_date(line);
    previous.replace(day).filter(|old| *old != day).map(|_| day)
}

pub(in crate::fork) fn show(ui: &mut egui::Ui, date: NaiveDate) {
    ui.vertical_centered(|ui| {
        let text = egui::RichText::new(date.format("%A, %-d %B %Y").to_string())
            .small()
            .weak();
        ui.add(egui::Label::new(text).selectable(false));
    });
}

pub fn show_room(
    ui: &mut egui::Ui,
    chat: bool,
    previous: &mut Option<NaiveDate>,
    line: &Line,
) {
    if chat {
        show_change(ui, previous, line);
    }
}

pub(super) fn show_change(ui: &mut egui::Ui, previous: &mut Option<NaiveDate>, line: &Line) {
    if let Some(day) = change(previous, line) {
        show(ui, day);
    }
}
