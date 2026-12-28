//! The print window: the pages as they will come out, and how to print them.

use egui::{Align, Rect, Sense, pos2, vec2};

use super::theme::{self, Icon, Palette};
use crate::app::{App, PrintRequest};
use crate::i18n::gettext;
use crate::model::Action;
use crate::printing::{self, MAX_COPIES, Orientation, Plan, Scale, Sides};

/// The preview's column, where it stands beside the choices.
const PREVIEW: f32 = 270.0;
/// Room for a choice's control.
const CONTROL: f32 = 200.0;
/// An upright A4 sheet, for a printer that names no paper.
const A4: (u32, u32) = (2100, 2970);
/// The edge most printers cannot reach, in tenths of a millimetre.
const EDGE: f32 = 45.0;

/// Whether the preview stands beside the choices.
fn side_by_side(request: &PrintRequest, window: f32) -> bool {
    window >= 740.0 && request.page.is_some()
}

pub(super) fn width(app: &App, window: f32) -> f32 {
    let wide = app
        .print
        .as_ref()
        .is_some_and(|request| side_by_side(request, window));
    if wide {
        660.0
    } else {
        380.0_f32.min((window - 48.0).max(180.0))
    }
}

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
        Some(Plan::Pages { printers, .. }) => {
            can_print = request.printer.is_some();
            let printers = printers.clone();
            let window = ui.ctx().content_rect().size();
            // What the title, the name and the buttons leave of the window.
            let room = (window.y - 210.0).max(120.0);
            if side_by_side(&request, window.x) {
                let tall = room.min(400.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    let down = super::mirror::down(ui);
                    ui.allocate_ui_with_layout(vec2(PREVIEW, tall), down, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        preview(app, ui, &mut request, vec2(PREVIEW, tall - 36.0));
                    });
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), tall), down, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        scrolled(ui, room, |ui| {
                            choices(app, ui, &mut request, printers.as_deref());
                        });
                    });
                });
            } else {
                scrolled(ui, room, |ui| {
                    if request.page.is_some() {
                        let size = vec2(ui.available_width(), (room - 120.0).clamp(90.0, 240.0));
                        preview(app, ui, &mut request, size);
                    }
                    choices(app, ui, &mut request, printers.as_deref());
                });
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

fn scrolled(ui: &mut egui::Ui, height: f32, content: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("print-choices")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| super::mirror::column(ui, content));
}

