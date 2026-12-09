//! Thin wrapper over the built-in Windows OCR engine (Windows.Media.Ocr).

use anyhow::{Context, Result};
use image::RgbaImage;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

#[derive(Debug, Clone)]
pub struct Line {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Line {
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
}

pub struct Ocr {
    engine: OcrEngine,
}

impl Ocr {
    pub fn new() -> Result<Self> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .context("no OCR language installed (add English in Windows language settings)")?;
        Ok(Self { engine })
    }

    /// Recognizes text in `img`. Coordinates are in `img` pixels.
    pub fn read(&self, img: &RgbaImage) -> Result<Vec<Line>> {
        self.recognize(img, false)
    }

    /// Like `read`, but one entry per word.
    pub fn read_words(&self, img: &RgbaImage) -> Result<Vec<Line>> {
        self.recognize(img, true)
    }

    fn recognize(&self, img: &RgbaImage, per_word: bool) -> Result<Vec<Line>> {
        let mut bgra = img.as_raw().clone();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            img.width() as i32,
            img.height() as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;
        let mut out = Vec::new();
        for line in result.Lines()? {
            let mut words = Vec::new();
            for w in line.Words()? {
                let r = w.BoundingRect()?;
                if per_word {
                    out.push(Line { text: w.Text()?.to_string_lossy(), x: r.X, y: r.Y, w: r.Width, h: r.Height });
                }
                words.push((r.X, r.Y, r.Width, r.Height));
            }
            if per_word {
                continue;
            }
            if words.is_empty() {
                continue;
            }
            let x0 = words.iter().map(|w| w.0).fold(f32::MAX, f32::min);
            let y0 = words.iter().map(|w| w.1).fold(f32::MAX, f32::min);
            let x1 = words.iter().map(|w| w.0 + w.2).fold(f32::MIN, f32::max);
            let y1 = words.iter().map(|w| w.1 + w.3).fold(f32::MIN, f32::max);
            out.push(Line { text: line.Text()?.to_string_lossy(), x: x0, y: y0, w: x1 - x0, h: y1 - y0 });
        }
        Ok(out)
    }
}
