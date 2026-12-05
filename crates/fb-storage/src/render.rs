//! Image transformations, as Supabase serves them: `/render/image/public|authenticated|sign/{bucket}/{path}` with
//! `width`, `height`, `resize` (`cover`, `contain`, `fill`), `quality` (20-100) and `format` (`origin` keeps the
//! stored format; with none, a PNG, GIF or WebP goes out as WebP to clients that accept it). Who may read a
//! transformed image is who may read the file. Each variant is made once and kept in the backend beside its file
//! (`renders/<version>/<key>`), so it is removed with the file's bytes.
//!
//! Pure Rust (the `image` crate): JPEG, PNG, WebP and GIF in; JPEG, PNG, WebP (lossless) and GIF out. AVIF is
//! not made: its only pure-Rust encoder (rav1e) is too heavy to build into the server.

use crate::objects::not_modified;
use crate::{PREFIX, Res, Storage, StorageError, bytes_at};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bytes::Bytes;
use futures_util::TryStreamExt;
use image::ImageFormat;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// The largest image read, in pixels per side, and the most memory one decode may take.
const MAX_INPUT_SIDE: u32 = 16_384;
const MAX_ALLOC: u64 = 512 * 1024 * 1024;

pub(crate) fn router() -> Router<Storage> {
    let r = |p: &str| format!("{PREFIX}/render/image{p}");
    Router::new()
        .route(&r("/public/{bucket}/{*path}"), get(public))
        .route(&r("/authenticated/{bucket}/{*path}"), get(authenticated))
        .route(&r("/sign/{bucket}/{*path}"), get(signed))
}

/// Where a version's transformed copies are kept.
pub(crate) fn renders_of(version: &str) -> object_store::path::Path {
    object_store::path::Path::from(format!("renders/{version}"))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Resize {
    /// Fills the box, cropping what is outside (the default).
    Cover,
    /// Fits inside the box, keeping the proportions.
    Contain,
    /// Stretches to the box.
    Fill,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Format {
    /// None asked: WebP for clients that accept it when the image is PNG, GIF or WebP; else its own format.
    Auto,
    Origin,
    Webp,
    Png,
    Jpeg,
}

/// A transformation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Opts {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub resize: Resize,
    pub quality: u8,
    pub format: Format,
}

impl Opts {
    fn read(get: impl Fn(&str) -> Option<String>, max: u32) -> Res<Opts> {
        let side = |k: &str| -> Res<Option<u32>> {
            match get(k).filter(|v| !v.trim().is_empty()) {
                None => Ok(None),
                Some(v) => v
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .map(Some)
                    .ok_or_else(|| StorageError::bad(format!("{k}: a number of pixels, 1 to {max}"))),
            }
        };
        let (width, height) = (side("width")?, side("height")?);
        let resize = match get("resize").as_deref().map(str::trim) {
            None | Some("") | Some("cover") => Resize::Cover,
            Some("contain") => Resize::Contain,
            Some("fill") => Resize::Fill,
            Some(o) => return Err(StorageError::bad(format!("resize {o:?}: cover, contain or fill"))),
        };
        let quality = match get("quality").filter(|v| !v.trim().is_empty()) {
            None => 80,
            Some(v) => v
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|q| (20..=100).contains(q))
                .ok_or_else(|| StorageError::bad("quality: 20 to 100"))?,
        };
        let format = match get("format").as_deref().map(|f| f.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") => Format::Auto,
            Some("origin") => Format::Origin,
            Some("webp") => Format::Webp,
            Some("png") => Format::Png,
            Some("jpeg" | "jpg") => Format::Jpeg,
            Some("avif") => {
                return Err(StorageError::bad("format avif is not made by this server: use webp, png, jpeg or origin"));
            }
            Some(o) => return Err(StorageError::bad(format!("format {o:?}: origin, webp, png or jpeg"))),
        };
        Ok(Opts { width, height, resize, quality, format })
    }

    /// From a URL's query.
    pub(crate) fn from_query(q: &HashMap<String, String>, max: u32) -> Res<Opts> {
        Opts::read(|k| q.get(k).cloned(), max)
    }

    /// From `transform` as supabase-js sends it (numbers or text).
    pub(crate) fn from_json(v: &Value, max: u32) -> Res<Opts> {
        Opts::read(
            |k| match &v[k] {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                o => Some(o.to_string()),
            },
            max,
        )
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "width": self.width,
            "height": self.height,
            "resize": match self.resize { Resize::Cover => "cover", Resize::Contain => "contain", Resize::Fill => "fill" },
            "quality": self.quality,
            "format": match self.format {
                Format::Auto => Value::Null,
                Format::Origin => json!("origin"),
                Format::Webp => json!("webp"),
                Format::Png => json!("png"),
                Format::Jpeg => json!("jpeg"),
            },
        })
    }
}

