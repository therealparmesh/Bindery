//! Pick a configured recipient explicitly, then send the selected book.
use crate::{
    State, Update,
    ui::{button, heading, muted, section},
};
use calibre_mail::{AccountDraft, Reader, Settings};
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};
use std::sync::Arc;

pub(crate) fn controls(s: &State, t: Theme) -> El {
    let mut panel = col().w_full().gap(4.);
    let ready = !s.busy && s.book().is_some_and(|b| !b.formats.is_empty());
    let Some(settings) = s.mail_settings.as_ref() else {
        return panel.child(button(
            "mail-book",
            "Email to reader…",
            t,
            ready,
            |s, _| match Settings::load() {
                Ok(settings) if !settings.readers.is_empty() => {
                    s.mail_settings = Some(Arc::new(settings))
                }
                Ok(_) | Err(_) => s.edit_account(None),
            },
        ));
    };
    for (index, reader) in settings.readers.iter().enumerate() {
        let reader = reader.clone();
        let label = if reader.label == reader.address {
            format!("Send to {}", reader.address)
        } else {
            format!("Send to {} ({})", reader.label, reader.address)
        };
        panel = panel.child(button(
            &format!("mail-recipient-{index}"),
            &label,
            t,
            ready,
            move |s, _| s.send_reader_mail(reader.clone()),
        ));
    }
    panel
        .child(button(
            "manage-email",
            "Email settings…",
            t,
            !s.busy,
            |s, _| s.edit_account(None),
        ))
        .child(muted(
            "The selected reader receives this book as an email attachment.",
            t,
        ))
        .child(button("cancel-email", "Cancel", t, !s.busy, |s, _| {
            s.mail_settings = None
        }))
}

impl State {
    fn send_reader_mail(&mut self, reader: Reader) {
        let Some(settings) = self.mail_settings.clone() else {
            return;
        };
        let Some(root) = self.root() else { return };
        let Some(book) = self.book() else { return };
        let preferred = reader.formats.iter().find_map(|name| {
            book.formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(name))
        });
        let Some(format) = preferred
            .or_else(|| book.formats.get(self.format))
            .or_else(|| book.formats.first())
        else {
            return;
        };
        let path = match book.file(&root, format) {
            Ok(path) => path,
            Err(e) => {
                self.message = e.to_string();
                return;
            }
        };
        let convert = if preferred.is_none() {
            reader.formats.first().cloned()
        } else {
            None
        };
        let id = book.id;
        let title = book.title.clone();
        self.mail_settings = None;
        self.run("Sending book to reader…", move || {
            let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
            let name = path.file_name().ok_or("The book has no filename.")?;
            let file = if let Some(target) = convert {
                if !target.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err("Invalid preferred attachment format.".into());
                }
                let destination = scratch
                    .path()
                    .join(name)
                    .with_extension(target.to_lowercase());
                calibre_catalogue::conversion::convert(&root, id, &path, &destination)
                    .map_err(|e| e.to_string())?;
                destination
            } else if calibre_catalogue::conversion::can_embed(&path) {
                let destination = scratch.path().join(name);
                std::fs::copy(&path, &destination).map_err(|e| e.to_string())?;
                calibre_catalogue::conversion::embed(&root, id, &destination)
                    .map_err(|e| e.to_string())?;
                destination
            } else {
                path
            };
            settings.send_book(&reader, &title, &file)?;
            Ok(Update::Notice(format!(
                "Sent {title} to {}.",
                reader.address
            )))
        })
    }
}

const LABELS: [&str; 8] = [
    "Sender address",
    "Reader address",
    "Reader name",
    "Preferred formats",
    "Relay hostname (blank for direct delivery)",
    "Relay port",
    "Relay username",
    "Relay password",
];
pub(crate) struct Editor {
    draft: AccountDraft,
    fields: [TextEdit; 8],
}

