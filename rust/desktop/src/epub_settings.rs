use crate::{
    State,
    theme::Palette,
    ui::{button, chip_button, field_label, filled_button, heading, text_field},
};
use calibre_catalogue::epub_preferences::Defaults;
use rune::{El, TextEdit, col, row};

pub struct Editor {
    prefs: Defaults,
    fields: [TextEdit; 2],
}
impl Editor {
    fn load() -> calibre_catalogue::Result<Self> {
        let prefs = Defaults::load()?;
        let fields = [
            TextEdit::new(&prefs.epub_max_image_size),
            TextEdit::new(prefs.flow_size.to_string()),
        ];
        Ok(Self { prefs, fields })
    }
    fn save(&self) -> calibre_catalogue::Result<()> {
        let mut prefs = self.prefs.clone();
        prefs.epub_max_image_size = self.fields[0].text.trim().into();
        prefs.flow_size = self.fields[1]
            .text
            .trim()
            .parse()
            .map_err(|_| "Chapter size must be a non-negative whole number.")?;
        prefs.save()
    }
}
pub fn view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let Some(edit) = &s.epub_editor else {
        return button(
            "epub-options",
            "EPUB output settings",
            p,
            ready,
            |s, _| match Editor::load() {
                Ok(edit) => s.epub_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let mut pane = col()
        .key("epub-editor")
        .w_full()
        .gap(6.)
        .child(heading("EPUB output settings", 16., p))
        .child(chip_button(
            "epub-version",
            &format!("EPUB version: {}", edit.prefs.epub_version),
            edit.prefs.epub_version == "3",
            p,
            ready,
            |s, _| {
                if let Some(edit) = s.epub_editor.as_mut() {
                    let version = &mut edit.prefs.epub_version;
                    *version = if version == "2" { "3" } else { "2" }.into();
                }
            },
        ));
    type Setting = fn(&mut Defaults) -> &mut bool;
    for (key, label, enabled, field) in [
        (
            "epub-flatten",
            "Flatten book folders",
            edit.prefs.epub_flatten,
            (|p| &mut p.epub_flatten) as Setting,
        ),
        (
            "epub-inline-toc",
            "Include table of contents page",
            edit.prefs.epub_inline_toc,
            |p| &mut p.epub_inline_toc,
        ),
        (
            "epub-toc-end",
            "Place table of contents at end",
            edit.prefs.epub_toc_at_end,
            |p| &mut p.epub_toc_at_end,
        ),
        (
            "epub-preserve-breaks",
            "Keep chapters together at page breaks",
            edit.prefs.dont_split_on_page_breaks,
            |p| &mut p.dont_split_on_page_breaks,
        ),
    ] {
        pane = pane.child(chip_button(
            key,
            &format!("{label}: {}", if enabled { "On" } else { "Off" }),
            enabled,
            p,
            ready,
            move |s, _| {
                if let Some(edit) = s.epub_editor.as_mut() {
                    let v = field(&mut edit.prefs);
                    *v = !*v;
                }
            },
        ));
    }
    for (i, label) in [
        "Maximum image size (none, profile, or WIDTHxHEIGHT)",
        "Maximum chapter size (KiB, 0 for unlimited)",
    ]
    .into_iter()
    .enumerate()
    {
        pane = pane.child(field_label(label, p)).child(text_field(
            &edit.fields[i],
            format!("epub-option-{i}"),
            label,
            "",
            p,
            ready,
            move |s: &mut State| &mut s.epub_editor.as_mut().unwrap().fields[i],
        ));
    }
    pane.child(
        row()
            .gap(6.)
            .pt(4.)
            .child(filled_button(
                "epub-save",
                "Save settings",
                p,
                ready,
                |s, _| {
                    if let Some(edit) = s.epub_editor.as_ref() {
                        match edit.save() {
                            Ok(()) => {
                                s.epub_editor = None;
                                s.message = "Saved EPUB output settings.".into();
                            }
                            Err(e) => s.message = e.to_string(),
                        }
                    }
                },
            ))
            .child(button("epub-cancel", "Cancel", p, ready, |s, _| {
                s.epub_editor = None
            })),
    )
}
