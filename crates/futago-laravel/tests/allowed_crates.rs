use std::collections::HashSet;
use std::io::Cursor;

use futago_laravel::ammonia::Builder;
use futago_laravel::image::{ImageFormat, RgbaImage};

#[test]
fn image_encodes_the_formats_koel_writes() {
    let pixel = RgbaImage::from_pixel(2, 2, [200, 30, 30, 255].into());
    for format in [
        ImageFormat::Avif,
        ImageFormat::WebP,
        ImageFormat::Png,
        ImageFormat::Jpeg,
    ] {
        let mut bytes = Cursor::new(Vec::new());
        let image = futago_laravel::image::DynamicImage::ImageRgba8(pixel.clone());
        let image = if format == ImageFormat::Jpeg {
            image.to_rgb8().into()
        } else {
            image
        };
        image.write_to(&mut bytes, format).expect("encode");
        assert!(!bytes.into_inner().is_empty(), "{format:?}");
    }
}

#[test]
fn ammonia_sanitizes_svg_with_an_allowlist() {
    let svg = r#"<svg viewBox="0 0 1 1" onload="alert(1)"><script>alert(1)</script><path d="M0 0"/></svg>"#;
    let clean = Builder::new()
        .tags(HashSet::from(["svg", "path"]))
        .generic_attributes(HashSet::from(["viewbox", "d"]))
        .clean(svg)
        .to_string();

    assert!(clean.contains("<path"), "{clean}");
    assert!(!clean.contains("script") && !clean.contains("onload"), "{clean}");
}
