//! Pick a configured recipient explicitly, then send the selected book.
use crate::{
    State, Update,
    theme::Palette,
    ui::{
        button, card, chip_button, field_label, filled_button, heading, headline, muted, section,
        status_banner, text_field, tonal_button, top_bar,
    },
};
use calibre_mail::{AccountDraft, Reader, Settings};
use rune::{El, ScrollSpec, TextEdit, col, row};
use std::sync::Arc;

pub(crate) fn controls(s: &State, p: Palette) -> El {
    let panel = col().w_full().gap(6.);
    let ready = !s.busy && s.book().is_some_and(|b| !b.formats.is_empty());
    let Some(settings) = s.mail_settings.as_ref() else {
        return panel.child(button(
            "mail-book",
            "Email to reader…",
            p,
            ready,
            |s, _| match Settings::load() {
                Ok(settings) if !settings.readers.is_empty() => {
                    s.mail_settings = Some(Arc::new(settings))
                }
                Ok(_) | Err(_) => s.edit_account(None),
            },
        ));
    };
    let mut box_ui = card(p).padding(12.).gap(6.);
    for (index, reader) in settings.readers.iter().enumerate() {
        let reader = reader.clone();
        let label = if reader.label == reader.address {
            format!("Send to {}", reader.address)
        } else {
            format!("Send to {} ({})", reader.label, reader.address)
        };
        box_ui = box_ui.child(filled_button(
            &format!("mail-recipient-{index}"),
            &label,
            p,
            ready,
            move |s, _| s.send_reader_mail(reader.clone()),
        ));
    }
    panel.child(
        box_ui
            .child(muted("Sends the selected book as an email attachment.", p))
            .child(
                row()
                    .gap(6.)
                    .child(tonal_button(
                        "manage-email",
                        "Email settings…",
                        p,
                        !s.busy,
                        |s, _| s.edit_account(None),
                    ))
                    .child(button("cancel-email", "Cancel", p, !s.busy, |s, _| {
                        s.mail_settings = None
                    })),
            ),
    )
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

pub(crate) fn editor(s: &State, edit: &Editor, p: Palette) -> El {
    let field_box = |i: usize| {
        let label = LABELS[i];
        col()
            .w_full()
            .min_w(0.)
            .gap(4.)
            .child(field_label(label, p))
            .child(text_field(
                &edit.fields[i],
                format!("mail-value-{i}"),
                label,
                "",
                p,
                true,
                move |s: &mut State| &mut s.mail_editor.as_mut().unwrap().fields[i],
            ))
    };

    let mut recipient_card = card(p)
        .padding(18.)
        .gap(12.)
        .child(heading("Sender & reader address", 17., p))
        .child(muted(
            "Choose who sends and receives ebooks, and which attachment formats your reader prefers.",
            p,
        ));
    if !edit.draft.existing.is_empty() {
        let mut accounts = row().gap(6.).flex_wrap();
        for (i, account) in edit.draft.existing.iter().enumerate() {
            let address = account.clone();
            let active = edit.draft.previous.as_ref() == Some(account);
            accounts = accounts.child(chip_button(
                &format!("edit-recipient-{i}"),
                account,
                active,
                p,
                !active,
                move |s, _| s.edit_account(Some(&address)),
            ));
        }
        recipient_card = recipient_card
            .child(section("Saved readers", p))
            .child(accounts.child(tonal_button(
                "add-recipient",
                "Add reader",
                p,
                edit.draft.previous.is_some(),
                |s, _| s.edit_account(None),
            )));
    }
    recipient_card = recipient_card
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(field_box(0).grow(1.))
                .child(field_box(1).grow(1.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(field_box(2).grow(1.))
                .child(field_box(3).grow(1.)),
        );

    let mut methods = row().gap(6.).flex_wrap();
    for (name, code) in [
        ("STARTTLS", "TLS"),
        ("TLS on connect", "SSL"),
        ("Unencrypted", "NONE"),
    ] {
        let selected = edit.draft.security == code;
        methods = methods.child(chip_button(
            &format!("mail-security-{code}"),
            name,
            selected,
            p,
            true,
            move |s, _| {
                if let Some(e) = &mut s.mail_editor {
                    e.draft.security = code.into();
                }
            },
        ));
    }

    let mut relay_card = card(p)
        .padding(18.)
        .gap(12.)
        .child(heading("SMTP relay", 17., p))
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(field_box(4).grow(3.))
                .child(field_box(5).w(120.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(field_box(6).grow(1.))
                .child(field_box(7).grow(1.)),
        );
    if edit.draft.previous.is_some() && !edit.draft.username.is_empty() {
        relay_card = relay_card.child(muted(
            "Leave the password blank to keep your saved login.",
            p,
        ));
    }
    relay_card = relay_card
        .child(section("Relay security", p))
        .child(methods);

    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline("Email to reader", p).grow(1.))
        .child(button("cancel-account", "Cancel", p, true, |s, _| {
            s.mail_editor = None;
            s.message.clear();
        }))
        .child(filled_button(
            "save-account",
            "Save settings",
            p,
            true,
            |s, _| s.save_account(),
        ));

    let mut body_col = col()
        .w(880.)
        .gap(16.)
        .child(recipient_card)
        .child(relay_card);
    if !s.message.is_empty() {
        body_col = body_col.child(status_banner(&s.message, s.busy, p));
    }

    col()
        .key("screen-mail")
        .w_full()
        .h_full()
        .fill(p.surface)
        .child(top_bar(bar, p))
        .child(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .padding(20.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    row()
                        .w_full()
                        .child(rune::el().grow(1.))
                        .child(body_col)
                        .child(rune::el().grow(1.)),
                ),
        )
}
