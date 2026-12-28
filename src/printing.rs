//! Prints a downloaded photo or PDF from inside ZapFast.
//!
//! [`prepare`] reads the file for the print window: its first page, how many
//! there are, and the printers. [`page`] draws another page, [`abilities`]
//! says what a printer can do, and [`print()`] sends the pages to it as the
//! [`Options`] say. [`place`] lays a page out for the window and the printer
//! alike, so the preview is what comes out. Windows draws PDF
//! pages itself (`Windows.Data.Pdf`) and takes them through GDI; Linux and
//! macOS hand the file to CUPS, which prints both kinds.
//! Office files need the program that lays them out, so they are
//! [`Plan::Elsewhere`] and go through [`crate::opener::print`].
//!
//! Everything here blocks: call it off the interface thread.

use std::path::Path;

use crate::model::DecodedImage;

/// The longest side of the picture in the print window, in pixels.
const PREVIEW_SIDE: u32 = 900;
/// More copies than this in one go is taken for a slip.
pub const MAX_COPIES: u16 = 99;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printer {
    /// The system's name for it, which is also how it is chosen.
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sides {
    #[default]
    One,
    /// Both sides, turned like a book.
    LongEdge,
    /// Both sides, turned like a notepad.
    ShortEdge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    /// The sheet is turned to suit each page.
    #[default]
    Auto,
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    /// As large as fits, all of it.
    #[default]
    Fit,
    /// The whole sheet covered, the edges of the page cut off.
    Fill,
    /// The size the document says. A photo has none.
    Actual,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub copies: u16,
    pub colour: bool,
    pub sides: Sides,
    pub orientation: Orientation,
    pub scale: Scale,
    /// A [`Paper::id`], or the printer's own default.
    pub paper: Option<String>,
    /// Only this page, counted from 0, or all of them.
    pub only: Option<u32>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            copies: 1,
            colour: true,
            sides: Sides::One,
            orientation: Orientation::Auto,
            scale: Scale::Fit,
            paper: None,
            only: None,
        }
    }
}

impl Options {
    /// Drops what the printer cannot do.
    pub fn suit(&mut self, abilities: &Abilities) {
        self.colour &= abilities.colour;
        if !abilities.two_sided {
            self.sides = Sides::One;
        }
        let known = |paper: &Paper| Some(&paper.id) == self.paper.as_ref();
        if !abilities.papers.iter().any(known) {
            self.paper = abilities
                .papers
                .iter()
                .find(|paper| paper.default)
                .map(|paper| paper.id.clone());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paper {
    pub id: String,
    pub name: String,
    /// Upright, in tenths of a millimetre.
    pub size: (u32, u32),
    pub default: bool,
}

/// What a printer can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Abilities {
    pub colour: bool,
    pub two_sided: bool,
    pub papers: Vec<Paper>,
}

/// A page to show in the print window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub picture: DecodedImage,
    /// The size the document gives it, in tenths of a millimetre.
    pub size: Option<(u32, u32)>,
}

/// How a file will be printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// ZapFast prints it.
    Pages {
        /// `None` where only the printing system can count them.
        count: Option<u32>,
        /// The first page, where it can be drawn here.
        first: Option<Page>,
        /// `None` when Windows' print service is not running, which hides
        /// every printer from every program.
        printers: Option<Vec<Printer>>,
    },
    /// The program the file belongs to prints it.
    Elsewhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Picture,
    Pdf,
}

/// The files ZapFast prints itself.
fn kind(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" => Some(Kind::Picture),
        "pdf" => Some(Kind::Pdf),
        _ => None,
    }
}

/// Reads what the print window shows. A file that cannot be read here, such as
/// a PDF with a password, is left to its own program.
pub fn prepare(path: &Path) -> Plan {
    let read = match kind(path) {
        Some(Kind::Picture) => open_picture(path).map(|picture| {
            let picture = preview(picture);
            (
                Some(1),
                Some(Page {
                    picture,
                    size: None,
                }),
            )
        }),
        Some(Kind::Pdf) => system::pdf_page(path, 0),
        None => return Plan::Elsewhere,
    };
    match read {
        Ok((count, first)) => Plan::Pages {
            count,
            first,
            printers: system::printers(),
        },
        Err(error) => {
            // The error is the decoder's; the file is not named.
            log::info!("a file is left to its own application to print: {error}");
            Plan::Elsewhere
        }
    }
}

/// Draws page `index` of a PDF for the print window.
pub fn page(path: &Path, index: u32) -> Option<Page> {
    match kind(path)? {
        Kind::Picture => None,
        Kind::Pdf => system::pdf_page(path, index).ok()?.1,
    }
}

/// Asks what a printer can do. A printer on the network may take a while.
pub fn abilities(printer: &str) -> Abilities {
    system::abilities(printer)
}

/// Prints `path` on `printer`. `Ok(false)` means the reader closed a window
/// the printer itself put up, such as "Save as" for a PDF.
pub fn print(path: &Path, printer: &str, options: &Options) -> Result<bool, String> {
    let kind = kind(path).ok_or("this kind of file is not printed here")?;
    system::print(path, kind, printer, options, None)
}

/// A picture the right way up, on white where it is see-through, as on paper.
fn open_picture(path: &Path) -> Result<image::RgbImage, String> {
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(|error| error.to_string())?
        .into_decoder()
        .map_err(|error| error.to_string())?;
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    let mut picture =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    picture.apply_orientation(orientation);
    Ok(on_paper(&picture))
}

