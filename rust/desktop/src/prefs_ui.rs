//! Focused Preferences screens for adding books, conversion, metadata download, and export.
//! Every setting persists directly to Calibre 9.20-compatible config files while preserving
//! unrelated migrated Calibre keys.
use crate::{
    State, Update,
    theme::{self, Palette},
    ui::{card, filled_button, heading, muted, section, segmented_control, tonal_button},
};
use bindery_catalogue::{
    conversion_preferences::{Defaults as ConversionDefaults, PdfPageSize},
    export::Options as ExportOptions,
    preferences as cat_prefs,
};
use bindery_providers::preferences::{AMAZON_DOMAINS, MetadataSourcePrefs, SOURCES};
use rune::{El, TextEdit, col, row};
use rune_kit::{Divider, Field};
use std::{collections::BTreeSet, path::PathBuf};

const EXPORT_LAYOUT_PRESETS: [&str; 3] = [
    "{author_sort}/{title}/{title} - {authors}",
    "{author_sort}/{series}/{title} - {authors}",
    "{title} - {authors}",
];

const COMMON_EXPORT_FORMATS: &[&str] = &["epub", "kepub", "azw3", "mobi", "pdf", "docx", "txt"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExportLayout {
    #[default]
    AuthorTitle,
    AuthorSeriesTitle,
    TitleAuthor,
    Custom,
}

impl ExportLayout {
    fn from_options(opts: &ExportOptions) -> (Self, String) {
        let trimmed = opts.template.trim();
        if opts.single_dir {
            let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
            if leaf == EXPORT_LAYOUT_PRESETS[2] {
                return (Self::TitleAuthor, leaf.to_owned());
            }
            return (Self::Custom, leaf.to_owned());
        }
        let layout = if trimmed == EXPORT_LAYOUT_PRESETS[0] {
            Self::AuthorTitle
        } else if trimmed == EXPORT_LAYOUT_PRESETS[1] {
            Self::AuthorSeriesTitle
        } else if trimmed == EXPORT_LAYOUT_PRESETS[2] {
            Self::TitleAuthor
        } else {
            Self::Custom
        };
        (layout, opts.template.clone())
    }

    fn index(self) -> usize {
        match self {
            Self::AuthorTitle => 0,
            Self::AuthorSeriesTitle => 1,
            Self::TitleAuthor => 2,
            Self::Custom => 3,
        }
    }

    fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::AuthorTitle,
            1 => Self::AuthorSeriesTitle,
            2 => Self::TitleAuthor,
            _ => Self::Custom,
        }
    }

    fn preset_template(self) -> Option<&'static str> {
        match self {
            Self::AuthorTitle => Some(EXPORT_LAYOUT_PRESETS[0]),
            Self::AuthorSeriesTitle => Some(EXPORT_LAYOUT_PRESETS[1]),
            Self::TitleAuthor => Some(EXPORT_LAYOUT_PRESETS[2]),
            Self::Custom => None,
        }
    }
}

fn parse_export_formats(raw: &str) -> (bool, BTreeSet<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        return (true, BTreeSet::new());
    }
    let set: BTreeSet<String> = trimmed
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if set.is_empty() {
        (true, BTreeSet::new())
    } else {
        (false, set)
    }
}

fn build_available_export_formats(selected: &BTreeSet<String>) -> Vec<String> {
    let mut choices: Vec<String> = COMMON_EXPORT_FORMATS
        .iter()
        .map(|&f| f.to_owned())
        .collect();
    for ext in selected {
        if !choices.contains(ext) {
            choices.push(ext.clone());
        }
    }
    choices
}

pub(crate) struct PrefsState {
    pub(crate) adding: cat_prefs::AddingBooks,
    pub(crate) auto_convert: bool,
    pub(crate) output_format: String,
    pub(crate) output_format_combo: rune_kit::ComboboxState,
    pub(crate) smarten_punctuation: bool,
    pub(crate) pdf_page_size: PdfPageSize,
    pub(crate) metadata: MetadataSourcePrefs,
    pub(crate) amazon_domain_select: rune_kit::SelectState,
    pub(crate) export_layout: ExportLayout,
    pub(crate) export_layout_dirty: bool,
    pub(crate) export_original_template: String,
    pub(crate) export_single_dir: bool,
    pub(crate) export_template: TextEdit,
    pub(crate) export_all_formats: bool,
    pub(crate) export_available_formats: Vec<String>,
    pub(crate) export_formats: BTreeSet<String>,
    pub(crate) export_update_metadata: bool,
    pub(crate) export_save_cover: bool,
    pub(crate) calibre_dir: Option<PathBuf>,
    pub(crate) bindery_dir: Option<PathBuf>,
    pub(crate) migrated_libraries: Vec<PathBuf>,
    pub(crate) loaded: bool,
    pub(crate) adding_dirty: bool,
    pub(crate) conversion_dirty: bool,
    pub(crate) metadata_dirty: bool,
    pub(crate) export_dirty: bool,
}

