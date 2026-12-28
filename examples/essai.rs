//! Pilote l'explorateur en mémoire, sans fenêtre, et enregistre des captures.
//!
//! `essai <dossier des captures> <étape>…` avec, par exemple :
//! `taille:1240,780 va:C:\Windows attends:300 clic:400,200 touche:ctrl+k tape:photo photo:palette`

use explorateur::app::App;
use explorateur::cmd::Place;
use explorateur::gfx::{Gfx, Rect};
use explorateur::images::start_com;
use explorateur::input::Button;
use explorateur::settings::Settings;
use explorateur::wake::Waker;
use std::time::{Duration, Instant};


/// `ECHELLE=2` donne des captures deux fois plus fines.
fn scale() -> f32 {
    std::env::var("ECHELLE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.25)
}

/// Remplace les disques, dossiers et fichiers récents de ce PC par ceux de `root`, pour les captures publiques.
fn show_off(app: &mut App, root: &std::path::Path) {
    use explorateur::places::{Drive, DriveKind, Known};
    const GB: u64 = 1 << 30;
    let disk = |letter: char, name: &str, total: u64, free: u64| Drive {
        path: format!("{letter}:\\").into(),
        name: name.into(),
        letter: Some(letter),
        kind: DriveKind::Fixed,
        total: total * GB,
        free: free * GB,
        icon: None,
    };
    app.drives = vec![disk('C', "Windows", 476, 188), disk('D', "Stockage", 1862, 371), Drive { kind: DriveKind::Usb, ..disk('E', "Clé USB", 119, 64) }];
    let folders = [Known::Desktop, Known::Downloads, Known::Documents, Known::Pictures, Known::Videos, Known::Music];
    app.known = folders.into_iter().map(|k| (k, root.join(k.label()))).collect();
    app.known.insert(0, (Known::Home, root.into()));
    app.claude = if app.s.claude { explorateur::claude::scan(&root.join("Maison")) } else { Default::default() };
    let now = explorateur::format::now();
    let list = std::fs::read_to_string(root.join("recents.txt")).unwrap_or_default();
    app.recent = list.lines().enumerate().map(|(i, l)| explorateur::tasks::Recent { path: root.join(l), used: now - (i as i64 * i as i64 * 1700 + 240) * 10_000_000 }).collect();
    app.redraw();
}

fn vk(name: &str) -> u16 {
    match name {
        "entree" => 0x0D,
        "echap" => 0x1B,
        "tab" => 0x09,
        "retour" => 0x08,
        "suppr" => 0x2E,
        "haut" => 0x26,
        "bas" => 0x28,
        "gauche" => 0x25,
        "droite" => 0x27,
        "origine" => 0x24,
        "fin" => 0x23,
        "pagebas" => 0x22,
        "virgule" => 0xBC,
        f if f.len() > 1 && f.starts_with('f') => 0x6F + f[1..].parse::<u16>().unwrap(),
        c => c.to_uppercase().bytes().next().unwrap() as u16,
    }
}

/// Rectangle élargi à des pixels entiers, comme le fait la fenêtre.
fn whole(r: Rect, app: &App) -> Rect {
    let (x, y) = ((r.x * scale()).floor() / scale(), (r.y * scale()).floor() / scale());
    let r = Rect::new(x, y, (r.right() * scale()).ceil() / scale() - x, (r.bottom() * scale()).ceil() / scale() - y);
    r.clip(&Rect::new(0.0, 0.0, app.size.0, app.size.1))
}

/// Vit et dessine pendant `ms`, en ne repeignant que ce qui a changé, comme la fenêtre.
fn turn(app: &mut App, g: &mut Gfx, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        app.woken();
        app.tick();
        if let Some(r) = app.ui.dirty() {
            app.paint(g, whole(r, app));
        }
        app.requests.drain(..).for_each(|r| {
            if !matches!(r, explorateur::app::Request::Theme) {
                println!("demande : {r:?}");
            }
        });
        if Instant::now() > end {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, steps) = args.split_first().expect("dossier des captures");
    start_com();
    let mut settings = Settings::load();
    let still = !steps.iter().any(|s| s == "anime");
    if let Some(t) = steps.iter().find_map(|s| s.strip_prefix("theme:")) {
        settings.mode = if t == "clair" { explorateur::theme::Mode::Light } else { explorateur::theme::Mode::Dark };
    }
    let start = Instant::now();
    let mut app = App::new(settings, None, Waker::default(), still);
    app.scale = scale();
    let mut g = Gfx::offscreen(px(app.size.0), px(app.size.1), scale()).unwrap();
    turn(&mut app, &mut g, 0);
    println!("premier dessin : {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    for step in steps {
        let (what, value) = step.split_once(':').unwrap_or((step, ""));
        let n: Vec<f32> = value.split(',').filter_map(|v| v.parse().ok()).collect();
        match what {
            "taille" => {
                app.size = (n[0], n[1]);
                g = Gfx::offscreen(px(n[0]), px(n[1]), scale()).unwrap();
                app.lost_graphics();
            }
            "demo" => show_off(&mut app, value.as_ref()),
            // Carte d'espace : affiche les fichiers de démonstration comme s'ils étaient `n` fois plus gros.
            "grossit" => {
                if let Some(space) = &mut app.pane_mut().space {
                    space.map.nodes.iter_mut().for_each(|x| x.size *= n[0] as u64);
                    space.laid = Default::default();
                }
                app.redraw();
            }
            // Programmes inventés dans « Qui bloque ce fichier ? », pour les captures publiques.
            "bloque" => {
                use explorateur::locks::{End, Holder, Users};
                use explorateur::over::{Dialog, Over};
                if let Some(Over::Dialog(Dialog::Locks(l))) = &mut app.over {
                    let sample = l.paths[0].clone();
                    let one = |name: &str, exe: &str, files, firm, end| Holder { pids: vec![1 << 30], name: name.into(), exe: Some(exe.into()), files, sample: sample.clone(), firm, end };
                    let holders = vec![
                        one("Bloc-notes", r"C:\Windows\System32\notepad.exe", 1, true, End::Ask),
                        one("Interpréteur de commandes Windows", r"C:\Windows\System32\cmd.exe", 1, true, End::Stop),
                        one("Explorateur Windows", r"C:\Windows\explorer.exe", 1, false, End::Folder),
                    ];
                    l.found = Some(Users { holders, partial: false });
                }
                app.redraw();
            }
            "claude" => {
                app.s.claude = value == "oui";
                app.load_claude();
            }
            "va" => app.go(Place::decode(value)),
            // copie:source|dossier d'arrivée
            "copie" | "deplace" => {
                let (from, to) = value.split_once('|').unwrap();
                app.transfer(vec![from.into()], to.into(), what == "deplace", false);
            }
            "attends" => turn(&mut app, &mut g, value.parse().unwrap()),
            "clic" | "double" | "droit" | "milieu" => {
                let b = match what {
                    "droit" => Button::Right,
                    "milieu" => Button::Middle,
                    _ => Button::Left,
                };
                app.mouse_move(&mut g, n[0], n[1]);
                app.mouse_down(&mut g, b, n[0], n[1], 1);
                app.mouse_up(b, n[0], n[1]);
                if what == "double" {
                    app.mouse_down(&mut g, b, n[0], n[1], 2);
                    app.mouse_up(b, n[0], n[1]);
                }
            }
            "bouge" => app.mouse_move(&mut g, n[0], n[1]),
            "glisse" => {
                app.mouse_move(&mut g, n[0], n[1]);
                app.mouse_down(&mut g, Button::Left, n[0], n[1], 1);
                turn(&mut app, &mut g, 0);
                app.mouse_move(&mut g, (n[0] + n[2]) / 2.0, (n[1] + n[3]) / 2.0);
                app.mouse_move(&mut g, n[2], n[3]);
            }
            "lache" => app.mouse_up(Button::Left, n[0], n[1]),
            "molette" => app.wheel(n[0], n[1], n[2]),
            "tape" => value.encode_utf16().for_each(|c| app.char(c)),
            "touche" => {
                let parts: Vec<&str> = value.split('+').collect();
                let (key, mods) = parts.split_last().unwrap();
                app.mods.ctrl = mods.contains(&"ctrl");
                app.mods.shift = mods.contains(&"maj");
                app.mods.alt = mods.contains(&"alt");
                app.key(vk(key));
                app.mods = Default::default();
            }
            "garde" => {
                app.mods.ctrl = value.contains("ctrl");
                app.mods.shift = value.contains("maj");
            }
            "etat" => {
                let p = app.pane();
                let names: Vec<String> = p.selected().map(|i| String::from_utf16_lossy(p.name(i))).collect();
                println!("{:?} · {} éléments · choisis {names:?} · focus {:?} · {} messages {:?}", p.place, p.order.len(), p.focus, app.toasts.len(), app.toasts.iter().map(|t| &t.text).collect::<Vec<_>>());
            }
            "photo" => g.save_png(&format!("{out}\\{value}.png")).unwrap(),
            // Repeindre par morceaux doit donner la même image que tout repeindre.
            "traces" => {
                let now = app.ui.now;
                let before = g.pixels();
                app.paint_at(&mut g, Rect::new(0.0, 0.0, app.size.0, app.size.1), now);
                let after = g.pixels();
                let w = px(app.size.0) as usize;
                let bad: Vec<usize> = before.chunks_exact(4).zip(after.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 6)).map(|(i, _)| i).collect();
                let at = |f: fn(usize, usize) -> usize| bad.iter().map(|&i| f(i, w) as f32 / scale()).fold((f32::MAX, 0f32), |m, v| (m.0.min(v), m.1.max(v)));
                if bad.is_empty() {
                    println!("traces {value} : aucune");
                } else {
                    let ((x0, x1), (y0, y1)) = (at(|i, w| i % w), at(|i, w| i / w));
                    println!("traces {value} : {} pixels entre {x0:.0},{y0:.0} et {x1:.0},{y1:.0}", bad.len());
                }
            }
            // Au repos, plus rien ne doit demander à être repeint.
            "repos" => {
                let mut n = 0;
                let end = Instant::now() + Duration::from_millis(600);
                let mut last = None;
                while Instant::now() < end {
                    app.woken();
                    app.tick();
                    if let Some(r) = app.ui.dirty() {
                        n += 1;
                        last = Some(r);
                        app.paint(&mut g, whole(r, &app));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                println!("repos {value} : {n} dessins, dernier {last:?}, prochaine échéance {:?}", app.next_tick());
            }
            "chrono" => {
                let all = Rect::new(0.0, 0.0, app.size.0, app.size.1);
                let mut t = Vec::new();
                for _ in 0..40 {
                    let s = Instant::now();
                    app.paint(&mut g, all);
                    t.push(s.elapsed().as_secs_f64() * 1000.0);
                }
                t.sort_by(f64::total_cmp);
                println!("dessin complet {value} : médiane {:.1} ms, pire {:.1} ms", t[20], t[39]);
            }
            "anime" | "theme" => {}
            _ => panic!("étape inconnue : {step}"),
        }
        turn(&mut app, &mut g, 0);
    }
}

fn px(v: f32) -> u32 {
    (v * scale()).round() as u32
}
