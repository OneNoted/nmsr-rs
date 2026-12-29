use super::{bbmodel_export::internal_bbmodel_export, NMSRState};
use crate::{
    config::ModelCacheConfiguration,
    error::{RenderRequestError, Result},
    model::{
        request::{RenderRequest, RenderRequestMode},
        resolver::{FallbackReason, ResolvedRenderRequest, TextureSource},
    },
    routes::render_skin::internal_render_skin_or_cape,
};
use axum::{
    body::Bytes,
    extract::State,
    http::HeaderValue,
    response::{IntoResponse, Response},
};
use http::{HeaderMap, HeaderName, Method, StatusCode};
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    hash::Hash,
    time::Duration,
};
use tracing::instrument;
use xxhash_rust::xxh3::{xxh3_128, Xxh3};

const IMAGE_PNG_MIME: &str = "image/png";

#[axum::debug_handler]
pub async fn render_post_warning() -> Result<Response> {
    return Err(RenderRequestError::WrongHttpMethodError("POST", "GET").into());
}

#[axum::debug_handler]
pub async fn render_get_warning() -> Result<Response> {
    return Err(RenderRequestError::WrongHttpMethodError("GET", "POST").into());
}

const NMSR_FALLBACK_HEADER: HeaderName = HeaderName::from_static("x-nmsr-fallback");
const NMSR_FALLBACK_REASON_HEADER: HeaderName = HeaderName::from_static("x-nmsr-fallback-reason");
const NMSR_STALE_HEADER: HeaderName = HeaderName::from_static("x-nmsr-stale");
const TRUE_VALUE: HeaderValue = HeaderValue::from_static("True");

const ONE_YEAR: Duration = Duration::from_hours(24 * 365);
/// A default skin for a nonexistent player may become wrong as soon as the name is registered.
const PLAYER_NOT_FOUND_MAX_AGE: Duration = Duration::from_mins(5);
/// A last known good skin is shown while Mojang is unavailable and should be replaced soon after it recovers.
const LAST_KNOWN_GOOD_MAX_AGE: Duration = Duration::from_mins(1);

#[derive(Default)]
pub(super) struct Images {
    pngs: HashMap<u128, Bytes>,
    oldest_first: VecDeque<u128>,
    bytes: usize,
}

impl Images {
    const CAPACITY: usize = 4 * 1024 * 1024;
    const MAX_ENTRIES: usize = 2048;

    fn key(request: &RenderRequest, resolved: &ResolvedRenderRequest) -> Option<u128> {
        let settings = postcard::to_allocvec(&(
            request.mode,
            request.model.unwrap_or(resolved.model),
            request.features,
            &request.extra_settings,
        ))
        .ok()?;
        let mut hash = Xxh3::new();
        settings.hash(&mut hash);
        resolved.textures.hash(&mut hash);
        Some(hash.digest128())
    }

    fn insert(&mut self, key: u128, png: Bytes) {
        if png.len() > Self::CAPACITY || self.pngs.contains_key(&key) {
            return;
        }
        while self.bytes + png.len() > Self::CAPACITY || self.pngs.len() >= Self::MAX_ENTRIES {
            let oldest = self.oldest_first.pop_front().unwrap();
            self.bytes -= self.pngs.remove(&oldest).unwrap().len();
        }
        self.bytes += png.len();
        self.oldest_first.push_back(key);
        self.pngs.insert(key, png);
    }
}

#[axum::debug_handler]
#[instrument(skip(state, headers))]
pub async fn render(
    state: State<NMSRState>,
    method: Method,
    headers: HeaderMap,
    request: RenderRequest,
) -> Result<Response> {
    let resolved = state.resolver.resolve(&request).await?;
    let source = resolved.source;
    let cache_control = cache_control(&state.cache_config, &request, source);

    if request.mode.is_blockbench_export() {
        let mut response = internal_bbmodel_export(&state, request, resolved).await?;
        apply_source_headers(response.headers_mut(), &cache_control, source);

        return Ok(response);
    }

    let read = method == Method::GET || method == Method::HEAD;
    let key = if read
        && request.mode.uses_rendering_pipeline()
        && !request.mode.is_custom()
        && !cfg!(feature = "renderdoc")
        && source == TextureSource::Current
    {
        Images::key(&request, &resolved)
    } else {
        None
    };
    let _in_flight = match key {
        Some(k) => Some(state.rendering.lock(&k).await),
        None => None,
    };
    let hit = key.and_then(|k| state.images.lock().unwrap().pngs.get(&k).cloned());
    let image = if let Some(png) = hit {
        png
    } else {
        let png = match request.mode {
            RenderRequestMode::Skin | RenderRequestMode::Cape => {
                internal_render_skin_or_cape(&request, resolved).await
            }
            _ => state.worker.render(&request, &resolved).await,
        }?;
        let png = Bytes::from(png);
        if let Some(k) = key {
            state.images.lock().unwrap().insert(k, png.clone());
        }
        png
    };

    let mut response = image_response(image, &cache_control, source);
    if read && matches_etag(&headers, &response.headers()[ETAG]) {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        *response.body_mut() = axum::body::Body::empty();
    }
    Ok(response)
}

