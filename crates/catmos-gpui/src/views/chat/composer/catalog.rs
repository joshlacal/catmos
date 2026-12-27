//! Read-only subset of blue.moji.collection.searchItems and getItem.
//! Only a verified static PNG can leave this module. There is no authenticated
//! client, URL supplied by a result, persisted cache, or outgoing emoji record.
use std::{io::Cursor, time::Duration};

use anyhow::{Result, ensure};
use cid::Cid;
use image::{
    ImageDecoder, Limits,
    codecs::{png::PngDecoder, webp::WebPDecoder},
};
use reqwest::{Client, RequestBuilder, header, redirect};
use serde_json::Value;
use sha2::{Digest, Sha256};

const ORIGIN: &str = "https://moji.blue";
const COLLECTION: &str = "blue.moji.collection.item";
const MAX_RESULTS: usize = 4;
// A few unusable records should not hide valid later results. Bound the
// second lookups and image downloads independently from displayed tiles.
const MAX_CANDIDATES: usize = 8;
const PNG_END: &[u8] = b"\0\0\0\0IEND\xaeB`\x82";

pub(super) struct Photo {
    // Local picker and draft review only. Never send the source with the private image.
    pub source: String,
    pub name: String,
    pub description: String,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq)]
struct Item {
    uri: String,
    record: Cid,
    did: String,
    alias: String,
    description: String,
    legacy_formats: bool,
    lookup: String,
    image: Blob,
}

#[derive(Debug, PartialEq)]
struct Blob {
    cid: Cid,
    bytes: usize,
    edge: u32,
    mime: &'static str,
}

// Both record and raw blob identifiers must be canonical CIDv1 SHA-256.
fn identifier(value: &Value, codec: u64) -> Option<Cid> {
    let text = value.as_str()?;
    if text.len() != 59 || !text.starts_with('b') {
        return None;
    }
    let cid = text.parse::<Cid>().ok()?;
    (cid.codec() == codec
        && cid.hash().code() == 0x12
        && cid.hash().size() == 32
        && cid.to_string() == text)
        .then_some(cid)
}

fn blob(value: &Value, edge: u32, mime: &'static str) -> Option<Blob> {
    let bytes = usize::try_from(value["size"].as_u64()?).ok()?;
    if value["$type"] != "blob"
        || value["mimeType"] != mime
        || !(1..=edge as usize * 1000).contains(&bytes)
    {
        return None;
    }
    Some(Blob {
        cid: identifier(&value["ref"]["$link"], 0x55)?,
        bytes,
        edge,
        mime,
    })
}

