//! Focused Preferences screens for essential library, conversion, and metadata download settings.
//! Every setting persists directly to Calibre 9.20-compatible JSON files.
use crate::{
    State,
    theme::Palette,
    ui::{
        card, chip_button, field_label, filled_button, heading, muted, section, subtle_divider,
        text_field,
    },
};
use bindery_catalogue::preferences as cat_prefs;
use bindery_providers::preferences::{AMAZON_DOMAINS, MetadataSourcePrefs, SOURCES};
use rune::{El, TextEdit, col, row};

pub(crate) struct PrefsState {
    pub(crate) adding: cat_prefs::AddingBooks,
    pub(crate) auto_convert: bool,
    pub(crate) input_order: TextEdit,
    pub(crate) metadata: MetadataSourcePrefs,
    pub(crate) max_tags: TextEdit,
}

impl Default for PrefsState {
    fn default() -> Self {
        Self {
            adding: cat_prefs::AddingBooks {
                add_formats_to_existing: false,
                automerge: "ignore".into(),
                replace_duplicate_formats: true,
            },
            auto_convert: false,
            input_order: TextEdit::new(cat_prefs::DEFAULT_INPUT_FORMAT_ORDER.join(", ")),
            metadata: MetadataSourcePrefs {
                sources: SOURCES
                    .iter()
                    .map(|&s| (s.to_owned(), !matches!(s, "Google Images" | "Edelweiss")))
                    .collect(),
                amazon_domain: "com".into(),
                use_mobi_asin: false,
                max_tags: 20,
                swap_author_names: false,
                append_comments: false,
                keep_dups: false,
            },
            max_tags: TextEdit::new("20"),
        }
    }
}

impl PrefsState {
    pub(crate) fn reload(&mut self) {
        self.adding = cat_prefs::AddingBooks::load();
        self.auto_convert = bindery_devices::conversion::auto_confirm().unwrap_or(false);
        self.input_order = TextEdit::new(cat_prefs::input_format_order().join(", "));
        if let Ok(providers) = bindery_providers::Providers::new() {
            self.metadata = MetadataSourcePrefs::load(&providers);
            self.max_tags = TextEdit::new(self.metadata.max_tags.to_string());
        }
    }

    pub(crate) fn save_adding(&self) -> Result<(), String> {
        self.adding.save().map_err(|e| e.to_string())?;
        bindery_devices::conversion::set_auto_confirm(self.auto_convert)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn save_input_order(&mut self) -> Result<(), String> {
        let items: Vec<String> = self
            .input_order
            .text
            .split(',')
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect();
        cat_prefs::set_input_format_order(&items).map_err(|e| e.to_string())?;
        self.input_order = TextEdit::new(cat_prefs::input_format_order().join(", "));
        Ok(())
    }

    pub(crate) fn save_metadata(&mut self) -> Result<(), String> {
        let max_tags: u32 = self
            .max_tags
            .text
            .trim()
            .parse()
            .map_err(|_| "Maximum tags must be a non-negative whole number.".to_owned())?;
        self.metadata.max_tags = max_tags;
        let providers = bindery_providers::Providers::new()?;
        self.metadata.save(&providers)
    }
}

pub(crate) fn adding_view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let st = &s.tools.prefs;
    let mut mode_row = row().w_full().gap(6.).flex_wrap();
    for (key, label, value) in [
        ("pref-automerge-ignore", "Keep existing format", "ignore"),
        (
            "pref-automerge-overwrite",
            "Overwrite existing",
            "overwrite",
        ),
        (
            "pref-automerge-new",
            "Create new record for duplicate",
            "new record",
        ),
    ] {
        mode_row = mode_row.child(chip_button(
            key,
            label,
            st.adding.automerge == value,
            p,
            ready && st.adding.add_formats_to_existing,
            move |s, _| s.tools.prefs.adding.automerge = value.to_owned(),
        ));
    }