fn matches_etag(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    headers.get_all(IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|list| {
            list.split(',').any(|item| {
                let item = item.trim();
                item == "*" || item.strip_prefix("W/").unwrap_or(item) == etag
            })
        })
    })
}

fn image_response(image: Bytes, cache_control: &str, source: TextureSource) -> Response {
    let etag = format!("\"{:032x}\"", xxh3_128(&image));
    let mut response = image.into_response();
    let headers = response.headers_mut();

    headers.insert(CONTENT_TYPE, HeaderValue::from_static(IMAGE_PNG_MIME));

    if let Ok(etag) = HeaderValue::from_str(&etag) {
        headers.insert(ETAG, etag);
    }

    apply_source_headers(headers, cache_control, source);

    response
}

fn apply_source_headers(headers: &mut HeaderMap, cache_control: &str, source: TextureSource) {
    if let Ok(cache_control) = HeaderValue::from_str(cache_control) {
        headers.insert(CACHE_CONTROL, cache_control);
    }

    match source {
        TextureSource::Current => {}
        TextureSource::LastKnownGood => {
            headers.insert(NMSR_STALE_HEADER, TRUE_VALUE);
        }
        TextureSource::Fallback(reason) => {
            headers.insert(NMSR_FALLBACK_HEADER, TRUE_VALUE);
            headers.insert(
                NMSR_FALLBACK_REASON_HEADER,
                HeaderValue::from_static(match reason {
                    FallbackReason::PlayerNotFound => "player-not-found",
                    FallbackReason::UpstreamUnavailable => "upstream-unavailable",
                }),
            );
        }
    }
}