impl Default for PrefsState {
    fn default() -> Self {
        let export = ExportOptions::default();
        let (export_layout, export_tpl) = ExportLayout::from_options(&export);
        Self {
            adding: cat_prefs::AddingBooks {
                add_formats_to_existing: false,
                automerge: "ignore".into(),
            },
            auto_convert: false,
            output_format: cat_prefs::DEFAULT_OUTPUT_FORMAT.into(),
            output_format_combo: rune_kit::ComboboxState::default(),
            smarten_punctuation: false,
            pdf_page_size: PdfPageSize::Letter,
            metadata: MetadataSourcePrefs {
                sources: SOURCES
                    .iter()
                    .map(|&s| (s.to_owned(), !matches!(s, "Google Images" | "Edelweiss")))
                    .collect(),
                amazon_domain: "com".into(),
            },
            amazon_domain_select: rune_kit::SelectState::new(),
            export_layout,
            export_layout_dirty: false,
            export_original_template: export.template,
            export_single_dir: export.single_dir,
            export_template: TextEdit::new(&export_tpl),
            export_all_formats: true,
            export_available_formats: build_available_export_formats(&BTreeSet::new()),
            export_formats: BTreeSet::new(),
            export_update_metadata: export.update,
            export_save_cover: export.cover,
            calibre_dir: None,
            bindery_dir: None,
            migrated_libraries: Vec::new(),
            loaded: false,
            adding_dirty: false,
            conversion_dirty: false,
            metadata_dirty: false,
            export_dirty: false,
        }
    }
}

pub(crate) struct LoadedPrefs {
    adding: cat_prefs::AddingBooks,
    auto_convert: bool,
    output_format: String,
    smarten_punctuation: bool,
    pdf_page_size: PdfPageSize,
    export: ExportOptions,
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
        let (smarten_punctuation, pdf_page_size) = ConversionDefaults::load_preferences();
        let export = ExportOptions::desktop();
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
            smarten_punctuation,
            pdf_page_size,
            export,
            calibre_dir,
            bindery_dir,
            migrated_libraries,
            recent_libraries,
            metadata,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_recent_libraries(mut self, recent: Vec<PathBuf>) -> Self {
        self.recent_libraries = recent;
        self
    }
}