/// The sheet with the page on it, laid out as the printer will, and the
/// arrows to the other pages.
fn preview(app: &mut App, ui: &mut egui::Ui, request: &mut PrintRequest, room: egui::Vec2) {
    let palette = app.palette;
    let locale = app.locale;
    let options = &request.options;
    let (area, response) = ui.allocate_exact_size(room, Sense::hover());
    let count = match &request.plan {
        Some(Plan::Pages { count, .. }) => count.unwrap_or(1),
        _ => 1,
    };
    let said = gettext(locale, "Page {page} of {count}")
        .replace("{page}", &(request.shown + 1).to_string())
        .replace("{count}", &count.to_string());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &said));
    if let Some((index, page)) = &request.page {
        let picture = &page.picture;
        let pixels = (picture.width as u32, picture.height as u32);
        let wide = printing::lies_wide(page.size.unwrap_or(pixels), options.orientation);
        let paper = request
            .abilities
            .iter()
            .flat_map(|abilities| &abilities.papers)
            .find(|paper| Some(&paper.id) == options.paper.as_ref())
            .map_or(A4, |paper| paper.size);
        let paper = if wide { (paper.1, paper.0) } else { paper };
        let paper = vec2(paper.0 as f32, paper.1 as f32);
        let scale = (area.width() / paper.x).min(area.height() / paper.y);
        let sheet = Rect::from_center_size(area.center(), paper * scale);
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        painter.rect(
            sheet,
            0.0,
            egui::Color32::WHITE,
            egui::Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Outside,
        );
        let key = (*index, options.colour);
        if request
            .texture
            .as_ref()
            .is_none_or(|(made, _)| *made != key)
        {
            let mut image = egui::ColorImage::from_rgba_unmultiplied(
                [picture.width, picture.height],
                &picture.bytes,
            );
            if !options.colour {
                for pixel in image.pixels_mut() {
                    let [r, g, b, _] = pixel.to_array().map(u32::from);
                    *pixel =
                        egui::Color32::from_gray(((r * 2126 + g * 7152 + b * 722) / 10_000) as u8);
                }
            }
            let texture = ui
                .ctx()
                .load_texture("print-page", image, egui::TextureOptions::LINEAR);
            request.texture = Some((key, texture));
        }
        let printed = sheet.shrink(EDGE * scale);
        let placed = printing::place(
            (pixels.0 as f32, pixels.1 as f32),
            (printed.width(), printed.height()),
            options.scale,
            page.size
                .map(|size| (size.0 as f32 * scale, size.1 as f32 * scale)),
        );
        if let Some((_, texture)) = &request.texture {
            let [left, top, right, bottom] = placed.part;
            let [x, y, width, height] = placed.on;
            painter.image(
                texture.id(),
                Rect::from_min_size(printed.min + vec2(x, y), vec2(width, height)),
                Rect::from_min_max(pos2(left, top), pos2(right, bottom)),
                egui::Color32::WHITE,
            );
        }
        if *index != request.shown {
            // The next page is still being drawn.
            painter.rect_filled(sheet, 0.0, egui::Color32::from_white_alpha(170));
        }
    }
    if count < 2 {
        return;
    }
    let shown = request.shown;
    ui.horizontal(|ui| {
        ui.add_space(((room.x - 190.0) / 2.0).max(0.0));
        let arrow = |ui: &mut egui::Ui, icon, enabled, label: &str| {
            ui.add_enabled_ui(enabled, |ui| {
                theme::icon_button(ui, icon, 16.0, palette.secondary, palette.text, label)
            })
            .inner
            .clicked()
        };
        let (back, on) = if locale.rtl() {
            (Icon::ChevronRight, Icon::ChevronLeft)
        } else {
            (Icon::ChevronLeft, Icon::ChevronRight)
        };
        if arrow(ui, back, shown > 0, &gettext(locale, "Previous page")) {
            app.actions.push(Action::ShowPrintPage(shown - 1));
        }
        ui.allocate_ui(vec2(110.0, 24.0), |ui| {
            ui.centered_and_justified(|ui| {
                theme::text(ui, said, theme::regular(12.5), palette.secondary);
            });
        });
        if arrow(ui, on, shown + 1 < count, &gettext(locale, "Next page")) {
            app.actions.push(Action::ShowPrintPage(shown + 1));
        }
    });
}

