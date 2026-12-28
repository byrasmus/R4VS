//! Encode a plot rendered in R memory and write it as one binary reply frame.
use crate::{deliver_frame, single_line_object, valid_marker};
use std::ffi::{CStr, c_char};
use std::io::{self, Write};
use std::slice;

// R native rasters pack each pixel as 0xAABBGGRR. On little-endian targets
// the bytes are already RGBA, so the encoder reads R's storage directly.
#[cfg(not(target_endian = "little"))]
compile_error!("R native rasters are read as RGBA bytes on little-endian targets only.");

// Blend two colours, from at t = 0 to to at t = 255.
fn mix(from: [u8; 3], to: [u8; 3], t: u8) -> [u8; 3] {
    let t = u32::from(t);
    std::array::from_fn(|i| {
        ((u32::from(from[i]) * (255 - t) + u32::from(to[i]) * t + 127) / 255) as u8
    })
}

/// The editor background and foreground, as 0xRRGGBB, that the Plots pane and Zoom draw on.
struct Theme {
    background: [u8; 3],
    // Each grey level from black (the foreground) to white (the background).
    grey: [[u8; 3]; 256],
}

impl Theme {
    fn new(background: i32, foreground: i32) -> Option<Self> {
        let rgb = |c: i32| {
            let [_, r, g, b] = u32::try_from(c)
                .ok()
                .filter(|&c| c <= 0xff_ffff)?
                .to_be_bytes();
            Some([r, g, b])
        };
        let (background, foreground) = (rgb(background)?, rgb(foreground)?);
        Some(Self {
            background,
            grey: std::array::from_fn(|level| mix(foreground, background, level as u8)),
        })
    }

    // R draws on a transparent device. Grey maps from the foreground (black) to the
    // background (white), other colours stay, and the result is laid on the background.
    // Check transparency first: most plot pixels are empty background (a == 0).
    #[inline]
    fn paint(&self, [r, g, b, a]: [u8; 4]) -> [u8; 3] {
        if a == 0 {
            return self.background;
        }
        let colour = if r == g && g == b {
            self.grey[usize::from(r)]
        } else {
            [r, g, b]
        };
        if a == 255 {
            colour
        } else {
            mix(self.background, colour, a)
        }
    }
}

