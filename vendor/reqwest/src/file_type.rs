//! The media type of a file, going by its name.

use std::path::Path;

use mime::Mime;

pub(crate) fn of(path: &Path) -> Mime {
    guess_mime(path)
        .parse()
        .unwrap_or(mime::APPLICATION_OCTET_STREAM)
}

/// Knows the kinds of file that are commonly uploaded; the rest are plain bytes.
fn guess_mime(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "aac" => "audio/aac",
        "apng" => "image/apng",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "csv" => "text/csv",
        "flac" => "audio/flac",
        "gif" => "image/gif",
        "gz" => "application/gzip",
        "htm" | "html" => "text/html",
        "ico" => "image/x-icon",
        "jpeg" | "jpg" => "image/jpeg",
        "json" => "application/json",
        "log" | "txt" => "text/plain",
        "m4a" => "audio/m4a",
        "md" => "text/markdown",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "oga" | "ogg" | "opus" => "audio/ogg",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "tar" => "application/x-tar",
        "toml" => "text/x-toml",
        "wav" => "audio/wav",
        "weba" => "audio/webm",
        "webm" => "video/webm",
        "webp" => "image/webp",
        "xml" => "text/xml",
        "yaml" | "yml" => "text/x-yaml",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_decides_whatever_its_case() {
        assert_eq!(of(Path::new("a/cover.PNG")), mime::IMAGE_PNG);
        assert_eq!(of(Path::new("logo.svg")), mime::IMAGE_SVG);
        for unknown in ["", "png", ".png", "a.png.exe"] {
            assert_eq!(of(Path::new(unknown)), mime::APPLICATION_OCTET_STREAM);
        }
    }
}
