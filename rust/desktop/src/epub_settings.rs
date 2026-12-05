use crate::{
    State,
    ui::{button, heading, muted},
};
use calibre_catalogue::epub_preferences::Defaults;
use rune::{El, TextEdit, col, row, text_input, tok::Theme};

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
            .map_err(|_| "Chapter size must be a non-negative whole number")?;
        prefs.save()
    }
}
pub fn view(s: &State, t: Theme) -> El {
    let ready = !s.busy;
    let Some(edit) = &s.epub_editor else {
        return button(
            "epub-options",
            "EPUB conversion settings",
            t,
            ready,
            |s, _| match Editor::load() {
                Ok(edit) => s.epub_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let mut pane = col()
        .w_full()
        .gap(5.)
        .child(heading("EPUB conversion settings", 17., t))
        .child(button(
            "epub-version",
            &format!("EPUB version {}", edit.prefs.epub_version),
            t,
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
            "Include contents page",
            edit.prefs.epub_inline_toc,
            |p| &mut p.epub_inline_toc,
        ),
        (
            "epub-toc-end",
            "Put contents page last",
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
        pane = pane.child(button(
            key,
            &format!("{label}: {}", if enabled { "on" } else { "off" }),
            t,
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
        "Maximum image size (none, profile or WIDTHxHEIGHT)",
        "Maximum chapter size (KiB, 0 for unlimited)",
    ]
    .into_iter()
    .enumerate()
    {
        pane = pane.child(muted(label, t)).child(
            text_input(&edit.fields[i], rune::tok::type_::BODY)
                .key(format!("epub-option-{i}"))
                .label(label)
                .single_line()
                .w_full()
                .h(30.)
                .px(8.)
                .radius(4.)
                .color(t.text)
                .fill(t.bg)
                .border(1., t.card_border)
                .on_edit(move |s: &mut State| &mut s.epub_editor.as_mut().unwrap().fields[i]),
        );
    }
    pane.child(
        row()
            .gap(5.)
            .child(button("epub-save", "Save settings", t, ready, |s, _| {
                if let Some(edit) = s.epub_editor.as_ref() {
                    match edit.save() {
                        Ok(()) => {
                            s.epub_editor = None;
                            s.message = "Saved EPUB conversion settings".into();
                        }
                        Err(e) => s.message = e.to_string(),
                    }
                }
            }))
            .child(button("epub-cancel", "Cancel", t, ready, |s, _| {
                s.epub_editor = None
            })),
    )
}
