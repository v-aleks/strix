//! A headless renderer that draws the dashboard into a PNG.
//!
//! The dashboard is a graphical interface, so it has to be looked at, not
//! only compiled. This module renders the current view offscreen with the
//! same renderer the window uses and writes the pixels into a PNG, so the
//! interface can be reviewed from a terminal or in a pull request.

use std::path::Path;

use iced_core::clipboard::Null as NullClipboard;
use iced_core::renderer::Headless;
use iced_core::window;
use iced_core::{mouse, renderer, Font, Pixels, Size};
use iced_runtime::user_interface::{Cache, UserInterface};

use crate::app::{Message, State};

/// The pixels of one rendered frame.
pub struct Screenshot {
    /// The width of the image.
    pub width: u32,
    /// The height of the image.
    pub height: u32,
    /// The pixels, RGBA.
    pub pixels: Vec<u8>,
}

impl Screenshot {
    /// Write the image as a PNG.
    ///
    /// # Errors
    ///
    /// Returns a message when the file cannot be written.
    pub fn write_png(&self, path: &Path) -> Result<(), String> {
        let rgba = png::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| "the frame has the wrong size".to_owned())?;
        rgba.save(path)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))
    }
}

/// Render the view of a state offscreen.
///
/// # Errors
///
/// Returns a message when no renderer can be created.
pub async fn render(state: &State, width: u32, height: u32) -> Result<Screenshot, String> {
    let mut renderer = iced::Renderer::new(Font::DEFAULT, Pixels::from(14.0), None)
        .await
        .ok_or_else(|| "no renderer could be created".to_owned())?;
    // Image sizes stay small, so the precision loss of the cast is moot.
    #[allow(clippy::cast_precision_loss)]
    let bounds = Size::new(width as f32, height as f32);
    let mut ui = UserInterface::build(
        crate::view::view(state),
        bounds,
        Cache::new(),
        &mut renderer,
    );
    let theme = crate::theme::theme(state.theme_mode);
    // The widgets learn their status from the events: without a redraw
    // request every button would be drawn as disabled.
    let mut messages: Vec<Message> = Vec::new();
    let mut clipboard = NullClipboard;
    let _ = ui.update(
        &[iced_core::Event::Window(window::Event::RedrawRequested(
            std::time::Instant::now(),
        ))],
        mouse::Cursor::Unavailable,
        &mut renderer,
        &mut clipboard,
        &mut messages,
    );
    ui.draw(
        &mut renderer,
        &theme,
        &renderer::Style {
            text_color: theme.palette.text,
        },
        mouse::Cursor::Unavailable,
    );
    let pixels = renderer.screenshot(Size::new(width, height), 1.0, theme.palette.background);
    Ok(Screenshot {
        width,
        height,
        pixels,
    })
}

/// A tiny PNG writer, so the dashboard needs no image crate.
mod png {
    use std::path::Path;

    pub struct RgbaImage {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    }

    impl RgbaImage {
        /// Build an image from raw RGBA pixels.
        #[must_use]
        pub fn from_raw(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
            if pixels.len() != (width as usize) * (height as usize) * 4 {
                return None;
            }
            Some(Self {
                width,
                height,
                pixels,
            })
        }

        /// Write the image as a PNG file.
        ///
        /// # Errors
        ///
        /// Returns a message when the file cannot be written.
        pub fn save(&self, path: &Path) -> Result<(), String> {
            let mut data = Vec::with_capacity(
                self.pixels.len() + usize::try_from(self.height).unwrap_or(0) * 16,
            );
            for row in 0..self.height {
                data.push(0); // filter: none
                let start = (row as usize) * (self.width as usize) * 4;
                let end = start + (self.width as usize) * 4;
                data.extend_from_slice(&self.pixels[start..end]);
            }
            let file = std::fs::File::create(path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
            let mut writer = std::io::BufWriter::new(file);
            write_png(&mut writer, self.width, self.height, &data)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))
        }
    }

    fn write_png(
        writer: &mut impl std::io::Write,
        width: u32,
        height: u32,
        rows: &[u8],
    ) -> Result<(), String> {
        writer
            .write_all(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
            .map_err(|error| error.to_string())?;

        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        write_chunk(writer, *b"IHDR", &header)?;

        let mut raw = Vec::with_capacity(rows.len() + height as usize);
        for row in rows.chunks((width as usize) * 4 + 1) {
            raw.push(row[0]);
            raw.extend_from_slice(&row[1..]);
        }
        let compressed = deflate(&raw);
        write_chunk(writer, *b"IDAT", &compressed)?;
        write_chunk(writer, *b"IEND", &[])?;
        Ok(())
    }

    fn write_chunk(
        writer: &mut impl std::io::Write,
        kind: [u8; 4],
        data: &[u8],
    ) -> Result<(), String> {
        let len = u32::try_from(data.len()).map_err(|_| "the chunk is too large".to_owned())?;
        writer
            .write_all(&len.to_be_bytes())
            .map_err(|error| error.to_string())?;
        writer.write_all(&kind).map_err(|error| error.to_string())?;
        writer.write_all(data).map_err(|error| error.to_string())?;
        let mut crc = Crc::new();
        crc.update(&kind);
        crc.update(data);
        writer
            .write_all(&crc.finish().to_be_bytes())
            .map_err(|error| error.to_string())
    }

    /// A CRC-32, as the PNG format wants it.
    struct Crc {
        value: u32,
    }

    impl Crc {
        const fn new() -> Self {
            Self { value: 0xffff_ffff }
        }

        fn update(&mut self, data: &[u8]) {
            for byte in data {
                self.value ^= u32::from(*byte);
                for _ in 0..8 {
                    let mask = if self.value & 1 == 1 { 0xedb8_8320 } else { 0 };
                    self.value = (self.value >> 1) ^ mask;
                }
            }
        }

        const fn finish(self) -> u32 {
            self.value ^ 0xffff_ffff
        }
    }

    /// A stored (uncompressed) deflate stream, which every PNG reader takes.
    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
        out.push(0x78); // zlib header
        out.push(0x01); // no compression
        let mut offset = 0usize;
        while offset < data.len() {
            // A stored block holds at most 65535 bytes.
            let chunk = &data[offset..];
            let (block, rest) = chunk.split_at(chunk.len().min(65535));
            let last = rest.is_empty();
            out.push(u8::from(last));
            let len = u16::try_from(block.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(block);
            offset += block.len();
        }
        out.extend_from_slice(&adler32(data).to_be_bytes());
        out
    }

    /// The Adler-32 checksum of the zlib stream.
    fn adler32(data: &[u8]) -> u32 {
        let mut a = 1u32;
        let mut b = 0u32;
        for byte in data {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
}