/// The stored format of a file from its type.
fn format_of_mime(mime: &str) -> Option<ImageFormat> {
    match mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::WebP),
        "image/gif" => Some(ImageFormat::Gif),
        _ => None,
    }
}

/// What goes out for an image stored as `origin`.
fn output(origin: ImageFormat, f: Format, h: &HeaderMap) -> ImageFormat {
    match f {
        Format::Origin => origin,
        Format::Webp => ImageFormat::WebP,
        Format::Png => ImageFormat::Png,
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Auto => {
            let webp = h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("image/webp"));
            // the WebP encoder is lossless: a photo (JPEG) stays JPEG, where it is smaller
            if webp && matches!(origin, ImageFormat::Png | ImageFormat::Gif | ImageFormat::WebP) { ImageFormat::WebP } else { origin }
        }
    }
}

fn mime_of(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Gif => "image/gif",
        _ => "application/octet-stream",
    }
}

fn unsupported(why: impl std::fmt::Display) -> StorageError {
    StorageError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_mime_type", format!("this file can't be transformed: {why}"))
}

/// The output size for an image of `iw` x `ih`: one side given keeps the proportions.
fn target(iw: u32, ih: u32, o: &Opts, max: u32) -> Option<(u32, u32)> {
    let scale = |a: u32, b: u32, c: u32| ((u64::from(a) * u64::from(b) + u64::from(c) / 2) / u64::from(c.max(1))).clamp(1, u64::from(max)) as u32;
    match (o.width, o.height) {
        (None, None) => None,
        (Some(w), None) => Some((w, scale(w, ih, iw))),
        (None, Some(h)) => Some((scale(h, iw, ih), h)),
        (Some(w), Some(h)) => Some((w, h)),
    }
}

/// Decodes, resizes and encodes (CPU work: run off the async threads).
fn transform(bytes: &[u8], origin: ImageFormat, out: ImageFormat, o: &Opts, max: u32) -> Res<Vec<u8>> {
    use image::imageops::FilterType;
    let mut r = image::ImageReader::with_format(std::io::Cursor::new(bytes), origin);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_INPUT_SIDE);
    limits.max_image_height = Some(MAX_INPUT_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    r.limits(limits);
    let img = r.decode().map_err(unsupported)?;
    let img = match target(img.width(), img.height(), o, max) {
        None => img,
        Some((w, h)) => match (o.width.is_some() && o.height.is_some(), o.resize) {
            (false, _) | (true, Resize::Fill) => img.resize_exact(w, h, FilterType::Lanczos3),
            (true, Resize::Cover) => img.resize_to_fill(w, h, FilterType::Lanczos3),
            (true, Resize::Contain) => img.resize(w, h, FilterType::Lanczos3),
        },
    };
    let mut buf = Vec::new();
    let alpha = img.color().has_alpha();
    let done = match out {
        ImageFormat::Jpeg => image::DynamicImage::ImageRgb8(img.to_rgb8())
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, o.quality)),
        ImageFormat::Png => {
            let img = if alpha { image::DynamicImage::ImageRgba8(img.to_rgba8()) } else { image::DynamicImage::ImageRgb8(img.to_rgb8()) };
            img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut buf))
        }
        ImageFormat::WebP => {
            let img = if alpha { image::DynamicImage::ImageRgba8(img.to_rgba8()) } else { image::DynamicImage::ImageRgb8(img.to_rgb8()) };
            img.write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut buf))
        }
        ImageFormat::Gif => image::DynamicImage::ImageRgba8(img.to_rgba8()).write_to(&mut std::io::Cursor::new(&mut buf), ImageFormat::Gif),
        f => return Err(unsupported(format!("{f:?} is not written"))),
    };
    done.map_err(|e| StorageError::internal(format!("encoding the image: {e}")))?;
    Ok(buf)
}

