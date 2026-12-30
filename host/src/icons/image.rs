//! Decode untrusted input once, strip metadata, and produce a bounded PNG for every client.
use anyhow::{Context, Result, anyhow, ensure};
use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub(super) const MAX_INPUT: usize = 5 * 1024 * 1024;
pub(super) const MAX_PNG: usize = 48 * 1024;
const MAX_SIDE: u32 = 4096;
const ICON_SIDE: u32 = 256;
const MAX_SVG: usize = 256 * 1024;

pub(super) fn normalize(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(!bytes.is_empty() && bytes.len() <= MAX_INPUT, "Choose an image up to 5 MiB.");
    let image = match image::guess_format(bytes) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) => {
            let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits);
            let mut decoder = reader.into_decoder().map_err(|_| unreadable())?;
            let orientation = decoder.orientation()?;
            let mut image = DynamicImage::from_decoder(decoder).map_err(|_| unreadable())?;
            image.apply_orientation(orientation);
            image
        }
        Ok(_) => return Err(unsupported()),
        Err(_) => svg(bytes)?,
    };
    let mut side = ICON_SIDE;
    loop {
        let resized = image.resize(side, side, image::imageops::FilterType::Lanczos3);
        let mut out = Cursor::new(Vec::new());
        resized.write_to(&mut out, ImageFormat::Png)?;
        let out = out.into_inner();
        if out.len() <= MAX_PNG {
            return Ok(out);
        }
        ensure!(side > 32, "The image couldn't be compressed.");
        side /= 2;
    }
}

fn unsupported() -> anyhow::Error {
    anyhow!("Choose a PNG, JPEG, WebP or SVG image.")
}

fn unreadable() -> anyhow::Error {
    anyhow!("The image is damaged or larger than 4096 × 4096 pixels.")
}

fn svg(bytes: &[u8]) -> Result<DynamicImage> {
    ensure!(bytes.len() <= MAX_SVG, "An SVG image can be at most 256 KiB.");
    // No filesystem resources, embedded images, fonts, scripts or network resources.
    let resolvers = resvg::usvg::Resolvers {
        image_href: resvg::usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
    };
    let tree =
        resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default(), &resolvers).map_err(|_| unsupported())?;
    let size = tree.size();
    if size.width() > 4096.0 || size.height() > 4096.0 {
        return Err(unreadable());
    }
    let scale = 256.0 / size.width().max(size.height());
    let pixels = size.scale_by(scale).context("invalid SVG dimensions")?.to_int_size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pixels.width(), pixels.height()).context("cannot render SVG")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    // tiny-skia holds premultiplied RGBA; encoding PNG restores straight alpha.
    Ok(image::load_from_memory_with_format(&pixmap.encode_png()?, ImageFormat::Png)?)
}
