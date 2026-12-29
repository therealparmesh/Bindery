//! Focused Preferences screens for adding books, conversion, metadata download, and export.
//! Every setting persists directly to Calibre 9.20-compatible config files while preserving
//! unrelated migrated Calibre keys.
use crate::{
    State, Update,
    theme::{self, Palette},
    theme::{filled_button, heading, muted, section, segmented_control, tonal_button},
};
use bindery_catalogue::{
    conversion_preferences::{Defaults as ConversionDefaults, PdfPageSize},
    export::Options as ExportOptions,
    preferences as cat_prefs,
};
use bindery_providers::preferences::{AMAZON_DOMAINS, MetadataSourcePrefs, SOURCES, amazon_suffix};
use rune::{El, TextEdit, col, row};
use rune_kit::{Collapsible, Divider, Field};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrefsSection {
    Adding,
    Conversion,
    Metadata,
    Export,
}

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

// Calibre retains the entire template even when only the filename is active.
pub(crate) fn visible_template(template: &str, flat: bool) -> &str {
    if flat {
        template.rsplit('/').next().unwrap_or(template).trim()
    } else {
        template
    }
}

impl ExportLayout {
    fn from_template(template: &str) -> Self {
        EXPORT_LAYOUT_PRESETS
            .iter()
            .position(|&tpl| tpl == template.trim())
            .map_or(Self::Custom, Self::from_index)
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
    (set.is_empty(), set)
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
    sources_open: bool,
    pub(crate) export_layout: ExportLayout,
    pub(crate) export_original_template: String,
    pub(crate) export_single_dir: bool,
    export_template: TextEdit,
    pub(crate) export_all_formats: bool,
    pub(crate) export_saved_formats: BTreeSet<String>,
    pub(crate) export_formats: BTreeSet<String>,
    export_update_metadata: bool,
    export_save_cover: bool,
    pub(crate) calibre_dir: Option<PathBuf>,
    bindery_dir: Option<PathBuf>,
    pub(crate) migrated_libraries: Vec<PathBuf>,
    pub(crate) loaded: bool,
    pub(crate) adding_dirty: bool,
    pub(crate) conversion_dirty: bool,
    pub(crate) metadata_dirty: bool,
    pub(crate) export_dirty: bool,
}

fn default_adding() -> cat_prefs::AddingBooks {
    cat_prefs::AddingBooks {
        add_formats_to_existing: false,
        automerge: "ignore".into(),
    }
}

impl PrefsState {
    fn is_adding_default(&self) -> bool {
        self.adding == default_adding()
    }

    fn is_conversion_default(&self) -> bool {
        !self.auto_convert
            && self
                .output_format
                .eq_ignore_ascii_case(cat_prefs::DEFAULT_OUTPUT_FORMAT)
            && !self.smarten_punctuation
            && self.pdf_page_size == PdfPageSize::Letter
    }

    fn is_metadata_default(&self) -> bool {
        self.metadata == MetadataSourcePrefs::default()
    }

    fn export_path(&self) -> (&str, bool) {
        let tpl = self
            .export_layout
            .preset_template()
            .unwrap_or(&self.export_template.text)
            .trim();
        let original = &self.export_original_template;
        let flat = self.export_single_dir;
        if tpl == visible_template(original, flat).trim() {
            (original, flat)
        } else {
            (tpl, flat && !tpl.contains('/'))
        }
    }

    fn is_export_default(&self) -> bool {
        let export = ExportOptions::default();
        self.export_path() == (export.template.as_str(), export.single_dir)
            && self.export_all_formats
            && self.export_update_metadata == export.update
            && self.export_save_cover == export.cover
    }

    fn reset_adding_defaults(&mut self) {
        self.adding = default_adding();
    }

