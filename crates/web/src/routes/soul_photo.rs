//! Avatar photo upload, serve, and delete (`/api/souls/{id}/photo`).
//! Validates magic bytes and header dimensions strictly (PNG/JPEG/WebP, <= 256×256 px, <= 1 MiB).

use super::*;

pub(crate) const MAX_AVATAR_BYTES: usize = 1_048_576;
pub(crate) const MAX_AVATAR_DIM: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AvatarFormat {
    Png,
    Jpeg,
    Webp,
}

impl AvatarFormat {
    fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

/// Validates image format by magic bytes and reads `(width, height)` from headers without decoding.
pub(crate) fn validate_avatar_bytes(bytes: &[u8]) -> Result<(AvatarFormat, u32, u32), &'static str> {
    if bytes.is_empty() {
        return Err("empty_image");
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err("image_too_large");
    }
    let (fmt, w, h) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (w, h) = parse_png_dims(bytes).ok_or("invalid_image")?;
        (AvatarFormat::Png, w, h)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let (w, h) = parse_jpeg_dims(bytes).ok_or("invalid_image")?;
        (AvatarFormat::Jpeg, w, h)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let (w, h) = parse_webp_dims(bytes).ok_or("invalid_image")?;
        (AvatarFormat::Webp, w, h)
    } else {
        return Err("unsupported_image_format");
    };
    if w == 0 || h == 0 || w > MAX_AVATAR_DIM || h > MAX_AVATAR_DIM {
        return Err("image_dimensions_too_large");
    }
    Ok((fmt, w, h))
}

fn parse_png_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || &b[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
    Some((w, h))
}

fn parse_jpeg_dims(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            return None;
        }
        while i < b.len() && b[i] == 0xFF {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let marker = b[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > b.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > b.len() {
            return None;
        }
        if matches!(marker, 0xC0..=0xC3) {
            if seg_len < 7 {
                return None;
            }
            let h = u16::from_be_bytes([b[i + 3], b[i + 4]]) as u32;
            let w = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

fn parse_webp_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 30 {
        return None;
    }
    let chunk = &b[12..16];
    match chunk {
        b"VP8X" => {
            let w = 1 + (b[24] as u32 | ((b[25] as u32) << 8) | ((b[26] as u32) << 16));
            let h = 1 + (b[27] as u32 | ((b[28] as u32) << 8) | ((b[29] as u32) << 16));
            Some((w, h))
        }
        b"VP8L" if b[20] == 0x2F => {
            let bits = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        b"VP8 " if b.len() >= 30 && b[23..26] == [0x9D, 0x01, 0x2A] => {
            let w = (u16::from_le_bytes([b[26], b[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([b[28], b[29]]) & 0x3FFF) as u32;
            Some((w, h))
        }
        _ => None,
    }
}

fn avatars_dir(owner: &GatewayOwner) -> std::path::PathBuf {
    owner.data_dir().join("avatars")
}

fn safe_soul_key(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn find_existing_avatar(dir: &std::path::Path, safe_id: &str) -> Option<(std::path::PathBuf, AvatarFormat)> {
    for fmt in [AvatarFormat::Png, AvatarFormat::Jpeg, AvatarFormat::Webp] {
        let p = dir.join(format!("{safe_id}.{}", fmt.ext()));
        if p.is_file() {
            return Some((p, fmt));
        }
    }
    None
}

fn update_soul_look_photo(s: &AppState, id: &str, photo: Option<&str>) -> Result<(), Response> {
    let cur = s
        .owner
        .souls_get(&json!({ "soul_id": id }))
        .map_err(|e| admin_err(&e))?;
    let epoch = cur.get("epoch").and_then(Value::as_u64).unwrap_or(0);
    let mut look = cur
        .get("config")
        .and_then(|c| c.get("look"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| {
            let mut m = Map::new();
            m.insert("icon".to_owned(), json!("bot"));
            m.insert("color".to_owned(), json!("#4f46e5"));
            m
        });
    match photo {
        Some(url) => {
            look.insert("photo".to_owned(), json!(url));
        }
        None => {
            look.remove("photo");
        }
    }
    let patch = json!({
        "soul_id": id,
        "expected_epoch": epoch,
        "idempotency_key": format!("photo-{}", &crate::auth::random_hex_32()[..12]),
        "config_patch": { "look": Value::Object(look) },
    });
    s.owner.souls_update(&patch).map_err(|e| admin_err(&e))?;
    Ok(())
}

pub async fn soul_photo_upload_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    if !s.owner.soul_routable_known(&id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let (fmt, width, height) = match validate_avatar_bytes(&body) {
        Ok(v) => v,
        Err(code) => return err_json(StatusCode::BAD_REQUEST, code),
    };
    let dir = avatars_dir(&s.owner);
    if std::fs::create_dir_all(&dir).is_err() {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "io_error");
    }
    let safe_id = safe_soul_key(&id);
    for old_fmt in [AvatarFormat::Png, AvatarFormat::Jpeg, AvatarFormat::Webp] {
        let old = dir.join(format!("{safe_id}.{}", old_fmt.ext()));
        if old.is_file() {
            let _ = std::fs::remove_file(old);
        }
    }
    let dest = dir.join(format!("{safe_id}.{}", fmt.ext()));
    let tmp = dir.join(format!("{safe_id}.{}.tmp", fmt.ext()));
    if std::fs::write(&tmp, &body).is_err() || std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "io_error");
    }
    let hash = &sha256_hex(&body)[..12];
    let photo_url = format!("/api/souls/{id}/photo?v={hash}");
    if let Err(resp) = update_soul_look_photo(&s, &id, Some(&photo_url)) {
        return resp;
    }
    ok_json(json!({
        "ok": true,
        "soul_id": id,
        "photo": photo_url,
        "content_type": fmt.content_type(),
        "width": width,
        "height": height,
    }))
}

pub async fn soul_photo_get_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let dir = avatars_dir(&s.owner);
    let safe_id = safe_soul_key(&id);
    let Some((path, fmt)) = find_existing_avatar(&dir, &safe_id) else {
        return err_json(StatusCode::NOT_FOUND, "photo_not_found");
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "io_error");
    };
    let etag = format!("\"{}\"", &sha256_hex(&bytes)[..16]);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(fmt.content_type())),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            ),
            (
                header::ETAG,
                HeaderValue::from_str(&etag).unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
            ),
        ],
        bytes,
    )
        .into_response()
}

pub async fn soul_photo_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !s.owner.soul_routable_known(&id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let dir = avatars_dir(&s.owner);
    let safe_id = safe_soul_key(&id);
    for fmt in [AvatarFormat::Png, AvatarFormat::Jpeg, AvatarFormat::Webp] {
        let p = dir.join(format!("{safe_id}.{}", fmt.ext()));
        if p.is_file() {
            let _ = std::fs::remove_file(p);
        }
    }
    if let Err(resp) = update_soul_look_photo(&s, &id, None) {
        return resp;
    }
    ok_json(json!({ "ok": true, "soul_id": id }))
}