impl Storage {
    fn rendering_on(&self) -> Res<()> {
        if self.inner.cfg.image_transformation {
            Ok(())
        } else {
            Err(StorageError::new(StatusCode::NOT_FOUND, "not_found", "image transformations are off on this server (storage.image_transformation)"))
        }
    }

    /// The transformed image of the file `o` as the response.
    async fn render(&self, o: &Value, opts: &Opts, h: &HeaderMap) -> Res<Response> {
        let size = o["size"].as_u64().unwrap_or(0);
        let max_in = self.inner.cfg.image_max_input_bytes;
        if size > max_in {
            return Err(StorageError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("the image is over the {max_in} bytes a transformation reads"),
            ));
        }
        let version = o["version"].as_str().unwrap_or("").to_string();
        let read = || async {
            match self.inner.store.get(&bytes_at(&version)).await {
                Ok(g) => g.bytes().await.map_err(StorageError::internal),
                Err(object_store::Error::NotFound { .. }) => Err(StorageError::not_found("Object")),
                Err(e) => Err(StorageError::internal(e)),
            }
        };
        let mut bytes: Option<Bytes> = None;
        let origin = match format_of_mime(o["mime_type"].as_str().unwrap_or("")) {
            Some(f) => f,
            None => {
                let b = read().await?;
                let f = image::guess_format(&b).map_err(unsupported)?;
                if format_of_mime(mime_of(f)).is_none() {
                    return Err(unsupported(format!("{f:?} images are not read")));
                }
                bytes = Some(b);
                f
            }
        };
        let out = output(origin, opts.format, h);
        let key = {
            let mut s = Sha256::new();
            s.update(opts.to_json().to_string());
            s.update(mime_of(out));
            hex::encode(&s.finalize()[..16])
        };
        let etag = format!("\"{key}\"");
        let changed_s = o["updated_at"].as_i64().unwrap_or(0) / 1000;
        let at = object_store::path::Path::from(format!("renders/{version}/{key}"));
        let mut r = if not_modified(h, &etag, changed_s) {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            let mut r = match self.inner.store.get(&at).await {
                Ok(g) => {
                    let len = g.meta.size;
                    let mut r = Body::from_stream(g.into_stream().map_err(std::io::Error::other)).into_response();
                    r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(len));
                    r
                }
                Err(object_store::Error::NotFound { .. }) => {
                    let _turn = self.inner.renders.acquire().await.map_err(StorageError::internal)?;
                    let b = match bytes.take() {
                        Some(b) => b,
                        None => read().await?,
                    };
                    let (o2, max) = (opts.clone(), self.inner.cfg.image_max_dimension);
                    let made = tokio::task::spawn_blocking(move || transform(&b, origin, out, &o2, max))
                        .await
                        .map_err(StorageError::internal)??;
                    let made = Bytes::from(made);
                    if let Err(e) = self.inner.store.put(&at, made.clone().into()).await {
                        tracing::warn!("storage: keeping a transformed image: {e}");
                    }
                    let len = made.len();
                    let mut r = Body::from(made).into_response();
                    r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(len));
                    r
                }
                Err(e) => return Err(StorageError::internal(e)),
            };
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(mime_of(out)));
            r
        };
        let hs = r.headers_mut();
        if let Ok(v) = HeaderValue::from_str(&etag) {
            hs.insert(header::ETAG, v);
        }
        if let Ok(v) = HeaderValue::from_str(o["cache_control"].as_str().unwrap_or("no-cache")) {
            hs.insert(header::CACHE_CONTROL, v);
        }
        if let Ok(v) = HeaderValue::from_str(&crate::dates::http_date(changed_s)) {
            hs.insert(header::LAST_MODIFIED, v);
        }
        if opts.format == Format::Auto {
            hs.insert(header::VARY, HeaderValue::from_static("Accept"));
        }
        Ok(r)
    }
}

async fn public(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    st.rendering_on()?;
    let opts = Opts::from_query(&q, st.inner.cfg.image_max_dimension)?;
    st.public_bucket(&bucket).await?;
    let o = st.object_admin(&bucket, &name).await?;
    st.render(&o, &opts, &h).await
}