    fn reset_conversion_defaults(&mut self) {
        self.auto_convert = false;
        self.output_format = cat_prefs::DEFAULT_OUTPUT_FORMAT.into();
        self.output_format_combo = rune_kit::ComboboxState::default();
        self.smarten_punctuation = false;
        self.pdf_page_size = PdfPageSize::Letter;
    }

    fn reset_metadata_defaults(&mut self) {
        self.metadata = MetadataSourcePrefs::default();
        self.amazon_domain_select = rune_kit::SelectState::new();
    }

    fn set_export(&mut self, export: ExportOptions) {
        let tpl = visible_template(&export.template, export.single_dir);
        self.export_layout = ExportLayout::from_template(tpl);
        self.export_template = TextEdit::new(tpl);
        self.export_original_template = export.template;
        self.export_single_dir = export.single_dir;
        let (all, selected) = parse_export_formats(&export.formats);
        self.export_all_formats = all;
        self.export_saved_formats.clone_from(&selected);
        self.export_formats = selected;
        self.export_update_metadata = export.update;
        self.export_save_cover = export.cover;
    }
}

impl Default for PrefsState {
    fn default() -> Self {
        let mut state = Self {
            adding: default_adding(),
            auto_convert: false,
            output_format: cat_prefs::DEFAULT_OUTPUT_FORMAT.into(),
            output_format_combo: rune_kit::ComboboxState::default(),
            smarten_punctuation: false,
            pdf_page_size: PdfPageSize::default(),
            metadata: MetadataSourcePrefs::default(),
            amazon_domain_select: rune_kit::SelectState::new(),
            sources_open: false,
            export_layout: ExportLayout::default(),
            export_original_template: String::new(),
            export_single_dir: false,
            export_template: TextEdit::new(""),
            export_all_formats: false,
            export_saved_formats: BTreeSet::new(),
            export_formats: BTreeSet::new(),
            export_update_metadata: false,
            export_save_cover: false,
            calibre_dir: None,
            bindery_dir: None,
            migrated_libraries: Vec::new(),
            loaded: false,
            adding_dirty: false,
            conversion_dirty: false,
            metadata_dirty: false,
            export_dirty: false,
        };
        state.set_export(ExportOptions::default());
        state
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
    pub(crate) fn mark_prefs_dirty(&mut self, section: PrefsSection) {
        match section {
            PrefsSection::Adding => self.tools.prefs.adding_dirty = true,
            PrefsSection::Conversion => self.tools.prefs.conversion_dirty = true,
            PrefsSection::Metadata => self.tools.prefs.metadata_dirty = true,
            PrefsSection::Export => self.tools.prefs.export_dirty = true,
        }
        self.prefs_loader.cancel();
    }

    fn import_calibre_settings(&mut self, src: PathBuf, dst: PathBuf) {
        self.run("Importing Calibre settings…", move || {
            cat_prefs::migrate_calibre_preferences(&src, &dst)
                .map(Update::CalibreMigrated)
                .map_err(|e| e.to_string())
        });
    }

    fn save_adding_prefs(&mut self, restored: bool) {
        self.prefs_loader.cancel();
        let adding = self.tools.prefs.adding.clone();
        let status = if restored {
            "Restoring default adding books preferences…"
        } else {
            "Saving adding books preferences…"
        };
        self.run(status, move || {
            adding.save().map_err(|e| e.to_string())?;
            Ok(Update::AddingPrefsSaved(restored))
        });
    }

    fn save_conversion_prefs(&mut self, restored: bool) {
        self.prefs_loader.cancel();
        let ext = self.tools.prefs.output_format.clone();
        let auto_convert = self.tools.prefs.auto_convert;
        let smarten = self.tools.prefs.smarten_punctuation;
        let pdf_size = self.tools.prefs.pdf_page_size;
        let status = if restored {
            "Restoring default conversion preferences…"
        } else {
            "Saving conversion preferences…"
        };
        self.run(status, move || {
            cat_prefs::set_output_format(&ext).map_err(|e| e.to_string())?;
            bindery_devices::conversion::set_auto_confirm(auto_convert)
                .map_err(|e| e.to_string())?;
            ConversionDefaults::save_preferences(smarten, pdf_size).map_err(|e| e.to_string())?;
            Ok(Update::ConversionPrefsSaved(
                cat_prefs::output_format(),
                auto_convert,
                restored,
            ))
        });
    }

    fn save_metadata_prefs(&mut self, restored: bool) {
        self.prefs_loader.cancel();
        let metadata = self.tools.prefs.metadata.clone();
        let status = if restored {
            "Restoring default metadata download preferences…"
        } else {
            "Saving metadata download preferences…"
        };
        self.run(status, move || {
            let providers = bindery_providers::Providers::new()?;
            metadata.save(&providers)?;
            Ok(Update::MetadataPrefsSaved(restored))
        });
    }

    fn save_export_prefs(&mut self, restored: bool) {
        let (template, single_dir) = self.tools.prefs.export_path();
        let template = template.to_owned();
        if template.is_empty() {
            self.set_error("Filename template cannot be empty.");
            return;
        }
        let formats = if self.tools.prefs.export_all_formats {
            "all".to_owned()
        } else {
            if self.tools.prefs.export_formats.is_empty() {
                self.set_error("Choose at least one format to export.");
                return;
            }
            self.tools
                .prefs
                .export_formats
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.prefs_loader.cancel();
        let opts = ExportOptions {
            template: template.clone(),
            formats,
            single_dir,
            update: self.tools.prefs.export_update_metadata,
            cover: self.tools.prefs.export_save_cover,
            ..Default::default()
        };
        let status = if restored {
            "Restoring default export preferences…"
        } else {
            "Saving export preferences…"
        };
        self.run(status, move || {
            opts.save_desktop().map_err(|e| e.to_string())?;
            Ok(Update::ExportPrefsSaved(template, single_dir, restored))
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
            prefs.set_export(loaded.export);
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

fn prefs_action_row(
    section: &'static str,
    ready: bool,
    dirty: bool,
    is_default: bool,
    p: Palette,
    on_save: impl Fn(&mut State) + 'static,
    on_reset: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(format!("pref-save-{section}-row"))
        .pt(4.)
        .gap(8.)
        .flex_wrap()
        .child(filled_button(
            &format!("pref-save-{section}"),
            "Save preferences",
            p,
            ready && dirty,
            move |s, _| on_save(s),
        ))
        .child(tonal_button(
            &format!("pref-reset-{section}"),
            "Restore defaults",
            p,
            ready && !is_default,
            move |s, _| on_reset(s),
        ))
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

    let card_el = theme::page_card(p)
        .key("prefs-adding-card")
        .child(heading("Adding books", 18., p))
        .child(muted(
            "Leave this off to review books with matching titles before import.",
            p,
        ))
        .child(row().child(crate::theme::switch_control(
            "pref-automerge-toggle",
            "Automatically merge books with matching titles and authors",
            st.adding.add_formats_to_existing,
            p,
            ready,
            |s| {
                s.mark_prefs_dirty(PrefsSection::Adding);
                s.tools.prefs.adding.add_formats_to_existing =
                    !s.tools.prefs.adding.add_formats_to_existing
            },
        )));
    let card_el = if st.adding.add_formats_to_existing {
        let mode_row = row().child(segmented_control(
            "pref-automerge-mode",
            "If the format already exists",
            &["Keep existing", "Overwrite", "Add as new book"],
            automerge_selected,
            p,
            ready,
            move |s, idx, _| {
                if let Some(&val) = automerge_values.get(idx)
                    && s.tools.prefs.adding.automerge != val
                {
                    s.mark_prefs_dirty(PrefsSection::Adding);
                    s.tools.prefs.adding.automerge = val.to_owned();
                }
            },
        ));
        card_el.child(
            Field::new()
                .label("If the format already exists")
                .control(mode_row)
                .build(kit)
                .key("pref-automerge-modes"),
        )
    } else {
        card_el
    };
    let adding_card = card_el.child(prefs_action_row(
        "adding",
        ready,
        st.adding_dirty,
        st.is_adding_default(),
        p,
        |s| s.save_adding_prefs(false),
        |s| {
            s.mark_prefs_dirty(PrefsSection::Adding);
            s.tools.prefs.reset_adding_defaults();
            s.save_adding_prefs(true);
        },
    ));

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
    let mut migrate_card = theme::page_card(p)
        .key("prefs-migrate-calibre-card")
        .child(heading("Migrate from Calibre", 18., p))
        .child(muted(&migrate_desc, p).w_full().min_w(0.).wrap_anywhere())
        .child(migrate_actions);

    if !st.migrated_libraries.is_empty() {
        let mut libs_col = col().key("pref-calibre-libs").w_full().gap(8.);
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
        .gap(16.)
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
    let output_picker = theme::field_combobox(
        theme::FieldComboboxSpec {
            key: "pref-output-format",
            label: "Preferred output format",
            current_id: Some(current_fmt.as_str()),
            current_label: Some(current_fmt_label.as_str()),
            placeholder: "Choose output format…",
            search_placeholder: format!("Search {} output formats…", output_options.len()),
            width: Some(240.),
            disabled: !ready,
            p,
        },
        &output_options,
        &st.output_format_combo,
        |s: &mut State| &mut s.tools.prefs.output_format_combo,
        |s: &mut State, picked: &str, _| {
            let next = picked.to_ascii_uppercase();
            if s.tools.prefs.output_format != next {
                s.mark_prefs_dirty(PrefsSection::Conversion);
                s.tools.prefs.output_format = next;
            }
        },
        overlays,
    );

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
                s.mark_prefs_dirty(PrefsSection::Conversion);
                s.tools.prefs.pdf_page_size = next;
            }
        },
    );

    theme::page_card(p)
        .key("prefs-conversion-panel")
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
                s.mark_prefs_dirty(PrefsSection::Conversion);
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
                        s.mark_prefs_dirty(PrefsSection::Conversion);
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
                .label(if st.pdf_page_size == PdfPageSize::Custom {
                    "PDF page size (custom size in use)"
                } else {
                    "PDF page size"
                })
                .control(row().child(pdf_presets))
                .build(kit)
                .key("pref-pdf-page-size-box"),
        )
        .child(prefs_action_row(
            "conversion",
            ready,
            st.conversion_dirty,
            st.is_conversion_default(),
            p,
            |s| s.save_conversion_prefs(false),
            |s| {
                s.mark_prefs_dirty(PrefsSection::Conversion);
                s.tools.prefs.reset_conversion_defaults();
                s.save_conversion_prefs(true);
            },
        ))
}

pub(crate) fn metadata_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let ready = !s.busy && s.tools.prefs.loaded;
    let m = &s.tools.prefs.metadata;
    let kit = theme::kit_ref(p);

    let enabled = m.sources.values().filter(|&&v| v).count();
    let mut source_switches = row().w_full().gap(12.).flex_wrap();
    for &name in SOURCES {
        let on = m.sources.get(name).copied().unwrap_or(false);
        source_switches = source_switches.child(theme::switch_control(
            format!("pref-source-{}", theme::key_slug(name)),
            if name == "Amazon.com" { "Amazon" } else { name },
            on,
            p,
            ready,
            move |s| {
                s.mark_prefs_dirty(PrefsSection::Metadata);
                s.tools.prefs.metadata.sources.insert(name.to_owned(), !on);
            },
        ));
    }

    let domain_options = AMAZON_DOMAINS.iter().filter_map(|&dom| {
        Some(rune_kit::SelectOption::new(
            dom,
            format!("amazon.{}", amazon_suffix(dom)?),
        ))
    });
    let region_select = theme::field_select(
        theme::FieldSelectSpec {
            key: "pref-amazon-domain".into(),
            label: "Amazon store region".into(),
            current: Some(m.amazon_domain.as_str()),
            width: Some(200.),
            disabled: !ready,
            p,
        },
        domain_options,
        s.tools.prefs.amazon_domain_select,
        |s: &mut State| &mut s.tools.prefs.amazon_domain_select,
        |s: &mut State, dom: &str, _| {
            if s.tools.prefs.metadata.amazon_domain != dom {
                s.mark_prefs_dirty(PrefsSection::Metadata);
                s.tools.prefs.metadata.amazon_domain = dom.to_owned();
            }
        },
        overlays,
    );

    theme::page_card(p)
        .key("prefs-metadata-card")
        .child(heading("Metadata & cover download", 18., p))
        .child(muted(
            "Choose where to look up book details and covers. Metadata repair uses its own sources and shares the Amazon region.",
            p,
        ))
        .child(
            Collapsible::new(format!("Download sources ({enabled} of {} enabled)", SOURCES.len()), s.tools.prefs.sources_open)
            .arrow_always().arrow_end()
            .on_toggle(|s: &mut State| s.tools.prefs.sources_open = !s.tools.prefs.sources_open)
            .child(source_switches).build(kit).key("pref-sources"),
        )
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(
            Field::new()
                .label("Amazon store region")
                .control(row().child(region_select))
                .build(kit),
        )
        .child(prefs_action_row(
            "metadata",
            ready,
            s.tools.prefs.metadata_dirty,
            s.tools.prefs.is_metadata_default(),
            p,
            |s| s.save_metadata_prefs(false),
            |s| {
                s.mark_prefs_dirty(PrefsSection::Metadata);
                s.tools.prefs.reset_metadata_defaults();
                s.save_metadata_prefs(true);
            },
        ))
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
            s.mark_prefs_dirty(PrefsSection::Export);
            s.tools.prefs.export_layout = layout;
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
            s.mark_prefs_dirty(PrefsSection::Export);
            s.tools.prefs.export_all_formats = all;
            if !all && s.tools.prefs.export_formats.is_empty() {
                let preferred = &s.tools.prefs.output_format;
                let formats = &s.all_categories.formats;
                let ext = formats
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(preferred))
                    .or_else(|| formats.iter().max_by_key(|(_, count)| count))
                    .map_or(preferred, |(name, _)| name)
                    .to_ascii_lowercase();
                s.tools.prefs.export_formats.insert(ext);
            }
        },
    );

