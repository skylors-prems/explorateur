//! Chronomètre chaque étape du démarrage.
use explorateur::*;
use std::time::Instant;
fn main() {
    let t = Instant::now();
    let mut last = 0.0;
    let mut mark = |what: &str| {
        let now = t.elapsed().as_secs_f64() * 1000.0;
        println!("{:>8.1} ms  {what}", now - last);
        last = now;
    };
    images::start_com();
    mark("COM");
    let s = settings::Settings::load();
    mark("réglages");
    places::known_folders();
    mark("dossiers connus");
    places::drives(|_| println!("trop lent"));
    mark("disques");
    theme::system_is_dark();
    theme::system_accent();
    mark("thème");
    let mut app = app::App::new(s, None, wake::Waker::default(), true);
    mark("application");
    app.scale = 1.25;
    let mut g = gfx::Gfx::offscreen(1550, 975, 1.25).unwrap();
    mark("dessin prêt");
    app.paint(&mut g, gfx::Rect::new(0.0, 0.0, 1240.0, 780.0));
    mark("première image");
    app.paint(&mut g, gfx::Rect::new(0.0, 0.0, 1240.0, 780.0));
    mark("deuxième image");
}
