use std::path::PathBuf;

use ears_rs::utils::upgrade_skin_if_needed;
use image::{GenericImageView, RgbaImage};
use nmsr_rendering::{
    high_level::{
        model::{PlayerArmorSlot, PlayerArmorSlots},
        parts::provider::minecraft::compute_base_part,
    },
    low_level::Vec3,
};
use tokio::fs;

use crate::{
    error::{ArmorManagerError, ArmorManagerResult, Result},
    model::armor::LeatherArmorColor,
};

use super::{
    VanillaMinecraftArmorMaterial, VanillaMinecraftArmorMaterialData,
    VanillaMinecraftArmorTrimData, VanillaMinecraftArmorTrimPalette,
};

pub struct VanillaMinecraftArmorManager {
    assets: PathBuf,
}

enum VanillaArmorApplicable<'a> {
    Armor(VanillaMinecraftArmorMaterial),
    Trim(
        VanillaMinecraftArmorMaterial,
        &'a VanillaMinecraftArmorTrimData,
    ),
}

impl<'a> VanillaArmorApplicable<'a> {
    fn get_layer_name(&self, slot: PlayerArmorSlot) -> String {
        match self {
            Self::Armor(data) => data.get_layer_name(slot.layer_id(), false),
            Self::Trim(_, trim) => trim.trim.get_layer_name(slot.is_leggings()),
        }
    }

    fn apply_modifications_if_needed(&self, image: &mut RgbaImage) {
        if let VanillaArmorApplicable::Trim(
            armor_material,
            VanillaMinecraftArmorTrimData { material, .. },
        ) = self
        {
            let palette = material
                .get_palette_for_trim_armor_material(*armor_material)
                .get_palette_colors();
            let trim_palette = VanillaMinecraftArmorTrimPalette::get_trim_palette();

            for pixel in image.pixels_mut() {
                if pixel[3] == 0 {
                    continue;
                }

                // Although our trim image is RGBA in here, it's actually a grayscale image with an alpha channel
                if let Ok(index) = trim_palette.binary_search(&pixel[0]) {
                    let actual_color = palette[index];

                    pixel[0] = actual_color[0];
                    pixel[1] = actual_color[1];
                    pixel[2] = actual_color[2];
                }
            }
        }

        if let Self::Armor(VanillaMinecraftArmorMaterial::Leather(LeatherArmorColor(color))) = self
        {
            let vec_color = Vec3::from([color[0] as f32, color[1] as f32, color[2] as f32]);

            for pixel in image.pixels_mut() {
                let skin_pixel = (Vec3::from([pixel[0] as f32, pixel[1] as f32, pixel[2] as f32])
                    / 255.0)
                    * vec_color;

                pixel.0 = [
                    skin_pixel.x as u8,
                    skin_pixel.y as u8,
                    skin_pixel.z as u8,
                    pixel[3],
                ];
            }
        }
    }
}

impl VanillaMinecraftArmorManager {
    pub fn new(assets: PathBuf) -> Self {
        Self { assets }
    }

    fn get_image_path(
        &self,
        applicable: &VanillaArmorApplicable,
        slot: PlayerArmorSlot,
    ) -> PathBuf {
        let root = match applicable {
            VanillaArmorApplicable::Armor(_) => self.assets.join("material"),
            VanillaArmorApplicable::Trim(_, _) => self.assets.join("trims"),
        };

        root.join(applicable.get_layer_name(slot))
    }

    pub async fn create_armor_texture(
        &self,
        slots: &PlayerArmorSlots<VanillaMinecraftArmorMaterialData>,
    ) -> Result<(RgbaImage, Option<RgbaImage>)> {
        let mut output_armor_image = image::RgbaImage::new(64, 64);
        let mut output_armor_two_image = image::RgbaImage::new(64, 64);

        for (data, slot) in slots.get_all_materials_in_slots() {
            let output_image = if slot.is_leggings() {
                &mut output_armor_two_image
            } else {
                &mut output_armor_image
            };

            let armor = VanillaArmorApplicable::Armor(data.material);
            if !self.apply_parts(&armor, slot, output_image).await? {
                continue;
            }

            for trim in &data.trims {
                let trim = VanillaArmorApplicable::Trim(data.material, trim);
                self.apply_parts(&trim, slot, output_image).await?;
            }
        }

        Ok((
            output_armor_image,
            Some(output_armor_two_image).filter(|_| slots.leggings.is_some()),
        ))
    }

    async fn apply_parts(
        &self,
        applicable: &VanillaArmorApplicable<'_>,
        slot: PlayerArmorSlot,
        output_image: &mut RgbaImage,
    ) -> ArmorManagerResult<bool> {
        let material_path = self.get_image_path(applicable, slot);

        let bytes = match fs::read(&material_path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => {
                return Err(ArmorManagerError::ArmorTextureReadError(
                    material_path,
                    error,
                ))
            }
        };

        let mut image = image::load_from_memory(&bytes)
            .map_err(|e| ArmorManagerError::ArmorTextureLoadError(material_path.clone(), e))?
            .into_rgba8();

        applicable.apply_modifications_if_needed(&mut image);

        let image = upgrade_skin_if_needed(image);

        for part_type in PlayerArmorSlots::<()>::get_parts_for_armor_slot(slot) {
            let part = compute_base_part(part_type, false);

            let uvs = part.get_face_uvs();
            let uvs = [uvs.up, uvs.down, uvs.north, uvs.south, uvs.east, uvs.west];

            for uv in uvs {
                let x = uv.top_left.x as u32;
                let y = uv.top_left.y as u32;
                let width = uv.bottom_right.x as u32 - x;
                let height = uv.bottom_right.y as u32 - y;

                let view = image.view(x, y, width, height);

                image::imageops::overlay(output_image, &*view, x as i64, y as i64);
            }
        }

        Ok(true)
    }
}
