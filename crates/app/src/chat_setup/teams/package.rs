use super::*;
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Developer {
    /// Publisher shown in the tenant app catalog (up to 32 characters).
    #[arg(long = "developer-name")]
    pub name: String,
    #[arg(long)]
    pub website_url: String,
    #[arg(long)]
    pub privacy_url: String,
    #[arg(long = "terms-url")]
    pub terms_of_use_url: String,
}

pub(super) struct App {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub developer: Developer,
    pub version: String,
}

impl App {
    fn manifest(&self) -> Result<Value> {
        ensure!(
            !self.id.is_nil() && !self.bot_id.is_nil(),
            "app and bot IDs must be nonzero"
        );
        let name = &self.developer.name;
        ensure!(
            !name.is_empty()
                && name.trim() == name
                && name.encode_utf16().count() <= 32
                && !name.chars().any(char::is_control),
            "invalid publisher name"
        );
        for url in [
            &self.developer.website_url,
            &self.developer.privacy_url,
            &self.developer.terms_of_use_url,
        ] {
            public_url(url)?;
            ensure!(url.len() <= 2048, "developer URL too long");
        }
        ensure!(
            self.version.split('.').count() == 3
                && self
                    .version
                    .split('.')
                    .all(|part| part.parse::<u32>().is_ok_and(|n| n.to_string() == part)),
            "use a numeric app version such as 1.0.0"
        );
        let commands = [
            (
                "openemployee_connection",
                "Show connection IDs",
                "Find your own IDs for setup in the bot's personal chat.",
            ),
            (
                "openemployee_inbox",
                "Open my inbox",
                "Review assigned tasks and submit evidence.",
            ),
            (
                "openemployee_rounds",
                "Check team rounds",
                "Check progress and overdue assignments for your team.",
            ),
            (
                "openemployee_verify",
                "Verify my identity",
                "Get a private verification code for your work desk.",
            ),
        ]
        .map(|(id, title, description)| {
            json!({
                "id":id, "title":title, "description":description,
                "type":"action", "fetchTask":true, "context":["compose"]
            })
        });
        Ok(json!({
            "$schema":"https://developer.microsoft.com/json-schemas/teams/v1.31/MicrosoftTeams.schema.json",
            "manifestVersion":"1.31", "version": self.version, "id":self.id,
            "developer": self.developer,
            "name":{"short":"OpenEmployee"},
            "description":{
                "short":"Request work, check your inbox and follow team rounds.",
                "full":"Message an authorized OpenEmployee worker from Teams. Open your inbox to review tasks, check progress on team rounds or verify your work desk identity. Your organization manages access."
            },
            "icons":{"color":"color.png","outline":"outline.png"},
            "accentColor":"#064C42",
            "bots":[{"botId":self.bot_id,"scopes":["personal"],"isNotificationOnly":false,"supportsFiles":false}],
            "composeExtensions":[{"botId":self.bot_id,"commands":commands,
                "composeExtensionType":"botBased","canUpdateConfiguration":false}]
        }))
    }

    pub fn zip(&self) -> Result<Vec<u8>> {
        self.bundle().map(|(_, bytes)| bytes)
    }

    pub(super) fn bundle(&self) -> Result<(Value, Vec<u8>)> {
        let manifest = self.manifest()?;
        let document = serde_json::to_vec_pretty(&manifest)?;
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(zip::DateTime::default())
            .unix_permissions(0o644);
        for (path, bytes) in [
            ("manifest.json", document),
            ("color.png", icon(false)?),
            ("outline.png", icon(true)?),
        ] {
            zip.start_file(path, options)?;
            zip.write_all(&bytes)?;
        }
        Ok((manifest, zip.finish()?.into_inner()))
    }
}

// An open ring with a crossbar, on a 20-unit grid. The color mark stays
// inside Teams' central 120px safe area. Rasterize with 4x edge sampling.
fn icon(outline: bool) -> Result<Vec<u8>> {
    let (size, extent) = if outline {
        (32u32, 24.0)
    } else {
        (192u32, 120.0)
    };
    let mut image = Vec::new();
    for row in 0..size {
        for col in 0..size {
            let coord = |p: u32, s: u32| {
                ((p as f64 + (s as f64 + 0.5) / 4.0) - size as f64 / 2.0) * 20.0 / extent
            };
            let mut ink = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let (x, y) = (coord(col, sx), coord(row, sy));
                    let r = x * x + y * y;
                    if ((45.0..=100.0).contains(&r) && !(x > 0.0 && y > 1.5 && y < 4.8))
                        || (r <= 100.0 && y.abs() <= 1.5)
                    {
                        ink += 1;
                    }
                }
            }
            let mix = |base: u32| (base + (255 - base) * ink / 16) as u8;
            let pixel = if outline {
                [255, 255, 255, mix(0)]
            } else {
                [mix(6), mix(76), mix(66), 255]
            };
            image.extend(pixel);
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&image)?;
    Ok(bytes)
}
