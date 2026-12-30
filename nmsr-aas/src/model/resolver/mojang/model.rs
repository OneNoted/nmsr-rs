use crate::error::{MojangRequestError, MojangRequestResult};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Deserialize, Debug)]
pub struct GameProfileTextureMetadata {
    model: String,
}

impl GameProfileTextureMetadata {
    fn is_slim(&self) -> bool {
        self.model == "slim"
    }
}

#[derive(Deserialize, Debug)]
pub struct GameProfileTexture {
    #[serde(deserialize_with = "texture_url")]
    url: url::Url,
    metadata: Option<GameProfileTextureMetadata>,
}

fn texture_url<'de, D: Deserializer<'de>>(deserializer: D) -> Result<url::Url, D::Error> {
    let raw = String::deserialize(deserializer)?;
    let mut url = url::Url::parse(&raw).map_err(serde::de::Error::custom)?;
    if url.host_str() == Some("textures.minecraft.net") && url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|()| serde::de::Error::custom("Invalid texture URL"))?;
    }
    Ok(url)
}

impl GameProfileTexture {
    #[must_use]
    pub fn is_slim(&self) -> bool {
        self.metadata
            .as_ref()
            .is_some_and(GameProfileTextureMetadata::is_slim)
    }

    #[must_use]
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    pub fn checked_url(&self, server: &str) -> MojangRequestResult<&str> {
        let origin = &self.url[..url::Position::BeforePath];
        if origin == crate::config::DEFAULT_TEXTURES_SERVER
            || (matches!(self.url.scheme(), "http" | "https")
                && self.url.username().is_empty()
                && self.url.password().is_none()
                && self.url.origin() == url::Url::parse(server)?.origin())
        {
            return Ok(self.url());
        }
        Err(MojangRequestError::InvalidTextureUrlError(
            self.url.to_string(),
        ))
    }