    card(p)
        .key("prefs-adding-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Adding books & devices", 18., p))
        .child(muted(
            "Control how Bindery handles duplicate books on import and automatic format conversion when sending to readers.",
            p,
        ))
        .child(section("Duplicate handling on Add books", p))
        .child(row().child(chip_button(
            "pref-automerge-toggle",
            if st.adding.add_formats_to_existing {
                "Auto-merge books with same author & title: On"
            } else {
                "Auto-merge books with same author & title: Off"
            },
            st.adding.add_formats_to_existing,
            p,
            ready,
            |s, _| {
                s.tools.prefs.adding.add_formats_to_existing =
                    !s.tools.prefs.adding.add_formats_to_existing
            },
        )))
        .child(
            col()
                .w_full()
                .gap(4.)
                .child(field_label("When auto-merging an existing format", p))
                .child(mode_row),
        )
        .child(row().child(chip_button(
            "pref-replace-dup-formats",
            if st.adding.replace_duplicate_formats {
                "Replace existing format when resolving duplicates manually: On"
            } else {
                "Replace existing format when resolving duplicates manually: Off"
            },
            st.adding.replace_duplicate_formats,
            p,
            ready,
            |s, _| {
                s.tools.prefs.adding.replace_duplicate_formats =
                    !s.tools.prefs.adding.replace_duplicate_formats
            },
        )))
        .child(subtle_divider(p))
        .child(section("Device send behavior", p))
        .child(row().child(chip_button(
            "pref-auto-convert-send",
            if st.auto_convert {
                "Auto-convert incompatible books before sending without asking: On"
            } else {
                "Auto-convert incompatible books before sending without asking: Off"
            },
            st.auto_convert,
            p,
            ready,
            |s, _| s.tools.prefs.auto_convert = !s.tools.prefs.auto_convert,
        )))
        .child(
            row().pt(4.).child(filled_button(
                "pref-save-adding",
                "Save preferences",
                p,
                ready,
                |s, _| match s.tools.prefs.save_adding() {
                    Ok(()) => {
                        s.devices.auto_convert = s.tools.prefs.auto_convert;
                        s.message = "Saved adding books & device preferences.".into();
                    }
                    Err(e) => s.message = e,
                },
            )),
        )
}

pub(crate) fn conversion_view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let st = &s.tools.prefs;

    col()
        .key("prefs-conversion-panel")
        .w_full()
        .gap(14.)
        .child(
            card(p)
                .padding(20.)
                .gap(12.)
                .child(heading("Conversion defaults", 18., p))
                .child(muted(
                    "Shared defaults applied to every conversion, Convert & add, and automatic convert-before-send.",
                    p,
                ))
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label(
                            "Preferred input format order (comma-separated)",
                            p,
                        ))
                        .child(
                            row()
                                .w_full()
                                .gap(8.)
                                .center_y()
                                .child(
                                    text_field(
                                        &st.input_order,
                                        "pref-input-format-order",
                                        "Preferred input format order",
                                        "EPUB, AZW3, MOBI, DOCX, ...",
                                        p,
                                        ready,
                                        |s: &mut State| &mut s.tools.prefs.input_order,
                                    )
                                    .grow(1.),
                                )
                                .child(filled_button(
                                    "pref-save-input-order",
                                    "Save order",
                                    p,
                                    ready,
                                    |s, _| match s.tools.prefs.save_input_order() {
                                        Ok(()) => {
                                            s.message = "Saved preferred input format order.".into()
                                        }
                                        Err(e) => s.message = e,
                                    },
                                )),
                        ),
                )
                .child(subtle_divider(p))
                .child(crate::conversion_settings::view(s, p))
                .child(subtle_divider(p))
                .child(crate::epub_settings::view(s, p))
                .child(subtle_divider(p))
                .child(crate::kepub_settings::view(s, p)),
        )
}

