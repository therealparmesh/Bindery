//! Focused Preferences screens for essential library, conversion, and metadata download settings.
//! Every setting persists directly to Calibre 9.20-compatible JSON files.
use crate::{
    State, Update,
    theme::{self, Palette},
    ui::{
        card, filled_button, heading, muted, section, segmented_control, text_field, tonal_button,
    },
};
use bindery_catalogue::preferences as cat_prefs;
use bindery_providers::preferences::{AMAZON_DOMAINS, MetadataSourcePrefs, SOURCES};
use rune::{El, TextEdit, col, row};
use rune_kit::{Divider, Field, NumberField, NumberFieldState};
use std::path::PathBuf;

pub(crate) struct PrefsState {
    pub(crate) adding: cat_prefs::AddingBooks,
    pub(crate) auto_convert: bool,
    pub(crate) output_format: String,
    pub(crate) output_format_combo: rune_kit::ComboboxState,
    pub(crate) input_order: TextEdit,
    pub(crate) metadata: MetadataSourcePrefs,
    pub(crate) amazon_domain_open: bool,
    pub(crate) max_tags: NumberFieldState,
    pub(crate) calibre_dir: Option<PathBuf>,
    pub(crate) bindery_dir: Option<PathBuf>,
    pub(crate) migrated_libraries: Vec<PathBuf>,
    pub(crate) loaded: bool,
    pub(crate) adding_dirty: bool,
    pub(crate) conversion_dirty: bool,
    pub(crate) metadata_dirty: bool,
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
            output_format: cat_prefs::DEFAULT_OUTPUT_FORMAT.into(),
            output_format_combo: rune_kit::ComboboxState::default(),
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
            amazon_domain_open: false,
            max_tags: NumberFieldState::new(Some(20.0)),
            calibre_dir: None,
            bindery_dir: None,
            migrated_libraries: Vec::new(),
            loaded: false,
            adding_dirty: false,
            conversion_dirty: false,
            metadata_dirty: false,
        }
    }
}

pub(crate) struct LoadedPrefs {
    adding: cat_prefs::AddingBooks,
    auto_convert: bool,
    output_format: String,
    input_order: String,
    calibre_dir: Option<PathBuf>,
    bindery_dir: Option<PathBuf>,
    migrated_libraries: Option<Vec<PathBuf>>,
    recent_libraries: Vec<PathBuf>,
    metadata: Option<MetadataSourcePrefs>,
}

impl LoadedPrefs {
    pub(crate) fn load(has_migrated: bool) -> Self {
        let adding = cat_prefs::AddingBooks::load();
        let auto_convert = bindery_devices::conversion::auto_confirm().unwrap_or(false);
        let output_format = cat_prefs::output_format();
        let input_order = cat_prefs::input_format_order().join(", ");
        let calibre_dir = cat_prefs::detected_calibre_config_dir();
        let bindery_dir = cat_prefs::bindery_config_dir();
        let recent_libraries = cat_prefs::recent_libraries();
        let migrated_libraries = if !has_migrated {
            calibre_dir
                .as_ref()
                .map(|dir| cat_prefs::discover_calibre_libraries(dir))
        } else {
            None
        };
        let metadata = bindery_providers::Providers::new()
            .ok()
            .map(|providers| MetadataSourcePrefs::load(&providers));
        Self {
            adding,
            auto_convert,
            output_format,
            input_order,
            calibre_dir,
            bindery_dir,
            migrated_libraries,
            recent_libraries,
            metadata,
        }
    }
}

impl State {
    pub(crate) fn apply_loaded_prefs(&mut self, loaded: LoadedPrefs) {
        if !loaded.recent_libraries.is_empty() {
            self.recent_libraries = loaded.recent_libraries;
        }
        let prefs = &mut self.tools.prefs;
        if !prefs.adding_dirty {
            prefs.adding = loaded.adding;
            prefs.auto_convert = loaded.auto_convert;
            self.devices.auto_convert = loaded.auto_convert;
        }
        if !prefs.conversion_dirty {
            prefs.output_format = loaded.output_format;
            prefs.output_format_combo = rune_kit::ComboboxState::default();
            prefs.input_order = TextEdit::new(loaded.input_order);
        }
        prefs.calibre_dir = loaded.calibre_dir;
        prefs.bindery_dir = loaded.bindery_dir;
        if let Some(libs) = loaded.migrated_libraries
            && prefs.migrated_libraries.is_empty()
        {
            prefs.migrated_libraries = libs;
        }
        if !prefs.metadata_dirty
            && let Some(metadata) = loaded.metadata
        {
            prefs.max_tags = NumberFieldState::new(Some(f64::from(metadata.max_tags)));
            prefs.metadata = metadata;
        }
        prefs.loaded = true;
    }
}

