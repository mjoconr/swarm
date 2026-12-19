//! Quit asks first: the warning, Keep running, and Quit Swarm. Its own
//! process: Slint takes one platform per process.

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition};
use swarm_desktop::{App, AppWindow, Offscreen};

fn draw(window: &MinimalSoftwareWindow) {
    slint::platform::update_timers_and_animations();
    let size = window.size();
    let mut buffer = vec![slint::Rgb8Pixel::new(0, 0, 0); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, size.width as usize);
    });
}

fn labelled(ui: &AppWindow, label: &str) -> Option<i_slint_backend_testing::ElementHandle> {
    use i_slint_backend_testing::ElementRoot;
    let label = label.to_string();
    ui.root_element().query_descendants().match_predicate(move |e| e.accessible_label().as_deref() == Some(label.as_str())).find_first()
}

fn click(ui: &AppWindow, window: &MinimalSoftwareWindow, label: &str) {
    let item = labelled(ui, label).unwrap_or_else(|| panic!("{label}"));
    let (at, size) = (item.absolute_position(), item.size());
    let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
    draw(window);
}

#[test]
fn quit_asks_first_and_keep_running_puts_the_warning_away() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen { window: window.clone() })).unwrap();
    let ui = AppWindow::new().unwrap();
    swarm_desktop::wire_keys(&ui);
    window.set_size(slint::PhysicalSize::new(1200, 780));
    ui.show().unwrap();
    draw(&window);

    assert!(labelled(&ui, "Keep running").is_none());
    ui.global::<App>().set_quit_confirm_shown(true);
    draw(&window);
    assert!(labelled(&ui, "Keep running").is_some(), "the safe choice");
    assert!(labelled(&ui, "Quit Swarm").is_some(), "the confirm choice");
    let warning = "If you quit Swarm, you won't receive calls or messages until you open it again.";
    assert!(labelled(&ui, warning).is_some() || ui.root_element_has(warning), "the plain warning");

    let kept = std::rc::Rc::new(std::cell::Cell::new(false));
    let got = kept.clone();
    ui.global::<App>().on_keep_running(move || got.set(true));
    click(&ui, &window, "Keep running");
    assert!(kept.get(), "Keep running");

    ui.global::<App>().set_quit_confirm_shown(true);
    draw(&window);
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: slint::platform::Key::Escape.into() });
    assert!(kept.get());

    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    let got = quit.clone();
    ui.global::<App>().on_confirm_quit(move || got.set(true));
    ui.global::<App>().set_quit_confirm_shown(true);
    draw(&window);
    click(&ui, &window, "Quit Swarm");
    assert!(quit.get(), "Quit Swarm");
}

trait HasText {
    fn root_element_has(&self, text: &str) -> bool;
}

impl HasText for AppWindow {
    fn root_element_has(&self, text: &str) -> bool {
        use i_slint_backend_testing::ElementRoot;
        let text = text.to_string();
        self.root_element().query_descendants().match_predicate(move |e| {
            e.accessible_label().as_deref() == Some(text.as_str()) || e.accessible_value().as_deref() == Some(text.as_str())
        }).find_first().is_some()
    }
}
