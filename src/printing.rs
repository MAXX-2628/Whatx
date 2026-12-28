//! Prints a downloaded photo or PDF from inside ZapFast.
//!
//! [`prepare`] reads the file for the print window: its first page, how many
//! there are, and the printers. [`print`] then sends every page to the chosen
//! printer. Windows draws PDF pages itself (`Windows.Data.Pdf`) and takes them
//! through GDI; Linux and macOS hand the file to CUPS, which prints both kinds.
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

/// How a file will be printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// ZapFast prints it.
    Pages {
        /// `None` where only the printing system can count them.
        count: Option<u32>,
        /// The first page, where it can be drawn here.
        first: Option<DecodedImage>,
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
        Some(Kind::Picture) => open_picture(path).map(|picture| (Some(1), Some(picture))),
        Some(Kind::Pdf) => system::first_page(path),
        None => return Plan::Elsewhere,
    };
    match read {
        Ok((count, first)) => Plan::Pages {
            count,
            first: first.map(preview),
            printers: system::printers(),
        },
        Err(error) => {
            // The error is the decoder's; the file is not named.
            log::info!("a file is left to its own application to print: {error}");
            Plan::Elsewhere
        }
    }
}

/// Prints every page of `path` on `printer`. `Ok(false)` means the reader
/// closed a window the printer itself put up, such as "Save as" for a PDF.
pub fn print(path: &Path, printer: &str, copies: u16) -> Result<bool, String> {
    let kind = kind(path).ok_or("this kind of file is not printed here")?;
    system::print(path, kind, printer, copies.clamp(1, MAX_COPIES), None)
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

/// Where a page of `page` size goes on paper with `paper` to print on: as
/// large as fits, in the middle. As `(x, y, width, height)`.
#[cfg(any(windows, test))]
fn placed(page: (u32, u32), paper: (u32, u32)) -> (u32, u32, u32, u32) {
    let (width, height) = (u64::from(page.0.max(1)), u64::from(page.1.max(1)));
    let (across, down) = (u64::from(paper.0), u64::from(paper.1));
    let (w, h) = if width * down > height * across {
        (across, (height * across / width).max(1))
    } else {
        ((width * down / height).max(1), down)
    };
    (
        ((across - w) / 2) as u32,
        ((down - h) / 2) as u32,
        w as u32,
        h as u32,
    )
}

/// A wide page on tall paper is turned to use the whole sheet.
#[cfg(any(windows, test))]
fn turned(page: (u32, u32), paper: (u32, u32)) -> bool {
    page.0 != page.1 && (page.0 > page.1) != (paper.0 > paper.1)
}

#[cfg(windows)]
mod system {
    use std::path::Path;

    use image::RgbImage;
    use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::Foundation::{
        ERROR_CANCELLED, ERROR_PRINT_CANCELLED, GetLastError, WIN32_ERROR,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps,
        HALFTONE, HDC, HORZRES, LOGPIXELSX, SRCCOPY, SetBrushOrgEx, SetStretchBltMode,
        StretchDIBits, VERTRES,
    };
    use windows::Win32::Graphics::Printing::{
        EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
        PRINTER_INFO_4W,
    };
    use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    use super::{Kind, Printer};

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

    pub(super) fn first_page(path: &Path) -> Result<(Option<u32>, Option<RgbImage>), String> {
        with_winrt(|| {
            let document = open_pdf(path)?;
            let count = document.PageCount().map_err(said)?;
            let page = document.GetPage(0).map_err(said)?;
            let size = page.Size().map_err(said)?;
            // The longer side is what the window limits.
            let width = super::PREVIEW_SIDE as f32 * (size.Width / size.Height).min(1.0);
            Ok((Some(count), Some(draw(&page, (width as u32).max(1))?)))
        })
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
        copies: u16,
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
            let printer = HSTRING::from(printer);
            // SAFETY: the name outlives the call.
            let surface =
                Surface(unsafe { CreateDCW(PCWSTR::null(), &printer, PCWSTR::null(), None) });
            if surface.0.is_invalid() {
                return Err("the printer is not available".into());
            }
            // SAFETY: a valid surface, here and in every call below.
            let measure = |what| unsafe { GetDeviceCaps(Some(surface.0), what) }.max(1) as u32;
            let paper = (measure(HORZRES), measure(VERTRES));
            let dpi = measure(LOGPIXELSX);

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
            let pages = || {
                for _ in 0..copies {
                    if let Some(picture) = &picture {
                        put_page(&surface, picture, paper)?;
                    }
                    if let Some(document) = &document {
                        for index in 0..document.PageCount().map_err(said)? {
                            let page = document.GetPage(index).map_err(said)?;
                            let size = page.Size().map_err(said)?;
                            let size = (size.Width.max(1.0) as u32, size.Height.max(1.0) as u32);
                            let wide = super::turned(size, paper);
                            let on = if wide { (paper.1, paper.0) } else { paper };
                            let width = super::placed(size, on).2;
                            let width = (u64::from(width) * u64::from(PDF_DPI.min(dpi))
                                / u64::from(dpi)) as u32;
                            put_page(&surface, &draw(&page, width.clamp(1, MAX_SIDE))?, paper)?;
                        }
                    }
                }
                Ok(())
            };
            match pages() {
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

    fn put_page(surface: &Surface, page: &RgbImage, paper: (u32, u32)) -> Result<(), String> {
        let turned;
        let page = if super::turned(page.dimensions(), paper) {
            turned = image::imageops::rotate90(page);
            &turned
        } else {
            page
        };
        let (width, height) = page.dimensions();
        let (x, y, across, down) = super::placed((width, height), paper);
        let (bits, info) = bitmap(page);
        // SAFETY: a job is open on the surface, and `bits` holds the rows
        // `info` describes.
        let drawn = unsafe {
            if StartPage(surface.0) <= 0 {
                return Err("the printer did not start a page".into());
            }
            SetStretchBltMode(surface.0, HALFTONE);
            // HALFTONE asks for the brush origin to be set after it.
            let _ = SetBrushOrgEx(surface.0, 0, 0, None);
            let drawn = StretchDIBits(
                surface.0,
                x as i32,
                y as i32,
                across as i32,
                down as i32,
                0,
                0,
                width as i32,
                height as i32,
                Some(bits.as_ptr().cast()),
                &raw const info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            // GDI returns 0 or GDI_ERROR (-1) for a page it could not draw.
            drawn > 0 && EndPage(surface.0) > 0
        };
        drawn
            .then_some(())
            .ok_or_else(|| "the printer did not take a page".into())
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
            for (from, to) in from.chunks_exact(3).zip(to.chunks_exact_mut(3)) {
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

    use super::{Kind, Printer};

    fn ask(option: &str) -> String {
        Command::new("lpstat")
            .arg(option)
            // The words around the default printer's name are translated.
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default()
    }

    pub(super) fn printers() -> Option<Vec<Printer>> {
        Some(super::cups_printers(&ask("-e"), &ask("-d")))
    }

    /// CUPS prints a PDF without telling anything about it first.
    pub(super) fn first_page(
        _path: &Path,
    ) -> Result<(Option<u32>, Option<image::RgbImage>), String> {
        Ok((None, None))
    }

    pub(super) fn print(
        path: &Path,
        _kind: Kind,
        printer: &str,
        copies: u16,
        _output: Option<&Path>,
    ) -> Result<bool, String> {
        let output = Command::new("lp")
            .args(["-d", printer, "-n", &copies.to_string()])
            // The queue may be shared, so the job does not carry the name.
            .args(["-t", "ZapFast", "-o", "fit-to-page", "--"])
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_fills_the_paper_without_being_stretched() {
        assert_eq!(placed((100, 100), (200, 300)), (0, 50, 200, 200));
        assert_eq!(placed((100, 400), (200, 200)), (75, 0, 50, 200));
        assert_eq!(placed((4000, 3000), (400, 300)), (0, 0, 400, 300));
        // Neither a sliver nor an empty page is lost or divides by nothing.
        assert_eq!(placed((10_000, 1), (100, 100)).3, 1);
        assert_eq!(placed((0, 0), (100, 100)), (0, 0, 100, 100));
        assert!(turned((400, 300), (200, 300)));
        assert!(!turned((300, 400), (200, 300)));
        assert!(!turned((300, 300), (200, 300)));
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
        assert_eq!((count, first.width, first.height), (Some(1), 900, 450));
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
        let (count, page) = system::first_page(&path).unwrap();
        let page = page.unwrap();
        assert_eq!((count, page.dimensions()), (Some(2), (450, 900)));
        let (top, bottom) = (page.get_pixel(225, 200).0, page.get_pixel(225, 700).0);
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
        let wait = |file: &Path, copies: u32| {
            // The spooler finishes the file a moment after taking the job.
            for _ in 0..100 {
                if let Ok((count, Some(page))) = system::first_page(file) {
                    assert_eq!(count, Some(copies));
                    return page;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("nothing was printed");
        };
        let once = folder.path().join("once.pdf");
        assert_eq!(
            system::print(&photo, Kind::Picture, TO_FILE, 2, Some(&once)),
            Ok(true)
        );
        let page = wait(&once, 2);
        let twice = folder.path().join("twice.pdf");
        assert_eq!(
            system::print(&once, Kind::Pdf, TO_FILE, 1, Some(&twice)),
            Ok(true)
        );
        for page in [page, wait(&twice, 2)] {
            // Turned to fill a tall sheet: red above blue, colours in order.
            let (width, height) = page.dimensions();
            assert!(height > width, "{width}x{height}");
            let top = page.get_pixel(width / 2, height / 4).0;
            let bottom = page.get_pixel(width / 2, height * 3 / 4).0;
            assert!(top[0] > 150 && top[2] < 90, "{top:?}");
            assert!(bottom[2] > 150 && bottom[0] < 90, "{bottom:?}");
        }
    }
}
