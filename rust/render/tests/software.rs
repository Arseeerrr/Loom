#![forbid(unsafe_code)]

use loom_compiler::{Options, libraries::Libraries};
use loom_render::{
    Frame,
    list::{BoxShape, Command, DisplayList, Error, Layer, Quad, Surface, TextLine},
    runtime::{Display, Grid, PageLayout, Size},
    scene_drawing::SceneDrawing,
    software::{PaintError, paint},
};
use loom_runtime::{
    binary::DecodeProfile,
    display::Scene,
    document::decode,
    layout::{
        engine::TextAnswer,
        page::{TextHost, TextItem},
    },
    model::Trust,
    session::Session,
};

struct Boxes;
impl TextHost for Boxes {
    fn text(&mut self, _: TextItem<'_>, _: f64) -> TextAnswer {
        panic!("unexpected text")
    }
    fn image(&mut self, _: &str) -> Size {
        panic!("unexpected image")
    }
}

fn surface(scale: f32) -> Surface {
    Surface {
        width: 8.,
        height: 6.,
        scale,
        effects: true,
    }
}

fn frame() -> Frame {
    Frame {
        x: 0.,
        y: 0.,
        width: 8.,
        height: 6.,
    }
}

#[test]
fn clipped_page_fades_once_after_the_border_and_overlapping_fills() {
    let source = r##"
ZStack {
    Rect().frame(width: 8, height: 6).background("#FF0000")
    Rect().frame(width: 4, height: 4).background("#0000FF")
}.frame(width: 8, height: 6).cornerRadius(2).clip().border("#00FF00", width: 1).opacity(0.5)
"##;
    let options = Options {
        trust: loom_compiler::Trust::App,
        prelude: None,
        libraries: &Libraries::standard(),
        resolver: None,
        source_id: None,
        lints: false,
        pixels: false,
    };
    let bytes = loom_compiler::compile(source, &options)
        .unwrap()
        .document
        .encoded()
        .unwrap();
    let mut session =
        Session::open(decode(&bytes, DecodeProfile::Bundled).unwrap(), Trust::App).unwrap();
    let mut page = PageLayout::default();
    let size = Size {
        width: 8.,
        height: 6.,
    };
    page.show(&mut session, &mut Boxes, size).unwrap();
    for scale in [1, 2] {
        let grid = Grid {
            backing: scale as f64,
            ..Grid::default()
        };
        let mut scene = Scene::default();
        page.scene(size, grid, &mut scene);
        let drawing = SceneDrawing::new(&scene, frame(), &(), &Display::default()).unwrap();
        let image = paint(surface(scale as f32), drawing.list(), &drawing.content).unwrap();
        let pixels = image.bgra().as_chunks::<4>().0;
        assert_eq!(pixels.len(), 8 * 6 * scale * scale);
        let at = |x: usize, y: usize| pixels[y * scale * 8 * scale + x * scale];
        assert_eq!(at(3, 0), [0, 128, 0, 128]);
        assert_eq!(at(1, 3), [0, 0, 128, 128]);
        assert_eq!(at(3, 3), [128, 0, 0, 128]);
        assert_eq!(at(7, 3), [0, 128, 0, 128]);
        assert!(pixels.iter().all(|p| p[3] <= 128));
        assert!(pixels[0][3] < 128);
        if scale == 2 {
            assert_eq!(pixels[0], [0; 4]);
        }
    }
}

#[test]
fn invalid_lists_and_missing_text_are_not_blank_pictures() {
    let mut list = DisplayList {
        commands: &[Command::Quad(0)],
        ..Default::default()
    };
    let content = Display::default();
    assert_eq!(
        paint(surface(1.), list, &content).err(),
        Some(PaintError::Invalid(Error::Index))
    );
    list.commands = &[
        Command::Group {
            layer: 0,
            children: 1,
        },
        Command::Text(0),
    ];
    list.layers = &[Layer::Opacity(0.)];
    list.text = &[TextLine {
        block: 0,
        line: 0,
        x: 0.,
        baseline: 0.,
        scale: 1.,
        opacity: 1.,
        tint: None,
    }];
    assert_eq!(
        paint(surface(1.), list, &content).err(),
        Some(PaintError::Unsupported("text"))
    );
    assert_eq!(
        paint(surface(f32::NAN), list, &content).err(),
        Some(PaintError::Invalid(Error::Surface))
    );
}

#[test]
fn clips_trim_the_paint_without_moving_the_border() {
    let clip = Frame {
        x: 2.,
        y: 0.,
        width: 4.,
        height: 4.,
    };
    let shape = BoxShape {
        frame: frame(),
        ..Default::default()
    };
    let list = DisplayList {
        commands: &[
            Command::Group {
                layer: 0,
                children: 1,
            },
            Command::Quad(0),
        ],
        layers: &[Layer::Clip(clip)],
        quads: &[Quad {
            shape,
            color: 0xff0000ff,
            border_color: 0x0000ffff,
            border: 1.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let image = paint(surface(1.), list, &Display::default()).unwrap();
    let pixels = image.bgra().as_chunks::<4>().0;
    for y in 0..6 {
        for x in 0..8 {
            let expected = if !(2..6).contains(&x) || y >= 4 {
                [0; 4]
            } else if y == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            assert_eq!(pixels[y * 8 + x], expected, "at {x}, {y}");
        }
    }
}
