#![forbid(unsafe_code)]
use loom_render::{
    Frame,
    list::{BoxShape, Command, DisplayList, Error, Picture, Surface},
    runtime::{Display, RuntimeFrame},
    software::{Bitmap, PaintError, PictureSource, paint, paint_with_pictures},
};

fn picture() -> Picture {
    let frame = Frame {
        width: 4.,
        height: 2.,
        ..Frame::default()
    };
    Picture {
        handle: 7,
        time: 0.,
        shape: BoxShape {
            frame,
            ..BoxShape::default()
        },
        image: frame,
        tint: None,
        opacity: 1.,
        grows: 1.,
    }
}

#[test]
fn a_bitmap_has_to_come_from_a_source() {
    let list = DisplayList {
        commands: &[Command::Picture(0)],
        pictures: &[picture()],
        ..DisplayList::default()
    };
    let surface = Surface {
        width: 4.,
        height: 2.,
        scale: 1.,
        effects: true,
    };
    assert_eq!(
        paint(surface, list, &Display::default()).err(),
        Some(PaintError::Unsupported("picture"))
    );
}

const TILE: [u8; 32] = [
    0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0, 0, 128, 128, 128, 128, 128, 0, 128,
    128, 0, 128, 128, 255, 255, 255, 255,
];
struct Tile;

impl PictureSource for Tile {
    fn pixels(
        &self,
        handle: u32,
        draw: &mut dyn FnMut(Bitmap<'_>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if handle != 7 {
            return Err(PaintError::Unsupported("missing picture"));
        }
        draw(Bitmap::new(&TILE, 4, 2, 16).unwrap())
    }
}

#[test]
fn the_decoded_bitmap_keeps_its_channels_and_refuses_a_missing_handle() {
    let surface = Surface {
        width: 4.,
        height: 2.,
        scale: 1.,
        effects: true,
    };
    let frame = RuntimeFrame {
        display: &Display::default(),
        resources: &(),
    };
    let show = |p| {
        paint_with_pictures(
            surface,
            DisplayList {
                commands: &[Command::Picture(0)],
                pictures: &[p],
                ..DisplayList::default()
            },
            frame,
            None,
            &Tile,
        )
    };
    assert_eq!(show(picture()).unwrap().bgra(), TILE);
    assert_eq!(
        show(Picture {
            handle: 8,
            ..picture()
        })
        .err(),
        Some(PaintError::Unsupported("missing picture"))
    );
    assert_eq!(
        show(Picture {
            time: f64::NAN,
            ..picture()
        })
        .err(),
        Some(PaintError::Invalid(Error::Geometry))
    );
}