fn encode(
    rgba: &[u8],
    width: u32,
    height: u32,
    theme: Option<&Theme>,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(if theme.is_some() {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    encoder.set_depth(png::BitDepth::Eight);
    // Interactive renders favour latency: Fastest pairs FdeflateUltraFast with
    // single-pass Up filtering instead of 5-filter Adaptive scanning per row.
    // Exports write their own files directly from R.
    encoder.set_compression(png::Compression::Fastest);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    let Some(theme) = theme else {
        writer.write_image_data(rgba).map_err(io::Error::other)?;
        return writer.finish().map_err(io::Error::other);
    };
    if rgba.len() != width as usize * height as usize * 4 {
        return Err(io::Error::other("raster size"));
    }
    // Paint one row at a time while streaming, so no second full-size raster is allocated.
    let mut stream = writer.stream_writer().map_err(io::Error::other)?;
    let mut row = vec![[0u8; 3]; width as usize];
    for pixels in rgba.chunks_exact(width as usize * 4) {
        let (pixels, _) = pixels.as_chunks::<4>();
        for (dst, &src) in row.iter_mut().zip(pixels) {
            *dst = theme.paint(src);
        }
        stream.write_all(row.as_flattened())?;
    }
    stream.finish().map_err(io::Error::other)
}

// The JSON object members after its opening brace, if the header fits on one line.
fn members(header: &str) -> Option<&str> {
    single_line_object(header)
        .then(|| header.strip_prefix('{'))
        .flatten()
}

// The frame announces the PNG length before the JSON body. The supervisor reads
// exactly that many bytes after the line and never parses the image.
fn send(out: &mut impl Write, marker: &str, rest: &str, png: &[u8]) -> io::Result<()> {
    write!(out, "\n{marker}{{\"image\":{},{rest}\n", png.len())?;
    out.write_all(png)?;
    out.flush()
}

// SAFETY: view.c roots the raster, checks that it holds width × height packed
// pixels and keeps it immutable until this synchronous call returns.
#[unsafe(no_mangle)]
unsafe extern "C" fn r4vs_image(
    marker: *const c_char,
    header: *const c_char,
    pixels: *const u8,
    width: u32,
    height: u32,
    background: i32,
    foreground: i32,
) -> i32 {
    let prepared = std::panic::catch_unwind(|| {
        let marker = unsafe { CStr::from_ptr(marker) }.to_str().ok()?;
        let rest = members(unsafe { CStr::from_ptr(header) }.to_str().ok()?)?;
        if !valid_marker(marker) {
            return None;
        }
        let size = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        let rgba = unsafe { slice::from_raw_parts(pixels, size) };
        // Validate and encode before the first byte is written so a failure leaves no partial frame.
        let mut png = Vec::with_capacity(64 * 1024);
        encode(
            rgba,
            width,
            height,
            Theme::new(background, foreground).as_ref(),
            &mut png,
        )
        .ok()?;
        Some((marker, rest, png))
    });
    let Ok(Some((marker, rest, png))) = prepared else {
        return 0;
    };
    deliver_frame(io::stdout().lock(), |pipe| send(pipe, marker, rest, &png))
}

#[test]
fn frame_holds_the_announced_png_and_fails_closed_on_a_short_pipe() {
    // Two pixels as R stores them: opaque red, then half-transparent blue.
    let raster: [i32; 2] = [0xff_0000ff_u32 as i32, 0x80_ff0000_u32 as i32];
    // SAFETY: the array outlives the borrowed byte view.
    let rgba = unsafe { slice::from_raw_parts(raster.as_ptr().cast::<u8>(), 8) };
    assert_eq!(rgba, [255, 0, 0, 255, 0, 0, 255, 128]);
    let mut png = Vec::new();
    encode(rgba, 2, 1, None, &mut png).unwrap();
    let mut frame = Vec::new();
    let rest = members(r#"{"count":0,"error":null}"#).unwrap();
    send(&mut frame, "abc", rest, &png).unwrap();
    let line = frame.iter().skip(1).position(|&b| b == b'\n').unwrap() + 2;
    assert_eq!(
        std::str::from_utf8(&frame[..line]).unwrap(),
        format!(
            "\nabc{{\"image\":{},\"count\":0,\"error\":null}}\n",
            png.len()
        )
    );
    assert_eq!(&frame[line..], png);
    let decoded = png::Decoder::new(io::Cursor::new(&png))
        .read_info()
        .unwrap();
    assert_eq!(decoded.info().width, 2);
    let mut short = [0; 8];
    assert_eq!(
        deliver_frame(&mut short[..], |pipe| send(pipe, "abc", rest, &png)),
        -1
    );
    assert_eq!(members("{\"a\":1}\n}"), None);
    // An invalid header is refused before output, so R reports an error instead of a broken pipe.
    let header = c"{\"a\":1\n}";
    // SAFETY: both strings are NUL-terminated and the raster holds width × height pixels.
    let status = unsafe {
        r4vs_image(
            c"0123456789abcdef0123456789abcdef".as_ptr(),
            header.as_ptr(),
            rgba.as_ptr(),
            2,
            1,
            -1,
            -1,
        )
    };
    assert_eq!(status, 0);
}

#[test]
fn theme_maps_grey_keeps_colour_and_lays_transparency_on_the_background() {
    let theme = Theme::new(0x1e1e1e, 0xcccccc).unwrap();
    assert_eq!(theme.paint([0, 0, 0, 255]), [0xcc; 3]);
    assert_eq!(theme.paint([255, 255, 255, 255]), [0x1e; 3]);
    assert_eq!(theme.paint([255, 0, 0, 255]), [255, 0, 0]);
    assert_eq!(theme.paint([12, 34, 56, 0]), [0x1e; 3]);
    assert_eq!(theme.paint([255, 0, 0, 128]), [143, 15, 15]);
    assert_eq!(theme.paint([0, 0, 0, 128]), [117; 3]);
    assert!(Theme::new(-1, 0).is_none());
    let raster = [
        0u8, 0, 0, 255, 255, 0, 0, 0, // row 0
        255, 0, 0, 255, 12, 34, 56, 0, // row 1
    ];
    let mut png = Vec::new();
    encode(&raster, 2, 2, Some(&theme), &mut png).unwrap();
    let mut reader = png::Decoder::new(io::Cursor::new(&png))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    assert_eq!(
        pixels,
        [
            0xcc, 0xcc, 0xcc, 0x1e, 0x1e, 0x1e, // row 0
            255, 0, 0, 0x1e, 0x1e, 0x1e, // row 1
        ]
    );
}
