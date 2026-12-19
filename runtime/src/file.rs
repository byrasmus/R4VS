//! Draw one page of a PDF or TIFF file for the Source pane. The browser in a webview
//! shows PNG, JPEG and SVG itself but neither of these. Runs as its own process, so a
//! slow or broken file never waits on R or takes down a session.
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::io::{self, Cursor, Write};

/// The page as PNG bytes, the page count and the page size in CSS pixels.
struct Drawn {
    png: Vec<u8>,
    pages: usize,
    width: f32,
    height: f32,
}

// A PDF page is paper, so it is white like in any PDF viewer. 72 points make 96 CSS pixels.
fn pdf(bytes: Vec<u8>, page: usize, scale: f32) -> Result<Drawn, String> {
    let pdf = Pdf::new(bytes).map_err(|_| "This is not a readable PDF file.".to_owned())?;
    let pages = pdf.pages();
    let current = pages
        .get(page)
        .ok_or_else(|| format!("The PDF has {} pages.", pages.len()))?;
    let (width, height) = current.render_dimensions();
    let zoom = scale * 96.0 / 72.0;
    let settings = PixmapSettings {
        x_scale: zoom,
        y_scale: zoom,
        bg_color: WHITE,
    };
    let pixmap = render(
        current,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &settings,
    );
    Ok(Drawn {
        png: pixmap
            .into_png()
            .map_err(|error| format!("Could not encode the page: {error}"))?,
        pages: pages.len(),
        width: width * 96.0 / 72.0,
        height: height * 96.0 / 72.0,
    })
}

// A TIFF keeps its own pixels and transparency. Every page is one image in the file.
fn tiff(bytes: Vec<u8>, page: usize) -> Result<Drawn, String> {
    use tiff::ColorType::{Gray, GrayA, RGB, RGBA};
    use tiff::decoder::{Decoder, DecodingResult};
    let unreadable = |_| "This is not a readable TIFF file.".to_owned();
    let mut decoder = Decoder::new(Cursor::new(bytes)).map_err(unreadable)?;
    let mut pages = 1;
    while decoder.more_images() {
        decoder.next_image().map_err(unreadable)?;
        pages += 1;
    }
    decoder
        .seek_to_image(page)
        .map_err(|_| format!("The TIFF has {pages} pages."))?;
    let (width, height) = decoder.dimensions().map_err(unreadable)?;
    let colour = match decoder.colortype().map_err(unreadable)? {
        Gray(8) => png::ColorType::Grayscale,
        GrayA(8) => png::ColorType::GrayscaleAlpha,
        RGB(8) => png::ColorType::Rgb,
        RGBA(8) => png::ColorType::Rgba,
        other => return Err(format!("R4VS cannot show {other:?} TIFF images yet.")),
    };
    let DecodingResult::U8(pixels) = decoder.read_image().map_err(unreadable)? else {
        return Err("R4VS cannot show this TIFF image yet.".to_owned());
    };
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(colour);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .map_err(|error| format!("Could not encode the image: {error}"))?;
    Ok(Drawn {
        png,
        pages,
        width: width as f32,
        height: height as f32,
    })
}

/// `--file <path> <page> <scale>`: a JSON header line, then the PNG, on standard output.
pub fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(2);
    let path = args
        .next()
        .ok_or_else(|| io::Error::other("Missing file"))?;
    let number =
        |arg: Option<std::ffi::OsString>| arg.and_then(|a| a.to_str()?.parse::<f32>().ok());
    let page = number(args.next()).filter(|p| *p >= 0.0 && p.fract() == 0.0);
    let scale = number(args.next()).filter(|s| (0.25..=8.0).contains(s));
    let (Some(page), Some(scale)) = (page, scale) else {
        return Err(io::Error::other(
            "Expected a page index and a scale from 0.25 to 8.",
        ));
    };
    let bytes = std::fs::read(&path)?;
    let pdf_file = bytes.starts_with(b"%PDF-");
    // A malformed file must not end in a panic message. The process exits with the reason.
    std::panic::set_hook(Box::new(|_| {}));
    let drawn = std::panic::catch_unwind(move || {
        if pdf_file {
            pdf(bytes, page as usize, scale)
        } else {
            tiff(bytes, page as usize)
        }
    })
    .unwrap_or_else(|_| Err("R4VS could not draw this file.".to_owned()))
    .map_err(io::Error::other)?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{{\"pages\":{},\"width\":{},\"height\":{}}}",
        drawn.pages, drawn.width, drawn.height
    )?;
    out.write_all(&drawn.png)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_file_is_a_reason_not_a_panic() {
        assert!(pdf(b"%PDF-1.4 nothing".to_vec(), 0, 1.0).is_err());
        assert!(tiff(b"II*\0broken".to_vec(), 0).is_err());
    }

    #[test]
    fn a_tiff_page_keeps_its_pixels() {
        let mut bytes = Cursor::new(Vec::new());
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes).unwrap();
        for _ in 0..2 {
            let rgb = [255u8, 0, 0, 0, 0, 255];
            encoder
                .write_image::<tiff::encoder::colortype::RGB8>(2, 1, &rgb)
                .unwrap();
        }
        let drawn = tiff(bytes.into_inner(), 1).unwrap();
        assert_eq!((drawn.pages, drawn.width, drawn.height), (2, 2.0, 1.0));
        let mut reader = png::Decoder::new(Cursor::new(drawn.png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        assert_eq!(pixels, [255, 0, 0, 0, 0, 255]);
    }
}
