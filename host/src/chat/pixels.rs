//! How large a picture shows, read from its header, so an app can hold its place before the picture is there.
use image::metadata::Orientation;
use image::{ImageDecoder as _, ImageReader};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The largest file looked into: some decoders read a whole file to answer.
const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// A picture's width and height in pixels, turned the way it shows.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
}

/// `None` for what isn't a PNG, JPEG or WebP picture: the apps then find out as they show it.
pub fn of(path: &Path) -> Option<Pixels> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let mut decoder = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    // A picture whose orientation can't be read shows as it is stored.
    let turned = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH)
    );
    let (width, height) = if turned { (height, width) } else { (width, height) };
    (width > 0 && height > 0).then_some(Pixels { width, height })
}
