use std::{collections::VecDeque, hash::Hash};

use axum::body::Bytes;
use tokio::sync::Mutex;
use xxhash_rust::xxh3::Xxh3;

use crate::{
    error::Result,
    model::{request::RenderRequest, resolver::ResolvedRenderRequest},
};

use super::{render_model::internal_render_model, NMSRState};

#[derive(Default)]
pub(super) struct Images([Mutex<VecDeque<Image>>; 32]);

struct Image {
    textures: u128,
    request: RenderRequest,
    png: Bytes,
}

impl Images {
    pub async fn render(
        &self,
        request: &mut RenderRequest,
        state: &NMSRState<'_>,
        resolved: &ResolvedRenderRequest,
    ) -> Result<Bytes> {
        let mut hash = Xxh3::new();
        resolved.textures.hash(&mut hash);
        let textures = hash.digest128();
        let mut key = request.clone();
        key.model = Some(resolved.model);
        let mut images = self.0[textures as usize % self.0.len()].lock().await;
        if let Some(image) = images
            .iter()
            .find(|i| i.textures == textures && i.request == key)
        {
            tracing::trace!("Rendered image cache hit");
            return Ok(image.png.clone());
        }
        tracing::trace!("Rendered image cache miss");
        let png = Bytes::from(internal_render_model(request, state, resolved).await?);
        let capacity = 4 * 1024 * 1024 / self.0.len();
        if png.len() <= capacity {
            let mut used = images.iter().map(|i| i.png.len()).sum::<usize>();
            while used + png.len() > capacity || images.len() >= 64 {
                used -= images.pop_front().unwrap().png.len();
            }
            images.push_back(Image {
                textures,
                request: key,
                png: png.clone(),
            });
        }
        Ok(png)
    }
}
