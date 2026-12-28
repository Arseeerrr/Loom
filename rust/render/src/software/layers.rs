//! The layers of a group that move or mix what its children drew.

use super::{Painter, PaintError, corners, integral, packed};
use crate::{
    Frame,
    geometry::{Affine, Edges},
    list::{BoxShape, Command, Cutout, Error, MAX_GROUP_DEPTH, Quad},
    picture_layer::PictureLayer,
    runtime::{DisplayLayer, Op, Pose, RuntimeFrame, layer_pose, rectangle, transform},
    turns::{even, turned_scale},
};
use loom_pixels::{Area, Blur, Image, blur, floats, bytes, polygon_coverage};

fn op_bounds(ops: &[Op]) -> Edges {
    ops.iter()
        .map(|op| Edges::frame(op.frame()))
        .reduce(|a, b| Edges {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
        .unwrap_or_default()
}

impl<'a> Painter<'a> {
    pub(super) fn display_layer(
        &self,
        image: &mut PictureLayer,
        index: usize,
        clip: Edges,
    ) -> Result<(), PaintError> {
        let display = self.runtime.display;
        let layer = &display.layers[index];
        let ops = display.ops(index);
        let clip = clip.intersect(Edges::frame(layer.clip).device(self.scale, !self.rounded_clip));
        if ops.is_empty() && !self.runtime.has_hosted_content(layer.instance) {
            return Ok(());
        }
        if let [Op::Picture { frame, radius }] = ops
            && !self.runtime.has_hosted_content(layer.instance)
        {
            return self.placed_picture(image, layer, *frame, *radius, clip);
        }
        let pose = self
            .runtime
            .resources
            .layout()
            .map_or_else(Pose::default, |layout| layer_pose(layout, layer));
        if pose != Pose::default() && ops.iter().any(|op| matches!(op, Op::Text { .. })) {
            return Err(PaintError::Unsupported("turned text"));
        }
        let placed_by_scene = self.transformed && display.surface().is_none();
        let place = if pose == Pose::default() || placed_by_scene {
            None
        } else {
            let t = transform(layer.frame, pose)?;
            if !even(t) || ops.iter().any(|op| matches!(op, Op::Vector { .. })) {
                if t.inverse().is_none() {
                    return Ok(());
                }
                if self.runtime.has_hosted_content(layer.instance) {
                    return Err(PaintError::Unsupported("transformed hosted content"));
                }
                if ops.iter().any(|op| matches!(op, Op::Picture { .. })) {
                    return Err(PaintError::Unsupported("transformed picture"));
                }
                return self.turned_layer(image, layer, ops, t, clip);
            }
            Some(t)
        };
        let group = layer.opacity < 1.
            && (ops.len() > 1
                || !ops.is_empty() && self.runtime.has_hosted_content(layer.instance));
        if !group {
            return self.layer_ops(image, layer, ops, clip, place);
        }
        let bounds = if ops
            .iter()
            .any(|op| matches!(op, Op::Text { .. } | Op::Picture { .. }))
            || self.runtime.has_hosted_content(layer.instance)
        {
            clip
        } else {
            let frame = op_bounds(ops).points(1.);
            let placed = place.map_or(frame, |t| t.bounds(frame));
            clip.intersect(Edges::frame(placed).device(self.scale, true))
        };
        if !bounds.positive() || layer.opacity <= 0. {
            return self.layer_ops(image, layer, ops, Edges::default(), place);
        }
        let mut group = PictureLayer::covering(bounds.points(1.))?;
        let opaque = DisplayLayer {
            opacity: 1.,
            ..*layer
        };
        self.layer_ops(&mut group, &opaque, ops, clip, place)?;
        image.composite(&group, layer.opacity as f32)?;
        Ok(())
    }

    fn turned_layer(
        &self,
        image: &mut PictureLayer,
        layer: &DisplayLayer,
        ops: &[Op],
        t: Affine,
        clip: Edges,
    ) -> Result<(), PaintError> {
        let size = turned_scale(t);
        let device = Affine {
            a: t.a / size,
            b: t.b / size,
            c: t.c / size,
            d: t.d / size,
            tx: t.tx * self.scale,
            ty: t.ty * self.scale,
        };
        if !device.is_finite() {
            return Err(Error::Geometry.into());
        }
        let painter = Self {
            scale: self.scale * size,
            ..*self
        };
        let bounds = op_bounds(ops).device(painter.scale, true);
        if !bounds.positive() || !clip.positive() || layer.opacity <= 0. {
            return painter.layer_ops(image, layer, ops, Edges::default(), None);
        }
        let opaque = DisplayLayer {
            opacity: 1.,
            ..*layer
        };
        let mut source = PictureLayer::covering(bounds.points(1.))?;
        painter.layer_ops(&mut source, &opaque, ops, bounds, None)?;
        Self::turned_pixels(image, device, &source, clip, layer.opacity as f32)
    }

    fn layer_ops(
        &self,
        image: &mut PictureLayer,
        layer: &DisplayLayer,
        ops: &[Op],
        clip: Edges,
        transform: Option<Affine>,
    ) -> Result<(), PaintError> {
        for &op in ops {
            let mut quad = match op {
                Op::Picture { frame, radius } => {
                    self.placed_picture(image, layer, frame, radius, clip)?;
                    continue;
                }
                Op::Text {
                    frame,
                    color,
                    align,
                } => {
                    self.text(image, layer, frame, color, align, clip)?;
                    continue;
                }
                Op::Vector { .. } => {
                    self.vector(image, layer, op, clip)?;
                    continue;
                }
                Op::Corners { frame, color } => {
                    let (radii, smooth) = self.runtime.resources.corners(layer)?;
                    if !radii.iter().all(|r| r.is_finite() && *r >= 0.) {
                        return Err(Error::Geometry.into());
                    }
                    Quad {
                        shape: BoxShape {
                            frame,
                            radii,
                            smooth,
                        },
                        color: packed(color, layer.opacity),
                        ..Default::default()
                    }
                }
                Op::Fill { .. } | Op::Stroke { .. } => {
                    rectangle(op, layer.opacity).ok_or(Error::Geometry)?
                }
            };
            if let Some(t) = transform {
                let scale = t.magnitude();
                quad.shape.frame = t.bounds(quad.shape.frame);
                quad.shape.radii = quad.shape.radii.map(|r| (f64::from(r) * scale) as f32);
                quad.border = (f64::from(quad.border) * scale) as f32;
                if !quad.shape.valid() || !quad.border.is_finite() {
                    return Err(Error::Geometry.into());
                }
            }
            self.quad(image, quad, clip)?;
        }
        if let Some(page) = self.runtime.hosted(layer.instance) {
            self.hosted(image, layer, page, clip)?;
        } else if let Some(mut picture) = self.runtime.hosted_picture(layer.instance) {
            if let Some(t) = transform {
                picture = picture.transformed(t);
            }
            picture.opacity *= layer.opacity as f32;
            self.picture(image, picture, clip)?;
        }
        Ok(())
    }

    /// The page a layer hosts: its layers are drawn upright into a layer of
    /// the size of the host's frame, which is laid on the picture at the
    /// frame's corner with the opacity of the host and cut by the frame and
    /// by `clip`. A corner between device pixels is refused, as the window
    /// draws the page there with edges of partial coverage.
    pub(super) fn hosted(
        &self,
        image: &mut PictureLayer,
        host: &DisplayLayer,
        page: RuntimeFrame<'a>,
        clip: Edges,
    ) -> Result<(), PaintError> {
        use PaintError::Unsupported;
        if self.depth >= MAX_GROUP_DEPTH {
            return Err(Error::Limit.into());
        }
        if page.display.drawing().is_some() {
            return Err(Unsupported("hosted scene"));
        }
        if self.runtime.resources.layout().is_some_and(|layout| layer_pose(layout, host) != Pose::default()) {
            return Err(Unsupported("transformed hosted content"));
        }
        crate::runtime::Input::Runtime(page).validate()?;
        let place = Edges::frame(host.frame).device(self.scale, true);
        if !crate::list::frame_ok(place.points(1.)) {
            return Err(Error::Geometry.into());
        }
        let visible = clip.intersect(place);
        if !visible.positive() || host.opacity <= 0. || page.display.layers.is_empty() {
            return Ok(());
        }
        if !integral(place) {
            return Err(Unsupported("hosted content between pixels"));
        }
        let size = Frame {
            x: 0.,
            y: 0.,
            width: place.right - place.left,
            height: place.bottom - place.top,
        };
        let mut content = PictureLayer::covering(size)?;
        let whole = Edges {
            left: 0.,
            top: 0.,
            right: size.width,
            bottom: size.height,
        };
        let commands = [Command::Layers(crate::TableRange {
            start: 0,
            count: page.display.layers.len() as u32,
        })];
        Self {
            list: Default::default(),
            runtime: page,
            depth: self.depth + 1,
            ..*self
        }
        .draw(&mut content, &commands, whole)?;
        let area = content.area().clone();
        let (width, height) = (
            (area.columns.end - area.columns.start) as usize,
            (area.rows.end - area.rows.start) as usize,
        );
        let pixels = Image::new(content.bgra(), width, height, width * 4).ok_or(Error::Geometry)?;
        let mut shown = image.empty();
        let at = Affine {
            tx: place.left,
            ty: place.top,
            ..Affine::IDENTITY
        };
        shown.draw_pixels(pixels, size, at, true, None, None)?;
        if visible != place {
            let coverage = polygon_coverage(&[corners(visible)], false, shown.area());
            shown.ink().canvas_mut().keep(&coverage);
        }
        image.composite(&shown, host.opacity as f32)?;
        Ok(())
    }

    /// `Layer::Transform`: the children are drawn upright into a layer of
    /// their own, and the layer is laid on the picture through the matrix,
    /// sampled bilinearly, with the edge of the layer smoothed. The matrix is
    /// in points, so its shift is scaled; what the matrix throws out of `clip`
    /// is cut. A matrix that cannot be inverted shows nothing.
    pub(super) fn turned(
        &self,
        image: &mut PictureLayer,
        t: Affine,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        let device = Affine {
            tx: t.tx * self.scale,
            ty: t.ty * self.scale,
            ..t
        };
        if !device.is_finite() {
            return Err(Error::Geometry.into());
        }
        let (content, _) = self.isolated_under(image, device, children)?;
        Self::turned_pixels(image, device, &content, clip, 1.)
    }

    fn turned_pixels(
        image: &mut PictureLayer,
        device: Affine,
        content: &PictureLayer,
        clip: Edges,
        opacity: f32,
    ) -> Result<(), PaintError> {
        let area = content.area();
        let frame = Frame {
            x: area.columns.start as f64,
            y: area.rows.start as f64,
            width: (area.columns.end - area.columns.start) as f64,
            height: (area.rows.end - area.rows.start) as f64,
        };
        let part = clip.intersect(Edges::frame(device.bounds(frame)));
        if !part.positive() {
            return Ok(());
        }
        let mut turned = PictureLayer::covering(part.points(1.))?;
        let pixels = content.image().ok_or(Error::Geometry)?;
        turned.draw_pixels(pixels, frame, device, false, None, None)?;
        if !integral(clip) {
            let coverage = polygon_coverage(&[corners(clip)], false, turned.area());
            turned.ink().canvas_mut().keep(&coverage);
        }
        image.composite(&turned, opacity)?;
        Ok(())
    }

    /// The children drawn upright into a blank layer of the picture's size,
    /// with the edges of the whole layer.
    pub(super) fn isolated(&self, image: &PictureLayer, children: &[Command]) -> Result<(PictureLayer, Edges), PaintError> {
        self.isolated_under(image, Affine::IDENTITY, children)
    }

    pub(super) fn isolated_under(
        &self,
        image: &PictureLayer,
        place: Affine,
        children: &[Command],
    ) -> Result<(PictureLayer, Edges), PaintError> {
        let mut content = image.empty();
        let area = content.area().clone();
        let whole = Edges {
            left: area.columns.start as f64,
            top: area.rows.start as f64,
            right: area.columns.end as f64,
            bottom: area.rows.end as f64,
        };
        let behind = super::Behind {
            layer: image,
            place,
            parent: self.behind,
        };
        self.under(&behind).draw(&mut content, children, whole)?;
        Ok((content, whole))
    }

    /// `Layer::Blur`: what the children drew is blurred as a whole by a
    /// Gaussian of `sigma` points and then cut by the clip. Nothing beyond the
    /// picture is blurred in, and the edges of the picture are clear.
    pub(super) fn blurred(
        &self,
        image: &mut PictureLayer,
        sigma: f32,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        if sigma <= 0. || children.is_empty() || !clip.positive() {
            return self.draw(image, children, if sigma <= 0. { clip } else { Edges::default() });
        }
        let (content, whole) = self.isolated(image, children)?;
        let area = content.area().clone();
        let (width, height) = (
            (area.columns.end - area.columns.start) as usize,
            (area.rows.end - area.rows.start) as usize,
        );
        let mut pixels = floats(content.bgra(), width, height, width * 4).ok_or(Error::Geometry)?;
        let look = Blur {
            radius: sigma,
            radius_y: sigma,
            within: None,
            extends_edges: false,
            linear_light: false,
            size: [width as f64 / self.scale, height as f64 / self.scale],
            scale: self.scale,
        };
        if !blur(&mut pixels, width, height, &look) {
            return Err(Error::Geometry.into());
        }
        let blurred = bytes(&pixels);
        let source = Image::new(&blurred, width, height, width * 4).ok_or(Error::Geometry)?;
        let mut shown = image.empty();
        let frame = Frame {
            x: whole.left,
            y: whole.top,
            width: whole.right - whole.left,
            height: whole.bottom - whole.top,
        };
        shown.draw_pixels(source, frame, Affine::IDENTITY, true, None, None)?;
        if clip.intersect(whole) != whole {
            let coverage = polygon_coverage(&[corners(clip.intersect(whole))], false, shown.area());
            shown.ink().canvas_mut().keep(&coverage);
        }
        image.composite(&shown, 1.)?;
        Ok(())
    }

    /// Lays a layer drawn for the whole picture on it, cut by the clip.
    fn lay(&self, image: &mut PictureLayer, mut shown: PictureLayer, whole: Edges, clip: Edges) -> Result<(), PaintError> {
        if clip.intersect(whole) != whole {
            let coverage = polygon_coverage(&[corners(clip.intersect(whole))], false, shown.area());
            shown.ink().canvas_mut().keep(&coverage);
        }
        image.composite(&shown, 1.)?;
        Ok(())
    }

    /// `Layer::Mask`: the children before `content` are the body, the ones
    /// from it on draw the stencil; the body keeps the alpha of the stencil.
    pub(super) fn masked(
        &self,
        image: &mut PictureLayer,
        content: u32,
        bounds: Frame,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        let (body, stencil) = children.split_at((content as usize).min(children.len()));
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        let (mut shown, whole) = if self.shades.is_some() {
            let covered = clip.intersect(Edges::frame(bounds).device(self.scale, true));
            if !covered.positive() {
                return Ok(());
            }
            let whole = Edges {
                left: covered.left.floor(),
                top: covered.top.floor(),
                right: covered.right.ceil(),
                bottom: covered.bottom.ceil(),
            };
            let mut shown = PictureLayer::covering(whole.points(1.))?;
            self.draw(&mut shown, body, whole)?;
            (shown, whole)
        } else {
            self.isolated(image, body)?
        };
        let (mask, _) = self.isolated(if self.shades.is_some() { &shown } else { image }, stencil)?;
        shown.keep_alpha(&mask)?;
        self.lay(image, shown, whole, clip)
    }

    /// `Layer::CrossFade`: the children before `before` are the old picture,
    /// the rest the new one, mixed by `progress`. At the ends only one is drawn.
    pub(super) fn crossed(
        &self,
        image: &mut PictureLayer,
        before: u32,
        progress: f32,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        let (old, new) = children.split_at((before as usize).min(children.len()));
        if progress == 0. {
            return self.draw(image, old, clip);
        }
        if progress == 1. {
            return self.draw(image, new, clip);
        }
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        let (previous, whole) = self.isolated(image, old)?;
        let (mut shown, _) = self.isolated(image, new)?;
        shown.cross(&previous, progress)?;
        self.lay(image, shown, whole, clip)
    }

    /// `Layer::ContentShadow`: under what the children drew lies its own
    /// shape, in `color`, moved by `offset` points and blurred by a Gaussian of
    /// `sigma` points.
    pub(super) fn shaded(
        &self,
        image: &mut PictureLayer,
        offset: [f32; 2],
        sigma: f32,
        color: u32,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        let (content, whole) = self.isolated(image, children)?;
        let area = content.area().clone();
        let (width, height) = (
            (area.columns.end - area.columns.start) as usize,
            (area.rows.end - area.rows.start) as usize,
        );
        let [r, g, b, a] = color.to_be_bytes().map(|v| f32::from(v) / 255.);
        let mut pixels = floats(content.bgra(), width, height, width * 4).ok_or(Error::Geometry)?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = pixel[3] * a;
            *pixel = [b * alpha, g * alpha, r * alpha, alpha];
        }
        if sigma > 0. {
            let look = Blur {
                radius: sigma,
                radius_y: sigma,
                within: None,
                extends_edges: false,
                linear_light: false,
                size: [width as f64 / self.scale, height as f64 / self.scale],
                scale: self.scale,
            };
            if !blur(&mut pixels, width, height, &look) {
                return Err(Error::Geometry.into());
            }
        }
        let shade = bytes(&pixels);
        let source = Image::new(&shade, width, height, width * 4).ok_or(Error::Geometry)?;
        let moved = Affine {
            tx: f64::from(offset[0]) * self.scale,
            ty: f64::from(offset[1]) * self.scale,
            ..Affine::IDENTITY
        };
        let frame = Frame {
            x: whole.left,
            y: whole.top,
            width: whole.right - whole.left,
            height: whole.bottom - whole.top,
        };
        let mut shown = image.empty();
        shown.draw_pixels(source, frame, moved, false, None, None)?;
        shown.composite(&content, 1.)?;
        self.lay(image, shown, whole, clip)
    }

    /// `Layer::Cut`: inside `bounds` (a pixel wider on each side) the children
    /// are drawn on a clear layer and combined with what is already there.
    /// `DestinationOut` takes the shape of the children out of the picture,
    /// `SourceOut` leaves only what the children draw where the picture was
    /// clear, and `Copy` takes the shape out and draws the children in its
    /// place. Outside of the bounds, or of `clip`, nothing changes.
    pub(super) fn cut(
        &self,
        image: &mut PictureLayer,
        bounds: Frame,
        mode: Cutout,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        let region = Edges::frame(bounds).device(self.scale, false);
        let region = Edges {
            left: region.left - 1.,
            top: region.top - 1.,
            right: region.right + 1.,
            bottom: region.bottom + 1.,
        };
        let whole = {
            let area = image.area();
            Edges {
                left: area.columns.start as f64,
                top: area.rows.start as f64,
                right: area.columns.end as f64,
                bottom: area.rows.end as f64,
            }
        };
        let part = region.intersect(clip).intersect(whole);
        if children.is_empty() || !part.positive() {
            return self.draw(image, children, Edges::default());
        }
        let (layer, _) = self.isolated(image, children)?;
        let area = image.area().clone();
        let width = (area.columns.end - area.columns.start) as usize;
        let height = (area.rows.end - area.rows.start) as usize;
        let mut out = image.bgra().to_vec();
        let drawn = layer.bgra();
        let scaled = |value: u8, by: u8| ((u32::from(value) * u32::from(255 - by) + 127) / 255) as u8;
        for y in part.top as i64..part.bottom as i64 {
            for x in part.left as i64..part.right as i64 {
                let at = ((y - area.rows.start) as usize * width + (x - area.columns.start) as usize) * 4;
                let (under, over) = (&image.bgra()[at..at + 4], &drawn[at..at + 4]);
                for channel in 0..4 {
                    out[at + channel] = match mode {
                        Cutout::SourceOut => scaled(over[channel], under[3]),
                        Cutout::DestinationOut | Cutout::Copy => scaled(under[channel], over[3]),
                    };
                }
            }
        }
        let pixels = Image::new(&out, width, height, width * 4).ok_or(Error::Geometry)?;
        let mut made = image.empty();
        let frame = Frame {
            x: whole.left,
            y: whole.top,
            width: whole.right - whole.left,
            height: whole.bottom - whole.top,
        };
        made.draw_pixels(pixels, frame, Affine::IDENTITY, true, None, None)?;
        let replaced = Area {
            columns: part.left as i64..part.right as i64,
            rows: part.top as i64..part.bottom as i64,
        };
        image.ink().canvas_mut().replace(&replaced, made.ink().canvas());
        if matches!(mode, Cutout::Copy) {
            self.draw(image, children, part)?;
        }
        Ok(())
    }

    pub(super) fn alpha_filter(
        &self,
        image: &mut PictureLayer,
        bounds: Frame,
        filter: crate::silhouette::Silhouette,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        if self.transformed || bounds.width <= 0. || bounds.height <= 0. {
            return self.draw(image, children, clip);
        }
        let reach = (f64::from(filter.radius.abs()) + 3. * f64::from(filter.blur)) * self.scale;
        let region = Edges::frame(bounds).device(self.scale, false);
        let region = Edges {
            left: (region.left - reach).floor(),
            top: (region.top - reach).floor(),
            right: (region.right + reach).ceil(),
            bottom: (region.bottom + reach).ceil(),
        };
        let (content, whole) = self.isolated(image, children)?;
        let area = content.area().clone();
        let (width, height) = (
            (area.columns.end - area.columns.start) as usize,
            (area.rows.end - area.rows.start) as usize,
        );
        let filtered = crate::silhouette::draw(
            content.bgra().as_chunks::<4>().0,
            width,
            [self.scale as f32; 2],
            filter,
            true,
        );
        let source = Image::new(&filtered, width, height, width * 4).ok_or(Error::Geometry)?;
        let mut shown = image.empty();
        let frame = Frame {
            x: whole.left,
            y: whole.top,
            width: whole.right - whole.left,
            height: whole.bottom - whole.top,
        };
        shown.draw_pixels(source, frame, Affine::IDENTITY, true, None, None)?;
        self.lay(image, shown, whole, clip.intersect(region))
    }

    pub(super) fn projected(
        &self,
        image: &mut PictureLayer,
        projection: crate::turns::Projection,
        children: &[Command],
        clip: Edges,
    ) -> Result<(), PaintError> {
        const TAPS: [[f64; 2]; 4] = [
            [0.125, 0.375],
            [-0.125, -0.375],
            [0.375, -0.125],
            [-0.375, 0.125],
        ];
        if children.is_empty() || !clip.positive() {
            return self.draw(image, children, Edges::default());
        }
        let device = projection.scaled_device(self.scale);
        if !device.is_finite() {
            return Err(Error::Geometry.into());
        }
        let Some(back) = device.back() else {
            return self.draw(image, children, Edges::default());
        };
        let (content, whole) = self.isolated(image, children)?;
        let visible = clip.intersect(whole);
        if !visible.positive() {
            return Ok(());
        }
        let area = content.area().clone();
        let (width, height) = (
            (area.columns.end - area.columns.start) as usize,
            (area.rows.end - area.rows.start) as usize,
        );
        if width == 0 || height == 0 {
            return Ok(());
        }
        let src = content.bgra().as_chunks::<4>().0;
        let mut out = vec![0u8; width * height * 4];
        let dst = out.as_chunks_mut::<4>().0;
        let (x0, y0) = (area.columns.start as f64, area.rows.start as f64);
        let far = [width as f64 * 256., height as f64 * 256.];
        let c0 = (visible.left.floor() as i64 - area.columns.start).clamp(0, width as i64) as usize;
        let c1 = (visible.right.ceil() as i64 - area.columns.start).clamp(0, width as i64) as usize;
        let r0 = (visible.top.floor() as i64 - area.rows.start).clamp(0, height as i64) as usize;
        let r1 = (visible.bottom.ceil() as i64 - area.rows.start).clamp(0, height as i64) as usize;
        let spread = |texel: [u8; 4]| -> u64 {
            let wide = u64::from(u32::from_le_bytes(texel));
            let wide = (wide | wide << 16) & 0x0000_ffff_0000_ffff;
            (wide | wide << 8) & 0x00ff_00ff_00ff_00ff
        };
        for iy in r0..r1 {
            let py = y0 + iy as f64 + 0.5;
            let row = &mut dst[iy * width..][..width];
            for ix in c0..c1 {
                let px = x0 + ix as f64 + 0.5;
                let mut sum = 0x0080_0080_0080_0080u64;
                let mut hit = false;
                for [ox, oy] in TAPS {
                    let (x, y) = (px + ox, py + oy);
                    let w = x * back[0][2] + y * back[1][2] + back[2][2];
                    if !(w > 0. && w.is_finite()) {
                        continue;
                    }
                    let u = ((x * back[0][0] + y * back[1][0] + back[2][0]) / w - x0) * 256.;
                    let v = ((x * back[0][1] + y * back[1][1] + back[2][1]) / w - y0) * 256.;
                    if !(u >= 0. && u <= far[0] && v >= 0. && v <= far[1]) {
                        continue;
                    }
                    hit = true;
                    let (ui, vi) = ((u as u32).saturating_add(128), (v as u32).saturating_add(128));
                    let (right, below) = ((ui >> 8) as usize, (vi >> 8) as usize);
                    let above_row = &src[below.saturating_sub(1) * width..][..width];
                    let below_row = &src[below.min(height - 1) * width..][..width];
                    let (left, right) = (right.saturating_sub(1), right.min(width - 1));
                    let (fx, fy) = (ui & 255, vi & 255);
                    let both = (fx * fy + 128) >> 8;
                    let [fx, fy, both] = [fx, fy, both].map(u64::from);
                    let tap = spread(above_row[left]) * (256 + both - fx - fy)
                        + spread(above_row[right]) * (fx - both)
                        + spread(below_row[left]) * (fy - both)
                        + spread(below_row[right]) * both;
                    sum += (tap >> 2) & 0x3fff_3fff_3fff_3fff;
                }
                if hit {
                    let bytes = sum.to_le_bytes();
                    row[ix] = [bytes[1], bytes[3], bytes[5], bytes[7]];
                }
            }
        }
        let source = Image::new(&out, width, height, width * 4).ok_or(Error::Geometry)?;
        let mut shown = image.empty();
        let frame = Frame {
            x: whole.left,
            y: whole.top,
            width: whole.right - whole.left,
            height: whole.bottom - whole.top,
        };
        shown.draw_pixels(source, frame, Affine::IDENTITY, true, None, None)?;
        self.lay(image, shown, whole, clip)
    }
}
