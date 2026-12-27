#![forbid(unsafe_code)]

use loom_compiler::{Options, libraries::Libraries};
use loom_motion::{
    Rect,
    modal::{ModalMotion, springs},
};
use loom_render::{Frame, list, scene_drawing::SceneDrawing, software::paint};
use loom_runtime::{
    access::AccessHost,
    controls::{
        Point,
        batch::{Input as Control, TimedInput},
        field::TextEdit,
        field_display::FieldUpdate,
        stretch::Motion,
    },
    display::Step,
    host::Effect,
    layout::{
        box_model::Size,
        engine::TextAnswer,
        page::{TextHost, TextItem},
    },
    model::{SlotId, Trust},
    page::{Page, Snapshot, Surface},
    session::{Event, Input},
};

fn label_size(action: &str) -> Size {
    let line = if action == "large" { 24. } else { 16. };
    Size {
        width: 4. * line / 2.,
        height: line,
    }
}

struct Host {
    label: Size,
}

impl AccessHost for Host {}
impl TextHost for Host {
    fn text(&mut self, _: TextItem<'_>, _: f64) -> TextAnswer {
        TextAnswer {
            size: self.label,
            reusable: true,
        }
    }
    fn image(&mut self, _: &str) -> Size {
        unreachable!()
    }
}

fn number(value: f64) -> String {
    ((value * 1e6).round() / 1e6 + 0.).to_string()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> String {
    [x, y, w, h].map(number).join(",")
}

fn words(parts: Vec<String>) -> String {
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(" ")
    }
}