fn clean_text(text: &str) -> bool {
    !text.chars().any(|ch| {
        ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn allowed(value: &Value) -> bool {
    value
        .get("labels")
        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        && value.get("adultOnly").is_none_or(|v| v == false)
}

// Deliberately skip noncanonical aliases, international record keys and DID
// methods outside this subset. No interpolated field can add a URL component.
fn item(view: &Value) -> Option<Item> {
    if !allowed(view)
        || view["adultOnly"] != false
        || view["$type"] != "blue.moji.collection.item#itemView"
    {
        return None;
    }
    let did = view["did"].as_str()?;
    let plc = did.strip_prefix("did:plc:")?;
    let alias = view["name"].as_str()?;
    let key = alias.strip_prefix(':')?.strip_suffix(':')?;
    if plc.len() != 24
        || !plc
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        || !(1..=64).contains(&key.len())
        || key.starts_with('.')
        || key.ends_with('.')
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return None;
    }
    let uri = view["uri"].as_str()?;
    let rkey = uri.strip_prefix(&format!("at://{did}/{COLLECTION}/"))?;
    // Imported records can have an opaque key unrelated to the display name.
    // Use that exact key for getItem and still compare the full returned item.
    let lookup = if rkey == key {
        alias
    } else {
        let id = rkey.strip_prefix("nagi_")?;
        if id.len() != 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return None;
        }
        rkey
    };
    let description = match view.get("alt") {
        None => alias,
        Some(alt) => {
            let text = alt.as_str()?;
            if text.len() > 1024 || !clean_text(text) {
                return None;
            }
            if text.trim().is_empty() {
                alias
            } else {
                text.trim()
            }
        }
    };
    let formats = &view["formats"];
    let legacy_formats = match formats["$type"].as_str()? {
        "blue.moji.collection.item#formats_v0" => true,
        "blue.moji.collection.item#formats_v1" => false,
        _ => return None,
    };
    let mut image = match formats.get("png_128") {
        Some(png) => blob(png, 128, "image/png")?,
        None => blob(&formats["webp_128"], 128, "image/webp")?,
    };
    if let Some(stickers) = view.get("stickerFormats").filter(|v| !v.is_null()) {
        if stickers["$type"] != "blue.moji.collection.item#stickerFormats_v0" {
            return None;
        }
        if let Some(full) = stickers.get("png_512") {
            image = blob(full, 512, "image/png")?;
        }
    }
    Some(Item {
        uri: uri.into(),
        legacy_formats,
        lookup: lookup.into(),
        record: identifier(&view["cid"], 0x71)?,
        did: did.into(),
        alias: alias.into(),
        description: description.into(),
        image,
    })
}

impl Item {
    fn matches(&self, detail: &Value) -> bool {
        allowed(detail) && detail["uri"] == self.uri && item(&detail["item"]).as_ref() == Some(self)
    }

    fn verify(self, bytes: Vec<u8>) -> Result<Photo> {
        ensure!(
            bytes.len() == self.image.bytes
                && self.image.cid.hash().digest() == &Sha256::digest(&bytes)[..]
        );
        let mut limits = Limits::default();
        limits.max_image_width = Some(self.image.edge);
        limits.max_image_height = Some(self.image.edge);
        limits.max_alloc = Some(4 * 1024 * 1024);
        // Always normalize pixels to a fresh PNG. The picker never sees a raw
        // legacy blob, animated stream, or ancillary metadata.
        let pixels = match self.image.mime {
            "image/png" => {
                ensure!(bytes.ends_with(PNG_END));
                let decoder = PngDecoder::with_limits(Cursor::new(&bytes), limits)?;
                let (w, h) = decoder.dimensions();
                ensure!(w.min(h) > 0 && w.max(h) <= self.image.edge && !decoder.is_apng()?);
                image::DynamicImage::from_decoder(decoder)?
            }
            "image/webp" => {
                ensure!(
                    bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
                );
                ensure!(u32::from_le_bytes(bytes[4..8].try_into()?) as usize == bytes.len() - 8);
                let mut decoder = WebPDecoder::new(Cursor::new(&bytes))?;
                let (w, h) = decoder.dimensions();
                ensure!(w.min(h) > 0 && w.max(h) <= self.image.edge && !decoder.has_animation());
                decoder.set_limits(limits)?;
                image::DynamicImage::from_decoder(decoder)?
            }
            _ => anyhow::bail!("unsupported image type"),
        }
        .into_rgba8();
        let mut data = Cursor::new(Vec::new());
        pixels.write_to(&mut data, image::ImageFormat::Png)?;
        Ok(Photo {
            source: self.did,
            name: self.alias,
            description: self.description,
            data: data.into_inner(),
        })
    }
}

async fn download(request: RequestBuilder, mime: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = request.header(header::ACCEPT, mime).send().await?;
    ensure!(
        response.status() == 200
            && response
                .content_length()
                .is_none_or(|size| size <= limit as u64)
    );
    ensure!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|t| t.to_str().ok())
            .and_then(|t| t.split(';').next())
            == Some(mime)
    );
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - data.len());
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn resolve(client: &Client, candidate: Item) -> Result<Photo> {
    let request = client
        .get(format!("{ORIGIN}/xrpc/blue.moji.collection.getItem"))
        .query(&[("repo", &candidate.did), ("name", &candidate.lookup)]);
    let detail: Value =
        serde_json::from_slice(&download(request, "application/json", 64_000).await?)?;
    ensure!(candidate.matches(&detail));
    let request = client.get(format!(
        "{ORIGIN}/img/{}/{}",
        candidate.did, candidate.image.cid
    ));
    let bytes = download(request, candidate.image.mime, candidate.image.bytes).await?;
    candidate.verify(bytes)
}

pub(super) fn valid_query(query: &str) -> bool {
    (1..=100).contains(&query.trim().len()) && clean_text(query)
}

pub(super) struct Results {
    pub photos: Vec<Photo>,
    pub matched: bool,
}

