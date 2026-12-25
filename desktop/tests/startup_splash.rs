//! The splash Swarm shows for a moment when it starts. Its own process:
//! Slint takes one platform per process.

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::ComponentHandle;
use swarm_desktop::{Offscreen, SplashWindow};

fn draw(window: &MinimalSoftwareWindow) {
    slint::platform::update_timers_and_animations();
    let size = window.size();
    let mut buffer = vec![slint::Rgb8Pixel::new(0, 0, 0); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, size.width as usize);
    });
}

fn has_text(ui: &SplashWindow, text: &str) -> bool {
    use i_slint_backend_testing::ElementRoot;
    let text = text.to_string();
    ui.root_element().query_descendants().match_predicate(move |e| {
        e.accessible_label().as_deref() == Some(text.as_str()) || e.accessible_value().as_deref() == Some(text.as_str())
    }).find_first().is_some()
}

#[test]
fn splash_shows_swarm_starting_then_ready() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen { window: window.clone() })).unwrap();
    let ui = SplashWindow::new().unwrap();
    window.set_size(slint::PhysicalSize::new(380, 300));
    ui.set_status("Starting…".into());
    ui.set_hint("Swarm will stay in the menu bar.".into());
    ui.show().unwrap();
    draw(&window);

    assert!(has_text(&ui, "Swarm"), "the name");
    assert!(has_text(&ui, "Starting…"), "starting");
    assert!(has_text(&ui, "Swarm will stay in the menu bar."), "where it goes next");

    ui.set_status("Ready".into());
    draw(&window);
    assert!(has_text(&ui, "Ready"), "ready before it goes to the menu bar");
}
