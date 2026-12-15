use imagesize::{Compression, ImageType};

pub const IMAGE_MAX_DIMENSION: usize = 16_384;
const IMAGE_MAX_PIXELS: usize = 32_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub mime: &'static str,
    pub width: usize,
    pub height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    NotImage,
    InvalidDimensions,
}

/// Identifies supported raster formats and bounds their dimensions before decoding.
pub fn inspect_raster_image(bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    let mime = match imagesize::image_type(bytes).map_err(|_| ImageError::NotImage)? {
        ImageType::Png => "image/png",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        ImageType::Bmp => "image/bmp",
        ImageType::Ico => "image/x-icon",
        ImageType::Heif(Compression::Av1) => "image/avif",
        ImageType::Heif(_) => "image/heic",
        _ => return Err(ImageError::NotImage),
    };
    let size = imagesize::blob_size(bytes).map_err(|_| ImageError::NotImage)?;
    if size.width == 0
        || size.height == 0
        || size.width > IMAGE_MAX_DIMENSION
        || size.height > IMAGE_MAX_DIMENSION
        || size
            .width
            .checked_mul(size.height)
            .is_none_or(|pixels| pixels > IMAGE_MAX_PIXELS)
    {
        return Err(ImageError::InvalidDimensions);
    }
    Ok(ImageInfo {
        mime,
        width: size.width,
        height: size.height,
    })
}
