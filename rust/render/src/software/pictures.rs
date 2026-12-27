use super::{Affine, CornerClip, Edges, Error, Frame, PaintError, Painter, PictureLayer, bgra};
use crate::{
    list::{Command, Picture},
    runtime::DisplayLayer,
};
pub use loom_pixels::Image as Bitmap;

pub trait PictureSource {
    fn pixels(
        &self,
        handle: u32,
        draw: &mut dyn FnMut(Bitmap<'_>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError>;
}

impl Painter<'_> {
    pub(super) fn placed_picture(
        &self,
        image: &mut PictureLayer,
        layer: &DisplayLayer,
        frame: Frame,
        radius: f64,
        clip: Edges,
    ) -> Result<(), PaintError> {
        if self.pictures.is_none() {
            return Err(PaintError::Unsupported("picture"));
        }
        let resources = self.runtime.resources;
        if let Some(list) = resources.placed_picture(layer)? {
            list.validate()?;
            if list.commands.is_empty() {
                return Err(PaintError::Unsupported("missing picture"));
            }
            for command in list.commands {
                let Command::Picture(index) = *command else {
                    return Err(PaintError::Unsupported("complex picture placement"));
                };
                let mut picture = list.pictures[index as usize];
                picture.opacity *= layer.opacity as f32;
                self.picture(image, picture, clip)?;
            }
            return Ok(());
        }
        let mut picture = resources.picture(layer, frame)?;
        picture.shape.frame = frame;
        picture.shape.radii = [radius.max(0.) as f32; 4];
        picture.opacity *= layer.opacity as f32;
        if !picture.valid() {
            return Err(Error::Geometry.into());
        }
        self.picture(image, picture, clip)
    }

    pub(super) fn picture(
        &self,
        image: &mut PictureLayer,
        picture: Picture,
        clip: Edges,
    ) -> Result<(), PaintError> {
        use PaintError::Unsupported;
        let source = self.pictures.ok_or(Unsupported("picture"))?;
        let shape = picture.shape;
        let radius = shape.radii[0];
        if shape.radii != [radius; 4] || radius != 0. && shape.smooth {
            return Err(Unsupported("picture corners"));
        }
        let transform = Affine {
            a: self.scale,
            d: self.scale,
            ..Affine::IDENTITY
        };
        let bounds = Edges::frame(shape.frame).device(self.scale, true);
        let visible = clip.intersect(bounds);
        if radius != 0. && visible != bounds && visible.positive() {
            return Err(Unsupported("clipped picture corners"));
        }
        let mut supplied = false;
        source.pixels(picture.handle, &mut |pixels| {
            if std::mem::replace(&mut supplied, true) {
                return Err(Unsupported("multiple picture frames"));
            }
            if !visible.positive() || picture.opacity == 0. {
                return Ok(());
            }
            let mask = CornerClip {
                frame: visible.points(self.scale),
                radius: f64::from(radius),
                corners: [true; 4],
            };
            let tint = picture
                .tint
                .map(|color| bgra(color).map(|v| v * picture.opacity));
            let draw = |layer: &mut PictureLayer| {
                layer.draw_pixels(pixels, picture.image, transform, false, tint, Some(mask))
            };
            if picture.opacity < 1. && tint.is_none() {
                let mut faded = PictureLayer::covering(visible.points(1.))?;
                draw(&mut faded)?;
                image.composite(&faded, picture.opacity)?;
            } else {
                draw(image)?;
            }
            Ok(())
        })?;
        if !supplied {
            return Err(Unsupported("missing picture"));
        }
        Ok(())
    }
}
