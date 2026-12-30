pub mod bbmodel_export;
pub mod extractors;
mod images;
pub mod query;
mod render;
mod render_model;
mod render_skin;
pub(crate) mod worker;
use crate::{
    config::{FeaturesConfiguration, ModelCacheConfiguration, NmsrConfiguration},
    error::Result,
    model::{
        armor::{manager::VanillaMinecraftArmorManager, VanillaMinecraftArmorMaterial},
        request::{
            cache::{CacheBias, ModelCache},
            entry::RenderRequestEntry,
            RenderRequest, RenderRequestFeatures, RenderRequestMode,
        },
        resolver::{
            default_skins::DefaultSkin, mojang::client::MojangClient, RenderRequestResolver,
        },
    },
};
use enumset::EnumSet;
use image::RgbaImage;
use nmsr_rendering::high_level::camera::Camera;
pub use render::{render, render_get_warning, render_post_warning};
use std::{borrow::Cow, sync::Arc, time::Duration};
use strum::IntoEnumIterator;
use tracing::{info, instrument};

pub trait RenderRequestValidator {
    fn validate_mode(&self, mode: &RenderRequestMode) -> bool;

    #[allow(unused_variables)]
    fn cleanup_request(&self, request: &mut RenderRequest) {}
}

#[derive(Clone)]
pub struct NMSRState {
    pub resolver: Arc<RenderRequestResolver>,
    pub armor_manager: Option<Arc<VanillaMinecraftArmorManager>>,
    images: Arc<images::Images>,
    worker: Arc<worker::Worker>,
    cache_config: ModelCacheConfiguration,
    features_config: FeaturesConfiguration,
}

impl RenderRequestValidator for NMSRState {
    fn validate_mode(&self, mode: &RenderRequestMode) -> bool {
        !self.features_config.disabled_modes.contains(mode)
    }

    fn cleanup_request(&self, request: &mut RenderRequest) {
        let mut disabled_features: EnumSet<RenderRequestFeatures> = EnumSet::new();
        for feature in self.features_config.disabled_features.iter() {
            disabled_features.insert(*feature);
        }

        if disabled_features.contains(RenderRequestFeatures::ExtraSettings) {
            request.extra_settings = None;
        }

        request.features.remove_all(disabled_features);

        if let Some(extra) = &mut request.extra_settings {
            if self.armor_manager.is_none() {
                extra.helmet = None;
            }
            for slot in [&mut extra.chestplate, &mut extra.leggings, &mut extra.boots] {
                slot.take_if(|armor| {
                    self.armor_manager.is_none()
                        || armor.material == VanillaMinecraftArmorMaterial::Turtle
                });
            }
        }
    }
}

fn armor_manager(config: &NmsrConfiguration) -> Option<Arc<VanillaMinecraftArmorManager>> {
    if config
        .features
        .as_ref()
        .is_some_and(|f| f.disable_armor_rendering)
    {
        return None;
    }
    Some(Arc::new(VanillaMinecraftArmorManager::new("assets".into())))
}

impl NMSRState {
    const ONE_YEAR_DURATION: Duration = Duration::from_secs(365 * 86400);
    pub async fn new(config: &NmsrConfiguration) -> Result<Self> {
        let mojang_client = MojangClient::new(Arc::new(config.mojank.clone()))?;
        let cache_config = Self::setup_default_skin_cache_biases(config.caching.clone());
        let model_cache = ModelCache::new("cache".into(), cache_config).await?;

        let resolver = RenderRequestResolver::new(model_cache, Arc::new(mojang_client));

        Ok(Self {
            resolver: Arc::new(resolver),
            images: Arc::default(),
            worker: worker::Worker::new(),
            cache_config: config.caching.clone(),
            armor_manager: armor_manager(config),
            features_config: config.features.clone().unwrap_or_default(),
        })
    }

    #[allow(unused_variables)]
    #[cfg_attr(not(feature = "ears"), allow(clippy::unnecessary_wraps))]
    pub fn process_skin(
        skin_image: RgbaImage,
        features: EnumSet<RenderRequestFeatures>,
        #[cfg(feature = "ears")] ears_features: Option<&ears_rs::features::EarsFeatures>,
    ) -> Result<RgbaImage> {
        let mut skin_image = ears_rs::utils::upgrade_skin_if_needed(skin_image);

        #[cfg(feature = "ears")]
        {
            if features.contains(RenderRequestFeatures::Ears) {
                ears_rs::utils::process_erase_regions(&mut skin_image)?;
            }
        }

        #[cfg(feature = "ears")]
        {
            ears_rs::utils::strip_alpha_for_features(&mut skin_image, ears_features);
            if let Some(features) = ears_features {
                ears_rs::utils::apply_erase_displaced_regions(&mut skin_image, features)?;
            }
            if ears_features
                .is_some_and(|features| features.tail.is_some_and(|tail| tail.swap_jacket_back))
            {
                ears_rs::utils::swap_jacket_back_and_tail(&mut skin_image);
            }
        }

        #[cfg(not(feature = "ears"))]
        ears_rs::utils::strip_alpha(&mut skin_image);

        Ok(skin_image)
    }