pub(crate) fn adding_view(s: &State, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let st = &s.tools.prefs;
    let automerge_values = ["ignore", "overwrite", "new record"];
    let automerge_selected = automerge_values
        .iter()
        .position(|&v| v == st.adding.automerge)
        .unwrap_or(0);
    let mode_row = row().child(segmented_control(
        "pref-automerge-mode",
        "When auto-merging an existing format",
        &["Keep existing", "Overwrite", "New record"],
        automerge_selected,
        p,
        ready && st.adding.add_formats_to_existing,
        move |s, idx, _| {
            if let Some(&val) = automerge_values.get(idx) {
                s.mark_adding_prefs_dirty();
                s.tools.prefs.adding.automerge = val.to_owned();
            }
        },
    ));

    let card_el = card(p)
        .key("prefs-adding-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Adding books & devices", 18., p))
        .child(muted(
            "Essential import and device-transfer preferences. All other adding options use standard Calibre defaults.",
            p,
        ))
        .child(section("Duplicate handling on Add books", p))
        .child(row().child(crate::theme::switch_control(
            "pref-automerge-toggle",
            "Auto-merge books with same author & title",
            st.adding.add_formats_to_existing,
            p,
            ready,
            |s| {
                s.mark_adding_prefs_dirty();
                s.tools.prefs.adding.add_formats_to_existing =
                    !s.tools.prefs.adding.add_formats_to_existing
            },
        )));
    let card_el = if st.adding.add_formats_to_existing {
        card_el.child(
            Field::new()
                .label("When auto-merging an existing format")
                .control(mode_row)
                .build(kit)
                .key("pref-automerge-modes"),
        )
    } else {
        card_el
    };
    let adding_card = card_el
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Device send behavior", p))
        .child(row().child(crate::theme::switch_control(
            "pref-auto-convert-send",
            "Auto-convert incompatible books before sending without asking",
            st.auto_convert,
            p,
            ready,
            |s| {
                s.mark_adding_prefs_dirty();
                s.tools.prefs.auto_convert = !s.tools.prefs.auto_convert;
            },
        )))
        .child(row().pt(4.).child(filled_button(
            "pref-save-adding",
            "Save preferences",
            p,
            ready,
            |s, _| {
                s.prefs_loader.cancel();
                let adding = s.tools.prefs.adding.clone();
                let auto_convert = s.tools.prefs.auto_convert;
                s.run("Saving preferences…", move || {
                    adding.save().map_err(|e| e.to_string())?;
                    bindery_devices::conversion::set_auto_confirm(auto_convert)
                        .map_err(|e| e.to_string())?;
                    Ok(Update::AddingPrefsSaved(auto_convert))
                });
            },
        )));

    let mut migrate_actions = row().w_full().gap(8.).flex_wrap();
    if let (Some(src), Some(dst)) = (st.calibre_dir.clone(), st.bindery_dir.clone()) {
        migrate_actions = migrate_actions.child(tonal_button(
            "pref-migrate-detected",
            "Import detected Calibre settings",
            p,
            ready,
            move |s, _| {
                let src = src.clone();
                let dst = dst.clone();
                s.run("Importing Calibre settings…", move || {
                    let report = cat_prefs::migrate_calibre_preferences(&src, &dst)
                        .map_err(|e| e.to_string())?;
                    Ok(Update::CalibreMigrated(report))
                });
            },
        ));
    }
    migrate_actions = migrate_actions.child(tonal_button(
        "pref-migrate-choose",
        "Choose Calibre settings folder…",
        p,
        ready,
        |s, tx| {
            let Some(dst) = s
                .tools
                .prefs
                .bindery_dir
                .clone()
                .or_else(cat_prefs::bindery_config_dir)
            else {
                s.set_error("No Bindery settings directory available.");
                return;
            };
            tx.open_folder(
                crate::dialog("Choose Calibre settings folder to import"),
                move |s: &mut State, answer, _| {
                    if let Some(src) = s.picked(answer) {
                        s.run("Importing Calibre settings…", move || {
                            let report = cat_prefs::migrate_calibre_preferences(&src, &dst)
                                .map_err(|e| e.to_string())?;
                            Ok(Update::CalibreMigrated(report))
                        });
                    }
                },
            );
        },
    ));

    let source_note = match &st.calibre_dir {
        Some(dir) => format!("Detected Calibre settings folder: {}", dir.display()),
        None => "No default Calibre settings folder detected. Choose a folder manually to import."
            .to_owned(),
    };
    let mut migrate_card = card(p)
        .key("prefs-migrate-calibre-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Migrate from Calibre", 18., p))
        .child(muted(
            "Non-destructively copy Calibre settings into Bindery (keeping Calibre files untouched) and open existing Calibre libraries directly.",
            p,
        ))
        .child(muted(&source_note, p))
        .child(migrate_actions);

    if !st.migrated_libraries.is_empty() {
        let mut libs_col = col().key("pref-calibre-libs").w_full().gap(6.);
        for (i, lib_path) in st.migrated_libraries.iter().enumerate() {
            let label = lib_path.display().to_string();
            let path = lib_path.clone();
            libs_col = libs_col.child(
                row()
                    .key(format!("pref-calibre-lib-{i}"))
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(muted(&label, p).grow(1.))
                    .child(tonal_button(
                        &format!("pref-open-calibre-lib-{i}"),
                        "Open library",
                        p,
                        ready,
                        move |s, _| {
                            s.tools_visible = false;
                            s.open_library_path(path.clone(), false);
                        },
                    )),
            );
        }
        migrate_card = migrate_card
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Calibre libraries found", p))
            .child(libs_col);
    }

    col()
        .key("prefs-adding-panel")
        .w_full()
        .gap(14.)
        .child(adding_card)
        .child(migrate_card)
}