    pub fn hash(&self) -> MojangRequestResult<&str> {
        self.url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .map(|s| s.strip_suffix(".png").unwrap_or(s))
            .filter(|s| {
                !matches!(*s, "" | "." | "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
            .ok_or_else(|| MojangRequestError::InvalidTextureUrlError(self.url.to_string()))
    }
}

#[derive(Deserialize, Debug)]
pub struct GameProfileTextures {
    textures: HashMap<String, GameProfileTexture>,
}

impl GameProfileTextures {
    const SKIN_KEY: &'static str = "SKIN";
    const CAPE_KEY: &'static str = "CAPE";

    #[must_use]
    pub fn skin(&self) -> Option<&GameProfileTexture> {
        self.textures.get(Self::SKIN_KEY)
    }

    #[must_use]
    pub fn cape(&self) -> Option<&GameProfileTexture> {
        self.textures.get(Self::CAPE_KEY)
    }
}

#[derive(Deserialize)]
struct GameProfileProperty {
    name: String,
    value: String,
}

#[derive(Deserialize, Debug)]
pub struct GameProfile {
    #[serde(deserialize_with = "from_properties")]
    properties: HashMap<String, Value>,
}

impl GameProfile {
    const TEXTURES_KEY: &'static str = "textures";

    pub fn textures(&self) -> MojangRequestResult<GameProfileTextures> {
        let textures = self
            .properties
            .get(Self::TEXTURES_KEY)
            .ok_or(MojangRequestError::MissingTexturesPropertyError)?;

        serde_json::from_value(textures.clone())
            .map_err(MojangRequestError::InvalidTexturesPropertyError)
    }
}

fn from_properties<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, Value>, D::Error> {
    let value: Vec<GameProfileProperty> = Deserialize::deserialize(deserializer)?;
    let mut map = HashMap::new();

    for property in value {
        if property.name != GameProfile::TEXTURES_KEY {
            continue;
        }

        let decoded = STANDARD
            .decode(property.value)
            .map_err(serde::de::Error::custom)?;

        let value = serde_json::from_slice(&decoded).map_err(serde::de::Error::custom)?;

        map.insert(property.name, value);
    }

    Ok(map)
}

#[derive(Deserialize, Debug)]
pub struct UsernameToUuidResponse {
    id: Uuid,
}

impl UsernameToUuidResponse {
    pub fn id(&self) -> Uuid {
        self.id
    }
}

#[cfg(test)]
pub mod test {

    #[test]
    fn owo() {
        let input = r#"{
            "id" : "4566e69fc90748ee8d71d7ba5aa00d20",
            "name" : "Thinkofdeath",
            "properties" : [ {
              "name" : "textures",
              "value" : "ewogICJ0aW1lc3RhbXAiIDogMTY5MjM1NDc4OTc1NCwKICAicHJvZmlsZUlkIiA6ICI0NTY2ZTY5ZmM5MDc0OGVlOGQ3MWQ3YmE1YWEwMGQyMCIsCiAgInByb2ZpbGVOYW1lIiA6ICJUaGlua29mZGVhdGgiLAogICJ0ZXh0dXJlcyIgOiB7CiAgICAiU0tJTiIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvNzRkMWUwOGIwYmI3ZTlmNTkwYWYyNzc1ODEyNWJiZWQxNzc4YWM2Y2VmNzI5YWVkZmNiOTYxM2U5OTExYWU3NSIKICAgIH0sCiAgICAiQ0FQRSIgOiB7CiAgICAgICJ1cmwiIDogImh0dHA6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvYjBjYzA4ODQwNzAwNDQ3MzIyZDk1M2EwMmI5NjVmMWQ2NWExM2E2MDNiZjY0YjE3YzgwM2MyMTQ0NmZlMTYzNSIKICAgIH0KICB9Cn0="
            } ],
            "profileActions" : [ ]
          }"#;

        let profile: super::GameProfile = serde_json::from_str(input).unwrap();

        let textures = profile.textures().unwrap();

        println!("{profile:?}");
        println!("{:?}", textures.skin());
        println!("{:?}", textures.cape());
    }

    #[test]
    fn invalid_symbol() {
        let input = r#"{"id":"297e3f89567945a594b9bcb0924f7582","name":"Iky_Max_","properties":[{"name":"textures","value":"eyJ0aW1lc3RhbXAiOjE3MTM2MTMxOTc0MDksInByb2ZpbGVJZCI6IjI5N2UzZjg5NTY3OTQ1YTU5NGI5YmNiMDkyNGY3NTgyIiwicHJvZmlsZU5hbWUiOiJJa3lfTWF4XyIsImlzUHVibGljIjp0cnVlLCJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vYXV0aHRlc3QubHNtcC5zaXRlL3RleHR1cmVzLzRlZjlkM2EwNDQzMzhiMzg1ZDdjOTI4MmNhNDAzNmE2MWM3ODdlY2U1OTBlZDgxMTI3NTE0OGMwZDZlNDFlZDQifSwiQ0FQRSI6eyJ1cmwiOiJodHRwczovL2F1dGh0ZXN0LmxzbXAuc2l0ZS90ZXh0dXJlcy9lZTQ3ZmI4NmRlNmQwZmU2OGQwZjAwNzhkODVhNjM4MWZmYzVmYmRlZTZjMmQ2MWQzN2ZiYzNlM2VjMTY1NzIwIn19fQ=="},{"name":"uploadableTextures","value":"skin,cape"}]}"#;

        let profile: super::GameProfile = serde_json::from_str(input).unwrap();

        let textures = profile.textures().unwrap();

        println!("{profile:?}");
        println!("{:?}", textures.skin());
        println!("{:?}", textures.cape());
    }
}

#[cfg(test)]
mod texture_tests {
    use super::*;

    #[test]
    fn official_textures_use_https() {
        let texture: GameProfileTexture =
            serde_json::from_str(r#"{"url":"http://textures.minecraft.net/texture/abc"}"#).unwrap();
        assert_eq!(texture.url(), "https://textures.minecraft.net/texture/abc");
    }

    #[test]
    fn texture_id_excludes_query_parameters() {
        let texture: GameProfileTexture =
            serde_json::from_str(r#"{"url":"https://example.org/abc.png?size=64"}"#).unwrap();
        assert_eq!(texture.hash().unwrap(), "abc");
        assert!(texture.checked_url("https://example.org").is_ok());
        assert!(texture.checked_url("https://example.com").is_err());
    }
}
