#![forbid(unsafe_code)]

use loom_compiler::{Options, libraries::Libraries};
use loom_render::{
    TableRange,
    bindings::{PageScene, Prepared},
    list::{Command, DisplayList, Surface, TextLine},
    picture_layer::PictureLayer,
    runtime::{AccessHost, Grid, Page, PageSurface, Size},
    software::{GlyphMask, GlyphSource, PaintError, paint_with_text},
    text::{TextAnswer, TextHost, TextItem},
};
use loom_runtime::model::Trust;

struct Host;

impl AccessHost for Host {}

impl TextHost for Host {
    fn text(&mut self, _: TextItem<'_>, _: f64) -> TextAnswer {
        TextAnswer {
            size: Size {
                width: 8.,
                height: 6.,
            },
            reusable: true,
        }
    }

    fn image(&mut self, _: &str) -> Size {
        Size::default()
    }
}

impl GlyphSource for Host {
    fn masks(
        &self,
        _: TextLine,
        _: f32,
        _: &mut dyn FnMut(GlyphMask<'_>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        panic!("posed text reached the glyph source")
    }
}

fn draw(body: &str, scale: usize, right_to_left: bool) -> Result<PictureLayer, PaintError> {
    let source = format!("ZStack(alignment: .topLeading) {{ {body} }}.fillWidth().fillHeight()");
    let options = Options {
        trust: loom_compiler::Trust::App,
        prelude: None,
        libraries: &Libraries::standard(),
        resolver: None,
        source_id: None,
        lints: false,
        pixels: false,
    };
    let bytes = loom_compiler::compile(&source, &options)
        .unwrap()
        .document
        .encoded()
        .unwrap();
    let screen = PageSurface {
        viewport: Size {
            width: 32.,
            height: 24.,
        },
        grid: Grid {
            backing: scale as f64,
            ..Grid::default()
        },
        right_to_left,
        ..Default::default()
    };
    let page = Page::open_bytes(&bytes, Trust::App, &[], &[], screen, &mut Host).unwrap();
    let snapshot = page.snapshot().unwrap();
    let scene = PageScene::new(&snapshot, Prepared::default());
    let runtime = scene.frame();
    let count = runtime.display.layers.len() as u32;
    let list = DisplayList {
        commands: &[Command::Layers(TableRange { start: 0, count })],
        ..Default::default()
    };
    let surface = Surface {
        width: 32.,
        height: 24.,
        scale: scale as f32,
        effects: true,
    };
    paint_with_text(surface, list, runtime, &Host)
}

#[test]
fn a_box_moves_scales_and_turns_about_its_center_before_clipping() {
    for (pose, left, top, width, height) in [
        (".offset(x: 12, y: 8)", 12, 8, 8, 4),
        (".scale(2).offset(x: 12, y: 8)", 8, 6, 16, 8),
        (".rotation(90).offset(x: 12, y: 8)", 14, 6, 4, 8),
        (".offset(x: -3, y: 22)", 0, 22, 5, 2),
        (".scale(0)", 0, 0, 0, 0),
    ] {
        let body = format!(r##"Rect().frame(width: 8, height: 4).background("#ff0000"){pose}"##);
        for scale in [1, 2] {
            let image = draw(&body, scale, false).unwrap();
            for (i, &pixel) in image.bgra().as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i % (32 * scale) / scale, i / (32 * scale * scale));
                let inside = (left..left + width).contains(&x) && (top..top + height).contains(&y);
                let expected = if inside { [0, 0, 255, 255] } else { [0; 4] };
                assert_eq!(pixel, expected, "{pose} at {scale}x, pixel {i}");
            }
        }
    }
}

#[test]
fn a_fill_and_its_border_fade_once_after_placement() {
    for (pose, x, y) in [
        ("", 0, 0),
        (".offset(x: 12, y: 8)", 12, 8),
        (".rotation(90).offset(x: 12, y: 8)", 14, 6),
    ] {
        let body = format!(
            r##"Rect().frame(width: 8, height: 4).background("#ff0000").border("#00ff00", width: 1).opacity(0.5){pose}"##
        );
        for scale in [1, 2] {
            let image = draw(&body, scale, false).unwrap();
            let pixels = image.bgra().as_chunks::<4>().0;
            let at = |x: usize, y: usize| pixels[(y * 32 * scale + x) * scale];
            assert_eq!(at(x, y), [0, 128, 0, 128], "{pose} at {scale}x");
            assert_eq!(at(x + 1, y + 1), [0, 0, 128, 128], "{pose} at {scale}x");
        }
    }
}

const HALF: &str = r##"Svg("""<svg width="8" height="6"><path d="M0 0 H4 V6 H0Z" fill="#ff0000"/></svg>""").frame(width: 8, height: 6)"##;

#[test]
fn a_border_unequal_corners_and_a_vector_move_with_the_layer() {
    for shape in [
        r##"Spacer().frame(width: 8, height: 6).border("#ff0000", width: 1)"##,
        r##"ZStack {}.frame(width: 8, height: 6).background("#ff0000").cornerRadius(topLeading: 3, bottomTrailing: 2)"##,
        HALF,
    ] {
        for scale in [1, 2] {
            let placed = draw(
                &format!("{shape}.margin(leading: 12, top: 8)"),
                scale,
                false,
            )
            .unwrap();
            assert!(placed.bgra().iter().any(|&v| v != 0), "{shape}");
            let moved = draw(&format!("{shape}.offset(x: 12, y: 8)"), scale, false).unwrap();
            assert_eq!(moved.bgra(), placed.bgra(), "{shape} at {scale}x");
        }
    }
}

#[test]
fn a_vector_flips_only_in_a_right_to_left_layout() {
    let body = format!("{HALF}.flipsForRightToLeft(true)");
    for scale in [1, 2] {
        let left = draw(&body, scale, false).unwrap();
        let right = draw(&body, scale, true).unwrap();
        let row = |image: &PictureLayer| {
            image.bgra().as_chunks::<4>().0[..32 * scale]
                .iter()
                .map(|pixel| pixel[3])
                .collect::<Vec<_>>()
        };
        let mut expected = row(&left);
        assert_eq!(expected.iter().filter(|&&a| a == 255).count(), 4 * scale);
        expected.reverse();
        assert_eq!(row(&right), expected);
    }
}

#[test]
fn posed_text_is_refused_before_resolving_lines() {
    let body = r#"Text("A").offset(x: 12, y: 8)"#;
    assert_eq!(
        draw(body, 1, false).err(),
        Some(PaintError::Unsupported("turned text"))
    );
}
