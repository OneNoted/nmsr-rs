use super::model::GameProfile;
use crate::model::resolver::{default_skins::DefaultSkinResolver, RESOLUTION_DEADLINE};
use crate::{
    config::{
        MojankConfiguration, DEFAULT_TEXTURES_SERVER, DEFAULT_TEXTURES_SERVER_SKIN_URL_TEMPLATE,
    },
    error::{MojangRequestError, MojangRequestResult},
    model::resolver::mojang::model::UsernameToUuidResponse,
    utils::http_client::{NmsrHttpClient, USER_AGENT},
};
use http::{
    uri::{Authority, Scheme},
    Uri,
};
use hyper::{body::Bytes, Method};
use std::{borrow::Cow, sync::Arc};
use tracing::Span;
use uuid::Uuid;

pub struct MojangClient {
    name_lookup_client: NmsrHttpClient,
    session_server_client: NmsrHttpClient,
    mojank_config: Arc<MojankConfiguration>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MojangClientKind {
    SessionServer,
    NameLookup,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MojangTextureRequestType {
    DefaultSkin,
    Skin,
    Cape,
}

impl MojangClient {
    pub fn new(mojank: Arc<MojankConfiguration>) -> MojangRequestResult<Self> {
        let mut user_agent = USER_AGENT.to_owned();
        if let Some(contact) = &mojank.contact_info.as_ref().take_if(|s| !s.is_empty()) {
            user_agent.push_str(" (");
            user_agent.push_str(contact);
            user_agent.push(')');
        }

        Ok(Self {
            session_server_client: NmsrHttpClient::new(
                mojank.session_server_rate_limit,
                mojank.session_server_timeout,
                mojank.session_server_retries,
                &mojank.outgoing_addresses,
                Some(&user_agent),
            ),
            name_lookup_client: NmsrHttpClient::new(
                mojank
                    .username_resolve_rate_limit
                    .unwrap_or(mojank.session_server_rate_limit),
                mojank.session_server_timeout,
                mojank.session_server_retries,
                &mojank.outgoing_addresses,
                Some(&user_agent),
            ),
            mojank_config: mojank,
        })
    }

    pub(crate) async fn do_request(
        &self,
        kind: MojangClientKind,
        url: &str,
        method: Method,
        parent_span: &Span,
        not_found: impl FnOnce() -> MojangRequestError,
    ) -> MojangRequestResult<Bytes> {
        let client = match kind {
            MojangClientKind::SessionServer => &self.session_server_client,
            MojangClientKind::NameLookup => &self.name_lookup_client,
        };

        let request = client.do_request(url, method, parent_span, not_found);
        let Ok(deadline) = RESOLUTION_DEADLINE.try_with(|deadline| *deadline) else {
            return request.await;
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(MojangRequestError::ResolutionTimeout);
        }
        tokio::time::timeout_at(deadline, request)
            .await
            .map_err(|_| MojangRequestError::ResolutionTimeout)?
    }

    pub async fn resolve_name_to_uuid<'a>(&self, name: &'a str) -> MojangRequestResult<Uuid> {
        let url = format!(
            "{mojang_api_server}/users/profiles/minecraft/{encoded_name}",
            mojang_api_server = self.mojank_config.mojang_api_server,
            encoded_name = urlencoding::encode(name)
        );

        let bytes = self
            .do_request(
                MojangClientKind::NameLookup,
                &url,
                Method::GET,
                &Span::current(),
                || MojangRequestError::NamedGameProfileNotFound(name.to_owned()),
            )
            .await?;

        let result: UsernameToUuidResponse = serde_json::from_slice(&bytes)?;

        Ok(result.id())
    }

    pub async fn resolve_uuid_to_game_profile(
        &self,
        id: &Uuid,
    ) -> MojangRequestResult<GameProfile> {
        let id_str = if self.mojank_config().use_dashless_uuids {
            id.simple().to_string()
        } else {
            id.as_hyphenated().to_string()
        };

        let url = format!(
            "{session_server}/session/minecraft/profile/{id_str}",
            session_server = self.mojank_config.session_server.trim_end_matches('/')
        );

        let bytes = self
            .do_request(
                MojangClientKind::SessionServer,
                &url,
                Method::GET,
                &Span::current(),
                || MojangRequestError::GameProfileNotFound(id.to_owned()),
            )
            .await?;

        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn profile_texture_url(&self, raw: &str) -> MojangRequestResult<Uri> {
        let invalid = || MojangRequestError::InvalidTextureUrlError(raw.to_owned());
        let uri = raw.parse::<Uri>().map_err(|_| invalid())?;
        let authority = uri.authority().ok_or_else(invalid)?;
        if !matches!(uri.scheme_str(), Some("http" | "https")) || authority.as_str().contains('@') {
            return Err(invalid());
        }
        if authority
            .host()
            .eq_ignore_ascii_case("textures.minecraft.net")
        {
            match (uri.scheme_str(), authority.port_u16()) {
                (Some("http"), Some(80)) | (_, None | Some(443)) => {}
                _ => return Err(invalid()),
            }
            let mut parts = uri.into_parts();
            parts.scheme = Some(Scheme::HTTPS);
            parts.authority = Some(Authority::from_static("textures.minecraft.net"));
            return Uri::from_parts(parts).map_err(|_| invalid());
        }
        let configured = self
            .mojank_config
            .textures_server
            .parse::<Uri>()
            .map_err(|_| invalid())?;
        if uri.scheme() != configured.scheme() || uri.authority() != configured.authority() {
            return Err(invalid());
        }
        Ok(uri)
    }

    pub async fn fetch_texture_from_mojang(
        &self,
        texture_id: &str,
        texture_url: Option<&str>,
        req_type: MojangTextureRequestType,
    ) -> MojangRequestResult<Vec<u8>> {
        if req_type == MojangTextureRequestType::DefaultSkin
            && self
                .mojank_config
                .default_skins_use_official_textures_server
            && DefaultSkinResolver::is_default_skin_hash(texture_id)
        {
            if let Ok(bytes) =
                tokio::fs::read(std::path::Path::new("assets/defaults").join(texture_id)).await
            {
                return Ok(bytes);
            }
        }

        let url: Cow<str> = texture_url
            .map(|u| u.into())
            .unwrap_or_else(|| self.build_request_url(req_type, texture_id).into());

        let bytes = self
            .do_request(
                MojangClientKind::SessionServer,
                &url,
                Method::GET,
                &Span::current(),
                || MojangRequestError::InvalidTextureHashError(texture_id.to_string()),
            )
            .await?;

        Ok(bytes.to_vec())
    }

    pub fn mojank_config(&self) -> &MojankConfiguration {
        self.mojank_config.as_ref()
    }

    fn build_request_url(&self, req_type: MojangTextureRequestType, texture_id: &str) -> String {
        let mojank = self.mojank_config();

        let req_type_default_skin = (req_type, mojank.default_skins_use_official_textures_server);

        let url = match req_type_default_skin {
            (MojangTextureRequestType::DefaultSkin, true) => {
                DEFAULT_TEXTURES_SERVER_SKIN_URL_TEMPLATE
            }
            (MojangTextureRequestType::Skin, _) | (MojangTextureRequestType::DefaultSkin, _) => {
                &mojank.textures_server_skin_url_template
            }
            (MojangTextureRequestType::Cape, _) => &mojank.textures_server_cape_url_template,
        };

        let target_server = match req_type_default_skin {
            (MojangTextureRequestType::DefaultSkin, true) => DEFAULT_TEXTURES_SERVER,
            _ => &mojank.textures_server,
        };

        url.replace("{textures_server}", target_server)
            .replace("{texture_id}", texture_id)
    }
}