impl State {
    fn import_calibre_settings(&mut self, src: PathBuf, dst: PathBuf) {
        self.run("Importing Calibre settings…", move || {
            cat_prefs::migrate_calibre_preferences(&src, &dst)
                .map(Update::CalibreMigrated)
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn apply_loaded_prefs(&mut self, loaded: LoadedPrefs) {
        if !loaded.recent_libraries.is_empty() {
            let current = self.root();
            let mut merged = Vec::with_capacity(loaded.recent_libraries.len() + 1);
            if let Some(root) = current {
                merged.push(root);
            }
            for path in loaded.recent_libraries {
                if !merged.contains(&path) {
                    merged.push(path);
                }
            }
            self.recent_libraries = merged;
        }
        let prefs = &mut self.tools.prefs;
        if !prefs.adding_dirty {
            prefs.adding = loaded.adding;
        }
        if !prefs.conversion_dirty {
            prefs.auto_convert = loaded.auto_convert;
            self.devices.auto_convert = loaded.auto_convert;
            prefs.output_format = loaded.output_format;
            prefs.output_format_combo = rune_kit::ComboboxState::default();
            prefs.smarten_punctuation = loaded.smarten_punctuation;
            prefs.pdf_page_size = loaded.pdf_page_size;
        }
        if !prefs.export_dirty {
            let (layout, tpl) = ExportLayout::from_options(&loaded.export);
            prefs.export_layout = layout;
            prefs.export_layout_dirty = false;
            prefs.export_original_template = loaded.export.template;
            prefs.export_single_dir = loaded.export.single_dir;
            prefs.export_template = TextEdit::new(&tpl);
            let (all, selected) = parse_export_formats(&loaded.export.formats);
            prefs.export_all_formats = all;
            prefs.export_available_formats = build_available_export_formats(&selected);
            prefs.export_formats = selected;
            prefs.export_update_metadata = loaded.export.update;
            prefs.export_save_cover = loaded.export.cover;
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
            prefs.metadata = metadata;
        }
        prefs.loaded = true;
    }
}

pub(crate) fn adding_view(s: &State, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let st = &s.tools.prefs;
    let ready = !s.busy && st.loaded;
    let migrate_ready = !s.busy;
    let automerge_values = ["ignore", "overwrite", "new record"];
    let automerge_selected = automerge_values
        .iter()
        .position(|&v| v == st.adding.automerge)
        .unwrap_or(0);

    let card_el = card(p)
        .key("prefs-adding-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Adding books", 18., p))
        .child(muted(
            "Choose how Bindery handles duplicate books when importing into your library.",
            p,
        ))
        .child(section("When adding duplicate books", p))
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
        let mode_row = row().child(segmented_control(
            "pref-automerge-mode",
            "When auto-merging an existing format",
            &["Keep existing", "Overwrite", "Add as new book"],
            automerge_selected,
            p,
            ready,
            move |s, idx, _| {
                if let Some(&val) = automerge_values.get(idx)
                    && s.tools.prefs.adding.automerge != val
                {
                    s.mark_adding_prefs_dirty();
                    s.tools.prefs.adding.automerge = val.to_owned();
                }
            },
        ));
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
    let adding_card = card_el.child(
        row()
            .key("pref-save-adding-row")
            .pt(4.)
            .child(filled_button(
                "pref-save-adding",
                "Save preferences",
                p,
                ready,
                |s, _| {
                    s.prefs_loader.cancel();
                    let adding = s.tools.prefs.adding.clone();
                    s.run("Saving preferences…", move || {
                        adding.save().map_err(|e| e.to_string())?;
                        Ok(Update::AddingPrefsSaved)
                    });
                },
            )),
    );

    let mut migrate_actions = row().w_full().gap(8.).flex_wrap();
    if let (Some(src), Some(dst)) = (st.calibre_dir.clone(), st.bindery_dir.clone()) {
        migrate_actions = migrate_actions.child(tonal_button(
            "pref-migrate-detected",
            "Import detected Calibre settings",
            p,
            migrate_ready,
            move |s, _| s.import_calibre_settings(src.clone(), dst.clone()),
        ));
    }
    migrate_actions = migrate_actions.child(tonal_button(
        "pref-migrate-choose",
        "Choose Calibre settings folder…",
        p,
        migrate_ready,
        |s, tx| {
            let Some(dst) = s
                .tools
                .prefs
                .bindery_dir
                .clone()
                .or_else(cat_prefs::bindery_config_dir)
            else {
                s.set_error("Could not find Bindery’s settings folder on this computer.");
                return;
            };
            tx.open_folder(
                crate::dialog("Choose Calibre settings folder to import"),
                move |s: &mut State, answer, _| {
                    if s.busy {
                        return;
                    }
                    if let Some(src) = s.picked(answer) {
                        s.import_calibre_settings(src, dst);
                    }
                },
            );
        },
    ));

    let migrate_desc = match &st.calibre_dir {
        Some(dir) => format!(
            "Copy settings into Bindery without changing the original files. Detected Calibre settings folder: {}",
            dir.display()
        ),
        None => "Copy settings into Bindery without changing the original files, or open existing Calibre libraries directly.".to_owned(),
    };
    let mut migrate_card = card(p)
        .key("prefs-migrate-calibre-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Migrate from Calibre", 18., p))
        .child(muted(&migrate_desc, p).w_full().min_w(0.).wrap_anywhere())
        .child(migrate_actions);

    if !st.migrated_libraries.is_empty() {
        let mut libs_col = col().key("pref-calibre-libs").w_full().gap(6.);
        for (i, lib_path) in st.migrated_libraries.iter().enumerate() {
            let label = lib_path.display().to_string();
            let name = lib_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| label.clone());
            let path = lib_path.clone();
            let name_display = name.clone();
            let label_display = label.clone();
            libs_col = libs_col.child(
                rune_kit::ListRow::new(name)
                    .key(format!("pref-calibre-lib-{i}"))
                    .title_with(move |font, ink| {
                        col()
                            .w_full()
                            .min_w(0.)
                            .gap(2.)
                            .child(
                                rune::text(name_display)
                                    .font(font)
                                    .color(ink)
                                    .truncate()
                                    .w_full(),
                            )
                            .child(muted(label_display, p).truncate().w_full())
                    })
                    .trailing(tonal_button(
                        &format!("pref-open-calibre-lib-{i}"),
                        "Open library",
                        p,
                        migrate_ready,
                        move |s, _| {
                            s.close_tools();
                            s.open_library_path(path.clone(), false);
                        },
                    ))
                    .build(kit)
                    .description(label.clone())
                    .help(label),
            );
        }
        migrate_card = migrate_card
            .child(
                Divider::horizontal()
                    .build(kit)
                    .opacity(0.5)
                    .key("pref-calibre-libs-divider"),
            )
            .child(section("Calibre libraries found", p).key("pref-calibre-libs-section"))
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
    let st = &s.tools.prefs;
    let ready = !s.busy && st.loaded;
    let kit = theme::kit_ref(p);

    let output_options: Vec<rune_kit::ComboboxOption> = crate::ui::file_output_formats()
        .map(|ext| rune_kit::ComboboxOption::new(ext, ext.to_uppercase()))
        .collect();
    let current_fmt = st.output_format.to_ascii_lowercase();
    let current_fmt_label = current_fmt.to_uppercase();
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
    .trigger(theme::combobox_trigger(theme::ComboboxTriggerSpec {
        key: "pref-output-format",
        current: Some(current_fmt_label.as_str()),
        placeholder: "Choose output format…",
        label: "Preferred output format",
        width: Some(240.),
        fill: false,
        disabled: !ready,
        p,
    }))
    .disabled(!ready)
    .on_choose(|s: &mut State, picked: &str, _| {
        let next = picked.to_ascii_uppercase();
        if s.tools.prefs.output_format != next {
            s.mark_conversion_prefs_dirty();
            s.tools.prefs.output_format = next;
        }
    })
    .build(kit, overlays);

    let pdf_selected = match st.pdf_page_size {
        PdfPageSize::Letter => Some(0),
        PdfPageSize::A4 => Some(1),
        PdfPageSize::Trade6x9 => Some(2),
        PdfPageSize::Custom => None,
    };
    let pdf_presets = theme::segmented_control_opt(
        "pref-pdf-page-size",
        "PDF page size",
        &["Letter", "A4", "6×9"],
        pdf_selected,
        p,
        ready,
        |s: &mut State, idx, _| {
            let next = match idx {
                1 => PdfPageSize::A4,
                2 => PdfPageSize::Trade6x9,
                _ => PdfPageSize::Letter,
            };
            if s.tools.prefs.pdf_page_size != next {
                s.mark_conversion_prefs_dirty();
                s.tools.prefs.pdf_page_size = next;
            }
        },
    );

    card(p)
        .key("prefs-conversion-panel")
        .padding(20.)
        .gap(12.)
        .child(heading("Conversion", 18., p))
        .child(muted(
            "Default format, typography, and PDF layout applied to future conversions.",
            p,
        ))
        .child(
            Field::new()
                .label("Preferred output format")
                .control(row().child(output_picker))
                .build(kit)
                .key("pref-output-format-box"),
        )
        .child(row().child(theme::switch_control(
            "pref-auto-convert-send",
            "Automatically convert incompatible books before sending to e-readers",
            st.auto_convert,
            p,
            ready,
            |s| {
                s.mark_conversion_prefs_dirty();
                s.tools.prefs.auto_convert = !s.tools.prefs.auto_convert;
            },
        )))
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Typography & layout", p))
        .child(
            col()
                .w_full()
                .gap(4.)
                .child(row().child(theme::switch_control(
                    "pref-smarten-punctuation",
                    "Smarten punctuation",
                    st.smarten_punctuation,
                    p,
                    ready,
                    |s| {
                        s.mark_conversion_prefs_dirty();
                        s.tools.prefs.smarten_punctuation = !s.tools.prefs.smarten_punctuation;
                    },
                )))
                .child(muted(
                    "Convert straight quotes and dashes into typographic punctuation.",
                    p,
                )),
        )
        .child(
            Field::new()
                .label("PDF page size")
                .control(row().child(pdf_presets))
                .build(kit)
                .key("pref-pdf-page-size-box"),
        )
        .child(row().pt(4.).child(filled_button(
            "pref-save-conversion",
            "Save preferences",
            p,
            ready,
            |s, _| {
                s.prefs_loader.cancel();
                let ext = s.tools.prefs.output_format.clone();
                let auto_convert = s.tools.prefs.auto_convert;
                let smarten = s.tools.prefs.smarten_punctuation;
                let pdf_size = s.tools.prefs.pdf_page_size;
                s.run("Saving conversion preferences…", move || {
                    cat_prefs::set_output_format(&ext).map_err(|e| e.to_string())?;
                    bindery_devices::conversion::set_auto_confirm(auto_convert)
                        .map_err(|e| e.to_string())?;
                    ConversionDefaults::save_preferences(smarten, pdf_size)
                        .map_err(|e| e.to_string())?;
                    Ok(Update::ConversionPrefsSaved(
                        cat_prefs::output_format(),
                        auto_convert,
                    ))
                });
            },
        )))
}

pub(crate) fn metadata_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let ready = !s.busy && s.tools.prefs.loaded;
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