fn on_paper(picture: &image::DynamicImage) -> image::RgbImage {
    if !picture.color().has_alpha() {
        return picture.to_rgb8();
    }
    let picture = picture.to_rgba8();
    image::RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0;
        let over = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

#[cfg(any(windows, test))]
fn to_grey(page: &mut image::RgbImage) {
    for pixel in page.pixels_mut() {
        let image::Luma([grey]) = image::Pixel::to_luma(pixel);
        pixel.0 = [grey; 3];
    }
}

fn preview(page: image::RgbImage) -> DecodedImage {
    let (width, height) = page.dimensions();
    let page = if width.max(height) > PREVIEW_SIDE {
        image::DynamicImage::ImageRgb8(page).thumbnail(PREVIEW_SIDE, PREVIEW_SIDE)
    } else {
        page.into()
    };
    let page = page.into_rgba8();
    DecodedImage {
        width: page.width() as usize,
        height: page.height() as usize,
        bytes: page.into_raw(),
    }
}

/// Where a page goes on a sheet, in the sheet's units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The part of the page that shows, from 0 to 1: left, top, right, bottom.
    pub part: [f32; 4],
    /// Left, top, width, height.
    pub on: [f32; 4],
}

/// Lays a page out in the middle of a sheet. `actual` is the page's own size
/// in the sheet's units, where it has one.
pub fn place(
    page: (f32, f32),
    sheet: (f32, f32),
    scale: Scale,
    actual: Option<(f32, f32)>,
) -> Placement {
    let (across, down) = (sheet.0 / page.0.max(1.0), sheet.1 / page.1.max(1.0));
    let by = |factor: f32| (page.0.max(1.0) * factor, page.1.max(1.0) * factor);
    let (width, height) = match (scale, actual) {
        (Scale::Actual, Some(actual)) => actual,
        (Scale::Fill, _) => by(across.max(down)),
        _ => by(across.min(down)),
    };
    let axis = |size: f32, room: f32| {
        let size = size.max(f32::MIN_POSITIVE);
        let shown = size.min(room);
        let cut = (1.0 - shown / size) / 2.0;
        (cut, (room - shown) / 2.0, shown)
    };
    let (left, x, w) = axis(width, sheet.0);
    let (top, y, h) = axis(height, sheet.1);
    Placement {
        part: [left, top, 1.0 - left, 1.0 - top],
        on: [x, y, w, h],
    }
}

/// Whether the sheet lies on its side for a page of this size.
pub fn lies_wide(page: (u32, u32), orientation: Orientation) -> bool {
    match orientation {
        Orientation::Auto => page.0 > page.1,
        Orientation::Portrait => false,
        Orientation::Landscape => true,
    }
}

/// The pages of one job, in order. `None` is an empty side: the next copy of
/// an odd number of pages starts on a sheet of its own.
#[cfg(any(windows, test))]
fn sequence(count: u32, options: &Options) -> Vec<Option<u32>> {
    let once: Vec<_> = match options.only {
        Some(page) => (page < count).then_some(Some(page)).into_iter().collect(),
        None => (0..count).map(Some).collect(),
    };
    let odd = options.sides != Sides::One && once.len() % 2 == 1;
    let copies = options.copies.clamp(1, MAX_COPIES);
    let mut pages = Vec::new();
    for copy in 0..copies {
        if copy > 0 && odd {
            pages.push(None);
        }
        pages.extend(&once);
    }
    pages
}

#[cfg(windows)]
mod system {
    use std::path::Path;