fn cache_control(
    config: &ModelCacheConfiguration,
    request: &RenderRequest,
    source: TextureSource,
) -> Cow<'static, str> {
    if request.mode.is_custom() {
        return "public, no-store".into();
    }

    let entry_duration = *config.get_cache_duration(&request.entry);
    let max_age = |duration: Duration| format!("public, max-age={}", duration.as_secs()).into();

    match source {
        TextureSource::Fallback(FallbackReason::UpstreamUnavailable) => "no-store".into(),
        TextureSource::Fallback(FallbackReason::PlayerNotFound) => {
            max_age(entry_duration.min(PLAYER_NOT_FOUND_MAX_AGE))
        }
        TextureSource::LastKnownGood => max_age(entry_duration.min(LAST_KNOWN_GOOD_MAX_AGE)),
        TextureSource::Current if entry_duration == Duration::MAX => {
            format!("public, max-age={}, immutable", ONE_YEAR.as_secs()).into()
        }
        TextureSource::Current if entry_duration.is_zero() => max_age(Duration::ZERO),
        TextureSource::Current => format!(
            "public, max-age={}, stale-while-revalidate={}",
            entry_duration.min(ONE_YEAR).as_secs(),
            entry_duration.min(Duration::from_secs(60)).as_secs()
        )
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::request::{cache::CacheBias, entry::RenderRequestEntry};
    use enumset::EnumSet;
    use http::HeaderMap;

    fn request(mode: RenderRequestMode, entry: RenderRequestEntry) -> RenderRequest {
        RenderRequest::new_from_excluded_features(mode, entry, None, EnumSet::empty(), None)
    }

    fn player() -> RenderRequest {
        request(
            RenderRequestMode::HeadIso,
            RenderRequestEntry::MojangPlayerName("Alice".into()),
        )
    }

    fn config() -> ModelCacheConfiguration {
        ModelCacheConfiguration {
            resolve_cache_duration: Duration::from_mins(15),
            ..Default::default()
        }
    }

    #[test]
    fn validators_accept_weak_tags_lists_and_wildcards() {
        let etag = HeaderValue::from_static(r#""abc""#);
        let mut headers = HeaderMap::new();
        assert!(!matches_etag(&headers, &etag));
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static(r#""abcd""#));
        assert!(!matches_etag(&headers, &etag));
        headers.append(
            IF_NONE_MATCH,
            HeaderValue::from_static(r#""other", W/"abc""#),
        );
        assert!(matches_etag(&headers, &etag));
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(matches_etag(&headers, &etag));
    }

    #[test]
    fn cache_tracks_changes_to_texture_model_and_parameters() {
        use crate::model::{
            request::entry::RenderRequestEntryModel, resolver::ResolvedRenderEntryTextureType,
        };
        let mut request = player();
        let mut resolved = ResolvedRenderRequest {
            model: RenderRequestEntryModel::Steve,
            textures: [(ResolvedRenderEntryTextureType::Skin, vec![1])].into(),
            source: TextureSource::Current,
        };
        let key = Images::key(&request, &resolved);
        assert!(key.is_some());
        request.entry = RenderRequestEntry::MojangPlayerName("Another".into());
        assert_eq!(key, Images::key(&request, &resolved));
        request.mode = RenderRequestMode::Face;
        assert_ne!(key, Images::key(&request, &resolved));
        request.mode = RenderRequestMode::HeadIso;
        resolved.model = RenderRequestEntryModel::Alex;
        let slim = Images::key(&request, &resolved);
        assert_ne!(key, slim);
        resolved
            .textures
            .insert(ResolvedRenderEntryTextureType::Skin, vec![2]);
        assert_ne!(slim, Images::key(&request, &resolved));
    }

    #[test]
    fn cache_evicts_oldest_png_and_ignores_duplicates() {
        let mut images = Images::default();
        images.insert(1, Bytes::from_static(b"first"));
        images.insert(1, Bytes::from_static(b"again"));
        assert_eq!(images.bytes, 5);
        images.insert(2, Bytes::from(vec![0; Images::CAPACITY]));
        assert_eq!(images.bytes, Images::CAPACITY);
        assert_eq!(images.pngs.len(), 1);
        assert!(images.pngs.contains_key(&2));
    }

    #[test]
    fn transient_fallbacks_are_never_stored() {
        let source = TextureSource::Fallback(FallbackReason::UpstreamUnavailable);

        assert_eq!(cache_control(&config(), &player(), source), "no-store");
    }

    #[test]
    fn nonexistent_player_fallbacks_are_cached_briefly() {
        let source = TextureSource::Fallback(FallbackReason::PlayerNotFound);

        assert_eq!(
            cache_control(&config(), &player(), source),
            "public, max-age=300"
        );
    }

    #[test]
    fn last_known_good_is_cached_for_at_most_a_minute() {
        assert_eq!(
            cache_control(&config(), &player(), TextureSource::LastKnownGood),
            "public, max-age=60"
        );
    }

    #[test]
    fn current_skins_follow_the_resolve_duration_and_cache_biases() {
        assert_eq!(
            cache_control(&config(), &player(), TextureSource::Current),
            "public, max-age=900, stale-while-revalidate=60"
        );

        let entry = RenderRequestEntry::TextureHash("ab".repeat(32));
        let mut biased = config();
        biased
            .cache_biases
            .insert(entry.clone(), CacheBias::CacheIndefinitely);

        assert_eq!(
            cache_control(
                &biased,
                &request(RenderRequestMode::HeadIso, entry),
                TextureSource::Current
            ),
            "public, max-age=31536000, immutable"
        );
    }

    fn headers(image: &[u8], source: TextureSource) -> HeaderMap {
        image_response(Bytes::copy_from_slice(image), "no-store", source)
            .headers()
            .clone()
    }

    #[test]
    fn etag_is_a_strong_validator_of_the_image_bytes() {
        let custom = headers(b"custom skin render", TextureSource::Current);
        let again = headers(b"custom skin render", TextureSource::Current);
        let default = headers(
            b"default skin render",
            TextureSource::Fallback(FallbackReason::UpstreamUnavailable),
        );

        let etag = custom[ETAG].to_str().unwrap();
        assert!(etag.starts_with('"') && etag.ends_with('"'));
        assert_eq!(custom[ETAG], again[ETAG]);
        assert_ne!(custom[ETAG], default[ETAG]);
    }

    #[test]
    fn responses_say_where_their_textures_came_from() {
        let current = headers(b"png", TextureSource::Current);
        assert!(!current.contains_key(NMSR_FALLBACK_HEADER));
        assert!(!current.contains_key(NMSR_STALE_HEADER));

        let stale = headers(b"png", TextureSource::LastKnownGood);
        assert_eq!(stale[NMSR_STALE_HEADER], "True");
        assert!(!stale.contains_key(NMSR_FALLBACK_HEADER));

        let missing = headers(
            b"png",
            TextureSource::Fallback(FallbackReason::PlayerNotFound),
        );
        assert_eq!(missing[NMSR_FALLBACK_HEADER], "True");
        assert_eq!(missing[NMSR_FALLBACK_REASON_HEADER], "player-not-found");

        let unavailable = headers(
            b"png",
            TextureSource::Fallback(FallbackReason::UpstreamUnavailable),
        );
        assert_eq!(
            unavailable[NMSR_FALLBACK_REASON_HEADER],
            "upstream-unavailable"
        );
    }
}
