//! The print window: the first page, the printer, and how many copies.

use egui::{Align, vec2};

use super::theme::{self, Icon};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::printing::{MAX_COPIES, Plan};

pub(super) fn show(app: &mut App, ui: &mut egui::Ui, name: &str) {
    let palette = app.palette;
    let locale = app.locale;
    super::dialogs::title(ui, app, &gettext(locale, "Print"));
    if !name.is_empty() {
        theme::text(ui, name, theme::medium(13.5), palette.text);
    }
    // Taken out while it is drawn, as the rows below read the rest of the app.
    let Some(mut request) = app.print.take() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let mut can_print = false;
    match &request.plan {
        None => {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                theme::spinner(ui, 24.0, palette.secondary);
                ui.add_space(24.0);
            });
        }
        Some(Plan::Elsewhere) => {
            can_print = true;
            let says = if crate::opener::PRINTS_DOCUMENTS_AT_ONCE {
                gettext(
                    locale,
                    "This kind of file is printed by its own app, which may send every page to your default printer right away. If it cannot, the file opens so you can print it from there.",
                )
            } else {
                gettext(
                    locale,
                    "This kind of file is printed from its own app. It opens there for you to print.",
                )
            };
            theme::paragraph(ui, says, theme::regular(13.0), palette.secondary);
        }
        Some(Plan::Pages {
            count,
            first,
            printers,
        }) => {
            if let Some(first) = first {
                let page = request.page.get_or_insert_with(|| {
                    ui.ctx().load_texture(
                        "print-page",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [first.width, first.height],
                            &first.bytes,
                        ),
                        egui::TextureOptions::LINEAR,
                    )
                });
                // What is left of a short window after the rows below.
                let height = (ui.ctx().content_rect().height() - 330.0).clamp(80.0, 320.0);
                let size = page.resolution_vec2();
                let scale = (ui.available_width() / size.x).min(height / size.y);
                ui.vertical_centered(|ui| {
                    let page = ui.add(
                        egui::Image::new(&*page)
                            .fit_to_exact_size(size * scale)
                            .alt_text(gettext(locale, "First page")),
                    );
                    ui.painter().rect_stroke(
                        page.rect,
                        0.0,
                        egui::Stroke::new(1.0, palette.outline),
                        egui::StrokeKind::Outside,
                    );
                });
            }
            if let Some(count) = count.filter(|count| *count > 1) {
                let pages =
                    gettext(locale, "Pages: {count}").replace("{count}", &count.to_string());
                ui.vertical_centered(|ui| {
                    theme::text(ui, pages, theme::regular(12.5), palette.secondary);
                });
            }
            if let (Some(chosen), Some(printers)) = (&mut request.printer, printers) {
                can_print = true;
                row(ui, &palette, &gettext(locale, "Printer"), |ui| {
                    let response = super::mirror::combo(
                        ui,
                        egui::ComboBox::from_id_salt("printer")
                            .selected_text(crate::bidi::atom(chosen.as_str()))
                            .truncate()
                            .width(230.0_f32.min(ui.available_width())),
                        |ui| {
                            for printer in printers {
                                let picked = printer.name == *chosen;
                                if super::settings::theme_option(
                                    ui,
                                    &palette,
                                    &printer.name,
                                    picked,
                                ) {
                                    chosen.clone_from(&printer.name);
                                    ui.close();
                                }
                            }
                        },
                    );
                    theme::reveal_focus(&response);
                });
                let copies = &mut request.copies;
                row(ui, &palette, &gettext(locale, "Copies"), |ui| {
                    // From the reading end: more, the number, fewer.
                    let button = |ui: &mut egui::Ui, icon, enabled, label: &str| {
                        ui.add_enabled_ui(enabled, |ui| {
                            theme::icon_button(
                                ui,
                                icon,
                                16.0,
                                palette.secondary,
                                palette.text,
                                label,
                            )
                        })
                        .inner
                        .clicked()
                    };
                    let more = gettext(locale, "More copies");
                    if button(ui, Icon::Plus, *copies < MAX_COPIES, &more) {
                        *copies += 1;
                    }
                    ui.allocate_ui(vec2(28.0, 24.0), |ui| {
                        ui.centered_and_justified(|ui| {
                            theme::text(ui, copies.to_string(), theme::medium(14.0), palette.text);
                        });
                    });
                    let fewer = gettext(locale, "Fewer copies");
                    if button(ui, Icon::Minus, *copies > 1, &fewer) {
                        *copies -= 1;
                    }
                });
            } else {
                let none = if printers.is_none() {
                    gettext(
                        locale,
                        "Windows' print service is not running, so nothing on this computer can print. Start \"Print Spooler\" in Windows' Services, then try again.",
                    )
                } else {
                    gettext(
                        locale,
                        "No printer is set up on this computer. Add one in the system's settings, then try again.",
                    )
                };
                theme::paragraph(ui, none, theme::regular(13.0), palette.secondary);
            }
        }
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let print = ui
                .add_enabled_ui(can_print, |ui| {
                    theme::pill_button(ui, &palette, &gettext(locale, "Print"), true)
                })
                .inner;
            // Enter prints, unless the reader has moved to another control.
            if can_print && ui.memory(|memory| memory.focused().is_none()) {
                print.request_focus();
            }
            if print.clicked() {
                app.actions.push(Action::StartPrint);
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    app.print = Some(request);
}

/// A label at the reading start and its control at the end.
fn row(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    label: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::regular(13.5), palette.text);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), control);
    });
}
