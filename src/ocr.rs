use image::{Rgba, RgbaImage};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Ocr {
    engine: OcrEngine,
}

impl Ocr {
    pub fn new() -> Result<Self> {
        unsafe {
            // Already-initialized is fine (S_FALSE / RPC_E_CHANGED_MODE), ignore.
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let engine = OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&"en-US".into())?)
            .or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages())
            .map_err(|_| {
                "Windows OCR has no English engine. Install it: Settings > Time & Language > \
                 Language > English (United States) > Options > add the OCR / Basic typing features."
            })?;
        Ok(Self { engine })
    }

    /// Keeps only near-white pixels (game subtitle text) as black-on-white,
    /// which removes the busy 3D scene behind the text.
    pub fn read_white_text(&self, img: &RgbaImage, threshold: u8) -> Result<Vec<String>> {
        let mut mask = img.clone();
        for px in mask.pixels_mut() {
            let [r, g, b, _] = px.0;
            let is_text = r.min(g).min(b) >= threshold;
            *px = if is_text { Rgba([0, 0, 0, 255]) } else { Rgba([255, 255, 255, 255]) };
        }
        self.read(&mask)
    }

    /// Returns the recognized text, one line per text line.
    pub fn read(&self, img: &RgbaImage) -> Result<Vec<String>> {
        let (w, h) = img.dimensions();
        // RGBA -> BGRA
        let mut bgra = img.as_raw().clone();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        let bitmap =
            SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32)?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;
        let mut lines = Vec::new();
        for line in result.Lines()? {
            lines.push(String::from_utf16_lossy(&line.Text()?));
        }
        Ok(lines)
    }
}
