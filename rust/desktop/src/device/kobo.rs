use super::{Mounted, State, Update, dialog};
use crate::ui::{button, muted};
use calibre_devices::{
    folder::{self, Storage},
    kobo_shelves::{self, Action},
};
use rune::{
    El, Tx, col, row, text_input,
    tok::{Theme, type_},
};

impl State {
    fn kobo_main_volume(&mut self, tx: &mut Tx, model: Mounted) {
        let Some(card) = self.devices.folder.clone() else {
            return;
        };
        tx.open_folder(
            dialog("Select the Kobo main storage containing .kobo/KoboReader.sqlite"),
            move |s: &mut State, answer, _| {
                if let Some(main) = s.picked(answer) {
                    if !main.join(".kobo/KoboReader.sqlite").is_file() {
                        s.message = "Select the main Kobo reader storage".into();
                        return;
                    }
                    let mut model = model.clone();
                    model.profile.main_storage = Some(main);
                    s.read_mounted(card.clone(), Some(model));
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
        let name = self.devices.kobo_shelf.text.clone();
        self.run("Updating selected Kobo shelf…", move || {
            let n = kobo_shelves::edit(
                &root,
                &model.profile,
                model.storage,
                &book.path,
                &name,
                action,
            )
            .map_err(|e| e.to_string())?;
            let books = folder::mounted_books(&root, &model.profile, model.storage)
                .map_err(|e| e.to_string())?;
            let msg = if matches!(action, Action::Remove) {
                if n == 0 {
                    "The book was already off this shelf".into()
                } else {
                    format!("Removed {} from {}", book.title, name)
                }
            } else if n == 0 {
                "No matching configured shelves for this book".into()
            } else {
                format!("{} is on {n} selected shelf or shelves", book.title)
            };
            Ok(Update::Folder(root, books, Some(model), msg))
        })
    }
}

pub(super) fn view(s: &State, t: Theme) -> Option<El> {
    let d = &s.devices;
    let model = d.model.as_ref().filter(|m| m.profile.kobo())?;
    if model.storage == Storage::CardA && model.profile.main_storage.is_none() {
        let model = model.clone();
        return Some(button(
            "kobo-main-storage",
            "Connect main storage for SD card shelves",
            t,
            !s.busy,
            move |s, tx| s.kobo_main_volume(tx, model.clone()),
        ));
    }
    let book = d.mounted_selected.and_then(|i| d.books.get(i))?;
    if book.path.starts_with('.') || book.path.starts_with("koboExtStorage/") {
        return None;
    }
    let input = text_input(&d.kobo_shelf, type_::BODY)
        .key("kobo-shelf-name")
        .label("Shelf name")
        .single_line()
        .w(200.)
        .h(32.)
        .px(7.)
        .fill(t.card)
        .color(t.text)
        .on_edit(|s: &mut State| &mut s.devices.kobo_shelf);
    let ready = !s.busy && !d.kobo_shelf.text.trim().is_empty();
    Some(
        col()
            .gap(5.)
            .child(
                row()
                    .gap(6.)
                    .center_y()
                    .child(muted("Kobo shelf", t))
                    .child(input)
                    .child(button(
                        "kobo-add-shelf",
                        "Add to shelf",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Add),
                    ))
                    .child(button(
                        "kobo-create-shelf",
                        "Create and add",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::CreateAndAdd),
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .child(button(
                        "kobo-remove-shelf",
                        "Remove from this shelf",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Remove),
                    ))
                    .child(button(
                        "kobo-configured-shelves",
                        "Apply configured shelves",
                        t,
                        !s.busy,
                        |s, _| s.edit_kobo_shelf(Action::Configured),
                    )),
            ),
    )
}
