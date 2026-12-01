//! A mask from a file, for hosts without an editor (the headless CLI).
//!
//! The file is an 8-bit PNG of the video's size, greyscale or RGB with three
//! equal channels: 0 keeps a pixel, anything else selects it with that
//! coverage. It is bound to the one mask input the first stage declares and
//! applies unchanged to every frame.
use crate::Stage;
use abner_processor_api::{
    Registry, Result, SpatialBinding, SpatialBindings, SpatialInputKind,
};
use std::{path::Path, sync::Arc};

/// Decode `path` to `(width, height, coverage)`.
pub fn read(path: &Path) -> Result<(usize, usize, Vec<u8>)> {
    let fail = |e: &dyn std::fmt::Display| format!("mask {}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(|e| fail(&e))?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .map_err(|e| fail(&e))?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| fail(&"image is too large"))?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).map_err(|e| fail(&e))?;
    data.truncate(info.buffer_size());
    if info.bit_depth != png::BitDepth::Eight {
        return Err(fail(&"expected an 8-bit PNG"));
    }
    let coverage = match info.color_type {
        png::ColorType::Grayscale => data,
        png::ColorType::Rgb => {
            let pixels = data.as_chunks::<3>().0;
            if pixels.iter().any(|p| p[0] != p[1] || p[1] != p[2]) {
                return Err(fail(&"expected greyscale, found colour"));
            }
            pixels.iter().map(|p| p[0]).collect()
        }
        _ => return Err(fail(&"expected greyscale without alpha or a palette")),
    };
    Ok((info.width as usize, info.height as usize, coverage))
}

/// Bind the mask at `path` to the first stage's mask input for a video of
/// `dimensions`. Refuses a chain whose first stage declares no mask input or
/// more than one, and a mask of another size.
pub fn bindings(
    registry: &Registry,
    stages: &[Stage],
    path: &Path,
    dimensions: [usize; 2],
) -> Result<SpatialBindings> {
    let stage = stages.first().ok_or("--mask needs a processor")?;
    let factory = registry.get(&stage.processor)?;
    let mut inputs = factory.spatial_inputs().into_iter().filter(|input| {
        matches!(
            input.kind,
            SpatialInputKind::Mask | SpatialInputKind::MaskedImage
        )
    });
    let input = inputs
        .next()
        .ok_or_else(|| format!("{} takes no mask", stage.processor))?;
    if inputs.next().is_some() {
        return Err(format!(
            "{} takes several masks; one file cannot bind them",
            stage.processor
        ));
    }
    let (width, height, coverage) = read(path)?;
    if [width, height] != dimensions {
        return Err(format!(
            "mask {} is {width} × {height}; the video is {} × {}",
            path.display(),
            dimensions[0],
            dimensions[1]
        ));
    }
    Ok([(
        input.key,
        SpatialBinding {
            dimensions,
            crop: None,
            mask: Some(Arc::new(coverage)),
            revision: 1,
        },
    )]
    .into())
}

#[cfg(test)]
pub(crate) fn write(path: &Path, width: u32, height: u32, color: png::ColorType, data: &[u8]) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(data)
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use abner_processor_api::{
        Descriptor, Factory, Session, SpatialInputDescriptor,
    };

    struct Masked(usize);
    impl Factory for Masked {
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: format!("masked-{}", self.0),
                name: "Masked".into(),
                settings_schema: serde_json::json!({}),
                presets: vec![],
            }
        }
        fn spatial_inputs(&self) -> Vec<SpatialInputDescriptor> {
            (0..self.0)
                .map(|n| SpatialInputDescriptor {
                    key: format!("mask{n}"),
                    title: "Mask".into(),
                    kind: SpatialInputKind::Mask,
                    required: true,
                })
                .collect()
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
            Err("not created in these tests".into())
        }
    }

    fn directory() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "processing-mask-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn greyscale_and_equal_channel_masks_decode_and_others_are_refused() {
        let dir = directory();
        let grey = dir.join("grey.png");
        write(&grey, 3, 2, png::ColorType::Grayscale, &[0, 255, 0, 7, 0, 0]);
        assert_eq!(read(&grey).unwrap(), (3, 2, vec![0, 255, 0, 7, 0, 0]));
        let rgb = dir.join("rgb.png");
        write(&rgb, 2, 1, png::ColorType::Rgb, &[9, 9, 9, 0, 0, 0]);
        assert_eq!(read(&rgb).unwrap(), (2, 1, vec![9, 0]));
        write(&rgb, 2, 1, png::ColorType::Rgb, &[9, 8, 9, 0, 0, 0]);
        assert!(read(&rgb).err().unwrap().contains("found colour"));
        write(&rgb, 1, 1, png::ColorType::Rgba, &[9, 9, 9, 255]);
        assert!(read(&rgb).is_err());
        assert!(read(&dir.join("absent.png")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_mask_binds_to_the_first_stage_s_only_mask_input() {
        let dir = directory();
        let path = dir.join("mask.png");
        write(&path, 3, 2, png::ColorType::Grayscale, &[0, 255, 0, 7, 0, 0]);
        let mut registry = Registry::default();
        for count in 0..3 {
            registry.register(Box::new(Masked(count))).unwrap();
        }
        let stage = |count: usize| {
            vec![Stage {
                processor: format!("masked-{count}"),
                settings: serde_json::json!({}),
            }]
        };
        let bound = bindings(&registry, &stage(1), &path, [3, 2]).unwrap();
        let binding = &bound["mask0"];
        assert_eq!(binding.dimensions, [3, 2]);
        assert_eq!(**binding.mask.as_ref().unwrap(), [0, 255, 0, 7, 0, 0]);
        assert!(bindings(&registry, &stage(1), &path, [2, 3]).err().unwrap().contains("3 × 2"));
        assert!(bindings(&registry, &stage(0), &path, [3, 2]).err().unwrap().contains("takes no mask"));
        assert!(bindings(&registry, &stage(2), &path, [3, 2]).err().unwrap().contains("several masks"));
        assert!(bindings(&registry, &[], &path, [3, 2]).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