pub(crate) fn conversion_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let ready = !s.busy;
    let st = &s.tools.prefs;
    let kit = theme::kit_ref(p);

    let output_options: Vec<rune_kit::ComboboxOption> = bindery_formats::OUTPUT_FORMATS
        .iter()
        .copied()
        .filter(|&ext| ext != "oeb")
        .map(|ext| rune_kit::ComboboxOption::new(ext, ext.to_uppercase()))
        .collect();
    let current_fmt = st.output_format.to_ascii_lowercase();
    let output_picker = rune_kit::Combobox::new(
        "pref-output-format",
        &st.output_format_combo,
        &output_options,
        |s: &mut State| &mut s.tools.prefs.output_format_combo,
    )
    .label("Preferred output format")
    .current(Some(current_fmt.as_str()))
    .search_placeholder(format!("Search {} output formats…", output_options.len()))
    .width(240.)
    .disabled(!ready)
    .on_choose(|s: &mut State, picked: &str, _| {
        s.prefs_loader.cancel();
        let ext = picked.to_owned();
        s.run("Saving preferred output format…", move || {
            cat_prefs::set_output_format(&ext).map_err(|e| e.to_string())?;
            Ok(Update::OutputFormatSaved(cat_prefs::output_format()))
        });
    })
    .build(kit, overlays);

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
                    Field::new()
                        .label("Preferred output format")
                        .control(row().child(output_picker))
                        .build(kit)
                        .key("pref-output-format-box"),
                )
                .child(
                    Field::new()
                        .label("Preferred input format order (comma-separated)")
                        .control(
                            row()
                                .w_full()
                                .gap(8.)
                                .center_y()
                                .child(
                                    text_field(
                                        &st.input_order,
                                        "pref-input-format-order",
                                        "Preferred input format order",
                                        "EPUB, AZW3, MOBI, DOCX, …",
                                        p,
                                        ready,
                                        |s: &mut State| {
                                            s.mark_conversion_prefs_dirty();
                                            &mut s.tools.prefs.input_order
                                        },
                                    )
                                    .grow(1.),
                                )
                                .child(filled_button(
                                    "pref-save-input-order",
                                    "Save order",
                                    p,
                                    ready,
                                    |s, _| {
                                        s.prefs_loader.cancel();
                                        let items: Vec<String> = s
                                            .tools
                                            .prefs
                                            .input_order
                                            .text
                                            .split(',')
                                            .map(|v| v.trim().to_ascii_uppercase())
                                            .filter(|v| !v.is_empty())
                                            .collect();
                                        s.run("Saving input format order…", move || {
                                            cat_prefs::set_input_format_order(&items)
                                                .map_err(|e| e.to_string())?;
                                            Ok(Update::InputOrderSaved(
                                                cat_prefs::input_format_order().join(", "),
                                            ))
                                        });
                                    },
                                )),
                        )
                        .build(kit),
                )
                .child(Divider::horizontal().build(kit).opacity(0.5))
                .child(crate::conversion_settings::view(s, p)),
        )
}