async fn authenticated(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    st.rendering_on()?;
    let opts = Opts::from_query(&q, st.inner.cfg.image_max_dimension)?;
    let who = st.caller(&h).await?;
    let o = st.object(&who, &bucket, &name).await?;
    st.render(&o, &opts, &h).await
}

async fn signed(
    State(st): State<Storage>,
    Path((bucket, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
) -> Res<Response> {
    st.rendering_on()?;
    let c = st.token(&q, "render", &format!("{bucket}/{name}")).await?;
    let opts = Opts::from_json(&c["transform"], st.inner.cfg.image_max_dimension)?;
    let o = st.object_admin(&bucket, &name).await?;
    st.render(&o, &opts, &h).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut buf), ImageFormat::Png).unwrap();
        buf
    }

    fn size_of(b: &[u8]) -> (u32, u32) {
        let i = image::load_from_memory(b).unwrap();
        (i.width(), i.height())
    }

    #[test]
    fn options_are_read_and_checked() {
        let q: HashMap<String, String> =
            [("width", "100"), ("height", "50"), ("resize", "contain"), ("quality", "60"), ("format", "origin")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect();
        let o = Opts::from_query(&q, 2500).unwrap();
        assert_eq!(o, Opts { width: Some(100), height: Some(50), resize: Resize::Contain, quality: 60, format: Format::Origin });
        assert_eq!(Opts::from_json(&o.to_json(), 2500).unwrap(), o, "kept in a token and read back the same");
        assert_eq!(Opts::from_json(&json!({"width": 10}), 2500).unwrap().resize, Resize::Cover);
        for bad in [json!({"width": 0}), json!({"width": 3000}), json!({"quality": 5}), json!({"resize": "zoom"}), json!({"format": "avif"})] {
            assert!(Opts::from_json(&bad, 2500).is_err(), "{bad}");
        }
    }

    #[test]
    fn images_are_resized_and_encoded() {
        let src = png(200, 100);
        let o = |w: Option<u32>, h: Option<u32>, r: Resize| Opts { width: w, height: h, resize: r, quality: 80, format: Format::Origin };
        let out = transform(&src, ImageFormat::Png, ImageFormat::Png, &o(Some(50), None, Resize::Cover), 2500).unwrap();
        assert_eq!(size_of(&out), (50, 25), "one side keeps the proportions");
        let out = transform(&src, ImageFormat::Png, ImageFormat::Png, &o(Some(50), Some(50), Resize::Cover), 2500).unwrap();
        assert_eq!(size_of(&out), (50, 50), "cover fills the box");
        let out = transform(&src, ImageFormat::Png, ImageFormat::Png, &o(Some(50), Some(50), Resize::Contain), 2500).unwrap();
        assert_eq!(size_of(&out), (50, 25), "contain fits inside it");
        let out = transform(&src, ImageFormat::Png, ImageFormat::Png, &o(Some(30), Some(70), Resize::Fill), 2500).unwrap();
        assert_eq!(size_of(&out), (30, 70), "fill stretches");
        let out = transform(&src, ImageFormat::Png, ImageFormat::WebP, &o(Some(20), None, Resize::Cover), 2500).unwrap();
        assert_eq!(image::guess_format(&out).unwrap(), ImageFormat::WebP);
        let out = transform(&src, ImageFormat::Png, ImageFormat::Jpeg, &o(None, Some(10), Resize::Cover), 2500).unwrap();
        assert_eq!((image::guess_format(&out).unwrap(), size_of(&out)), (ImageFormat::Jpeg, (20, 10)));
        assert!(transform(b"not an image", ImageFormat::Png, ImageFormat::Png, &o(Some(5), None, Resize::Cover), 2500).is_err());
    }

    #[test]
    fn webp_goes_to_clients_that_take_it() {
        let mut h = HeaderMap::new();
        assert_eq!(output(ImageFormat::Png, Format::Auto, &h), ImageFormat::Png);
        h.insert(header::ACCEPT, HeaderValue::from_static("image/avif,image/webp,*/*"));
        assert_eq!(output(ImageFormat::Png, Format::Auto, &h), ImageFormat::WebP);
        assert_eq!(output(ImageFormat::Jpeg, Format::Auto, &h), ImageFormat::Jpeg, "photos stay JPEG");
        assert_eq!(output(ImageFormat::Png, Format::Origin, &h), ImageFormat::Png);
    }
}
