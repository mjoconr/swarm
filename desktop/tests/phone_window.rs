//! The phone's window (the Android app's), at a phone's size: the
//! passphrase typed straight away, a chat tapped open full screen and
//! Back closing it, the tabs along the bottom, and a setting's help tapped (its
//! own process: Slint takes one platform per process).

use i_slint_backend_testing::ElementRoot;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString};
use std::cell::RefCell;
use std::rc::Rc;
use swarm_desktop::{App, CallShown, Controlling, Pane, PeerDetails, PhoneWindow, Row, RowKind};

use swarm_desktop::Offscreen;

fn draw(window: &MinimalSoftwareWindow) {
    slint::platform::update_timers_and_animations();
    let size = window.size();
    let mut buffer = vec![slint::Rgb8Pixel::new(0, 0, 0); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, size.width as usize);
    });
}

fn labelled(ui: &PhoneWindow, label: &str) -> Option<i_slint_backend_testing::ElementHandle> {
    let label = label.to_string();
    ui.root_element()
        .query_descendants()
        .match_predicate(move |e| e.accessible_label().as_deref() == Some(label.as_str()))
        .find_first()
}

fn middle(e: &i_slint_backend_testing::ElementHandle) -> (f32, f32) {
    let (at, size) = (e.absolute_position(), e.size());
    (at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn on_screen(e: &i_slint_backend_testing::ElementHandle, width: f32, height: f32) {
    let (at, size) = (e.absolute_position(), e.size());
    assert!(
        size.width > 0.0 && size.height > 0.0,
        "{:?} has a size",
        e.accessible_label()
    );
    assert!(
        at.x >= 0.0 && at.y >= 0.0,
        "{:?} starts on the screen: {at:?}",
        e.accessible_label()
    );
    assert!(
        at.x + size.width <= width + 0.5 && at.y + size.height <= height + 0.5,
        "{:?} stays on the screen: {at:?} {size:?}",
        e.accessible_label()
    );
}

fn press(ui: &PhoneWindow, text: impl Into<SharedString>) {
    let text = text.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn tap(ui: &PhoneWindow, window: &MinimalSoftwareWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerExited);
    draw(window);
}

#[test]
fn the_phone_window_takes_one_thing_at_a_time() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
    }))
    .unwrap();
    let ui = PhoneWindow::new().unwrap();
    window.set_size(slint::PhysicalSize::new(412, 915));
    ui.show().unwrap();
    let window = window.as_ref();
    let app = ui.global::<App>();

    let unlocked = Rc::new(RefCell::new(Vec::new()));
    let got = unlocked.clone();
    app.on_unlock(move |pass| got.borrow_mut().push(pass.to_string()));
    app.set_view(Pane::Unlock);
    draw(&window);
    for c in "five words".chars() {
        press(&ui, c.to_string());
    }
    press(&ui, slint::platform::Key::Return);
    assert_eq!(
        *unlocked.borrow(),
        ["five words"],
        "typed straight into the passphrase"
    );

    let selected = Rc::new(RefCell::new(Vec::new()));
    let got = selected.clone();
    app.on_select(move |i| got.borrow_mut().push(i));
    let views = Rc::new(RefCell::new(Vec::new()));
    let got = views.clone();
    app.on_show_view(move |v| got.borrow_mut().push(v));
    let rows = vec![
        Row {
            kind: RowKind::You,
            name: "you".into(),
            ..Default::default()
        },
        Row {
            kind: RowKind::Heading,
            name: "CONTACTS".into(),
            ..Default::default()
        },
        Row {
            kind: RowKind::Peer,
            name: "Bob".into(),
            ..Default::default()
        },
    ];
    app.set_rows(Rc::new(slint::VecModel::from(rows)).into());
    app.set_view(Pane::Mine);
    draw(&window);
    assert!(!ui.get_open());
    let mut y = 100.0;
    while selected.borrow().is_empty() && y < 400.0 {
        tap(&ui, &window, 200.0, y);
        y += 8.0;
    }
    assert_eq!(*selected.borrow(), [0], "the first row tapped, you");
    assert!(ui.get_open(), "opened, over the list");
    press(&ui, slint::platform::Key::Back);
    assert!(!ui.get_open(), "Back closed it");
    while selected.borrow().last() != Some(&2) && y < 400.0 {
        tap(&ui, &window, 200.0, y);
        if selected.borrow().last() == Some(&1) {
            assert!(!ui.get_open(), "a heading isn't opened over the list");
        }
        if ui.get_open() {
            press(&ui, slint::platform::Key::Back);
        }
        y += 8.0;
    }
    selected.borrow_mut().dedup();
    assert_eq!(*selected.borrow(), [0, 1, 2], "you, the heading, then Bob");
    tap(&ui, &window, 200.0, y - 8.0);
    assert!(ui.get_open());
    app.set_view(Pane::Peer);
    draw(&window);
    let sending = Rc::new(RefCell::new(0));
    let got = sending.clone();
    app.on_send_file(move || *got.borrow_mut() += 1);
    let mut y = 860.0;
    while *sending.borrow() == 0 && y < 915.0 {
        let mut x = 4.0;
        while *sending.borrow() == 0 && x < 412.0 {
            tap(&ui, &window, x, y);
            x += 8.0;
        }
        y += 8.0;
    }
    assert_eq!(*sending.borrow(), 1, "a file to send, from their chat");
    assert!(ui.get_open(), "still in their chat");
    press(&ui, slint::platform::Key::Back);
    assert!(!ui.get_open());
    press(&ui, slint::platform::Key::Back);
    assert!(
        views.borrow().is_empty(),
        "nothing more for Back to do: {:?}",
        views.borrow()
    );

    let mut y = 860.0;
    while views.borrow().is_empty() && y < 915.0 {
        tap(&ui, &window, 412.0 * 0.5 / 5.0, y);
        y += 4.0;
    }
    assert_eq!(*views.borrow(), [Pane::Peers], "Contacts tapped");
    assert!(!ui.get_open(), "nothing tapped open on the way");
    app.set_view(Pane::Peers);
    draw(&window);
    press(&ui, slint::platform::Key::Back);
    assert_eq!(
        *views.borrow(),
        [Pane::Peers, Pane::Mine],
        "Back from Contacts to Chats"
    );

    app.set_view(Pane::Mine);
    draw(&window);
    let mut y = 52.0;
    while !ui.get_open() && y < 400.0 {
        tap(&ui, &window, 200.0, y);
        y += 8.0;
    }
    assert!(ui.get_open(), "someone tapped open in Chats");
    app.set_view(Pane::Peer);
    draw(&window);
    press(&ui, slint::platform::Key::Back);
    assert!(!ui.get_open(), "Back returns to the list");
    app.set_view(Pane::Mine);
    draw(&window);
    let tab = |ui: &PhoneWindow, pane: Pane, x: f32| {
        views.borrow_mut().clear();
        let mut y = 860.0;
        while views.borrow().is_empty() && y < 915.0 {
            tap(ui, &window, x, y);
            y += 4.0;
        }
        assert_eq!(*views.borrow(), [pane], "its tab tapped");
        app.set_view(pane);
        draw(&window);
    };
    tab(&ui, Pane::Peers, 412.0 * 0.5 / 5.0 + 8.0);
    assert!(!ui.get_open(), "the list, not a chat");
    tab(&ui, Pane::Settings, 412.0 * 3.5 / 5.0);
    assert!(!ui.get_open(), "nothing open in Settings");
    views.borrow_mut().clear();

    app.set_view(Pane::Settings);
    draw(&window);
    let mut at = None;
    let mut y = 100.0;
    while at.is_none() && y < 700.0 {
        tap(&ui, &window, 30.0, y);
        if !ui.get_tip().is_empty() {
            at = Some(y);
        }
        y += 6.0;
    }
    let y = at.expect("a setting's name tapped shows its help");
    tap(&ui, &window, 30.0, y);
    assert_eq!(ui.get_tip(), "", "tapped again, gone");

    let pressed = Rc::new(RefCell::new(Vec::<&str>::new()));
    let p = pressed.clone();
    app.on_toggle_mute(move || p.borrow_mut().push("mute"));
    let p = pressed.clone();
    app.on_toggle_camera(move || p.borrow_mut().push("camera"));
    let p = pressed.clone();
    app.on_use_camera(move |i| p.borrow_mut().push(["selfie", "back"][i as usize]));
    let p = pressed.clone();
    app.on_hang_up(move || p.borrow_mut().push("hang up"));
    let p = pressed.clone();
    app.on_send_file(move || p.borrow_mut().push("file"));
    app.set_view(Pane::Mine);
    app.set_call(swarm_desktop::CallShown {
        live: true,
        video_shown: true,
        local_on: true,
        ..app.get_call()
    });
    let cameras = |names: &[&str]| {
        app.set_call_cameras(
            std::rc::Rc::new(slint::VecModel::from(
                names
                    .iter()
                    .map(|c| SharedString::from(*c))
                    .collect::<Vec<_>>(),
            ))
            .into(),
        )
    };
    let buttons = |names: &[&str]| {
        cameras(names);
        draw(&window);
        pressed.borrow_mut().clear();
        let mut y = 760.0;
        while y < 915.0 {
            let mut x = 4.0;
            while x < 412.0 {
                let before = pressed.borrow().len();
                tap(&ui, &window, x, y);
                if pressed.borrow().len() == before {
                    tap(&ui, &window, 206.0, 400.0);
                }
                x += 6.0;
            }
            y += 8.0;
        }
        let mut seen: Vec<&str> = Vec::new();
        for name in pressed.borrow().iter() {
            if !seen.contains(name) {
                seen.push(*name);
            }
        }
        seen
    };
    assert_eq!(buttons(&["Selfie"]), ["mute", "camera", "file", "hang up"]);
    pressed.borrow_mut().clear();
    let mut camera_x = 4.0;
    let mut camera_y = 780.0;
    'camera: while pressed.borrow().last() != Some(&"camera") {
        tap(&ui, &window, camera_x, camera_y);
        camera_x += 4.0;
        if camera_x >= 412.0 {
            camera_x = 4.0;
            camera_y += 6.0;
        }
        assert!(camera_y < 915.0, "Camera found");
        if pressed.borrow().last() == Some(&"camera") {
            break 'camera;
        }
    }
    let chosen = |on: bool| {
        cameras(&["Selfie", "Back"]);
        app.set_call(swarm_desktop::CallShown {
            local_on: on,
            ..app.get_call()
        });
        draw(&window);
        pressed.borrow_mut().clear();
        let mut y = 860.0;
        while y > 600.0 {
            tap(&ui, &window, camera_x, camera_y);
            tap(&ui, &window, camera_x, y);
            y -= 4.0;
        }
        let mut seen: Vec<&str> = Vec::new();
        for name in pressed.borrow().iter() {
            if !seen.contains(name) {
                seen.push(*name);
            }
        }
        seen
    };
    assert_eq!(
        chosen(true),
        ["camera", "back"],
        "Off, then Back: Selfie's on already"
    );
    assert_eq!(chosen(false), ["back", "selfie"], "no Off while it's off");

    // Narrow iPhone: View screen and Help them stay reachable.
    window.set_size(slint::PhysicalSize::new(390, 844));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(390.0, 844.0),
    });
    app.set_call(CallShown::default());
    app.set_view(Pane::Mine);
    app.set_rows(
        Rc::new(slint::VecModel::from(vec![Row {
            kind: RowKind::Peer,
            name: "Ann".into(),
            letter: "A".into(),
            ..Default::default()
        }]))
        .into(),
    );
    app.set_peer(swarm_desktop::PeerShown {
        name: "Ann".into(),
        ..Default::default()
    });
    if ui.get_open() {
        press(&ui, slint::platform::Key::Back);
    }
    draw(&window);
    let mut y = 40.0;
    while !ui.get_open() && y < 400.0 {
        tap(&ui, &window, 180.0, y);
        y += 8.0;
    }
    assert!(ui.get_open(), "Ann's chat opened");
    app.set_view(Pane::Peer);
    draw(&window);
    let viewed = Rc::new(RefCell::new(0));
    let helped = Rc::new(RefCell::new(0));
    app.on_screen_view({
        let viewed = viewed.clone();
        move || *viewed.borrow_mut() += 1
    });
    app.on_screen_help({
        let helped = helped.clone();
        move || *helped.borrow_mut() += 1
    });
    let view = labelled(&ui, "View screen").expect("View screen, on their chat");
    let help = labelled(&ui, "Help them").expect("Help them, on their chat");
    on_screen(&view, 390.0, 844.0);
    on_screen(&help, 390.0, 844.0);
    let (x, y) = middle(&view);
    tap(&ui, &window, x, y);
    let (x, y) = middle(&help);
    tap(&ui, &window, x, y);
    assert_eq!(*viewed.borrow(), 1, "View screen from their chat");
    assert_eq!(*helped.borrow(), 1, "Help them from their chat");

    press(&ui, slint::platform::Key::Back);
    app.set_view(Pane::Peers);
    app.set_pd(PeerDetails {
        shown: true,
        name: "Ann".into(),
        ..Default::default()
    });
    draw(&window);
    if !ui.get_open() {
        let mut y = 40.0;
        while !ui.get_open() && y < 400.0 {
            tap(&ui, &window, 180.0, y);
            y += 8.0;
        }
    }
    draw(&window);
    let view = labelled(&ui, "View screen").expect("View screen, on their details");
    let help = labelled(&ui, "Help them").expect("Help them, on their details");
    on_screen(&view, 390.0, 844.0);
    on_screen(&help, 390.0, 844.0);

    let toggled = Rc::new(RefCell::new(0));
    let points = Rc::new(RefCell::new(Vec::<(f32, f32)>::new()));
    let buttons = Rc::new(RefCell::new(Vec::<(i32, bool)>::new()));
    let keys = Rc::new(RefCell::new(Vec::<(String, bool)>::new()));
    app.on_toggle_control({
        let toggled = toggled.clone();
        move || *toggled.borrow_mut() += 1
    });
    app.on_control_pointer({
        let points = points.clone();
        move |x, y| points.borrow_mut().push((x, y))
    });
    app.on_control_button({
        let buttons = buttons.clone();
        move |b, down| buttons.borrow_mut().push((b, down))
    });
    app.on_control_key({
        let keys = keys.clone();
        move |k, down| keys.borrow_mut().push((k.to_string(), down))
    });

    app.set_call(CallShown {
        text: "seeing Ann's screen".into(),
        live: true,
        video_shown: true,
        screen: true,
        can_control: true,
        ..CallShown::default()
    });
    app.set_remote_frame(slint::Image::from_rgb8(slint::SharedPixelBuffer::<
        slint::Rgb8Pixel,
    >::new(160, 90)));
    draw(window);

    let control = labelled(&ui, "Control").expect("Control, while their screen can be helped");
    on_screen(&control, 390.0, 844.0);
    let (x, y) = middle(&control);
    tap(&ui, window, x, y);
    assert_eq!(*toggled.borrow(), 1, "Control asks to help");

    app.set_call(CallShown {
        control_state: Controlling::Yes,
        controlling: "Ann".into(),
        can_control: true,
        live: true,
        video_shown: true,
        screen: true,
        text: "seeing Ann's screen".into(),
        ..app.get_call()
    });
    draw(window);
    assert!(
        labelled(&ui, "Control").is_some(),
        "Control stays while helping"
    );
    let keyboard = labelled(&ui, "Keyboard").expect("Keyboard, while helping");
    on_screen(&keyboard, 390.0, 844.0);

    // Their 16:9 picture, fitted in the 390×844 window, bars above and below.
    let pic_w = 390.0;
    let pic_h = pic_w * 90.0 / 160.0;
    let pic_y = (844.0 - pic_h) / 2.0;
    tap(&ui, window, pic_w / 2.0, pic_y + pic_h / 2.0);
    let (px, py) = *points.borrow().last().expect("the tap moved the pointer");
    assert!(
        (px - 0.5).abs() < 0.05 && (py - 0.5).abs() < 0.05,
        "middle of their picture: {px} {py}"
    );
    assert_eq!(
        *buttons.borrow(),
        [(0, true), (0, false)],
        "a tap is a left click"
    );

    let (x, y) = middle(&keyboard);
    tap(&ui, window, x, y);
    keys.borrow_mut().clear();
    press(&ui, "h");
    press(&ui, slint::platform::Key::Return);
    press(&ui, slint::platform::Key::Backspace);
    let got = keys.borrow().clone();
    assert!(
        got.iter().any(|(k, down)| k == "h" && *down),
        "typed h: {got:?}"
    );
    assert!(
        got.iter().any(|(k, down)| k == "\u{000a}" && *down),
        "Return: {got:?}"
    );
    assert!(
        got.iter().any(|(k, down)| k == "\u{0008}" && *down),
        "Backspace: {got:?}"
    );
}