pub(crate) fn metadata_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let ready = !s.busy;
    let m = &s.tools.prefs.metadata;
    let kit = theme::kit_ref(p);

    let mut source_switches = row().w_full().gap(14.).flex_wrap();
    for &name in SOURCES {
        let on = m.sources.get(name).copied().unwrap_or(false);
        source_switches = source_switches.child(theme::switch_control(
            format!("pref-source-{}", theme::key_slug(name)),
            name,
            on,
            p,
            ready,
            move |s| {
                s.mark_metadata_prefs_dirty();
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

    let domain_labels: Vec<String> = AMAZON_DOMAINS
        .iter()
        .map(|dom| format!("amazon.{dom}"))
        .collect();
    let current_domain = format!("amazon.{}", m.amazon_domain);
    let region_select = rune_kit::Select::new("pref-amazon-domain", &domain_labels)
        .label("Amazon store region")
        .current(Some(current_domain.as_str()))
        .appearance(rune_kit::SelectAppearance::Field)
        .width(200.)
        .open(s.tools.prefs.amazon_domain_open)
        .disabled(!ready)
        .on_toggle(|s: &mut State| {
            s.tools.prefs.amazon_domain_open = !s.tools.prefs.amazon_domain_open
        })
        .on_close(|s: &mut State| s.tools.prefs.amazon_domain_open = false)
        .on_choose(|s: &mut State, picked: &str, _| {
            s.tools.prefs.amazon_domain_open = false;
            if let Some(dom) = picked.strip_prefix("amazon.") {
                s.mark_metadata_prefs_dirty();
                s.tools.prefs.metadata.amazon_domain = dom.to_owned();
            }
        })
        .build(kit, overlays);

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
        .child(source_switches)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Amazon store region", p))
        .child(row().child(region_select))
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Result merging", p))
        .child(row().child(crate::theme::switch_control(
            "pref-md-append-comments",
            "Append downloaded description to existing comments",
            m.append_comments,
            p,
            ready,
            |s| {
                s.mark_metadata_prefs_dirty();
                s.tools.prefs.metadata.append_comments = !s.tools.prefs.metadata.append_comments;
            },
        )))
        .child(
            Field::new()
                .label("Maximum tags downloaded per book")
                .control(
                    NumberField::new(&s.tools.prefs.max_tags)
                        .label("Maximum tags")
                        .placeholder("20")
                        .integer()
                        .min(0.0)
                        .allow_empty(false)
                        .step(1.0)
                        .stepper(true)
                        .width(Some(120.))
                        .caret_color(p.primary)
                        .disabled(!ready)
                        .on_edit(|s: &mut State| {
                            s.mark_metadata_prefs_dirty();
                            &mut s.tools.prefs.max_tags
                        })
                        .on_focus_change(|s: &mut State, focused, _| {
                            s.set_input_focus("pref-md-max-tags", focused)
                        })
                        .build(kit)
                        .key("pref-md-max-tags"),
                )
                .build(kit),
        )
        .child(
            row().pt(4.).child(filled_button(
                "pref-save-metadata",
                "Save preferences",
                p,
                ready,
                |s, _| {
                    let max_tags: u32 = match s.tools.prefs.max_tags.text().trim().parse() {
                        Ok(n) => n,
                        Err(_) => {
                            s.set_error("Maximum tags must be a non-negative whole number.");
                            return;
                        }
                    };
                    s.prefs_loader.cancel();
                    s.tools.prefs.metadata.max_tags = max_tags;
                    let metadata = s.tools.prefs.metadata.clone();
                    s.run("Saving metadata download preferences…", move || {
                        let providers = bindery_providers::Providers::new()?;
                        metadata.save(&providers)?;
                        Ok(Update::MetadataPrefsSaved)
                    });
                },
            )),
        )
}