    use image::RgbImage;
    use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Foundation::{
        ERROR_CANCELLED, ERROR_PRINT_CANCELLED, GetLastError, WIN32_ERROR,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DEVMODEW, DIB_RGB_COLORS, DM_COLOR,
        DM_DUPLEX, DM_IN_BUFFER, DM_ORIENTATION, DM_OUT_BUFFER, DM_PAPERSIZE, DMCOLOR_COLOR,
        DMCOLOR_MONOCHROME, DMDUP_HORIZONTAL, DMDUP_SIMPLEX, DMDUP_VERTICAL, DMORIENT_LANDSCAPE,
        DMORIENT_PORTRAIT, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES, LOGPIXELSX, LOGPIXELSY,
        SRCCOPY, SetBrushOrgEx, SetStretchBltMode, StretchDIBits, VERTRES,
    };
    use windows::Win32::Graphics::Printing::{
        ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetDefaultPrinterW, OpenPrinterW,
        PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_4W,
    };
    use windows::Win32::Storage::Xps::{
        AbortDoc, DC_COLORDEVICE, DC_DUPLEX, DC_PAPERNAMES, DC_PAPERS, DC_PAPERSIZE, DOCINFOW,
        DeviceCapabilitiesW, EndDoc, EndPage, PRINTER_DEVICE_CAPABILITIES, StartDocW, StartPage,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    use super::{Abilities, Kind, Options, Orientation, Page, Paper, Printer, Sides};

    /// What the print calls answer while the Print Spooler service is stopped
    /// (`RPC_S_SERVER_UNAVAILABLE`).
    const RPC_SERVER_UNAVAILABLE: WIN32_ERROR = WIN32_ERROR(1722);
    /// Sharp enough for small print, and no more: an A4 page is 26 MB.
    const PDF_DPI: u32 = 300;
    /// A page drawn for a poster printer stays within this on a side.
    const MAX_SIDE: u32 = 8000;

    /// Runs `work` on a thread of its own with COM set up for WinRT, whose
    /// results are waited for, which a single-threaded apartment must not do.
    fn with_winrt<T: Send>(work: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    // SAFETY: balanced below when it succeeded.
                    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    let result = work();
                    if com.is_ok() {
                        // SAFETY: matches the call above, on the same thread;
                        // `work` has dropped everything it made.
                        unsafe { CoUninitialize() };
                    }
                    result
                })
                .join()
                .map_err(|_| "reading the file failed".to_owned())?
        })
    }

    fn said(error: windows::core::Error) -> String {
        error.message()
    }

    fn open_pdf(path: &Path) -> Result<PdfDocument, String> {
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let load = || {
            let stream = InMemoryRandomAccessStream::new()?;
            let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
            writer.WriteBytes(&bytes)?;
            writer.StoreAsync()?.join()?;
            PdfDocument::LoadFromStreamAsync(&stream)?.join()
        };
        load().map_err(said)
    }

    /// Draws a page `width` pixels wide.
    fn draw(page: &PdfPage, width: u32) -> Result<RgbImage, String> {
        let render = || {
            let options = PdfPageRenderOptions::new()?;
            options.SetDestinationWidth(width)?;
            // A high-contrast desktop must not print white on black.
            options.SetIsIgnoringHighContrast(true)?;
            let stream = InMemoryRandomAccessStream::new()?;
            page.RenderWithOptionsToStreamAsync(&stream, &options)?
                .join()?;
            let size = u32::try_from(stream.Size()?).unwrap_or(0);
            let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
            reader.LoadAsync(size)?.join()?;
            let mut bytes = vec![0; size as usize];
            reader.ReadBytes(&mut bytes)?;
            windows::core::Result::Ok(bytes)
        };
        let picture =
            image::load_from_memory(&render().map_err(said)?).map_err(|error| error.to_string())?;
        Ok(super::on_paper(&picture))
    }

    /// A page's size in tenths of a millimetre. Windows counts 96 to an inch.
    fn page_size(page: &PdfPage) -> Result<(u32, u32), String> {
        let size = page.Size().map_err(said)?;
        let tenths = |points: f32| ((points * 254.0 / 96.0).round() as u32).max(1);
        Ok((tenths(size.Width), tenths(size.Height)))
    }

    /// How many pages a PDF has, and page `index` of it to look at.
    pub(super) fn pdf_page(path: &Path, index: u32) -> Result<(Option<u32>, Option<Page>), String> {
        with_winrt(|| {
            let document = open_pdf(path)?;
            let count = document.PageCount().map_err(said)?;
            let page = document.GetPage(index).map_err(said)?;
            let size = page_size(&page)?;
            // The longer side is what the window limits.
            let width = super::PREVIEW_SIDE as f32 * (size.0 as f32 / size.1 as f32).min(1.0);
            let picture = super::preview(draw(&page, (width as u32).max(1))?);
            let page = Page {
                picture,
                size: Some(size),
            };
            Ok((Some(count), Some(page)))
        })
    }

    /// A printer's settings as its driver keeps them, its own part included.
    /// In `u64`s, so the structure at the start is aligned.
    struct Settings(Vec<u64>);

    impl Settings {
        /// The printer's defaults, with `change` made to them.
        fn open(printer: &HSTRING, change: impl FnOnce(&mut DEVMODEW)) -> Option<Self> {
            let mut handle = PRINTER_HANDLE::default();
            // SAFETY: the name outlives the call, which fills `handle`.
            unsafe { OpenPrinterW(printer, &raw mut handle, None) }.ok()?;
            let settings = Self::read(handle, printer, change);
            // SAFETY: opened above and closed only here.
            let _ = unsafe { ClosePrinter(handle) };
            settings
        }

        fn read(
            handle: PRINTER_HANDLE,
            printer: &HSTRING,
            change: impl FnOnce(&mut DEVMODEW),
        ) -> Option<Self> {
            // SAFETY: with no flags it only returns the size it needs.
            let size = unsafe { DocumentPropertiesW(None, handle, printer, None, None, 0) };
            let size = usize::try_from(size).ok()?.max(size_of::<DEVMODEW>());
            let mut buffer = vec![0_u64; size.div_ceil(8)];
            let settings = buffer.as_mut_ptr().cast::<DEVMODEW>();
            // SAFETY: the buffer is as large as the driver asked for.
            let read = unsafe {
                DocumentPropertiesW(None, handle, printer, Some(settings), None, DM_OUT_BUFFER.0)
            };
            if read < 0 {
                return None;
            }
            // SAFETY: filled by the driver, and nothing else refers to it.
            change(unsafe { &mut *settings });
            // The driver checks the changes and fits its own part to them.
            // SAFETY: the driver allows the same buffer in and out.
            let merged = unsafe {
                DocumentPropertiesW(
                    None,
                    handle,
                    printer,
                    Some(settings),
                    Some(settings),
                    (DM_IN_BUFFER | DM_OUT_BUFFER).0,
                )
            };
            (merged >= 0).then_some(Self(buffer))
        }

        fn get(&self) -> &DEVMODEW {
            // SAFETY: `read` made the buffer hold one, filled by the driver.
            unsafe { &*self.0.as_ptr().cast::<DEVMODEW>() }
        }
    }

    pub(super) fn abilities(printer: &str) -> Abilities {
        let name = HSTRING::from(printer);
        // SAFETY: asks for a number; the name outlives the call.
        let number = |what| unsafe { DeviceCapabilitiesW(&name, PCWSTR::null(), what, None, None) };
        let count = usize::try_from(number(DC_PAPERS)).unwrap_or(0);
        // Each list has `count` entries, of a size fixed by the kind of list.
        fn list<T: Copy + Default>(
            name: &HSTRING,
            what: PRINTER_DEVICE_CAPABILITIES,
            count: usize,
            each: usize,
        ) -> Vec<T> {
            let mut entries = vec![T::default(); count * each];
            // SAFETY: room for as many entries as the driver has just counted.
            let filled = unsafe {
                DeviceCapabilitiesW(
                    name,
                    PCWSTR::null(),
                    what,
                    Some(PWSTR(entries.as_mut_ptr().cast())),
                    None,
                )
            };
            entries.truncate(usize::try_from(filled).unwrap_or(0) * each);
            entries
        }
        let (ids, sizes, names) = if count == 0 {
            Default::default()
        } else {
            (
                list::<u16>(&name, DC_PAPERS, count, 1),
                list::<POINT>(&name, DC_PAPERSIZE, count, 1),
                list::<u16>(&name, DC_PAPERNAMES, count, 64),
            )
        };
        let usual = Settings::open(&name, |_| {}).map(|settings| {
            // SAFETY: printers use this half of the union.
            unsafe { settings.get().Anonymous1.Anonymous1.dmPaperSize as u16 }
        });
        let papers = ids
            .iter()
            .zip(&sizes)
            .zip(names.as_chunks::<64>().0)
            .filter_map(|((id, size), name)| {
                let end = name.iter().position(|unit| *unit == 0).unwrap_or(64);
                let size = (u32::try_from(size.x).ok()?, u32::try_from(size.y).ok()?);
                (size.0 > 0 && size.1 > 0).then(|| Paper {
                    id: id.to_string(),
                    name: String::from_utf16_lossy(&name[..end]),
                    size,
                    default: usual == Some(*id),
                })
            })
            .collect();
        Abilities {
            colour: number(DC_COLORDEVICE) == 1,
            two_sided: number(DC_DUPLEX) == 1,
            papers,
        }
    }

    /// Writes the choices into a printer's settings.
    fn choose(settings: &mut DEVMODEW, options: &Options, wide: bool) {
        settings.dmFields |= DM_ORIENTATION | DM_COLOR | DM_DUPLEX;
        // SAFETY: printers use this half of the union.
        let page = unsafe { &mut settings.Anonymous1.Anonymous1 };
        page.dmOrientation = if wide {
            DMORIENT_LANDSCAPE
        } else {
            DMORIENT_PORTRAIT
        } as i16;
        if let Some(paper) = options.paper.as_ref().and_then(|id| id.parse::<u16>().ok()) {
            page.dmPaperSize = paper as i16;
            settings.dmFields |= DM_PAPERSIZE;
        }
        settings.dmColor = if options.colour {
            DMCOLOR_COLOR
        } else {
            DMCOLOR_MONOCHROME
        };
        settings.dmDuplex = match options.sides {
            Sides::One => DMDUP_SIMPLEX,
            Sides::LongEdge => DMDUP_VERTICAL,
            Sides::ShortEdge => DMDUP_HORIZONTAL,
        };
    }

    pub(super) fn printers() -> Option<Vec<Printer>> {
        let default = default_printer();
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut needed, mut count) = (0, 0);
        // SAFETY: with no buffer it only reports the size it needs.
        let asked = unsafe {
            EnumPrintersW(
                flags,
                PCWSTR::null(),
                4,
                None,
                &raw mut needed,
                &raw mut count,
            )
        };
        if asked.is_err_and(|error| error.code() == RPC_SERVER_UNAVAILABLE.to_hresult()) {
            return None;
        }
        if needed == 0 {
            return Some(Vec::new());
        }
        // In `u64`s, so the structures at its start are aligned.
        let mut buffer = vec![0_u64; (needed as usize).div_ceil(8)];
        // SAFETY: the bytes of `buffer`, which outlives the slice.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8)
        };
        // SAFETY: the buffer is as large as the call says it is.
        let listed = unsafe {
            EnumPrintersW(
                flags,
                PCWSTR::null(),
                4,
                Some(bytes),
                &raw mut needed,
                &raw mut count,
            )
        };
        if let Err(error) = listed {
            log::warn!("could not list the printers: {:?}", error.code());
            return Some(Vec::new());
        }
        // SAFETY: on success the buffer starts with `count` such structures,
        // whose names point further into it.
        let listed = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize)
        };
        let mut printers: Vec<_> = listed
            .iter()
            .filter(|printer| !printer.pPrinterName.is_null())
            // SAFETY: a nul-terminated string inside `buffer`.
            .filter_map(|printer| unsafe { printer.pPrinterName.to_string() }.ok())
            .map(|name| Printer {
                default: default.as_deref() == Some(name.as_str()),
                name,
            })
            .collect();
        printers.sort_by_key(|printer| (!printer.default, printer.name.to_lowercase()));
        Some(printers)
    }

    fn default_printer() -> Option<String> {
        let mut length = 0;
        // SAFETY: with no buffer it only reports the length it needs.
        let _ = unsafe { GetDefaultPrinterW(None, &raw mut length) };
        let mut name = vec![0_u16; length as usize];
        // SAFETY: `name` holds `length` characters.
        let found = length > 0
            && unsafe { GetDefaultPrinterW(Some(PWSTR(name.as_mut_ptr())), &raw mut length) }
                .as_bool();
        name.truncate((length as usize).saturating_sub(1));
        found.then(|| String::from_utf16_lossy(&name))
    }

    /// A printer's drawing surface, let go however printing ends.
    struct Surface(HDC);

    impl Drop for Surface {
        fn drop(&mut self) {
            // SAFETY: made by `CreateDCW` and deleted only here.
            let _ = unsafe { DeleteDC(self.0) };
        }
    }

    /// `output` sends a file printer's result there instead of asking.
    pub(super) fn print(
        path: &Path,
        kind: Kind,
        printer: &str,
        options: &Options,
        output: Option<&Path>,
    ) -> Result<bool, String> {
        with_winrt(|| {
            // Read before the job starts: an unreadable file prints nothing.
            let picture = match kind {
                Kind::Picture => Some(super::open_picture(path)?),
                Kind::Pdf => None,
            };
            let document = match kind {
                Kind::Picture => None,
                Kind::Pdf => Some(open_pdf(path)?),
            };
            let count = match &document {
                Some(document) => document.PageCount().map_err(said)?,
                None => 1,
            };
            let pages = super::sequence(count, options);
            let first = match (&picture, &document, pages.first()) {
                (Some(picture), _, Some(_)) => picture.dimensions(),
                (_, Some(document), Some(Some(index))) => {
                    page_size(&document.GetPage(*index).map_err(said)?)?
                }
                _ => return Err("there is no page to print".into()),
            };
            let wide = super::lies_wide(first, options.orientation);

            let printer = HSTRING::from(printer);
            let settings = Settings::open(&printer, |settings| choose(settings, options, wide))
                .ok_or("the printer is not available")?;
            // SAFETY: the name and the settings outlive the call.
            let surface = Surface(unsafe {
                CreateDCW(
                    PCWSTR::null(),
                    &printer,
                    PCWSTR::null(),
                    Some(settings.get()),
                )
            });
            if surface.0.is_invalid() {
                return Err("the printer is not available".into());
            }
            // SAFETY: a valid surface, here and in every call below.
            let measure = |what| unsafe { GetDeviceCaps(Some(surface.0), what) }.max(1) as u32;
            let sheet = Sheet {
                surface: &surface,
                size: (measure(HORZRES), measure(VERTRES)),
                dpi: (measure(LOGPIXELSX), measure(LOGPIXELSY)),
                options,
            };

            // The queue may be shared, so the job does not carry the name.
            let title = HSTRING::from("ZapFast");
            let output = output.map(HSTRING::from);
            let job = DOCINFOW {
                cbSize: size_of::<DOCINFOW>() as i32,
                lpszDocName: PCWSTR(title.as_ptr()),
                lpszOutput: output
                    .as_ref()
                    .map_or(PCWSTR::null(), |output| PCWSTR(output.as_ptr())),
                ..Default::default()
            };
            // SAFETY: `job` and its strings outlive the call.
            if unsafe { StartDocW(surface.0, &raw const job) } <= 0 {
                // SAFETY: reads this thread's last error.
                let error = unsafe { GetLastError() };
                return if error == ERROR_CANCELLED || error == ERROR_PRINT_CANCELLED {
                    Ok(false)
                } else {
                    Err(said(error.into()))
                };
            }
            let print_pages = || {
                for page in pages {
                    match (page, &picture, &document) {
                        (None, ..) => sheet.leave_empty()?,
                        (Some(_), Some(picture), _) => sheet.put(picture, None)?,
                        (Some(index), None, Some(document)) => {
                            let page = document.GetPage(index).map_err(said)?;
                            let size = page_size(&page)?;
                            sheet.put(&draw(&page, sheet.sharp_width(size))?, Some(size))?;
                        }
                        (Some(_), None, None) => {}
                    }
                }
                Ok(())
            };
            match print_pages() {
                Ok(()) => {
                    // SAFETY: ends the job started above.
                    if unsafe { EndDoc(surface.0) } <= 0 {
                        return Err("the printer did not take the job".into());
                    }
                    Ok(true)
                }
                Err(error) => {
                    // SAFETY: drops the job started above, so no half of it prints.
                    unsafe { AbortDoc(surface.0) };
                    Err(error)
                }
            }
        })
    }

    /// The sheet pages go on, in the printer's dots.
    struct Sheet<'a> {
        surface: &'a Surface,
        size: (u32, u32),
        dpi: (u32, u32),
        options: &'a Options,
    }

    impl Sheet<'_> {
        /// Whether a page is turned to lie as the sheet does. Only when nobody
        /// chose how the sheet lies.
        fn turns(&self, page: (u32, u32)) -> bool {
            self.options.orientation == Orientation::Auto
                && page.0 != page.1
                && (page.0 > page.1) != (self.size.0 > self.size.1)
        }

        /// Where a page goes that already lies the right way.
        fn place(&self, page: (u32, u32), size: Option<(u32, u32)>) -> super::Placement {
            let dots = |tenths: u32, dpi: u32| tenths as f32 * dpi as f32 / 254.0;
            super::place(
                (page.0 as f32, page.1 as f32),
                (self.size.0 as f32, self.size.1 as f32),
                self.options.scale,
                size.map(|size| (dots(size.0, self.dpi.0), dots(size.1, self.dpi.1))),
            )
        }

        /// How many pixels wide to draw a PDF page of this size.
        fn sharp_width(&self, size: (u32, u32)) -> u32 {
            let turns = self.turns(size);
            let lying = if turns { (size.1, size.0) } else { size };
            let placed = self.place(lying, Some(lying));
            // The whole page, with what is cut off, along the page's width.
            let (side, dpi) = if turns {
                (placed.on[3] / (placed.part[3] - placed.part[1]), self.dpi.1)
            } else {
                (placed.on[2] / (placed.part[2] - placed.part[0]), self.dpi.0)
            };
            let width = side * PDF_DPI.min(dpi) as f32 / dpi as f32;
            // The longer side is what is limited.
            let limit = MAX_SIDE as f32 * (size.0 as f32 / size.1 as f32).min(1.0);
            width.min(limit).max(1.0) as u32
        }

        fn leave_empty(&self) -> Result<(), String> {
            // SAFETY: a job is open on the surface.
            unsafe { StartPage(self.surface.0) > 0 && EndPage(self.surface.0) > 0 }
                .then_some(())
                .ok_or_else(|| "the printer did not take a page".into())
        }

        fn put(&self, page: &RgbImage, size: Option<(u32, u32)>) -> Result<(), String> {
            let (turned, size) = if self.turns(page.dimensions()) {
                (
                    Some(image::imageops::rotate90(page)),
                    size.map(|(width, height)| (height, width)),
                )
            } else {
                (None, size)
            };
            let page = turned.as_ref().unwrap_or(page);
            let placed = self.place(page.dimensions(), size);
            let (width, height) = page.dimensions();
            let at = |part: f32, side: u32| ((part * side as f32).round() as u32).min(side);
            let (left, top) = (at(placed.part[0], width), at(placed.part[1], height));
            let across = at(placed.part[2], width).saturating_sub(left).max(1);
            let down = at(placed.part[3], height).saturating_sub(top).max(1);
            let mut shown = image::imageops::crop_imm(page, left, top, across, down).to_image();
            if !self.options.colour {
                // Not left to the driver: some print grey in colour ink.
                super::to_grey(&mut shown);
            }
            let (bits, info) = bitmap(&shown);
            let [x, y, on_width, on_height] = placed.on.map(|side| side.round() as i32);
            // SAFETY: a job is open on the surface, and `bits` holds the rows
            // `info` describes.
            let drawn = unsafe {
                if StartPage(self.surface.0) <= 0 {
                    return Err("the printer did not start a page".into());
                }
                SetStretchBltMode(self.surface.0, HALFTONE);
                // HALFTONE asks for the brush origin to be set after it.
                let _ = SetBrushOrgEx(self.surface.0, 0, 0, None);
                let drawn = StretchDIBits(
                    self.surface.0,
                    x,
                    y,
                    on_width.max(1),
                    on_height.max(1),
                    0,
                    0,
                    shown.width() as i32,
                    shown.height() as i32,
                    Some(bits.as_ptr().cast()),
                    &raw const info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                // GDI returns 0 or GDI_ERROR (-1) for a page it could not draw.
                drawn > 0 && EndPage(self.surface.0) > 0
            };
            drawn
                .then_some(())
                .ok_or_else(|| "the printer did not take a page".into())
        }
    }

    /// The page as Windows takes it: blue first, each row on four bytes.
    fn bitmap(page: &RgbImage) -> (Vec<u8>, BITMAPINFO) {
        let (width, height) = page.dimensions();
        let row = (width as usize * 3).next_multiple_of(4);
        let mut bits = vec![0; row * height as usize];
        for (from, to) in page
            .as_raw()
            .chunks_exact(width as usize * 3)
            .zip(bits.chunks_exact_mut(row))
        {
            for (from, to) in from
                .as_chunks::<3>()
                .0
                .iter()
                .zip(to.as_chunks_mut::<3>().0)
            {
                to.copy_from_slice(&[from[2], from[1], from[0]]);
            }
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: the first row is the top one.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 24,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        (bits, info)
    }
}

