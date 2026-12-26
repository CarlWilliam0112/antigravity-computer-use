//! Windows WinRT OCR (`Windows.Media.Ocr`) with dynamic recognizer language discovery.
//!
//! Never hardcodes `en-US` (e.g. hosts may only have `zh-Hans-CN` installed).
//! Runs OCR strictly in memory via `SoftwareBitmap` and maps word/line bounding boxes
//! back to virtual desktop physical coordinates.

use acu_core::{
    sanitize_untrusted_text, AcuError, CaptureFrame, ErrorCode, ImageMapping, OcrLine, OcrResult,
    OcrWord, PhysicalRect,
};
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

/// Dynamically query installed `Windows.Media.Ocr` recognizer BCP-47 language tags.
pub fn list_ocr_languages() -> Vec<String> {
    let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let count = langs.Size().unwrap_or(0);
    for idx in 0..count {
        if let Ok(lang) = langs.GetAt(idx) {
            if let Ok(tag) = lang.LanguageTag() {
                out.push(tag.to_string_lossy());
            }
        }
    }
    out
}

fn create_ocr_engine(preferred_lang: Option<&str>) -> Result<(OcrEngine, String), AcuError> {
    let available = list_ocr_languages();

    if let Some(requested) = preferred_lang {
        let req_trim = requested.trim();
        let matched = available
            .iter()
            .find(|tag| tag.eq_ignore_ascii_case(req_trim))
            .cloned();

        let Some(exact_tag) = matched else {
            return Err(AcuError::new(
                ErrorCode::OcrLanguageUnavailable,
                format!(
                    "Requested OCR language '{}' is not installed. Available OCR languages: [{}]",
                    req_trim,
                    available.join(", ")
                ),
            ));
        };

        let lang = Language::CreateLanguage(&HSTRING::from(&exact_tag)).map_err(|e| {
            AcuError::new(
                ErrorCode::OcrLanguageUnavailable,
                format!("Failed to create WinRT Language '{exact_tag}': {e}"),
            )
        })?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
            AcuError::new(
                ErrorCode::OcrLanguageUnavailable,
                format!("OcrEngine::TryCreateFromLanguage('{exact_tag}') failed: {e}"),
            )
        })?;
        return Ok((engine, exact_tag));
    }

    // No preferred language requested: try user profile languages first, then first available pack.
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        let tag = engine
            .RecognizerLanguage()
            .ok()
            .and_then(|l| l.LanguageTag().ok())
            .map(|t| t.to_string_lossy())
            .or_else(|| available.first().cloned())
            .unwrap_or_else(|| "unknown".into());
        return Ok((engine, tag));
    }

    if let Some(first_tag) = available.first() {
        let lang = Language::CreateLanguage(&HSTRING::from(first_tag)).map_err(|e| {
            AcuError::new(
                ErrorCode::OcrLanguageUnavailable,
                format!("Failed to create fallback OCR language '{first_tag}': {e}"),
            )
        })?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
            AcuError::new(
                ErrorCode::OcrLanguageUnavailable,
                format!("OcrEngine fallback for '{first_tag}' failed: {e}"),
            )
        })?;
        return Ok((engine, first_tag.clone()));
    }

    Err(AcuError::new(
        ErrorCode::OcrLanguageUnavailable,
        "No Windows OCR language packs are installed on this system",
    ))
}

/// Run `Windows.Media.Ocr` on an in-memory `CaptureFrame` and map bounding boxes to
/// virtual desktop physical pixels.
pub async fn run_ocr(
    frame: &CaptureFrame,
    preferred_lang: Option<&str>,
) -> Result<OcrResult, AcuError> {
    if frame.width == 0 || frame.height == 0 || frame.rgba_pixels.is_empty() {
        return Err(AcuError::new(
            ErrorCode::CaptureProtectedOrBlack,
            "Cannot run OCR on an empty capture frame",
        ));
    }

    let rgba = frame.rgba_pixels.clone();
    let width = frame.width;
    let height = frame.height;
    let origin = frame.capture_origin;
    let pref = preferred_lang.map(|s| s.to_string());

    tokio::task::spawn_blocking(move || run_ocr_sync(&rgba, width, height, origin, pref.as_deref()))
        .await
        .map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("OCR worker task failed: {e}"),
            )
        })?
}

