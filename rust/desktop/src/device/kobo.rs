use super::{Mounted, State, Update, dialog};
use crate::{
    theme::Palette,
    theme::{button, text_field, tonal_button},
};
use bindery_devices::{
    folder::{self, Storage},
    kobo_shelves::{self, Action},
};
use rune::{El, Tx, col, row};

impl State {
    fn kobo_main_volume(&mut self, tx: &mut Tx, model: Mounted) {
        let Some(card) = self.devices.folder.clone() else {
            return;
        };
        tx.open_folder(
            dialog("Select your Kobo’s main drive (not the SD card)"),
            move |s: &mut State, answer, _| {
                if s.busy || s.devices.folder.as_ref() != Some(&card) {
                    return;
                }
                if let Some(main) = s.picked(answer) {
                    if !main.join(".kobo/KoboReader.sqlite").is_file() {
                        s.set_error("Select your Kobo’s main drive (not the SD card).");
                        return;
                    }
                    let mut model = model;
                    model.profile.main_storage = Some(main);
                    s.read_mounted(card, Some(model));
                }
            },
        );
    }

    fn edit_kobo_shelf(&mut self, action: Action) {
        let (Some(root), Some(model), Some(book)) = (
            self.devices.folder.clone(),
            self.devices.model.clone(),
            self.devices
                .mounted_selected
                .and_then(|i| self.devices.books.get(i))
                .cloned(),
        ) else {
            return;
        };
        let name = self.devices.kobo_shelf.text.trim().to_owned();
        let library = self.root();
        self.run("Updating selected Kobo shelf…", move || {
            let n = kobo_shelves::edit_for_library(
                &root,
                &model.profile,
                model.storage,
                &book.path,
                &name,
                action,
                library.as_deref(),
            )
            .map_err(|e| e.to_string())?;
            let books = folder::mounted_books(&root, &model.profile, model.storage)
                .map_err(|e| e.to_string())?;
            let (msg, level) = shelf_edit_feedback(action, n, &book.title, &name);
            Ok(Update::Folder(root, books, Some(model), msg, level))
        })
    }
}

pub(crate) fn shelf_edit_feedback(
    action: Action,
    n: usize,
    title: &str,
    name: &str,
) -> (String, crate::theme::StatusLevel) {
    if matches!(action, Action::Remove) {
        if n == 0 {
            (
                "This book is not on that shelf.".into(),
                crate::theme::StatusLevel::Info,
            )
        } else {
            (
                format!("Removed “{title}” from “{name}”."),
                crate::theme::StatusLevel::Success,
            )
        }
    } else if n == 0 {
        (
            "No matching configured shelves for this book.".into(),
            crate::theme::StatusLevel::Info,
        )
    } else {
        (
            format!(
                "Updated {} for “{title}”.",
                crate::theme::plural(n, "shelf", "shelves"),
            ),
            crate::theme::StatusLevel::Success,
        )
    }
}

pub(super) fn view(
    s: &State,
    selected: Option<&bindery_devices::DeviceBook>,
    p: Palette,
) -> Option<El> {
    let d = &s.devices;
    let model = d.model.as_ref().filter(|m| m.profile.kobo())?;
    if model.storage == Storage::CardA && model.profile.main_storage.is_none() {
        let model = model.clone();
        return Some(row().key("kobo-main-storage-row").child(tonal_button(
            "kobo-main-storage",
            "Connect main Kobo drive…",
            p,
            !s.busy,
            move |s, tx| s.kobo_main_volume(tx, model.clone()),
        )));
    }
    let book = selected?;
    if book
        .kobo
        .as_ref()
        .is_some_and(|k| !k.sideloaded || !k.allows_shelves)
        || book.path.starts_with('.')
        || book.path.starts_with("koboExtStorage/")
    {
        return None;
    }
    let kit = crate::theme::kit_ref(p);
    let input = rune_kit::Field::new()
        .label("Kobo shelf")
        .control(text_field(
            &d.kobo_shelf,
            "kobo-shelf-name",
            "Kobo shelf",
            "Shelf name…",
            p,
            !s.busy,
            |s: &mut State| &mut s.devices.kobo_shelf,
        ))
        .build(kit)
        .grow(1.)
        .min_w(160.);
    let ready = !s.busy && !d.kobo_shelf.text.trim().is_empty();
    Some(
        col()
            .key("kobo-panel")
            .w_full()
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .items_end()
                    .flex_wrap()
                    .child(input)
                    .child(
                        row()
                            .gap(8.)
                            .child(tonal_button(
                                "kobo-add-shelf",
                                "Add to shelf",
                                p,
                                ready,
                                |s, _| s.edit_kobo_shelf(Action::Add),
                            ))
                            .child(button(
                                "kobo-create-shelf",
                                "Create and add",
                                p,
                                ready,
                                |s, _| s.edit_kobo_shelf(Action::CreateAndAdd),
                            )),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .flex_wrap()
                    .child(button(
                        "kobo-remove-shelf",
                        "Remove from shelf",
                        p,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Remove),
                    ))
                    .child(button(
                        "kobo-configured-shelves",
                        "Sync shelves from library",
                        p,
                        !s.busy,
                        |s, _| s.edit_kobo_shelf(Action::Configured),
                    )),
            ),
    )
}