fn change(page: &Page<'_>, key: &str, value: bool) -> Option<Event<'static>> {
    let doc = page.snapshot().unwrap().session.document();
    let index = doc
        .slots
        .iter()
        .position(|slot| doc.constants.string(slot.name) == Some(key))?;
    Some(Event::Set(SlotId(index as u32), Input::Bool(value)))
}

fn send(page: &mut Page<'_>, surface: &mut Surface, host: &mut Host, action: &str) {
    let mut events = Vec::new();
    let mut inputs = Vec::new();
    let point = Point {
        x: if action == "menu" {
            surface.viewport.width / 2.
        } else {
            64.
        },
        y: surface.viewport.height / 2.,
    };
    let edit;
    match action {
        "frame" | "show" => (),
        "start" | "disable" => events.push(Event::Handler(action, &[])),
        "dark" | "light" => surface.dark = action == "dark",
        "double" | "single" => surface.grid.backing = if action == "double" { 2. } else { 1. },
        "rtl" | "ltr" => {
            surface.right_to_left = action == "rtl";
            events.extend(change(page, "env.rtl", surface.right_to_left));
        }
        "reduce" => {
            surface.reduces_motion = true;
            events.extend(change(page, "env.reduceMotion", true));
        }
        "large" | "normal" => {
            host.label = label_size(action);
            surface.resources += 1;
        }
        "down" => {
            inputs.push(Control::PressHandlerBegin {
                point,
                replacing: true,
            });
            inputs.push(Control::ClickPress { point, clicks: 1 });
        }
        "up" => {
            inputs.push(Control::PressHandlerEnd { point: Some(point) });
            inputs.push(Control::Release {
                point,
                window_local: None,
                cancelled: false,
            });
        }
        "menu" => inputs.push(Control::ContextMenu {
            point,
            segments: None,
        }),
        "select" | "active" | "inactive" => {
            surface.inactive = action == "inactive";
            if let Some(field) = page.named_instance("field") {
                let snapshot = page.snapshot().unwrap();
                let identity = snapshot.session.instances()[field as usize].identity;
                if action == "select" {
                    inputs.push(Control::Focus(Some(field)));
                    let mut selected = TextEdit::new("Loom", 0, false);
                    selected.select(1, 3);
                    edit = selected;
                } else {
                    edit = snapshot.layout.active_field(field).unwrap().edit.clone();
                }
                inputs.push(Control::Field(FieldUpdate {
                    identity,
                    edit: &edit,
                    key_window: !surface.inactive,
                }));
            }
        }
        "blur" => inputs.push(Control::Focus(None)),
        "bottom" => inputs.push(Control::ScrollBy {
            instance: page.named_instance("list").unwrap(),
            distance: 512.,
        }),
        "glide" | "tick" | "pull" | "over" | "release" => inputs.push(Control::ScrollMotion {
            instance: page.named_instance("list").unwrap(),
            motion: match action {
                "glide" => Motion::Glide(480.),
                "pull" => Motion::Pull(48.),
                "over" => Motion::Pull(-48.),
                "release" => Motion::Release,
                _ => Motion::Frame,
            },
            bounces: true,
        }),
        _ => panic!("unknown action {action}"),
    }
    let timed: Vec<_> = inputs
        .into_iter()
        .map(|event| TimedInput {
            time: surface.now,
            event,
        })
        .collect();
    page.step_inputs(&events, &timed, *surface, host, |_, _, _| {
        Default::default()
    })
    .unwrap();
}

fn sheet_frame(page: &Page<'_>) -> Rect {
    let index = page.named_instance("sheet").unwrap();
    let layout = page.snapshot().unwrap().layout;
    let f = layout
        .layout
        .tree
        .n(layout.element(index as usize).unwrap())
        .frame;
    Rect::new(f.x, f.y, f.width, f.height)
}

fn pixels(view: &Snapshot<'_, '_>, surface: Surface) -> String {
    let Size { width, height } = surface.viewport;
    let scale = surface.grid.backing;
    let frame = Frame {
        width,
        height,
        ..Frame::default()
    };
    let drawing =
        SceneDrawing::new(view.display.drawing().unwrap(), frame, &(), view.display).unwrap();
    let target = list::Surface {
        width: width as f32,
        height: height as f32,
        scale: scale as f32,
        effects: true,
    };
    let image = paint(target, drawing.list(), &drawing.content).unwrap();
    let mut rows = image.bgra().chunks_exact((width * scale) as usize * 4);
    let first = rows.next().unwrap();
    assert!(
        rows.remainder().is_empty()
            && image.bgra().len() == (width * height * scale * scale) as usize * 4
    );
    let mut code = format!("{}x", height * scale);
    if !rows.all(|row| row == first) {
        return format!("unequal rows {:?}", image.bgra());
    }
    for bgra in first.chunks_exact(4) {
        match bgra {
            [255, 255, 255, 255] => code.push('w'),
            [0, 0, 0, 255] => code.push('k'),
            [255, 0, 0, 255] => code.push('b'),
            [0, 0, 255, 255] => code.push('r'),
            [b, g, r, a] => code.push_str(&format!("[{b:02x}{g:02x}{r:02x}{a:02x}]")),
            _ => unreachable!(),
        }
    }
    code
}

fn reading(
    page: &mut Page<'_>,
    surface: Surface,
    flight: &mut Option<(ModalMotion, f64)>,
    name: &str,
) -> [String; 7] {
    let mut extra = "-".to_owned();
    if name == "open-menu"
        && let Some(f) = page.menu_frame(0)
    {
        extra = format!("row={}", rect(f.x, f.y, f.width, f.height));
    }
    let view = page.snapshot().unwrap();
    let session = view.session;
    let values = session.values();
    let mut slots: Vec<_> = session
        .document()
        .slots
        .iter()
        .zip(session.state())
        .map(|(slot, &v)| {
            format!(
                "{}={}",
                values.string(slot.name).unwrap(),
                values.text(v).unwrap()
            )
        })
        .collect();
    slots.sort();
    let calls = session
        .effects()
        .iter()
        .map(|effect| {
            let Effect::Emit { name, args } = effect else {
                panic!("unexpected effect {effect:?}")
            };
            let args = args
                .iter()
                .map(|&v| values.text(v).unwrap())
                .collect::<Vec<_>>()
                .join(",");
            format!("{}({args})", values.string(*name).unwrap())
        })
        .collect();
    let layout = &view.layout.layout;
    let env = format!(
        "{}/{}/{}x",
        if view.layout.theme.dark {
            "dark"
        } else {
            "light"
        },
        if layout.right_to_left { "rtl" } else { "ltr" },
        layout.scale
    );
    let (immediate, deadline) = page.motion_schedule();
    let asks = immediate || deadline.is_finite() || view.moves_on;
    let mut frames = Vec::new();
    for index in 0..session.instances().len() {
        let Some(e) = view.layout.element(index) else {
            continue;
        };
        let id = view.layout.id(session, e);
        if id.is_empty() {
            continue;
        }
        let tree = &view.layout.layout.tree;
        let f = tree.n(e).frame;
        frames.push(format!("{id}={}", rect(f.x, f.y, f.width, f.height)));
        match id.as_str() {
            "mark" => {
                for cmd in &view.display.drawing().unwrap().commands {
                    if cmd.element == e
                        && let Step::Fill { shell, .. } = cmd.step
                    {
                        extra = format!("x={}", number(shell.frame.x));
                    }
                }
            }
            "list" => {
                let p = tree.offset(e);
                let size = tree.content(e);
                extra = format!("scroll={}", rect(p.x, p.y, size.width, size.height));
            }
            "field" => {
                if let Some(active) = view.layout.active_field(index as u32) {
                    extra = format!(
                        "selection={:?} key={}",
                        active.edit.selection(),
                        active.key_window
                    );
                }
            }
            _ => (),
        }
    }
    frames.sort();
    if let Some((motion, since)) = flight {
        let target = sheet_frame(page);
        if surface.now - *since < motion.duration && motion.can_retarget(target) {
            *motion = motion.retargeted(target, surface.now - *since, springs(true));
            *since = surface.now;
        }
        let fraction = ((surface.now - *since) / motion.duration).min(1.);
        let (r, _) = motion.sample(fraction);
        extra = format!(
            "shown={}",
            rect(r.min_x(), r.min_y(), r.width(), r.height())
        );
        extra.push_str(if fraction < 1. {
            " opening"
        } else {
            " settled"
        });
    }
    [
        env,
        words(slots),
        words(calls),
        words(frames),
        extra,
        if asks { "frame" } else { "rest" }.into(),
        if matches!(name, "rest" | "theme" | "scale") {
            pixels(&view, surface)
        } else {
            "-".into()
        },
    ]
}

fn replay(page_bytes: &[u8], viewport: Size, name: &str, events: &[&str]) -> Vec<[String; 7]> {
    let mut surface = Surface {
        viewport,
        ..Surface::default()
    };
    let mut host = Host {
        label: label_size("normal"),
    };
    let mut page = Page::open_bytes(page_bytes, Trust::App, &[], &[], surface, &mut host).unwrap();
    let mut flight = None;
    assert_eq!(events[0], "0:open");
    let mut readings = vec![reading(&mut page, surface, &mut flight, name)];
    for &step in &events[1..] {
        let (ms, action) = step.split_once(':').unwrap();
        let now = ms.parse::<u32>().unwrap() as f64 / 1000.;
        assert!(now >= surface.now);
        surface.now = now;
        send(&mut page, &mut surface, &mut host, action);
        if action == "show" {
            let from = Rect::new(8., 96., 16., 16.);
            flight = Some((
                ModalMotion::new(from, sheet_frame(&page), true, None, springs(true)),
                now,
            ));
        }
        readings.push(reading(&mut page, surface, &mut flight, name));
    }
    readings
}

#[test]
fn replay_live_environment_changes() {
    let input = include_str!("fixtures/environment-motion.txt").replace("\r\n", "\n");
    let options = Options {
        trust: loom_compiler::Trust::App,
        prelude: None,
        libraries: &Libraries::standard(),
        resolver: None,
        source_id: None,
        lints: false,
        pixels: false,
    };
    let mut steps = 0;
    let mut pairs = 0;
    for block in input.trim().split("\n\n") {
        let (header, body) = block.split_once('\n').unwrap();
        let mut words = header.split_whitespace();
        let _page_name = words.next().unwrap();
        let viewport = Size {
            width: words.next().unwrap().parse().unwrap(),
            height: words.next().unwrap().parse().unwrap(),
        };
        let mut cases = body.split("\n@ ");
        let source = cases.next().unwrap();
        let bytes = loom_compiler::compile(source, &options)
            .unwrap()
            .document
            .encoded()
            .unwrap();
        for case in cases {
            let (name, line) = case.split_once(' ').unwrap();
            let events: Vec<_> = line.split_whitespace().collect();
            let actual = replay(&bytes, viewport, name, &events);
            println!("{name}");
            for (event, row) in events.iter().zip(&actual) {
                println!("{event} | {}", row.join(" | "));
            }
            if name == "theme" {
                let mut omitted = events.clone();
                assert_eq!(omitted[4], "600:dark");
                omitted[4] = "600:frame";
                let broken = replay(&bytes, viewport, name, &omitted);
                assert_eq!(&actual[..4], &broken[..4]);
                assert_ne!(actual[4][6], broken[4][6]);
            }
            pairs += 1;
            steps += actual.len();
        }
    }
    assert_eq!((pairs, steps), (15, 143));
}