fn run_ocr_sync(
    rgba: &[u8],
    width: u32,
    height: u32,
    capture_origin: PhysicalRect,
    preferred_lang: Option<&str>,
) -> Result<OcrResult, AcuError> {
    let (engine, language_tag) = create_ocr_engine(preferred_lang)?;

    let writer = DataWriter::new().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("WinRT DataWriter::new failed: {e}"),
        )
    })?;
    writer.WriteBytes(rgba).map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("DataWriter::WriteBytes failed: {e}"),
        )
    })?;
    let buffer = writer.DetachBuffer().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("DataWriter::DetachBuffer failed: {e}"),
        )
    })?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Rgba8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("SoftwareBitmap::CreateCopyWithAlphaFromBuffer failed: {e}"),
        )
    })?;

    let async_op = engine.RecognizeAsync(&bitmap).map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("OcrEngine::RecognizeAsync failed: {e}"),
        )
    })?;
    let winrt_result = async_op.join().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("OcrEngine::RecognizeAsync completion failed: {e}"),
        )
    })?;

    let mapping = ImageMapping::direct(capture_origin, width, height);
    let mut lines = Vec::new();

    if let Ok(winrt_lines) = winrt_result.Lines() {
        let line_count = winrt_lines.Size().unwrap_or(0);
        for li in 0..line_count {
            let Ok(line) = winrt_lines.GetAt(li) else {
                continue;
            };
            let line_text = line
                .Text()
                .map(|t| sanitize_untrusted_text(&t.to_string_lossy(), 512))
                .unwrap_or_default();

            let mut words = Vec::new();
            let mut union_rect: Option<PhysicalRect> = None;

            if let Ok(winrt_words) = line.Words() {
                let word_count = winrt_words.Size().unwrap_or(0);
                for wi in 0..word_count {
                    let Ok(word) = winrt_words.GetAt(wi) else {
                        continue;
                    };
                    let word_text = word
                        .Text()
                        .map(|t| sanitize_untrusted_text(&t.to_string_lossy(), 128))
                        .unwrap_or_default();
                    let Ok(br) = word.BoundingRect() else {
                        continue;
                    };
                    let tl = mapping.image_to_physical(br.X as f64, br.Y as f64);
                    let rb = mapping
                        .image_to_physical((br.X + br.Width) as f64, (br.Y + br.Height) as f64);
                    let phys =
                        PhysicalRect::new(tl.x, tl.y, rb.x.max(tl.x + 1), rb.y.max(tl.y + 1));

                    union_rect = Some(match union_rect {
                        Some(u) => PhysicalRect::new(
                            u.left.min(phys.left),
                            u.top.min(phys.top),
                            u.right.max(phys.right),
                            u.bottom.max(phys.bottom),
                        ),
                        None => phys,
                    });

                    words.push(OcrWord {
                        text: word_text,
                        bounds: phys,
                    });
                }
            }

            if !line_text.is_empty() {
                lines.push(OcrLine {
                    text: line_text,
                    bounds: union_rect.unwrap_or_default(),
                    words,
                });
            }
        }
    }

    Ok(OcrResult {
        language_tag,
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use acu_core::CaptureMethod;

    #[test]
    fn live_list_ocr_languages_does_not_panic() {
        let langs = list_ocr_languages();
        // On this host (#5/#10), zh-Hans-CN is installed; never assume en-US.
        assert!(
            !langs.is_empty(),
            "Expected at least one Windows OCR language pack installed"
        );
    }

    #[tokio::test]
    async fn live_ocr_auto_language_and_missing_language_error() {
        // Simple high-contrast synthetic white image (200x80) in RAM
        let width = 200u32;
        let height = 80u32;
        let rgba = vec![255u8; (width * height * 4) as usize];
        let frame = CaptureFrame {
            width,
            height,
            rgba_pixels: rgba,
            capture_origin: PhysicalRect::new(100, 100, 300, 180),
            frame_hash_sha256: [0u8; 32],
            used_overlay_hide_fallback: false,
            capture_method: CaptureMethod::PrintWindowRenderFullContent,
        };

        // Requesting an unavailable language must return OcrLanguageUnavailable (never panic)
        let err = run_ocr(&frame, Some("xx-FAKE")).await.unwrap_err();
        assert_eq!(err.code(), ErrorCode::OcrLanguageUnavailable);

        // Passing None picks available language (e.g. zh-Hans-CN on this host) cleanly
        let ok = run_ocr(&frame, None)
            .await
            .expect("Auto-selected Windows OCR should succeed");
        assert!(!ok.language_tag.is_empty());
    }
}
