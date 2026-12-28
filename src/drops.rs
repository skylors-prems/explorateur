//! Dépôt de fichiers glissés depuis n'importe quel logiciel, y compris celui-ci.

use crate::cmd::Place;
use crate::ops;
use crate::shell;
use crate::window;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
use windows::core::{Ref, Result, implement};

/// Ce que porte la souris.
#[derive(Default)]
struct Load {
    data: Option<IDataObject>,
    files: Vec<PathBuf>,
    /// Pas de vrais fichiers : image d'un navigateur, pièce jointe, contenu d'une archive.
    other: bool,
    /// Phrase affichée sous le curseur.
    said: String,
}

#[implement(IDropTarget)]
pub struct Target {
    h: HWND,
    helper: Option<IDropTargetHelper>,
    load: RefCell<Load>,
}

struct Plan {
    place: Place,
    name: String,
    effect: DROPEFFECT,
}

impl Target {
    pub fn new(h: HWND) -> Target {
        let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok() };
        Target { h, helper, load: RefCell::default() }
    }

    /// Ce que donnerait un lâcher ici.
    fn plan(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, allowed: DROPEFFECT) -> Option<Plan> {
        let load = self.load.borrow();
        if load.files.is_empty() && !load.other {
            return None;
        }
        let (place, name, near) = window::event(|host| {
            let (x, y) = host.from_screen(at.x, at.y);
            let place = host.app.drag_over(x, y)?;
            let near = place.dir().is_some_and(|d| load.files.iter().all(|f| host.app.same_drive(f, &d)));
            Some((place.clone(), host.app.title_of(&place), near))
        })??;
        let want = if place == Place::Trash {
            DROPEFFECT_MOVE
        } else if load.other || keys.contains(MK_CONTROL) {
            DROPEFFECT_COPY
        } else if keys.contains(MK_SHIFT) || near {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let useless = match place.dir() {
            Some(d) => ops::into_itself(&load.files, &d) || (want == DROPEFFECT_MOVE && load.files.iter().all(|f| f.parent() == Some(&d))),
            None => load.other,
        };
        let effect = [want, DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| allowed.contains(*e) && !useless);
        Some(Plan { place, name, effect: effect.unwrap_or(DROPEFFECT_NONE) })
    }

    /// Met à jour la cible, le curseur et sa phrase.
    fn hover(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> DROPEFFECT {
        let plan = self.plan(keys, at, unsafe { *effect });
        let (chosen, text, name) = match &plan {
            Some(p) if p.effect == DROPEFFECT_COPY => (p.effect, "Copier vers %1", p.name.as_str()),
            Some(p) if p.place == Place::Trash && p.effect == DROPEFFECT_MOVE => (p.effect, "Mettre à la corbeille", ""),
            Some(p) if p.effect == DROPEFFECT_MOVE => (p.effect, "Déplacer vers %1", p.name.as_str()),
            Some(p) if p.effect == DROPEFFECT_LINK => (p.effect, "Créer un lien dans %1", p.name.as_str()),
            _ => (DROPEFFECT_NONE, "", ""),
        };
        let mut load = self.load.borrow_mut();
        let said = format!("{text}{name}");
        if load.said != said {
            if let Some(d) = &load.data {
                shell::describe_drop(d, chosen, text, name);
            }
            load.said = said;
        }
        unsafe { *effect = chosen };
        chosen
    }
}

fn plain(p: &POINTL) -> POINT {
    POINT { x: p.x, y: p.y }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?;
        let files = shell::dragged_files(data);
        let other = files.is_empty() && shell::carries_content(data);
        *self.load.borrow_mut() = Load { data: Some(data.clone()), files, other, said: String::new() };
        let chosen = self.hover(keys, at, effect);
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragEnter(self.h, data, &plain(at), chosen) };
        }
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let chosen = self.hover(keys, at, effect);
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragOver(&plain(at), chosen) };
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragLeave() };
        }
        if let Some(d) = &self.load.take().data {
            shell::describe_drop(d, DROPEFFECT_NONE, "", "");
        }
        window::event(|host| host.app.drag_end());
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?;
        let allowed = unsafe { *effect };
        let plan = self.plan(keys, at, allowed).filter(|p| p.effect != DROPEFFECT_NONE);
        let chosen = plan.as_ref().map_or(DROPEFFECT_NONE, |p| p.effect);
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.Drop(data, &plain(at), chosen) };
        }
        let load = self.load.take();
        window::event(|host| host.app.drag_end());
        unsafe { *effect = chosen };
        let Some(plan) = plan else { return Ok(()) };
        unsafe {
            // Une question (nom déjà pris) doit recevoir le clavier.
            let _ = SetForegroundWindow(self.h);
        }
        if !load.other {
            let moving = chosen == DROPEFFECT_MOVE;
            window::event(|host| host.app.dropped(load.files, plan.place, moving));
            if moving {
                // Déplacés par l'explorateur : le logiciel d'origine n'a rien à effacer.
                unsafe { *effect = DROPEFFECT_NONE };
            }
        } else if let Some(target) = plan.place.dir().and_then(|d| shell::folder_drop_target(&d, self.h)) {
            unsafe {
                let mut e = allowed;
                target.DragEnter(data, keys, *at, &mut e)?;
                *effect = allowed;
                target.Drop(data, keys, *at, effect)?;
            }
        }
        Ok(())
    }
}
