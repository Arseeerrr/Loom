use crate::{
    Frame,
    clip::RoundedRect,
    geometry::{Affine, Edges},
    list::{BoxShape, Command, DisplayList, Error, Layer, Quad, Surface},
    picture_layer::{CornerClip, PictureLayer},
    runtime::{Display, Op, RuntimeFrame, rectangle},
};
use loom_pixels::{Area, Outline, Place, Round, round_coverage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintError {
    Invalid(Error),
    Unsupported(&'static str),
}

impl From<Error> for PaintError {
    fn from(error: Error) -> Self {
        Self::Invalid(error)
    }
}

pub fn paint(
    surface: Surface,
    list: DisplayList<'_>,
    content: &Display,
) -> Result<PictureLayer, PaintError> {
    surface.validate()?;
    RuntimeFrame {
        display: content,
        resources: &(),
    }
    .compose(list)
    .validate()?;
    let frame = Frame {
        width: f64::from((surface.width * surface.scale).ceil()),
        height: f64::from((surface.height * surface.scale).ceil()),
        ..Default::default()
    };
    let mut image = PictureLayer::covering(frame)?;
    let painter = Painter {
        list,
        content,
        scale: surface.scale.into(),
    };
    painter.draw(&mut image, list.commands, Edges::frame(frame))?;
    Ok(image)
}

struct Painter<'a> {
    list: DisplayList<'a>,
    content: &'a Display,
    scale: f64,
}

impl Painter<'_> {
    fn draw(
        &self,
        image: &mut PictureLayer,
        mut commands: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        use PaintError::Unsupported;
        while let Some((&command, rest)) = commands.split_first() {
            commands = rest;
            match command {
                Command::Quad(i) => self.quad(image, self.list.quads[i as usize], clip)?,
                Command::Group { layer, children } => {
                    let (group, tail) = rest.split_at(children as usize);
                    self.group(image, self.list.layers[layer as usize], group, clip)?;
                    commands = tail;
                }
                Command::Layers(range) => {
                    for i in range.start..range.start + range.count {
                        let layer = &self.content.layers[i as usize];
                        let bounds =
                            clip.intersect(Edges::frame(layer.clip).device(self.scale, false));
                        let ops = self.content.ops(i as usize);
                        if ops.is_empty() {
                            return Err(Unsupported("hosted content"));
                        }
                        for &op in ops {
                            let quad = rectangle(op, layer.opacity).ok_or_else(|| {
                                Unsupported(match op {
                                    Op::Text { .. } => "text",
                                    Op::Picture { .. } => "picture",
                                    Op::Vector { .. } => "vector",
                                    _ => "unresolved corners",
                                })
                            })?;
                            self.quad(image, quad, bounds)?;
                        }
                    }
                }
                Command::Text(_) => return Err(Unsupported("text")),
                Command::Picture(_) => return Err(Unsupported("picture")),
                Command::GradientPicture(_) => return Err(Unsupported("gradient")),
                Command::Path(_) => return Err(Unsupported("path")),
                Command::Glass(_) => return Err(Unsupported("glass")),
                Command::Shadow(_) => return Err(Unsupported("shadow")),
            }
        }
        Ok(())
    }

    fn group(
        &self,
        image: &mut PictureLayer,
        layer: Layer,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        use PaintError::Unsupported;
        let (bounds, mask, opacity) = match layer {
            Layer::Clip(frame) => {
                return self.draw(
                    image,
                    children,
                    clip.intersect(Edges::frame(frame).device(self.scale, false)),
                );
            }
            Layer::RoundedClip(shape) => {
                let mask = self.shape(shape)?;
                (clip.intersect(mask.rect), Some(mask), 1.)
            }
            Layer::Opacity(1.) => return self.draw(image, children, clip),
            Layer::Opacity(alpha) => (clip, None, alpha),
            Layer::Composite(frame) => (
                clip.intersect(Edges::frame(frame).device(self.scale, false)),
                None,
                1.,
            ),
            Layer::Transform(_) => return Err(Unsupported("transform")),
            Layer::Mask { .. } => return Err(Unsupported("mask")),
            Layer::Cut { .. } => return Err(Unsupported("cutout")),
            Layer::CrossFade { .. } => return Err(Unsupported("cross-fade")),
            Layer::Blur(_) => return Err(Unsupported("blur")),
            Layer::ContentShadow { .. } => return Err(Unsupported("shadow")),
            Layer::Blend { .. } => return Err(Unsupported("blend")),
        };
        if children.is_empty() || !bounds.positive() || opacity == 0. {
            return self.draw(image, children, Edges::default());
        }
        let mut group = PictureLayer::covering(bounds.points(1.))?;
        self.draw(&mut group, children, bounds)?;
        if let Some(mask) = mask {
            let [tl, tr, br, bl] = mask.radii;
            let radii = [tl, tr, bl, br];
            for (i, &radius) in radii.iter().enumerate() {
                if radius > 0. && !radii[..i].contains(&radius) {
                    let corners = radii.map(|r| r == radius);
                    group.keep_corners(
                        CornerClip {
                            frame: mask.rect.points(1.),
                            radius,
                            corners,
                        },
                        Affine::IDENTITY,
                    )?;
                }
            }
        }
        image.composite(&group, opacity)?;
        Ok(())
    }

    fn shape(&self, shape: BoxShape) -> Result<RoundedRect, PaintError> {
        if shape.smooth && shape.radii != [0.; 4] {
            return Err(PaintError::Unsupported("continuous corners"));
        }
        if shape.needs_contour() {
            return Err(PaintError::Unsupported("wide corners"));
        }
        let shape = RoundedRect::pixels(shape, self.scale);
        if !crate::list::frame_ok(shape.rect.points(1.)) {
            return Err(Error::Geometry.into());
        }
        Ok(shape)
    }

    fn quad(&self, image: &mut PictureLayer, quad: Quad, clip: Edges) -> Result<(), PaintError> {
        if quad.gradient.is_some() {
            return Err(PaintError::Unsupported("gradient"));
        }
        let shape = self.shape(quad.shape)?;
        let part = clip.intersect(shape.rect);
        if !part.positive() {
            return Ok(());
        }
        if shape.radii == [0.; 4] && quad.border == 0. {
            if quad.color & 255 != 0 {
                let area = Outline::Rect([part.left, part.top, part.right, part.bottom]);
                image.ink().fill(&area, bgra(quad.color));
            }
            return Ok(());
        }
        let frame = shape.rect.points(1.);
        let middle = [frame.x + frame.width / 2., frame.y + frame.height / 2.];
        let width = (f64::from(quad.border) * self.scale - 0.5).ceil().max(1.);
        let paint = |image: &mut PictureLayer, part: Edges, radius: f64| {
            if !part.positive() {
                return;
            }
            let area = Area {
                columns: part.left as i64..part.right as i64,
                rows: part.top as i64..part.bottom as i64,
            };
            let outer = Round {
                middle,
                size: [frame.width, frame.height],
                radius,
                corners: [true; 4],
                unit: 1.,
            };
            let inverse = Place {
                a: 1.,
                b: 0.,
                c: 0.,
                d: 1.,
                tx: 0.,
                ty: 0.,
            };
            let canvas = image.ink().canvas_mut();
            if quad.color & 255 != 0 {
                canvas.fill(
                    bgra(quad.color),
                    &round_coverage(&area, &inverse, &outer, None),
                );
            }
            if quad.border > 0. && quad.border_color & 255 != 0 {
                let inner = Round {
                    size: outer.size.map(|v| (v - 2. * width).max(0.)),
                    radius: (radius - width).max(0.),
                    ..outer
                };
                canvas.fill(
                    bgra(quad.border_color),
                    &round_coverage(&area, &inverse, &outer, Some(&inner)),
                );
            }
        };
        let [tl, tr, br, bl] = shape.radii;
        if shape.radii == [tl; 4] {
            paint(image, part, tl);
        } else {
            let [x, y] = middle.map(f64::floor);
            for (left, right, top, bottom, radius) in [
                (part.left, x, part.top, y, tl),
                (x, part.right, part.top, y, tr),
                (part.left, x, y, part.bottom, bl),
                (x, part.right, y, part.bottom, br),
            ] {
                paint(
                    image,
                    part.intersect(Edges {
                        left,
                        top,
                        right,
                        bottom,
                    }),
                    radius,
                );
            }
        }
        Ok(())
    }
}

fn bgra(color: u32) -> [f32; 4] {
    let [r, g, b, a] = color.to_be_bytes().map(|value| f32::from(value) / 255.);
    [b * a, g * a, r * a, a]
}