pub(crate) fn metadata_view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let m = &s.tools.prefs.metadata;

    let mut source_chips = row().w_full().gap(6.).flex_wrap();
    for &name in SOURCES {
        let on = m.sources.get(name).copied().unwrap_or(false);
        source_chips = source_chips.child(chip_button(
            &format!("pref-source-{name}"),
            &format!("{name}: {}", if on { "On" } else { "Off" }),
            on,
            p,
            ready,
            move |s, _| {
                let entry = s
                    .tools
                    .prefs
                    .metadata
                    .sources
                    .entry(name.to_owned())
                    .or_insert(false);
                *entry = !*entry;
            },
        ));
    }

    let mut region_chips = row().w_full().gap(5.).flex_wrap();
    for &dom in AMAZON_DOMAINS {
        region_chips = region_chips.child(chip_button(
            &format!("pref-amazon-domain-{dom}"),
            &format!("amazon.{dom}"),
            m.amazon_domain == dom,
            p,
            ready,
            move |s, _| s.tools.prefs.metadata.amazon_domain = dom.to_owned(),
        ));
    }

    card(p)
        .key("prefs-metadata-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Metadata & cover download", 18., p))
        .child(muted(
            "Choose active online providers, Amazon store region, and merge behavior for Download metadata.",
            p,
        ))
        .child(section("Active metadata & cover sources", p))
        .child(source_chips)
        .child(subtle_divider(p))
        .child(section("Amazon region & identifiers", p))
        .child(region_chips)
        .child(row().child(chip_button(
            "pref-amazon-mobi-asin",
            if m.use_mobi_asin {
                "Look up books using MOBI-ASIN: On"
            } else {
                "Look up books using MOBI-ASIN: Off"
            },
            m.use_mobi_asin,
            p,
            ready,
            |s, _| {
                s.tools.prefs.metadata.use_mobi_asin = !s.tools.prefs.metadata.use_mobi_asin
            },
        )))
        .child(subtle_divider(p))
        .child(section("Result merging", p))
        .child(
            row()
                .w_full()
                .gap(6.)
                .flex_wrap()
                .child(chip_button(
                    "pref-md-swap-authors",
                    if m.swap_author_names {
                        "Swap author names (Last, First): On"
                    } else {
                        "Swap author names (Last, First): Off"
                    },
                    m.swap_author_names,
                    p,
                    ready,
                    |s, _| {
                        s.tools.prefs.metadata.swap_author_names =
                            !s.tools.prefs.metadata.swap_author_names
                    },
                ))
                .child(chip_button(
                    "pref-md-append-comments",
                    if m.append_comments {
                        "Append downloaded description: On"
                    } else {
                        "Append downloaded description: Off"
                    },
                    m.append_comments,
                    p,
                    ready,
                    |s, _| {
                        s.tools.prefs.metadata.append_comments =
                            !s.tools.prefs.metadata.append_comments
                    },
                ))
                .child(chip_button(
                    "pref-md-keep-dups",
                    if m.keep_dups {
                        "Keep duplicate source matches: On"
                    } else {
                        "Keep duplicate source matches: Off"
                    },
                    m.keep_dups,
                    p,
                    ready,
                    |s, _| s.tools.prefs.metadata.keep_dups = !s.tools.prefs.metadata.keep_dups,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(4.)
                .child(field_label("Maximum tags downloaded per book", p))
                .child(
                    text_field(
                        &s.tools.prefs.max_tags,
                        "pref-md-max-tags",
                        "Maximum tags",
                        "20",
                        p,
                        ready,
                        |s: &mut State| &mut s.tools.prefs.max_tags,
                    )
                    .w(120.),
                ),
        )
        .child(
            row().pt(4.).child(filled_button(
                "pref-save-metadata",
                "Save preferences",
                p,
                ready,
                |s, _| match s.tools.prefs.save_metadata() {
                    Ok(()) => s.message = "Saved metadata download preferences.".into(),
                    Err(e) => s.message = e,
                },
            )),
        )
}
