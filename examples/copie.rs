//! Chronomètre une opération, puis son annulation si `annule` est donné :
//! copie.exe copie|deplace|corbeille|efface|dezippe <source ou dossier\*> <arrivée> [annule]
use explorateur::ops::*;
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let sources: Vec<PathBuf> = match a[1].strip_suffix("\\*") {
        Some(dir) => std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect(),
        None => vec![a[1].clone().into()],
    };
    let dest = PathBuf::from(a.get(2).cloned().unwrap_or_default());
    if a[0] == "dezippe" {
        let (p, t) = (Progress::new(""), Instant::now());
        let r = explorateur::unzip::extract(&sources[0], &sources[0].file_stem().unwrap().to_string_lossy(), &p);
        let r = r.map_err(|e| if let explorateur::unzip::Failure::Message(m) = e { m } else { "inhabituel".into() });
        return println!("dezippe : {:.2} s, {r:?}", t.elapsed().as_secs_f64());
    }
    let clash = Clash::KeepBoth;
    let job = match a[0].as_str() {
        "copie" => Job::Copy { sources, dest, clash },
        "deplace" => Job::Move { sources, dest, clash },
        "corbeille" => Job::Recycle(sources),
        "efface" => Job::Erase(sources),
        autre => panic!("opération inconnue : {autre}"),
    };
    let t = Instant::now();
    let out = run(&job, Default::default(), &Progress::new(""));
    println!("{} : {:.2} s, {} faits, erreur {:?}", a[0], t.elapsed().as_secs_f64(), out.done, out.error);
    if let Some(u) = out.undo.filter(|_| a.last().is_some_and(|x| x == "annule")) {
        let t = Instant::now();
        let back = undo(&u, Default::default(), &Progress::new(""));
        println!("annulation : {:.2} s, {} faits, erreur {:?}", t.elapsed().as_secs_f64(), back.done, back.error);
    }
}