/// CUPS, on Linux and macOS.
#[cfg(not(windows))]
mod system {
    use std::path::Path;
    use std::process::{Command, Stdio};

    use super::{Abilities, Kind, Options, Page, Printer};

    fn ask(program: &str, arguments: &[&str]) -> String {
        Command::new(program)
            .args(arguments)
            // The words around the default printer's name are translated.
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default()
    }

    pub(super) fn printers() -> Option<Vec<Printer>> {
        Some(super::cups_printers(
            &ask("lpstat", &["-e"]),
            &ask("lpstat", &["-d"]),
        ))
    }

    /// CUPS prints a PDF without telling anything about it first.
    pub(super) fn pdf_page(
        _path: &Path,
        _index: u32,
    ) -> Result<(Option<u32>, Option<Page>), String> {
        Ok((None, None))
    }

    pub(super) fn abilities(printer: &str) -> Abilities {
        super::cups_abilities(&ask("lpoptions", &["-p", printer, "-l"]))
    }

    pub(super) fn print(
        path: &Path,
        _kind: Kind,
        printer: &str,
        options: &Options,
        _output: Option<&Path>,
    ) -> Result<bool, String> {
        let output = Command::new("lp")
            .args(["-d", printer])
            // The queue may be shared, so the job does not carry the name.
            .args(["-t", "ZapFast"])
            .args(super::cups_options(options))
            .arg("--")
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(true)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

/// Reads `lpstat -e` (a name a line) and `lpstat -d` ("system default
/// destination: name").
#[cfg(any(not(windows), test))]
fn cups_printers(names: &str, default: &str) -> Vec<Printer> {
    let default = default.rsplit_once(": ").map(|(_, name)| name.trim());
    let mut printers: Vec<_> = names
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| Printer {
            name: name.to_owned(),
            default: default == Some(name),
        })
        .collect();
    printers.sort_by_key(|printer| (!printer.default, printer.name.to_lowercase()));
    printers
}

/// What `lp` is told for the choices made.
#[cfg(any(not(windows), test))]
fn cups_options(options: &Options) -> Vec<String> {
    let mut told = vec![
        "-n".to_owned(),
        options.copies.clamp(1, MAX_COPIES).to_string(),
    ];
    if let Some(page) = options.only {
        told.extend(["-P".to_owned(), (page + 1).to_string()]);
    }
    let mut option = |text: String| told.extend(["-o".to_owned(), text]);
    let colour = if options.colour {
        "color"
    } else {
        "monochrome"
    };
    option(format!("print-color-mode={colour}"));
    let sides = match options.sides {
        Sides::One => "one-sided",
        Sides::LongEdge => "two-sided-long-edge",
        Sides::ShortEdge => "two-sided-short-edge",
    };
    option(format!("sides={sides}"));
    match options.orientation {
        Orientation::Auto => {}
        Orientation::Portrait => option("orientation-requested=3".to_owned()),
        Orientation::Landscape => option("orientation-requested=4".to_owned()),
    }
    match options.scale {
        Scale::Fit => {
            option("print-scaling=fit".to_owned());
            // The older name for it.
            option("fit-to-page".to_owned());
        }
        Scale::Fill => option("print-scaling=fill".to_owned()),
        Scale::Actual => option("print-scaling=none".to_owned()),
    }
    if let Some(paper) = &options.paper {
        option(format!("media={paper}"));
    }
    told
}

/// Reads `lpoptions -l`: a line for each choice, "PageSize/Media Size: Letter
/// *A4", with a star at the default.
#[cfg(any(not(windows), test))]
fn cups_abilities(listed: &str) -> Abilities {
    let choices = |wanted: &str| {
        listed
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.split('/').next() == Some(wanted))
            .map(|(_, choices)| choices.split_whitespace().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let papers = choices("PageSize")
        .into_iter()
        .filter_map(|choice| {
            let id = choice.trim_start_matches('*');
            Some(Paper {
                id: id.to_owned(),
                name: id.to_owned(),
                size: paper_size(id)?,
                default: choice.starts_with('*'),
            })
        })
        .collect();
    let grey = |choice: &&str| {
        let choice = choice.trim_start_matches('*').to_ascii_lowercase();
        ["gray", "grey", "mono", "black"]
            .iter()
            .any(|word| choice.contains(word))
    };
    let colours = choices("ColorModel");
    Abilities {
        // A printer that says nothing about colour is asked for it anyway.
        colour: colours.is_empty() || !colours.iter().all(grey),
        two_sided: choices("Duplex").len() > 1,
        papers,
    }
}

/// The size of a paper CUPS names, in tenths of a millimetre. One whose size
/// is not known here is not offered.
#[cfg(any(not(windows), test))]
fn paper_size(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "A3" => (2970, 4200),
        "A4" => (2100, 2970),
        "A5" => (1480, 2100),
        "A6" => (1050, 1480),
        "B5" => (1760, 2500),
        "Letter" => (2159, 2794),
        "Legal" => (2159, 3556),
        "Executive" => (1842, 2667),
        "Tabloid" => (2794, 4318),
        "4x6" => (1016, 1524),
        "5x7" => (1270, 1778),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_fitted_fills_the_sheet_or_keeps_its_size() {
        let sheet = (200.0, 300.0);
        let fit = place((100.0, 100.0), sheet, Scale::Fit, None);
        assert_eq!(fit.on, [0.0, 50.0, 200.0, 200.0]);
        assert_eq!(fit.part, [0.0, 0.0, 1.0, 1.0]);
        // Covered to the edges: a third of the width is cut, equally.
        let fill = place((100.0, 100.0), sheet, Scale::Fill, None);
        assert_eq!(fill.on, [0.0, 0.0, 200.0, 300.0]);
        assert!((fill.part[0] - 1.0 / 6.0).abs() < 1e-5 && fill.part[1] == 0.0);
        let actual = place((900.0, 900.0), sheet, Scale::Actual, Some((50.0, 600.0)));
        assert_eq!(actual.on, [75.0, 0.0, 50.0, 300.0]);
        assert_eq!(actual.part, [0.0, 0.25, 1.0, 0.75]);
        // A photo has no size of its own, and nothing divides by zero.
        let photo = place((100.0, 100.0), sheet, Scale::Actual, None);
        assert_eq!(photo, fit);
        assert!(place((0.0, 0.0), sheet, Scale::Fill, None).on[2].is_finite());

        assert!(lies_wide((4, 3), Orientation::Auto));
        assert!(!lies_wide((4, 3), Orientation::Portrait));
        assert!(lies_wide((3, 4), Orientation::Landscape));
    }

    #[test]
    fn a_second_copy_starts_on_a_sheet_of_its_own() {
        let options = |copies, sides, only| Options {
            copies,
            sides,
            only,
            ..Default::default()
        };
        let both = Sides::LongEdge;
        let (a, b, c) = (Some(0), Some(1), Some(2));
        assert_eq!(sequence(3, &options(1, both, None)), [a, b, c]);
        assert_eq!(
            sequence(3, &options(2, both, None)),
            [a, b, c, None, a, b, c]
        );
        assert_eq!(sequence(2, &options(2, both, None)), [a, b, a, b]);
        assert_eq!(sequence(1, &options(2, Sides::One, None)), [a, a]);
        assert_eq!(sequence(3, &options(1, Sides::One, Some(1))), [b]);
        assert!(sequence(3, &options(1, both, Some(9))).is_empty());
    }

    #[test]
    fn choices_a_printer_cannot_carry_out_are_dropped() {
        let abilities = cups_abilities(
            "PageSize/Media Size: Letter *A4 Custom.WIDTHxHEIGHT\nColorModel/Output: *Gray\nDuplex/Two-sided: *None\n",
        );
        assert!(!abilities.colour && !abilities.two_sided);
        let papers: Vec<_> = abilities.papers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(papers, ["Letter", "A4"]);
        let mut options = Options {
            sides: Sides::ShortEdge,
            paper: Some("A3".into()),
            ..Default::default()
        };
        options.suit(&abilities);
        assert_eq!((options.colour, options.sides), (false, Sides::One));
        assert_eq!(options.paper.as_deref(), Some("A4"));

        let better = cups_abilities(
            "ColorModel/Output: Gray *RGB\nDuplex/Two-sided: *None DuplexNoTumble DuplexTumble\n",
        );
        assert!(better.colour && better.two_sided);
        assert!(cups_abilities("").colour);
    }

    #[test]
    fn cups_is_told_every_choice() {
        let options = Options {
            copies: 2,
            colour: false,
            sides: Sides::ShortEdge,
            orientation: Orientation::Landscape,
            scale: Scale::Actual,
            paper: Some("A5".into()),
            only: Some(2),
        };
        assert_eq!(
            cups_options(&options).join(" "),
            "-n 2 -P 3 -o print-color-mode=monochrome -o sides=two-sided-short-edge -o orientation-requested=4 -o print-scaling=none -o media=A5"
        );
    }

    #[test]
    fn black_and_white_leaves_no_colour() {
        let mut page = image::RgbImage::from_pixel(1, 1, image::Rgb([200, 30, 90]));
        to_grey(&mut page);
        let [r, g, b] = page.get_pixel(0, 0).0;
        assert!(r == g && g == b && r > 0);
    }

    #[test]
    fn see_through_parts_print_white() {
        let picture = image::RgbaImage::from_fn(2, 1, |x, _| {
            image::Rgba(if x == 0 {
                [0, 0, 0, 0]
            } else {
                [10, 20, 30, 255]
            })
        });
        let paper = on_paper(&picture.into());
        assert_eq!(paper.get_pixel(0, 0).0, [255; 3]);
        assert_eq!(paper.get_pixel(1, 0).0, [10, 20, 30]);
    }

    #[test]
    fn the_default_cups_printer_comes_first() {
        let printers = cups_printers("Attic\nOffice\n", "system default destination: Office\n");
        let printers: Vec<_> = printers
            .iter()
            .map(|p| (p.name.as_str(), p.default))
            .collect();
        assert_eq!(printers, [("Office", true), ("Attic", false)]);
        assert!(cups_printers("", "no system default destination\n").is_empty());
    }

    #[test]
    fn a_large_picture_is_previewed_small_and_others_go_elsewhere() {
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("photo.png");
        image::RgbImage::new(1800, 900).save(&photo).unwrap();
        let Plan::Pages { count, first, .. } = prepare(&photo) else {
            panic!("a photo is printed here");
        };
        let first = first.unwrap();
        let shown = (first.picture.width, first.picture.height);
        assert_eq!((count, shown, first.size), (Some(1), (900, 450), None));
        assert_eq!(prepare(&folder.path().join("letter.docx")), Plan::Elsewhere);
        let broken = folder.path().join("broken.jpg");
        std::fs::write(&broken, b"not a picture").unwrap();
        assert_eq!(prepare(&broken), Plan::Elsewhere);
    }

    /// A PDF of two pages, the first red above blue.
    #[cfg(windows)]
    fn sample_pdf() -> Vec<u8> {
        let drawing = "1 0 0 rg 0 100 100 100 re f 0 0 1 rg 0 0 100 100 re f";
        let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]/Contents 5 0 R>>";
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2>>".to_owned(),
            page.to_owned(),
            page.to_owned(),
            format!("<</Length {}>>stream\n{drawing}\nendstream", drawing.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for (index, object) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", pdf.len());
            pdf += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
        }
        let start = pdf.len();
        pdf += &table;
        pdf += &format!(
            "trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        );
        pdf.into_bytes()
    }

    /// Needs no printer, unlike the test after it.
    #[cfg(windows)]
    #[test]
    fn a_pdf_shows_its_first_page_and_a_broken_one_goes_elsewhere() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("sample.pdf");
        std::fs::write(&path, sample_pdf()).unwrap();
        // The other page is there too, and a third is not.
        assert_eq!(super::page(&path, 1), super::page(&path, 0));
        assert_eq!(super::page(&path, 2), None);
        let (count, page) = system::pdf_page(&path, 0).unwrap();
        let page = page.unwrap();
        // 100 by 200 points, at 72 to an inch.
        assert_eq!((count, page.size), (Some(2), Some((353, 706))));
        let picture = page.picture;
        assert_eq!((picture.width, picture.height), (450, 900));
        let pixel = |y: usize| &picture.bytes[(y * 450 + 225) * 4..][..4];
        let (top, bottom) = (pixel(200), pixel(700));
        assert!(top[0] > 240 && top[2] < 15, "{top:?}");
        assert!(bottom[2] > 240 && bottom[0] < 15, "{bottom:?}");
        std::fs::write(&path, b"%PDF-1.4 not really").unwrap();
        assert_eq!(prepare(&path), Plan::Elsewhere);
    }

    /// The whole way through Windows, onto a file instead of paper: a photo is
    /// printed as a PDF, whose page is then read and printed again.
    #[cfg(windows)]
    #[test]
    fn a_photo_and_a_pdf_print_through_windows() {
        const TO_FILE: &str = "Microsoft Print to PDF";
        let printers = system::printers().unwrap_or_default();
        if !printers.iter().any(|printer| printer.name == TO_FILE) {
            eprintln!("skipped: {TO_FILE} is not available");
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("photo.png");
        image::RgbImage::from_fn(600, 400, |x, _| {
            image::Rgb(if x < 300 {
                [220, 20, 20]
            } else {
                [20, 20, 220]
            })
        })
        .save(&photo)
        .unwrap();
        let wait = |file: &Path, pages: u32| {
            // The spooler finishes the file a moment after taking the job.
            for _ in 0..100 {
                if let Ok((count, Some(page))) = system::pdf_page(file, 0) {
                    assert_eq!(count, Some(pages));
                    let page = page.picture;
                    let size = (page.width as u32, page.height as u32);
                    let page = image::RgbaImage::from_raw(size.0, size.1, page.bytes).unwrap();
                    return image::DynamicImage::from(page).into_rgb8();
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("nothing was printed");
        };
        let twice_over = Options {
            copies: 2,
            ..Default::default()
        };
        let once = folder.path().join("once.pdf");
        assert_eq!(
            system::print(&photo, Kind::Picture, TO_FILE, &twice_over, Some(&once)),
            Ok(true)
        );
        let page = wait(&once, 2);
        let twice = folder.path().join("twice.pdf");
        assert_eq!(
            system::print(&once, Kind::Pdf, TO_FILE, &Options::default(), Some(&twice)),
            Ok(true)
        );
        // Grey, on a sheet on its side, and only one page of the two.
        let grey = folder.path().join("grey.pdf");
        let options = Options {
            colour: false,
            orientation: Orientation::Landscape,
            scale: Scale::Fill,
            only: Some(1),
            ..Default::default()
        };
        assert_eq!(
            system::print(&photo, Kind::Picture, TO_FILE, &options, Some(&grey)),
            Err("there is no page to print".into())
        );
        assert_eq!(
            system::print(&once, Kind::Pdf, TO_FILE, &options, Some(&grey)),
            Ok(true)
        );
        let sheet = wait(&grey, 1);
        // On paper other than the printer's usual.
        let papers = system::abilities(TO_FILE).papers;
        let usual = papers.iter().find(|paper| paper.default).unwrap();
        let other = papers
            .iter()
            .find(|paper| paper.size.0.abs_diff(usual.size.0) > 200)
            .unwrap();
        let small = folder.path().join("paper.pdf");
        let options_there = Options {
            paper: Some(other.id.clone()),
            orientation: Orientation::Portrait,
            ..Default::default()
        };
        assert_eq!(
            system::print(&photo, Kind::Picture, TO_FILE, &options_there, Some(&small)),
            Ok(true)
        );
        wait(&small, 1);
        let size = system::pdf_page(&small, 0)
            .unwrap()
            .1
            .unwrap()
            .size
            .unwrap();
        assert!(
            size.0.abs_diff(other.size.0) < 30 && size.1.abs_diff(other.size.1) < 30,
            "{size:?} on {other:?}"
        );
        assert!(sheet.width() > sheet.height());
        let [r, g, b] = sheet.get_pixel(sheet.width() / 2, sheet.height() / 4).0;
        assert!(r.abs_diff(g) < 12 && g.abs_diff(b) < 12, "{r} {g} {b}");
        for page in [page, wait(&twice, 2)] {
            // The wide photo is on a wide sheet, or on a tall one it was
            // turned for, where the printer keeps its sheets upright.
            let page = if page.width() > page.height() {
                image::imageops::rotate90(&page)
            } else {
                page
            };
            let (width, height) = page.dimensions();
            assert!(height > width, "{width}x{height}");
            let top = page.get_pixel(width / 2, height / 4).0;
            let bottom = page.get_pixel(width / 2, height * 3 / 4).0;
            assert!(top[0] > 150 && top[2] < 90, "{top:?}");
            assert!(bottom[2] > 150 && bottom[0] < 90, "{bottom:?}");
        }
    }
}