pub(super) async fn search(query: &str, demo: bool) -> Result<Results> {
    ensure!(valid_query(query));
    if demo {
        let matched = "catbird".contains(&query.trim().to_ascii_lowercase());
        let photos = if matched {
            vec![Photo {
                source: "Bundled sample".into(),
                name: ":catbird:".into(),
                description: "Catbird mascot".into(),
                data: include_bytes!("../../../../assets/icons/128x128.png").to_vec(),
            }]
        } else {
            Vec::new()
        };
        return Ok(Results { photos, matched });
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(14);
    let client = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .referer(false)
        .timeout(Duration::from_secs(6))
        .build()?;
    let request = client
        .get(format!("{ORIGIN}/xrpc/blue.moji.collection.searchItems"))
        .query(&[("q", query.trim()), ("limit", "20")]);
    let page: Value =
        serde_json::from_slice(&download(request, "application/json", 256_000).await?)?;
    ensure!(allowed(&page));
    let views = page["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing items"))?;
    ensure!(views.len() <= 20);
    let candidates = views.iter().filter_map(item).take(MAX_CANDIDATES);
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for candidate in candidates {
        let cid = candidate.image.cid;
        if seen.contains(&cid) {
            continue;
        }
        let Ok(attempt) = tokio::time::timeout_at(deadline, resolve(&client, candidate)).await
        else {
            break; // Keep already verified images if a later lookup runs out of time.
        };
        if let Ok(photo) = attempt {
            // A rejected result must not hide a later, verifiable source.
            seen.insert(cid);
            results.push(photo);
            if results.len() == MAX_RESULTS {
                break;
            }
        }
    }
    Ok(Results {
        photos: results,
        matched: !views.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &[u8] = include_bytes!("../../../../assets/icons/128x128.png");

    fn view(bytes: &[u8]) -> Value {
        let hash = cid::multihash::Multihash::wrap(0x12, &Sha256::digest(bytes)).unwrap();
        let did = "did:plc:abcdefghijklmnopqrstuvwx";
        json!({
            "$type":"blue.moji.collection.item#itemView",
            "did":did,"uri":format!("at://{did}/{COLLECTION}/bird"), "name":":bird:",
            "cid":Cid::new_v1(0x71, hash).to_string(), "alt":"A bird", "adultOnly":false,
            "formats":{"$type":"blue.moji.collection.item#formats_v1","png_128":{
                "$type":"blob","size":bytes.len(),"mimeType":"image/png",
                "ref":{"$link":Cid::new_v1(0x55,hash).to_string()}
            }}
        })
    }

    #[test]
    fn detail_must_repeat_unlabelled_identity_and_blob() {
        let valid = view(SAMPLE);
        let candidate = item(&valid).unwrap();
        let detail = json!({"uri":valid["uri"], "item":valid});
        assert!(candidate.matches(&detail));
        for (key, bad) in [
            ("uri", json!("at://other")),
            ("name", json!(":dog:")),
            ("adultOnly", json!(true)),
            ("adultOnly", json!("false")),
            ("labels", json!([{"val":"warn"}])),
            ("labels", Value::Null),
            ("did", json!("did:plc:bad/path")),
            ("alt", json!("bad\u{202e}")),
            ("cid", json!("invalid")),
        ] {
            let mut changed = detail.clone();
            changed["item"][key] = bad;
            assert!(!candidate.matches(&changed), "{key}");
        }
        let mut changed = detail;
        changed["item"]["formats"]["png_128"]["ref"]["$link"] =
            view(b"other")["formats"]["png_128"]["ref"]["$link"].clone();
        assert!(!candidate.matches(&changed));
        assert!(!valid_query("  "));
        assert!(!valid_query(&"x".repeat(101)));
    }

    #[test]
    fn imported_webp_needs_the_same_key_identity_and_verified_static_pixels() {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(96, 64)
            .write_to(&mut out, image::ImageFormat::WebP)
            .unwrap();
        let bytes = out.into_inner();
        let key = "nagi_0123456789abcdef0123456789abcdef";
        let legacy = |bytes: &[u8]| {
            let mut v = view(bytes);
            v["uri"] = json!(format!(
                "at://did:plc:abcdefghijklmnopqrstuvwx/{COLLECTION}/{key}"
            ));
            let mut webp = v["formats"]["png_128"].take();
            webp["mimeType"] = json!("image/webp");
            v["formats"] = json!({
                "$type":"blue.moji.collection.item#formats_v0","webp_128":webp
            });
            v
        };
        let mut v = legacy(&bytes);
        let candidate = item(&v).unwrap();
        assert_eq!(candidate.lookup, key);
        let mut dotted = v.clone();
        dotted["name"] = json!(":little.bird:");
        assert_eq!(item(&dotted).unwrap().lookup, key);
        dotted["name"] = json!(":..:");
        assert!(item(&dotted).is_none());
        let mut detail = json!({"uri":v["uri"], "item":v});
        assert!(candidate.matches(&detail));
        detail["item"]["formats"]["$type"] = json!("blue.moji.collection.item#formats_v1");
        assert!(!candidate.matches(&detail));
        detail["item"] = v.clone();
        detail["item"]["name"] = json!(":another:");
        assert!(!candidate.matches(&detail));
        let photo = candidate.verify(bytes.clone()).unwrap();
        assert_eq!(photo.name, ":bird:");
        assert_eq!(photo.source, "did:plc:abcdefghijklmnopqrstuvwx");
        assert_eq!(photo.description, "A bird");
        assert_eq!(
            image::guess_format(&photo.data).unwrap(),
            image::ImageFormat::Png
        );
        assert!(item(&v).unwrap().verify(SAMPLE.to_vec()).is_err());
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(item(&legacy(&trailing)).unwrap().verify(trailing).is_err());
        for bad in [
            "another",
            "nagi_123",
            "../bird",
            "xn--bird",
            "nagi_0123456789abcdef0123456789abcde/",
        ] {
            v["uri"] = json!(format!(
                "at://did:plc:abcdefghijklmnopqrstuvwx/{COLLECTION}/{bad}"
            ));
            assert!(item(&v).is_none());
        }
        let mut wide = Cursor::new(Vec::new());
        image::RgbaImage::new(129, 1)
            .write_to(&mut wide, image::ImageFormat::WebP)
            .unwrap();
        let wide = wide.into_inner();
        assert!(item(&legacy(&wide)).unwrap().verify(wide).is_err());
    }

    #[test]
    fn smaller_static_images_and_absent_optional_stickers_are_usable() {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(96, 64)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        let bytes = out.into_inner();
        let mut v = view(&bytes);
        v["stickerFormats"] = Value::Null;
        let inline = item(&v).unwrap();
        assert_eq!(inline.image.edge, 128);
        assert!(inline.verify(bytes.clone()).is_ok());
        v["stickerFormats"] = json!({
            "$type":"blue.moji.collection.item#stickerFormats_v0",
            "png_512":v["formats"]["png_128"]
        });
        let full = item(&v).unwrap();
        assert_eq!(full.image.edge, 512);
        assert!(full.verify(bytes).is_ok());
        v["stickerFormats"]["png_512"]["mimeType"] = json!("image/svg+xml");
        assert!(item(&v).is_none());
    }

    #[test]
    fn verify_content_hash_size_dimensions_and_static_png() {
        let valid = view(SAMPLE);
        let mut forged = SAMPLE.to_vec();
        forged[72] ^= 1;
        assert!(item(&valid).unwrap().verify(forged).is_err());
        assert!(item(&valid).unwrap().verify(SAMPLE.to_vec()).is_ok());
        // A one-frame APNG can use image/png and still has animation control.
        // Insert valid acTL and fcTL chunks immediately after IHDR.
        let mut animated = SAMPLE.to_vec();
        let controls = hex::decode(concat!(
            "000000086163544c0000000100000000b42de9a0",
            "0000001a6663544c00000000000000800000008000000000000000000001000a0000e0f0438b",
        ))
        .unwrap();
        animated.splice(33..33, controls);
        assert!(
            PngDecoder::new(Cursor::new(&animated))
                .unwrap()
                .is_apng()
                .unwrap()
        );
        assert!(item(&view(&animated)).unwrap().verify(animated).is_err());
        let mut large = valid.clone();
        large["formats"]["png_128"]["size"] = json!(128001);
        assert!(item(&large).is_none());
        let mut wrong = valid;
        wrong["formats"]["png_128"]["mimeType"] = json!("image/webp");
        assert!(item(&wrong).is_none());
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(129, 1)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        let bytes = out.into_inner();
        assert!(item(&view(&bytes)).unwrap().verify(bytes).is_err());
        let mut bad = b"not a png".to_vec();
        bad.extend(PNG_END);
        assert!(item(&view(&bad)).unwrap().verify(bad).is_err());
    }

    #[tokio::test]
    #[ignore = "explicit anonymous read from moji.blue"]
    async fn anonymous_catalog_cat() {
        let photos = search("cat", false).await.unwrap().photos;
        assert!(!photos.is_empty() && photos.len() <= MAX_RESULTS);
        for photo in photos {
            assert_eq!(
                image::guess_format(&photo.data).unwrap(),
                image::ImageFormat::Png
            );
            println!("Verified static image {}", photo.name);
        }
    }

    #[tokio::test]
    #[ignore = "explicit anonymous read from moji.blue"]
    async fn anonymous_catalog() {
        let photos = search("heart", false).await.unwrap().photos;
        assert!(!photos.is_empty() && photos.len() <= MAX_RESULTS);
        println!("Verified {} static images", photos.len());
    }
}