    let domain_options: Vec<rune_kit::SelectOption> = AMAZON_DOMAINS
        .iter()
        .map(|&dom| rune_kit::SelectOption::new(dom, format!("amazon.{dom}")))
        .collect();
    let region_select = rune_kit::Select::options("pref-amazon-domain", domain_options)
        .label("Amazon store region")
        .current(Some(m.amazon_domain.as_str()))
        .appearance(rune_kit::SelectAppearance::Field)
        .control_size(rune_kit::ControlSize::Large)
        .width(200.)
        .open_state(&s.tools.prefs.amazon_domain_select, |s: &mut State| {
            &mut s.tools.prefs.amazon_domain_select
        })
        .disabled(!ready)
        .on_choose(|s: &mut State, dom: &str, _| {
            if s.tools.prefs.metadata.amazon_domain != dom {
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
            "Choose which online catalogs to search when downloading book details and covers.",
            p,
        ))
        .child(section("Active metadata & cover sources", p))
        .child(source_switches)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Amazon store region", p))
        .child(row().child(region_select))
        .child(row().pt(4.).child(filled_button(
            "pref-save-metadata",
            "Save preferences",
            p,
            ready,
            |s, _| {
                s.prefs_loader.cancel();
                let metadata = s.tools.prefs.metadata.clone();
                s.run("Saving metadata download preferences…", move || {
                    let providers = bindery_providers::Providers::new()?;
                    metadata.save(&providers)?;
                    Ok(Update::MetadataPrefsSaved)
                });
            },
        )))
}

pub(crate) fn export_view(s: &State, p: Palette) -> El {
    let st = &s.tools.prefs;
    let ready = !s.busy && st.loaded;
    let kit = theme::kit_ref(p);

    let layout_control = segmented_control(
        "pref-export-layout",
        "Folder layout",
        &[
            "Author / Title",
            "Author / Series / Title",
            "Title - Author",
            "Custom",
        ],
        st.export_layout.index(),
        p,
        ready,
        |s, idx, _| {
            let layout = ExportLayout::from_index(idx);
            if s.tools.prefs.export_layout == layout {
                return;
            }
            s.mark_export_prefs_dirty();
            s.tools.prefs.export_layout = layout;
            s.tools.prefs.export_layout_dirty = true;
            if let Some(tpl) = layout.preset_template() {
                s.tools.prefs.export_template = TextEdit::new(tpl);
            }
        },
    );

    let formats_mode = segmented_control(
        "pref-export-formats-mode",
        "Formats to export",
        &["All formats", "Selected formats"],
        usize::from(!st.export_all_formats),
        p,
        ready,
        |s, idx, _| {
            let all = idx == 0;
            if s.tools.prefs.export_all_formats == all {
                return;
            }
            s.mark_export_prefs_dirty();
            s.tools.prefs.export_all_formats = all;
            if !all && s.tools.prefs.export_formats.is_empty() {
                let default_ext = s.tools.prefs.output_format.to_ascii_lowercase();
                if !s
                    .tools
                    .prefs
                    .export_available_formats
                    .contains(&default_ext)
                {
                    s.tools
                        .prefs
                        .export_available_formats
                        .push(default_ext.clone());
                }
                s.tools.prefs.export_formats.insert(default_ext);
            }
        },
    );

    let mut card_el = card(p)
        .key("prefs-export-card")
        .padding(20.)
        .gap(12.)
        .child(heading("Export to folder", 18., p))
        .child(muted(
            "Control folder structure, exported formats, and embedded metadata when exporting books.",
            p,
        ))
        .child(
            Field::new()
                .label("Folder layout")
                .control(row().child(layout_control))
                .build(kit)
                .key("pref-export-layout-box"),
        );

    if st.export_layout == ExportLayout::Custom {
        card_el = card_el.child(
            Field::new()
                .label("Filename template")
                .control(
                    theme::text_input_control(
                        &st.export_template,
                        "Filename template",
                        "{author_sort}/{title}/{title} - {authors}",
                        p,
                        ready,
                        |s: &mut State| &mut s.tools.prefs.export_template,
                    )
                    .on_change(|s: &mut State, _| {
                        s.mark_export_prefs_dirty();
                        s.tools.prefs.export_layout_dirty = true;
                    })
                    .build(kit)
                    .key("pref-export-template"),
                )
                .build(kit)
                .key("pref-export-template-box"),
        );
    }

    card_el = card_el.child(
        Field::new()
            .label("Formats to export")
            .control(row().child(formats_mode))
            .build(kit)
            .key("pref-export-formats-box"),
    );

    if !st.export_all_formats {
        let mut fmt_switches = row()
            .key("pref-export-formats-list")
            .w_full()
            .gap(14.)
            .flex_wrap();
        for ext in &st.export_available_formats {
            let on = st.export_formats.contains(ext);
            let label = ext.to_uppercase();
            let key = format!("pref-export-fmt-{ext}");
            let ext_owned = ext.clone();
            fmt_switches =
                fmt_switches.child(theme::switch_control(key, label, on, p, ready, move |s| {
                    s.mark_export_prefs_dirty();
                    if !s.tools.prefs.export_formats.remove(&ext_owned) {
                        s.tools.prefs.export_formats.insert(ext_owned.clone());
                    }
                }));
        }
        card_el = card_el.child(fmt_switches);
    }

    card_el
        .child(
            Divider::horizontal()
                .build(kit)
                .opacity(0.5)
                .key("pref-export-options-divider"),
        )
        .child(section("Export options", p).key("pref-export-options-section"))
        .child(
            row()
                .key("pref-export-options-row")
                .w_full()
                .gap(14.)
                .flex_wrap()
                .child(theme::switch_control(
                    "pref-export-update",
                    "Update embedded metadata",
                    st.export_update_metadata,
                    p,
                    ready,
                    |s| {
                        s.mark_export_prefs_dirty();
                        s.tools.prefs.export_update_metadata =
                            !s.tools.prefs.export_update_metadata;
                    },
                ))
                .child(theme::switch_control(
                    "pref-export-cover",
                    "Save cover image",
                    st.export_save_cover,
                    p,
                    ready,
                    |s| {
                        s.mark_export_prefs_dirty();
                        s.tools.prefs.export_save_cover = !s.tools.prefs.export_save_cover;
                    },
                )),
        )
        .child(
            row()
                .key("pref-save-export-row")
                .pt(4.)
                .child(filled_button(
                    "pref-save-export",
                    "Save preferences",
                    p,
                    ready,
                    |s, _| {
                        let (template, single_dir) = if s.tools.prefs.export_layout_dirty {
                            let tpl = s
                                .tools
                                .prefs
                                .export_layout
                                .preset_template()
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    s.tools.prefs.export_template.text.trim().to_owned()
                                });
                            let single = !tpl.contains('/') && s.tools.prefs.export_single_dir;
                            (tpl, single)
                        } else {
                            (
                                s.tools.prefs.export_original_template.clone(),
                                s.tools.prefs.export_single_dir,
                            )
                        };
                        if template.is_empty() {
                            s.set_error("Filename template cannot be empty.");
                            return;
                        }
                        let formats = if s.tools.prefs.export_all_formats {
                            "all".to_owned()
                        } else {
                            if s.tools.prefs.export_formats.is_empty() {
                                s.set_error("Choose at least one format to export.");
                                return;
                            }
                            s.tools
                                .prefs
                                .export_formats
                                .iter()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        s.prefs_loader.cancel();
                        let opts = ExportOptions {
                            template: template.clone(),
                            formats,
                            single_dir,
                            update: s.tools.prefs.export_update_metadata,
                            cover: s.tools.prefs.export_save_cover,
                            ..Default::default()
                        };
                        s.run("Saving export preferences…", move || {
                            opts.save_desktop().map_err(|e| e.to_string())?;
                            Ok(Update::ExportPrefsSaved(template, single_dir))
                        });
                    },
                )),
        )
}