impl State {
    pub(crate) fn edit_account(&mut self, address: Option<&str>) {
        match AccountDraft::open(address) {
            Ok(draft) => {
                let fields = [
                    &draft.sender,
                    &draft.recipient,
                    &draft.label,
                    &draft.formats,
                    &draft.relay,
                    &draft.port,
                    &draft.username,
                    &draft.password,
                ]
                .map(|value| TextEdit::new(value.as_str()));
                let mut editor = Editor { draft, fields };
                editor.fields[7].set_secure(true);
                self.mail_editor = Some(editor);
                self.message.clear();
            }
            Err(e) => self.message = e,
        }
    }
    fn save_account(&mut self) {
        let Some(editor) = self.mail_editor.as_mut() else {
            return;
        };
        let [
            sender,
            recipient,
            label,
            formats,
            relay,
            port,
            username,
            password,
        ] = &editor.fields;
        let draft = &mut editor.draft;
        draft.sender.clone_from(&sender.text);
        draft.recipient.clone_from(&recipient.text);
        draft.label.clone_from(&label.text);
        draft.formats.clone_from(&formats.text);
        draft.relay.clone_from(&relay.text);
        draft.port.clone_from(&port.text);
        draft.username.clone_from(&username.text);
        draft.password.clone_from(&password.text);
        match draft.save() {
            Ok(settings) => {
                self.mail_settings = Some(Arc::new(settings));
                self.mail_editor = None;
                self.message = "Email settings saved.".into();
            }
            Err(message) => self.message = message,
        }
    }
}

pub(crate) fn editor(s: &State, edit: &Editor, t: Theme) -> El {
    let mut form = col()
        .w_full()
        .gap(6.)
        .child(heading("Email to reader", 24., t));
    if !edit.draft.existing.is_empty() {
        let mut accounts = row().gap(5.).flex_wrap();
        for (i, account) in edit.draft.existing.iter().enumerate() {
            let address = account.clone();
            accounts = accounts.child(button(
                &format!("edit-recipient-{i}"),
                account,
                t,
                edit.draft.previous.as_ref() != Some(account),
                move |s, _| s.edit_account(Some(&address)),
            ));
        }
        form = form
            .child(section("Saved readers", t))
            .child(accounts.child(button(
                "add-recipient",
                "Add reader",
                t,
                edit.draft.previous.is_some(),
                |s, _| s.edit_account(None),
            )));
    }
    for (i, label) in LABELS.iter().enumerate() {
        form = form.child(section(label, t)).child(
            text_input(&edit.fields[i], type_::BODY)
                .key(format!("mail-value-{i}"))
                .single_line()
                .label((*label).to_string())
                .w_full()
                .h(34.)
                .px(8.)
                .fill(t.card)
                .color(t.text)
                .border(1., t.card_border)
                .on_edit(move |s: &mut State| &mut s.mail_editor.as_mut().unwrap().fields[i]),
        );
    }
    if edit.draft.previous.is_some() && !edit.draft.username.is_empty() {
        form = form.child(muted(
            "Leave the password blank to keep the saved login.",
            t,
        ));
    }
    let mut methods = row().gap(6.);
    for (name, code) in [
        ("STARTTLS", "TLS"),
        ("TLS on connect", "SSL"),
        ("Unencrypted", "NONE"),
    ] {
        methods = methods.child(button(
            &format!("mail-security-{code}"),
            name,
            t,
            edit.draft.security != code,
            move |s, _| {
                if let Some(e) = &mut s.mail_editor {
                    e.draft.security = code.into();
                }
            },
        ));
    }
    form = form
        .child(section("Relay security", t))
        .child(methods)
        .child(
            row()
                .gap(8.)
                .child(button("save-account", "Save settings", t, true, |s, _| {
                    s.save_account()
                }))
                .child(button("cancel-account", "Cancel", t, true, |s, _| {
                    s.mail_editor = None;
                    s.message.clear();
                })),
        );
    if !s.message.is_empty() {
        form = form.child(muted(&s.message, t));
    }
    col()
        .w_full()
        .h_full()
        .px(22.)
        .py(22.)
        .fill(t.bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(form)
}