    let mut card_el = theme::page_card(p)
        .key("prefs-export-card")
        .child(heading("Export to folder", 18., p))
        .child(muted(
            "Export copies in their existing formats. Your library files stay unchanged.",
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
                        s.mark_prefs_dirty(PrefsSection::Export);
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
            .gap(12.)
            .flex_wrap();
        // Keep saved selections editable even after switching to another library.
        let mut choices = st.export_saved_formats.clone();
        choices.extend(st.export_formats.iter().cloned());
        if s.all_categories.formats.is_empty() {
            choices.extend(COMMON_EXPORT_FORMATS.iter().map(|&f| f.to_owned()));
        } else {
            choices.extend(
                s.all_categories
                    .formats
                    .iter()
                    .map(|(name, _)| name.to_ascii_lowercase()),
            );
        }
        for ext in choices {
            let on = st.export_formats.contains(&ext);
            let label = ext.to_uppercase();
            let key = format!("pref-export-fmt-{ext}");
            fmt_switches =
                fmt_switches.child(theme::switch_control(key, label, on, p, ready, move |s| {
                    s.mark_prefs_dirty(PrefsSection::Export);
                    if !s.tools.prefs.export_formats.remove(&ext) {
                        s.tools.prefs.export_formats.insert(ext.clone());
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
                .gap(12.)
                .flex_wrap()
                .child(theme::switch_control(
                    "pref-export-update",
                    "Update embedded metadata",
                    st.export_update_metadata,
                    p,
                    ready,
                    |s| {
                        s.mark_prefs_dirty(PrefsSection::Export);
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
                        s.mark_prefs_dirty(PrefsSection::Export);
                        s.tools.prefs.export_save_cover = !s.tools.prefs.export_save_cover;
                    },
                )),
        )
        .child(prefs_action_row(
            "export",
            ready,
            st.export_dirty,
            st.is_export_default(),
            p,
            |s| s.save_export_prefs(false),
            |s| {
                s.mark_prefs_dirty(PrefsSection::Export);
                s.tools.prefs.set_export(ExportOptions::default());
                s.save_export_prefs(true);
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Library,
        tests::{
            click, drain_job, find_element, run_isolated_config, test_runtime, test_runtime_with,
        },
    };
    use rune::Runtime;

    #[test]
    fn restore_defaults_resets_and_persists_all_prefs_sections() {
        let Some(config) = run_isolated_config(
            "prefs_ui::tests::restore_defaults_resets_and_persists_all_prefs_sections",
            false,
        ) else {
            return;
        };
        let root = config.join("Empty library");
        bindery_catalogue::create(&root).unwrap();
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        state.apply_loaded_prefs(LoadedPrefs::load(true));
        let mut rt = test_runtime_with(state, (1100., 780.));
        click(&mut rt, "primary-nav/segments/#0/segment2");

        let is_focusable = |rt: &mut Runtime<State>, key: &str| {
            rt.invalidate();
            rt.frame(1. / 60.);
            find_element(rt, key).expect(key).focusable
        };

        // 1. Adding books: disabled at default -> modify -> save -> restore defaults -> verify state & disk.
        click(&mut rt, "prefs-adding");
        assert!(!is_focusable(&mut rt, "pref-reset-adding"));
        assert!(!is_focusable(&mut rt, "pref-save-adding"));
        click(&mut rt, "pref-automerge-toggle");
        assert!(is_focusable(&mut rt, "pref-save-adding"));
        assert!(is_focusable(&mut rt, "pref-reset-adding"));
        click(&mut rt, "pref-automerge-mode/segment1");
        click(&mut rt, "pref-save-adding");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Saved adding books preferences.");
        assert_eq!(
            cat_prefs::AddingBooks::load(),
            cat_prefs::AddingBooks {
                add_formats_to_existing: true,
                automerge: "overwrite".into(),
            }
        );
        // Busy gate: clicking Restore defaults while busy must be a no-op.
        rt.state.busy = true;
        click(&mut rt, "pref-reset-adding");
        assert!(rt.state.tools.prefs.adding.add_formats_to_existing);
        rt.state.busy = false;

        click(&mut rt, "pref-reset-adding");
        drain_job(&mut rt.state);
        assert_eq!(
            rt.state.message,
            "Restored default adding books preferences."
        );
        assert_eq!(rt.state.tools.prefs.adding, default_adding());
        assert!(!rt.state.tools.prefs.adding_dirty);
        assert_eq!(cat_prefs::AddingBooks::load(), default_adding());
        assert!(!is_focusable(&mut rt, "pref-reset-adding"));

        // 2. Conversion: modify -> save -> restore defaults -> verify state & disk.
        click(&mut rt, "prefs-conversion");
        assert!(!is_focusable(&mut rt, "pref-reset-conversion"));
        click(&mut rt, "pref-output-format-trigger");
        click(&mut rt, "pref-output-format-option-azw3");
        click(&mut rt, "pref-auto-convert-send");
        click(&mut rt, "pref-smarten-punctuation");
        click(&mut rt, "pref-pdf-page-size/segment1");
        click(&mut rt, "pref-save-conversion");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Saved conversion preferences.");
        assert_eq!(cat_prefs::output_format(), "AZW3");
        assert!(bindery_devices::conversion::auto_confirm().unwrap());
        assert_eq!(
            ConversionDefaults::load_preferences(),
            (true, PdfPageSize::A4)
        );

        click(&mut rt, "pref-reset-conversion");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Restored default conversion preferences.");
        assert_eq!(
            rt.state.tools.prefs.output_format,
            cat_prefs::DEFAULT_OUTPUT_FORMAT
        );
        assert!(!rt.state.tools.prefs.auto_convert);
        assert!(!rt.state.devices.auto_convert);
        assert!(!rt.state.tools.prefs.smarten_punctuation);
        assert_eq!(rt.state.tools.prefs.pdf_page_size, PdfPageSize::Letter);
        assert!(!rt.state.tools.prefs.conversion_dirty);
        assert_eq!(cat_prefs::output_format(), cat_prefs::DEFAULT_OUTPUT_FORMAT);
        assert!(!bindery_devices::conversion::auto_confirm().unwrap());
        assert_eq!(
            ConversionDefaults::load_preferences(),
            (false, PdfPageSize::Letter)
        );
        assert!(!is_focusable(&mut rt, "pref-reset-conversion"));

        // 3. Metadata & cover download: modify -> save -> restore defaults -> verify state & disk.
        click(&mut rt, "prefs-metadata");
        assert!(!is_focusable(&mut rt, "pref-reset-metadata"));
        assert!(rt.find("pref-source-Edelweiss").is_none());
        click(&mut rt, "pref-sources");
        click(&mut rt, "pref-source-Edelweiss");
        click(&mut rt, "pref-source-Google");
        click(&mut rt, "pref-amazon-domain-trigger");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("amazon.co.uk"))
        );
        click(&mut rt, "pref-amazon-domain-option-uk");
        click(&mut rt, "pref-save-metadata");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Saved metadata download preferences.");
        let providers = bindery_providers::Providers::new().unwrap();
        let saved_meta = MetadataSourcePrefs::load(&providers);
        assert_eq!(saved_meta.sources.get("Edelweiss"), Some(&true));
        assert_eq!(saved_meta.sources.get("Google"), Some(&false));
        assert_eq!(saved_meta.amazon_domain, "uk");

        click(&mut rt, "pref-reset-metadata");
        drain_job(&mut rt.state);
        assert_eq!(
            rt.state.message,
            "Restored default metadata download preferences."
        );
        assert_eq!(
            rt.state.tools.prefs.metadata,
            MetadataSourcePrefs::default()
        );
        assert!(!rt.state.tools.prefs.metadata_dirty);
        assert_eq!(
            MetadataSourcePrefs::load(&providers),
            MetadataSourcePrefs::default()
        );
        assert!(!is_focusable(&mut rt, "pref-reset-metadata"));

        // 4. Export to folder: modify -> save -> restore defaults -> verify state & disk.
        click(&mut rt, "prefs-export");
        assert!(!is_focusable(&mut rt, "pref-reset-export"));
        click(&mut rt, "pref-export-layout/segment2");
        click(&mut rt, "pref-export-formats-mode/segment1");
        click(&mut rt, "pref-export-update");
        click(&mut rt, "pref-export-cover");
        click(&mut rt, "pref-save-export");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Saved export preferences.");
        let saved_export = ExportOptions::desktop();
        assert_eq!(saved_export.template, EXPORT_LAYOUT_PRESETS[2]);
        assert_ne!(saved_export.formats, "all");
        assert!(!saved_export.update);
        assert!(!saved_export.cover);

        click(&mut rt, "pref-reset-export");
        drain_job(&mut rt.state);
        assert_eq!(rt.state.message, "Restored default export preferences.");
        let default_export = ExportOptions::default();
        assert_eq!(
            rt.state.tools.prefs.export_layout,
            ExportLayout::AuthorTitle
        );
        assert_eq!(
            rt.state.tools.prefs.export_original_template,
            default_export.template
        );
        assert_eq!(
            rt.state.tools.prefs.export_single_dir,
            default_export.single_dir
        );
        assert!(rt.state.tools.prefs.export_all_formats);
        assert!(rt.state.tools.prefs.export_formats.is_empty());
        assert_eq!(
            rt.state.tools.prefs.export_update_metadata,
            default_export.update
        );
        assert_eq!(rt.state.tools.prefs.export_save_cover, default_export.cover);
        assert!(!rt.state.tools.prefs.export_dirty);
        let restored_export = ExportOptions::desktop();
        assert_eq!(restored_export.template, default_export.template);
        assert_eq!(restored_export.single_dir, default_export.single_dir);
        assert_eq!(restored_export.formats, default_export.formats);
        assert_eq!(restored_export.update, default_export.update);
        assert_eq!(restored_export.cover, default_export.cover);
        assert!(!is_focusable(&mut rt, "pref-reset-export"));
    }

    #[test]
    fn changing_export_presets_keeps_custom_draft_and_offers_library_formats() {
        let mut rt = test_runtime((1100., 780.));
        rt.state.tools.prefs.loaded = true;
        rt.state.all_categories.formats = vec![("FB2".into(), 3)];
        rt.state.open_tools();
        click(&mut rt, "prefs-export");
        click(&mut rt, "pref-export-layout/segment3");
        let draft = "{series}/{title}";
        rt.state.tools.prefs.export_template = TextEdit::new(draft);
        click(&mut rt, "pref-export-layout/segment1");
        click(&mut rt, "pref-export-layout/segment3");
        assert_eq!(rt.state.tools.prefs.export_template.text, draft);
        click(&mut rt, "pref-export-formats-mode/segment1");
        assert!(rt.find("pref-export-fmt-fb2").is_some());
        assert!(rt.find("pref-export-fmt-epub").is_none());
        assert!(rt.state.tools.prefs.export_formats.contains("fb2"));

        // An imported flat layout hides its folder components without discarding them.
        let saved = ExportOptions {
            single_dir: true,
            template: "Hidden/{series}-{title}".into(),
            formats: "pdb".into(),
            ..Default::default()
        };
        rt.state.tools.prefs.set_export(saved);
        rt.invalidate();
        rt.frame(1. / 60.);
        click(&mut rt, "pref-export-fmt-pdb");
        assert!(rt.find("pref-export-fmt-pdb").is_some());
        click(&mut rt, "pref-export-layout/segment0");
        click(&mut rt, "pref-export-layout/segment3");
        assert_eq!(
            rt.state.tools.prefs.export_path(),
            ("Hidden/{series}-{title}", true)
        );
    }

    #[test]
    fn export_formats_toggle_selected_then_all_restores_default_state() {
        let mut rt = test_runtime((1100., 780.));
        rt.state.tools.prefs.loaded = true;
        rt.state.open_tools();
        click(&mut rt, "prefs-export");
        assert!(rt.state.tools.prefs.is_export_default());

        // Switching to "Selected formats" populates export_formats -> no longer default.
        click(&mut rt, "pref-export-formats-mode/segment1");
        assert!(!rt.state.tools.prefs.export_all_formats);
        assert!(!rt.state.tools.prefs.export_formats.is_empty());
        assert!(!rt.state.tools.prefs.is_export_default());

        // Switching back to "All formats" must restore is_export_default() even though
        // export_formats still caches the previous selection until save.
        click(&mut rt, "pref-export-formats-mode/segment0");
        assert!(rt.state.tools.prefs.export_all_formats);
        assert!(rt.state.tools.prefs.is_export_default());
        let reset_focusable = find_element(&rt, "pref-reset-export")
            .expect("pref-reset-export")
            .focusable;
        assert!(
            !reset_focusable,
            "Restore defaults must be disabled after returning to All formats"
        );
    }
}