fn choices(
    app: &mut App,
    ui: &mut egui::Ui,
    request: &mut PrintRequest,
    printers: Option<&[printing::Printer]>,
) {
    let palette = app.palette;
    let locale = app.locale;
    let (Some(printer), Some(printers)) = (&request.printer, printers) else {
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
        return;
    };
    let mut picked = printer.clone();
    let names: Vec<_> = printers
        .iter()
        .map(|printer| (printer.name.clone(), printer.name.as_str().into()))
        .collect();
    choice(
        ui,
        &palette,
        &gettext(locale, "Printer"),
        &mut picked,
        &names,
    );
    if picked != *printer {
        app.actions.push(Action::PickPrinter(picked));
    }

    let options = &mut request.options;
    let copies = &mut options.copies;
    row(ui, &palette, &gettext(locale, "Copies"), |ui| {
        // From the reading end: more, the number, fewer.
        let button = |ui: &mut egui::Ui, icon, enabled, label: &str| {
            ui.add_enabled_ui(enabled, |ui| {
                theme::icon_button(ui, icon, 16.0, palette.secondary, palette.text, label)
            })
            .inner
            .clicked()
        };
        if button(
            ui,
            Icon::Plus,
            *copies < MAX_COPIES,
            &gettext(locale, "More copies"),
        ) {
            *copies += 1;
        }
        ui.allocate_ui(vec2(28.0, 24.0), |ui| {
            ui.centered_and_justified(|ui| {
                theme::text(ui, copies.to_string(), theme::medium(14.0), palette.text);
            });
        });
        if button(
            ui,
            Icon::Minus,
            *copies > 1,
            &gettext(locale, "Fewer copies"),
        ) {
            *copies -= 1;
        }
    });

    if matches!(request.plan, Some(Plan::Pages { count: Some(count), .. }) if count > 1) {
        let this =
            gettext(locale, "Only page {page}").replace("{page}", &(request.shown + 1).to_string());
        let pages = [
            (None, gettext(locale, "All")),
            (Some(request.shown), this.into()),
        ];
        let label = gettext(locale, "Pages");
        choice(ui, &palette, &label, &mut options.only, &pages);
    }

    // Until the printer has answered, only what every printer can do.
    let abilities = request.abilities.as_ref();
    if let Some(abilities) = abilities.filter(|abilities| !abilities.papers.is_empty()) {
        let papers: Vec<_> = abilities
            .papers
            .iter()
            .map(|paper| (Some(paper.id.clone()), paper.name.as_str().into()))
            .collect();
        let label = gettext(locale, "Paper");
        choice(ui, &palette, &label, &mut options.paper, &papers);
    }
    let orientations = [
        (Orientation::Auto, gettext(locale, "Automatic")),
        (Orientation::Portrait, gettext(locale, "Portrait")),
        (Orientation::Landscape, gettext(locale, "Landscape")),
    ];
    let label = gettext(locale, "Orientation");
    choice(
        ui,
        &palette,
        &label,
        &mut options.orientation,
        &orientations,
    );

    let mut scales = vec![
        (Scale::Fit, gettext(locale, "Fit to the page")),
        (Scale::Fill, gettext(locale, "Fill the page")),
    ];
    // A photo has no size on paper to keep; a PDF does, drawn here or not.
    let sized = request
        .page
        .as_ref()
        .is_none_or(|(_, page)| page.size.is_some());
    if sized {
        scales.push((Scale::Actual, gettext(locale, "Actual size")));
    } else if options.scale == Scale::Actual {
        options.scale = Scale::Fit;
    }
    let label = gettext(locale, "Size");
    choice(ui, &palette, &label, &mut options.scale, &scales);

    let grey = (false, gettext(locale, "Black and white"));
    let colours = if abilities.is_some_and(|abilities| !abilities.colour) {
        vec![grey]
    } else {
        vec![(true, gettext(locale, "Colour")), grey]
    };
    let label = gettext(locale, "Colour");
    choice(ui, &palette, &label, &mut options.colour, &colours);

    let mut sides = vec![(Sides::One, gettext(locale, "One side"))];
    if abilities.is_some_and(|abilities| abilities.two_sided) {
        sides.push((Sides::LongEdge, gettext(locale, "Both sides, like a book")));
        sides.push((
            Sides::ShortEdge,
            gettext(locale, "Both sides, like a notepad"),
        ));
    }
    let label = gettext(locale, "Sides");
    choice(ui, &palette, &label, &mut options.sides, &sides);
}

/// A labelled list to pick from. With a single entry there is nothing to
/// pick, so it only says what it is.
fn choice<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    value: &mut T,
    entries: &[(T, std::borrow::Cow<'_, str>)],
) {
    use crate::bidi::ResponseExt as _;
    let shown = entries
        .iter()
        .find(|(entry, _)| entry == value)
        .map_or("", |(_, name)| name.as_ref());
    row(ui, palette, label, |ui| {
        ui.add_enabled_ui(entries.len() > 1, |ui| {
            let response = super::mirror::combo(
                ui,
                egui::ComboBox::from_id_salt(("print", label))
                    .selected_text(crate::bidi::atom(shown))
                    .truncate()
                    .width(CONTROL.min(ui.available_width())),
                |ui| {
                    for (entry, name) in entries {
                        if super::settings::theme_option(ui, palette, name, entry == value) {
                            *value = entry.clone();
                            ui.close();
                        }
                    }
                },
            );
            let response = response.bidi_selected(shown);
            theme::reveal_focus(&response);
        });
    });
}

/// A label at the reading start and its control at the end.
fn row(ui: &mut egui::Ui, palette: &Palette, label: &str, control: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::regular(13.5), palette.text);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), control);
    });
}