    #[cfg(feature = "ears")]
    pub fn apply_ears_camera_settings(
        features: &ears_rs::features::EarsFeatures,
        mode: RenderRequestMode,
        request_features: &EnumSet<RenderRequestFeatures>,
        camera: &mut Camera,
    ) {
        use ears_rs::features::data::ear::EarMode;
        let mut look_at_y_offset: f32 = 0.0;
        let mut distance_offset: f32 = 0.0;

        if features.ear_mode == EarMode::Around || features.ear_mode == EarMode::Above {
            look_at_y_offset += 2.5;
            distance_offset += 3.5;

            if !mode.is_isometric() {
                distance_offset += 4.0;
            } else if !mode.is_front() {
                look_at_y_offset += 0.25;
            }

            if mode.is_front() && !mode.is_face() {
                distance_offset -= 1.25;
            }

            if mode.is_isometric() && mode.is_full_body() {
                distance_offset -= 1.0;
            }

            if mode.is_face() {
                look_at_y_offset += 1.5;
                distance_offset += 0.25;
            }
        }

        if request_features.contains(RenderRequestFeatures::FlipUpsideDown) {
            look_at_y_offset *= -1.0;
        }

        camera.set_look_at_y(camera.get_look_at_y() + look_at_y_offset);

        camera.set_aspect(camera.get_aspect() + distance_offset);
        camera.set_distance(camera.get_distance() + distance_offset);
    }

    pub fn apply_deadmau5ears_camera_settings(
        mode: RenderRequestMode,
        request_features: &EnumSet<RenderRequestFeatures>,
        camera: &mut Camera,
    ) {
        let mut look_at_y_offset: f32 = 2.5f32;
        let mut distance_offset: f32 = 3.5f32;

        distance_offset += match mode {
            RenderRequestMode::Face => 0.75,
            RenderRequestMode::FullBodyIso | RenderRequestMode::FrontFull => -1.0,
            RenderRequestMode::HeadIso => -0.5,
            RenderRequestMode::FullBody | RenderRequestMode::BodyBust => 2.0,
            RenderRequestMode::FrontBust => -2.5,
            RenderRequestMode::Head => 5.0,
            _ => 0.0,
        };

        if request_features.contains(RenderRequestFeatures::FlipUpsideDown) {
            look_at_y_offset *= -1.0;
            look_at_y_offset += 1.0;
        }

        camera.set_look_at_y(camera.get_look_at_y() + look_at_y_offset);

        camera.set_aspect(camera.get_aspect() + distance_offset);
        camera.set_distance(camera.get_distance() + distance_offset);
    }

    fn apply_upside_down_camera_settings(mode: RenderRequestMode, camera: &mut Camera) {
        if mode.is_bust() {
            camera.set_look_at_y(camera.get_look_at_y() - 16.0);
        } else if mode.is_head_or_face() {
            camera.set_look_at_y(4.0);
        } else {
            camera.set_look_at_y(camera.get_look_at_y() - 1.0);
        }
    }

    pub(crate) fn start_cache_cleanup_task(&self) {
        info!("Starting cache clean-up task");
        let mut interval = tokio::time::interval(self.cache_config.cleanup_interval);

        let resolver = self.resolver.clone();

        tokio::task::spawn(async move {
            loop {
                interval.tick().await;

                if let Err(err) = Self::do_cache_clean_up(resolver.clone()).await {
                    tracing::error!("Error while cleaning up cache: {:?}", err);
                }
            }
        });
    }

    #[inline]
    #[instrument(name = "clean_cache", skip_all)]
    async fn do_cache_clean_up(resolver: Arc<RenderRequestResolver>) -> Result<()> {
        resolver.do_cache_clean_up().await
    }

    fn setup_default_skin_cache_biases(
        mut config: ModelCacheConfiguration,
    ) -> ModelCacheConfiguration {
        for skin in DefaultSkin::iter() {
            for slim in [true, false].into_iter() {
                let entry = RenderRequestEntry::default_skin_hash(skin, slim);

                config
                    .cache_biases
                    .insert(entry, CacheBias::CacheIndefinitely);
            }
        }

        return config;
    }
    pub fn get_cache_control_for_request(&self, request: &RenderRequest) -> Cow<'_, str> {
        // Don't cache requests using custom mode.
        if request.mode.is_custom() {
            return "public, no-store".into();
        }

        // Get the cache duration for this entry.
        let entry_duration = self.cache_config.get_cache_duration(&request.entry);

        // Limit our max-age duration to 1 year if we have set this entry to be cached forever.
        let max_age_duration = entry_duration.min(&Self::ONE_YEAR_DURATION);

        let immutable = if entry_duration == &Duration::MAX {
            ", immutable"
        } else {
            ""
        };

        let max_age = max_age_duration.as_secs();

        format!("public, max-age={max_age}{immutable}").into()
    }
}

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};

    use super::*;

    #[cfg(feature = "ears")]
    #[test]
    fn process_skin_preserves_digitigrade_leg_pixels_when_ears_are_enabled() {
        use ears_rs::{
            features::{data::leg::LegMode, EarsFeatures},
            parser::{v0::writer::EarsWriterV0, EarsFeaturesWriter},
        };

        let mut skin = RgbaImage::new(64, 64);
        EarsWriterV0::write(
            &mut skin,
            &EarsFeatures {
                leg_mode: LegMode::DigitigradeFull,
                ..Default::default()
            },
        )
        .unwrap();
        skin.put_pixel(4, 20, Rgba([0, 0, 0, 0]));

        let processed = NMSRState::process_skin(
            skin,
            EnumSet::only(RenderRequestFeatures::Ears),
            Some(&EarsFeatures {
                leg_mode: LegMode::DigitigradeFull,
                ..Default::default()
            }),
        )
        .unwrap();

        assert_eq!(processed.get_pixel(4, 20).0[3], 0);
    }

    #[cfg(not(feature = "ears"))]
    #[test]
    fn process_skin_strips_alpha_without_ears() {
        let mut skin = RgbaImage::new(64, 64);
        skin.put_pixel(4, 20, Rgba([0, 0, 0, 0]));

        let processed = NMSRState::process_skin(skin, EnumSet::new()).unwrap();

        assert_eq!(processed.get_pixel(4, 20).0[3], 255);
    }
}
