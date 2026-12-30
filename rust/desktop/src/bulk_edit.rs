//! Bulk metadata editor (Basic metadata, Custom columns, and Search & replace with live preview).
mod views;
use crate::{
    State, Update,
    metadata::{completion_suggestions, merge_field_value},
    theme::{self, Palette},
    theme::{
        BadgeTone, badge, button, field_label, filled_button, heading, muted, section,
        segmented_control, segmented_tabs, text_field, title_sm, tonal_button,
    },
};
use bindery_catalogue::bulk::{
    self, BulkEdit, CoverAction, ReplaceMode, SavedSearchReplace, SearchReplaceStep, TitleCase,
    TransformAction, TransformMatch, TransformRule,
};
use rune::{El, TextEdit, col, row};
use rune_kit::{
    Collapsible, DateFieldState, Dialog, Divider, Field, NumberField, NumberFieldState,
};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) use views::view;
use views::{remove_list_item, reorder_list_item};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BulkTab {
    #[default]
    Basic,
    Custom,
    SearchReplace,
    Transform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TransformTarget {
    #[default]
    Tags,
    Authors,
    Publisher,
    Series,
}

impl TransformTarget {
    const ALL: [Self; 4] = [Self::Tags, Self::Authors, Self::Publisher, Self::Series];

    fn label(self) -> &'static str {
        match self {
            Self::Tags => "Tags",
            Self::Authors => "Authors",
            Self::Publisher => "Publisher",
            Self::Series => "Series",
        }
    }

    fn lower_name(self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Authors => "authors",
            Self::Publisher => "publisher",
            Self::Series => "series",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Tags => 0,
            Self::Authors => 1,
            Self::Publisher => 2,
            Self::Series => 3,
        }
    }

    fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Authors,
            2 => Self::Publisher,
            3 => Self::Series,
            _ => Self::Tags,
        }
    }

    fn bulk_target(self) -> bulk::TransformTarget {
        match self {
            Self::Tags => bulk::TransformTarget::Tags,
            Self::Authors => bulk::TransformTarget::Authors,
            Self::Publisher | Self::Series => bulk::TransformTarget::Single,
        }
    }
}

pub(crate) struct BulkState {
    pub(crate) tab: BulkTab,
    pub(crate) authors: TextEdit,
    pub(crate) author_sort: TextEdit,
    pub(crate) auto_author_sort: bool,
    auto_title_sort: bool,
    pub(crate) publisher: TextEdit,
    pub(crate) clear_publisher: bool,
    pub(crate) series: TextEdit,
    pub(crate) clear_series: bool,
    pub(crate) auto_number_series: bool,
    pub(crate) series_start: NumberFieldState,
    pub(crate) series_step: NumberFieldState,
    pub(crate) rating: Option<u8>,
    pub(crate) languages: TextEdit,
    pub(crate) clear_languages: bool,
    pub(crate) pubdate_field: DateFieldState,
    clear_pubdate: bool,
    pub(crate) timestamp_field: DateFieldState,
    pub(crate) clear_timestamp: bool,
    pub(crate) comments: TextEdit,
    pub(crate) clear_comments: bool,
    pub(crate) add_tags: TextEdit,
    pub(crate) remove_tags: TextEdit,
    pub(crate) clear_tags: bool,
    pub(crate) clear_fields_open: bool,
    pub(crate) swap_title_author: bool,
    pub(crate) title_case: Option<TitleCase>,
    pub(crate) case_select: rune_kit::SelectState,
    pub(crate) cover: Option<CoverAction>,
    cover_select: rune_kit::SelectState,
    pub(crate) custom_values: BTreeMap<String, TextEdit>,
    pub(crate) custom_dates: BTreeMap<String, DateFieldState>,
    pub(crate) custom_selects: BTreeMap<String, rune_kit::SelectState>,
    pub(crate) custom_half_star_ratings: BTreeSet<String>,
    pub(crate) custom_clears: BTreeSet<String>,
    pub(crate) pick_combos: BTreeMap<String, rune_kit::ComboboxState>,
    pub(crate) focused_field: Option<String>,
    // Transform rules (tags, authors, publisher, series)
    pub(crate) tr_target: TransformTarget,
    pub(crate) tr_action: TransformAction,
    tr_action_select: rune_kit::SelectState,
    pub(crate) tr_match: TransformMatch,
    tr_match_select: rune_kit::SelectState,
    pub(crate) tr_query: TextEdit,
    pub(crate) tr_replace: TextEdit,
    pub(crate) tr_tags: Vec<TransformRule>,
    pub(crate) tr_authors: Vec<TransformRule>,
    pub(crate) tr_publisher: Vec<TransformRule>,
    pub(crate) tr_series: Vec<TransformRule>,
    // Search & replace
    pub(crate) sr_field: String,
    pub(crate) sr_field_combo: rune_kit::ComboboxState,
    pub(crate) sr_dest: Option<String>,
    pub(crate) sr_dest_combo: rune_kit::ComboboxState,
    pub(crate) sr_mode: ReplaceMode,
    pub(crate) sr_search: TextEdit,
    pub(crate) sr_replace: TextEdit,
    pub(crate) sr_regex: bool,
    pub(crate) sr_case_sensitive: bool,
    pub(crate) sr_template: TextEdit,
    pub(crate) sr_replace_func: Option<TitleCase>,
    pub(crate) sr_replace_func_select: rune_kit::SelectState,
    pub(crate) sr_src_ident: TextEdit,
    pub(crate) sr_dst_ident: TextEdit,
    pub(crate) sr_split_result: bool,
    pub(crate) sr_steps: Vec<SearchReplaceStep>,
    pub(crate) sr_editing_step: Option<usize>,
    pub(crate) sr_preview: Vec<(i64, String, String)>,
    pub(crate) sr_step_preview: Vec<(i64, String, String, String)>,
    pub(crate) sr_saved_queries: Vec<SavedSearchReplace>,
    pub(crate) sr_saved_loaded: bool,
    pub(crate) sr_preset_combo: rune_kit::ComboboxState,
    pub(crate) sr_selected_preset: Option<String>,
    pub(crate) sr_preset_name: TextEdit,
    pub(crate) confirm: Option<(Vec<i64>, BulkEdit, Vec<String>)>,
}

impl Default for BulkState {
    fn default() -> Self {
        Self {
            tab: BulkTab::Basic,
            authors: TextEdit::new(""),
            author_sort: TextEdit::new(""),
            auto_author_sort: false,
            auto_title_sort: false,
            publisher: TextEdit::new(""),
            clear_publisher: false,
            series: TextEdit::new(""),
            clear_series: false,
            auto_number_series: false,
            series_start: NumberFieldState::empty(),
            series_step: NumberFieldState::empty(),
            rating: None,
            languages: TextEdit::new(""),
            clear_languages: false,
            pubdate_field: DateFieldState::empty(),
            clear_pubdate: false,
            timestamp_field: DateFieldState::empty(),
            clear_timestamp: false,
            comments: TextEdit::new(""),
            clear_comments: false,
            add_tags: TextEdit::new(""),
            remove_tags: TextEdit::new(""),
            clear_tags: false,
            clear_fields_open: false,
            swap_title_author: false,
            title_case: None,
            case_select: rune_kit::SelectState::new(),
            cover: None,
            cover_select: rune_kit::SelectState::new(),
            custom_values: BTreeMap::new(),
            custom_dates: BTreeMap::new(),
            custom_selects: BTreeMap::new(),
            custom_half_star_ratings: BTreeSet::new(),
            custom_clears: BTreeSet::new(),
            pick_combos: BTreeMap::new(),
            focused_field: None,
            tr_target: TransformTarget::Tags,
            tr_action: TransformAction::Replace,
            tr_action_select: rune_kit::SelectState::new(),
            tr_match: TransformMatch::OneOf,
            tr_match_select: rune_kit::SelectState::new(),
            tr_query: TextEdit::new(""),
            tr_replace: TextEdit::new(""),
            tr_tags: Vec::new(),
            tr_authors: Vec::new(),
            tr_publisher: Vec::new(),
            tr_series: Vec::new(),
            sr_field: "title".into(),
            sr_field_combo: rune_kit::ComboboxState::default(),
            sr_dest: None,
            sr_dest_combo: rune_kit::ComboboxState::default(),
            sr_mode: ReplaceMode::Replace,
            sr_search: TextEdit::new(""),
            sr_replace: TextEdit::new(""),
            sr_regex: false,
            sr_case_sensitive: false,
            sr_template: TextEdit::new(""),
            sr_replace_func: None,
            sr_replace_func_select: rune_kit::SelectState::new(),
            sr_src_ident: TextEdit::new(""),
            sr_dst_ident: TextEdit::new(""),
            sr_split_result: true,
            sr_steps: Vec::new(),
            sr_editing_step: None,
            sr_preview: Vec::new(),
            sr_step_preview: Vec::new(),
            sr_saved_queries: Vec::new(),
            sr_saved_loaded: false,
            sr_preset_combo: rune_kit::ComboboxState::default(),
            sr_selected_preset: None,
            sr_preset_name: TextEdit::new(""),
            confirm: None,
        }
    }
}

impl BulkState {
    pub(crate) fn has_open_popover(&self) -> bool {
        if self.confirm.is_some() {
            return true;
        }
        match self.tab {
            BulkTab::Basic => {
                self.case_select.is_open()
                    || self.cover_select.is_open()
                    || (!self.clear_pubdate && self.pubdate_field.is_picker_open())
                    || (!self.clear_timestamp && self.timestamp_field.is_picker_open())
                    || self.pick_combos.iter().any(|(k, c)| {
                        let cleared = match k.as_str() {
                            "publisher" => self.clear_publisher,
                            "series" => self.clear_series,
                            "languages" => self.clear_languages,
                            "remove_tags" => self.clear_tags,
                            _ => false,
                        };
                        !cleared && c.is_open()
                    })
            }
            BulkTab::Custom => {
                self.custom_dates
                    .iter()
                    .any(|(k, d)| !self.custom_clears.contains(k) && d.is_picker_open())
                    || self
                        .custom_selects
                        .iter()
                        .any(|(k, sel)| !self.custom_clears.contains(k) && sel.is_open())
            }
            BulkTab::SearchReplace => {
                self.sr_field_combo.is_open()
                    || self.sr_dest_combo.is_open()
                    || self.sr_replace_func_select.is_open()
                    || self.sr_preset_combo.is_open()
            }
            BulkTab::Transform => self.tr_action_select.is_open() || self.tr_match_select.is_open(),
        }
    }

    pub(crate) fn close_field_picker(&mut self, key: &str) {
        if let Some(combo) = self.pick_combos.get_mut(key) {
            combo.close();
        }
        if self.focused_field.as_deref() == Some(key) {
            self.focused_field = None;
        }
    }

    pub(crate) fn close_popovers(&mut self) {
        self.focused_field = None;
        self.case_select.close();
        self.cover_select.close();
        self.pubdate_field.close_picker();
        self.timestamp_field.close_picker();
        self.tr_action_select.close();
        self.tr_match_select.close();
        self.sr_field_combo.close();
        self.sr_dest_combo.close();
        self.sr_replace_func_select.close();
        self.sr_preset_combo.close();
        for combo in self.pick_combos.values_mut() {
            combo.close();
        }
        for date in self.custom_dates.values_mut() {
            date.close_picker();
        }
        for sel in self.custom_selects.values_mut() {
            sel.close();
        }
    }

    fn tr_rules_for(&self, target: TransformTarget) -> &[TransformRule] {
        match target {
            TransformTarget::Tags => &self.tr_tags,
            TransformTarget::Authors => &self.tr_authors,
            TransformTarget::Publisher => &self.tr_publisher,
            TransformTarget::Series => &self.tr_series,
        }
    }

    fn tr_rules_for_mut(&mut self, target: TransformTarget) -> &mut Vec<TransformRule> {
        match target {
            TransformTarget::Tags => &mut self.tr_tags,
            TransformTarget::Authors => &mut self.tr_authors,
            TransformTarget::Publisher => &mut self.tr_publisher,
            TransformTarget::Series => &mut self.tr_series,
        }
    }

    fn current_tr_rule(&self) -> TransformRule {
        TransformRule {
            action: self.tr_action,
            match_type: self.tr_match,
            query: if tr_query_trims(self.tr_match) {
                self.tr_query.text.trim().to_owned()
            } else {
                self.tr_query.text.clone()
            },
            replace: if matches!(
                self.tr_action,
                TransformAction::Replace | TransformAction::Split
            ) {
                self.tr_replace.text.clone()
            } else {
                String::new()
            },
        }
    }

    fn collect_tr_rules(&self, target: TransformTarget) -> Vec<TransformRule> {
        let mut rules = self.tr_rules_for(target).to_vec();
        if target == self.tr_target && tr_query_has_input(self.tr_match, &self.tr_query.text) {
            rules.push(self.current_tr_rule());
        }
        rules
    }

    fn move_tr_rule(&mut self, target: TransformTarget, idx: usize, delta: isize) {
        let _ = reorder_list_item(self.tr_rules_for_mut(target), idx, delta);
    }

    fn remove_tr_rule(&mut self, target: TransformTarget, idx: usize) {
        let _ = remove_list_item(self.tr_rules_for_mut(target), idx);
    }

    fn clear_tr_rules(&mut self, target: TransformTarget) {
        self.tr_rules_for_mut(target).clear();
    }

    pub(crate) fn clear_sr_preview(&mut self) {
        self.sr_preview.clear();
        self.sr_step_preview.clear();
    }

    pub(crate) fn reload_sr_presets(&mut self) {
        self.sr_saved_queries = bulk::load_search_replace_queries();
        self.sr_saved_loaded = true;
        if let Some(sel) = &self.sr_selected_preset
            && !self.sr_saved_queries.iter().any(|q| q.name == *sel)
        {
            self.sr_selected_preset = None;
        }
    }

    pub(crate) fn current_sr_step(&self) -> SearchReplaceStep {
        let opt_trimmed = |te: &TextEdit| {
            let trimmed = te.text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let template = (self.sr_field == SR_TEMPLATE_FIELD)
            .then(|| opt_trimmed(&self.sr_template))
            .flatten();
        let dest = if self.sr_field == SR_TEMPLATE_FIELD {
            Some(
                self.sr_dest
                    .as_deref()
                    .filter(|d| !d.is_empty() && *d != SR_TEMPLATE_FIELD)
                    .unwrap_or("title")
                    .to_owned(),
            )
        } else {
            self.sr_dest.clone()
        };
        let effective_dest = dest.as_deref().unwrap_or(self.sr_field.as_str());
        let src_ident = (self.sr_field == "identifiers")
            .then(|| opt_trimmed(&self.sr_src_ident))
            .flatten()
            .filter(|s| s != "*");
        let dst_ident = (effective_dest == "identifiers")
            .then(|| opt_trimmed(&self.sr_dst_ident))
            .flatten();
        SearchReplaceStep {
            field: self.sr_field.clone(),
            destination: dest,
            mode: self.sr_mode,
            search: self.sr_search.text.clone(),
            replace: self.sr_replace.text.clone(),
            regex: self.sr_regex,
            case_sensitive: self.sr_case_sensitive,
            template,
            replace_func: self.sr_replace_func,
            src_ident,
            dst_ident,
            split_result: !self.sr_regex || self.sr_split_result,
        }
    }

    fn load_sr_step(&mut self, step: &SearchReplaceStep) {
        self.sr_editing_step = None;
        self.sr_field = if step.field.is_empty() {
            "title".into()
        } else {
            step.field.clone()
        };
        self.sr_dest = step.destination.clone().filter(|d| {
            !d.is_empty() && (self.sr_field == SR_TEMPLATE_FIELD || d != &self.sr_field)
        });
        if self.sr_field == SR_TEMPLATE_FIELD && self.sr_dest.is_none() {
            self.sr_dest = Some("title".into());
        }
        self.sr_mode = step.mode;
        self.sr_search = TextEdit::new(&step.search);
        self.sr_replace = TextEdit::new(&step.replace);
        self.sr_regex = step.regex;
        self.sr_case_sensitive = step.case_sensitive;
        self.sr_template = TextEdit::new(step.template.as_deref().unwrap_or(""));
        self.sr_replace_func = step.replace_func;
        self.sr_src_ident = TextEdit::new(step.src_ident.as_deref().unwrap_or(""));
        self.sr_dst_ident = TextEdit::new(step.dst_ident.as_deref().unwrap_or(""));
        self.sr_split_result = step.split_result;
        self.clear_sr_preview();
    }

    fn edit_sr_step(&mut self, idx: usize) {
        if let Some(st) = self.sr_steps.get(idx).cloned() {
            self.load_sr_step(&st);
            self.sr_editing_step = Some(idx);
        }
    }

    fn clear_sr_draft_pattern(&mut self) {
        self.sr_search = TextEdit::new("");
        self.sr_replace = TextEdit::new("");
        self.sr_replace_func = None;
    }

    fn cancel_sr_step_edit(&mut self) {
        if self.sr_editing_step.take().is_some() {
            self.clear_sr_draft_pattern();
            self.clear_sr_preview();
        }
    }

    fn move_sr_step(&mut self, idx: usize, delta: isize) {
        if let Some((a, b)) = reorder_list_item(&mut self.sr_steps, idx, delta) {
            if self.sr_editing_step == Some(a) {
                self.sr_editing_step = Some(b);
            } else if self.sr_editing_step == Some(b) {
                self.sr_editing_step = Some(a);
            }
            self.clear_sr_preview();
        }
    }

    fn remove_sr_step(&mut self, idx: usize) {
        if remove_list_item(&mut self.sr_steps, idx) {
            match self.sr_editing_step {
                Some(ed) if ed == idx => {
                    self.sr_editing_step = None;
                    self.clear_sr_draft_pattern();
                }
                Some(ed) if ed > idx => {
                    self.sr_editing_step = Some(ed - 1);
                }
                _ => {}
            }
            self.clear_sr_preview();
        }
    }

    fn clear_sr_steps(&mut self) {
        self.sr_steps.clear();
        if self.sr_editing_step.take().is_some() {
            self.clear_sr_draft_pattern();
        }
        self.clear_sr_preview();
    }

    pub(crate) fn retain_valid_sr_steps(
        &mut self,
        valid_src_custom: &BTreeSet<&str>,
        valid_dest_custom: &BTreeSet<&str>,
    ) {
        let mut next_editing = None;
        let mut kept = Vec::with_capacity(self.sr_steps.len());
        for (idx, step) in std::mem::take(&mut self.sr_steps).into_iter().enumerate() {
            let eff_dest = step
                .destination
                .as_deref()
                .filter(|d| !d.is_empty())
                .unwrap_or(step.field.as_str());
            let valid = (!step.field.starts_with('#')
                || valid_src_custom.contains(step.field.as_str()))
                && (!eff_dest.starts_with('#') || valid_dest_custom.contains(eff_dest));
            if valid {
                if self.sr_editing_step == Some(idx) {
                    next_editing = Some(kept.len());
                }
                kept.push(step);
            }
        }
        if self.sr_editing_step.is_some() && next_editing.is_none() {
            self.clear_sr_draft_pattern();
        }
        self.sr_steps = kept;
        self.sr_editing_step = next_editing;
    }

    pub(crate) fn has_active_sr_input(&self) -> bool {
        sr_step_has_pattern_or_transform(&self.sr_search.text, self.sr_regex, self.sr_replace_func)
    }

    pub(crate) fn collect_sr_steps(&self) -> Vec<SearchReplaceStep> {
        let mut steps = self.sr_steps.clone();
        if let Some(idx) = self.sr_editing_step.filter(|&i| i < steps.len()) {
            steps[idx] = self.current_sr_step();
        } else if self.has_active_sr_input() {
            steps.push(self.current_sr_step());
        }
        steps
    }

    fn reset_fields(&mut self) {
        let tab = self.tab;
        let saved = std::mem::take(&mut self.sr_saved_queries);
        let saved_loaded = self.sr_saved_loaded;
        let half_star_ratings = std::mem::take(&mut self.custom_half_star_ratings);
        *self = Self::default();
        self.tab = tab;
        self.sr_saved_queries = saved;
        self.sr_saved_loaded = saved_loaded;
        self.custom_half_star_ratings = half_star_ratings;
    }

    pub(crate) fn sync_half_star_ratings(
        &mut self,
        root: &std::path::Path,
        cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) {
        self.custom_half_star_ratings = theme::half_star_rating_columns(root, cols);
    }

    pub(crate) fn sync_custom_columns(
        &mut self,
        cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) {
        for c in cols {
            if c.editable {
                self.custom_values
                    .entry(c.key.clone())
                    .or_insert_with(|| TextEdit::new(""));
                if c.kind == "datetime" {
                    let parsed = self
                        .custom_values
                        .get(&c.key)
                        .and_then(|te| theme::parse_date_value(&te.text));
                    self.custom_dates
                        .entry(c.key.clone())
                        .or_insert_with(|| DateFieldState::new(parsed));
                } else if c.kind == "enumeration"
                    || (c.kind == "rating" && self.custom_half_star_ratings.contains(&c.key))
                {
                    self.custom_selects.entry(c.key.clone()).or_default();
                }
            }
        }
    }

    fn validate_series_numbering(&self) -> Result<(), String> {
        if self.clear_series || !self.auto_number_series || self.series.text.trim().is_empty() {
            return Ok(());
        }
        let validate_non_neg = |raw: &str, label: &str| -> Result<(), String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(());
            }
            match trimmed.parse::<f64>() {
                Ok(n) if n.is_finite() && n >= 0.0 => Ok(()),
                Ok(n) if n.is_finite() => Err(format!("{label} must be 0 or greater.")),
                _ => Err(format!("Enter a valid number for {label}.")),
            }
        };
        validate_non_neg(self.series_start.text(), "Start numbering at")?;
        validate_non_neg(self.series_step.text(), "Increment by")?;
        Ok(())
    }

    pub(crate) fn build_spec_with_columns(
        &self,
        custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) -> (BulkEdit, Vec<String>) {
        let mut spec = BulkEdit::default();
        let mut summary = Vec::new();
        let non_empty = |te: &TextEdit| {
            let t = te.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        if let Some(v) = non_empty(&self.authors) {
            summary.push(format!("Set authors to {v}"));
            spec.authors = Some(v);
        }
        if self.auto_author_sort {
            summary.push("Auto-set author sort".into());
            spec.auto_author_sort = true;
        } else if let Some(v) = non_empty(&self.author_sort) {
            summary.push(format!("Set author sort to {v}"));
            spec.author_sort = Some(v);
        }
        if self.auto_title_sort {
            summary.push("Auto-set title sort".into());
            spec.auto_title_sort = true;
        }
        if self.clear_publisher {
            summary.push("Clear publisher".into());
            spec.clear_publisher = true;
        } else if let Some(v) = non_empty(&self.publisher) {
            summary.push(format!("Set publisher to {v}"));
            spec.publisher = Some(v);
        }
        if self.clear_series {
            summary.push("Clear series".into());
            spec.clear_series = true;
        } else if let Some(v) = non_empty(&self.series) {
            if self.auto_number_series {
                let start = self
                    .series_start
                    .text()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n >= 0.0);
                let explicit_step = self
                    .series_step
                    .text()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n >= 0.0);
                match (start, explicit_step) {
                    (Some(s), step) => {
                        let step = step.unwrap_or(1.0);
                        summary.push(format!(
                            "Set series to {v} (numbered from {s}, step {step})"
                        ));
                        spec.series_start = Some(s);
                        spec.series_step = Some(step);
                    }
                    (None, Some(step)) => {
                        summary.push(format!(
                            "Set series to {v} (auto-numbered from next index, step {step})"
                        ));
                        spec.series_start = None;
                        spec.series_step = Some(step);
                    }
                    (None, None) => {
                        summary.push(format!("Set series to {v} (auto-numbered from next index)"));
                        spec.series_start = None;
                        spec.series_step = None;
                    }
                }
            } else {
                summary.push(format!("Set series to {v}"));
            }
            spec.series = Some(v);
            spec.auto_number_series = self.auto_number_series;
        }
        if let Some(r) = self.rating {
            summary.push(if r == 0 {
                "Clear rating".into()
            } else {
                format!("Set rating to {r}★")
            });
            spec.rating = Some(r.to_string());
        }
        if self.clear_languages {
            summary.push("Clear languages".into());
            spec.clear_languages = true;
        } else if let Some(v) = non_empty(&self.languages) {
            summary.push(format!("Set languages to {v}"));
            spec.languages = Some(v);
        }
        if self.clear_pubdate {
            summary.push("Clear publication date".into());
            spec.clear_pubdate = true;
        } else if let Some(d) = self.pubdate_field.value() {
            let v = d.to_string();
            summary.push(format!("Set publication date to {v}"));
            spec.pubdate = Some(v);
        }
        if self.clear_timestamp {
            summary.push("Clear date added".into());
            spec.clear_timestamp = true;
        } else if let Some(d) = self.timestamp_field.value() {
            let v = d.to_string();
            summary.push(format!("Set date added to {v}"));
            spec.timestamp = Some(v);
        }
        if self.clear_comments {
            summary.push("Clear description".into());
            spec.clear_comments = true;
        } else if let Some(v) = non_empty(&self.comments) {
            summary.push("Set description".into());
            spec.comments = Some(v);
        }
        if self.clear_tags {
            summary.push("Clear existing tags".into());
            spec.clear_tags = true;
        }
        let split_csv = |te: &TextEdit| -> Vec<String> {
            te.text
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        spec.add_tags = split_csv(&self.add_tags);
        if !spec.add_tags.is_empty() {
            summary.push(format!("Add tags: {}", spec.add_tags.join(", ")));
        }
        if !self.clear_tags {
            spec.remove_tags = split_csv(&self.remove_tags);
            if !spec.remove_tags.is_empty() {
                summary.push(format!("Remove tags: {}", spec.remove_tags.join(", ")));
            }
        }
        if self.swap_title_author {
            summary.push("Swap title and author".into());
            spec.swap_title_author = true;
        }
        if let Some(tc) = self.title_case {
            summary.push(format!("Change title case to {}", title_case_label(tc)));
            spec.title_case = Some(tc);
        }
        if let Some(cover) = self.cover {
            summary.push(match cover {
                CoverAction::Remove => "Remove covers".into(),
                CoverAction::Generate => "Generate covers".into(),
                CoverAction::FromEbook => "Extract covers from ebooks".into(),
                CoverAction::Trim => "Trim cover borders".into(),
            });
            spec.cover = Some(cover);
        }
        for key in &self.custom_clears {
            let label = bulk_field_display_name(key, custom_cols);
            summary.push(format!("Clear {label}"));
            spec.custom.insert(key.clone(), String::new());
        }
        for (key, te) in &self.custom_values {
            if self.custom_clears.contains(key) {
                continue;
            }
            if let Some(val) = non_empty(te) {
                let label = bulk_field_display_name(key, custom_cols);
                let is_rating = custom_cols
                    .iter()
                    .find(|c| c.key == *key)
                    .is_some_and(|c| c.kind == "rating");
                if is_rating {
                    match val.parse::<u8>() {
                        Ok(0) => summary.push(format!("Clear {label}")),
                        Ok(n @ 1..=10) if n % 2 == 0 => {
                            summary.push(format!("Set {label} to {}★", n / 2));
                        }
                        Ok(n @ 1..=10) => {
                            summary.push(format!("Set {label} to {:.1}★", f64::from(n) / 2.0));
                        }
                        _ => summary.push(format!("Set {label} to “{val}”")),
                    }
                } else {
                    summary.push(format!("Set {label} to “{val}”"));
                }
                spec.custom.insert(key.clone(), val);
            }
        }
        spec.transform_tags = self.collect_tr_rules(TransformTarget::Tags);
        spec.transform_authors = self.collect_tr_rules(TransformTarget::Authors);
        spec.transform_publisher = self.collect_tr_rules(TransformTarget::Publisher);
        spec.transform_series = self.collect_tr_rules(TransformTarget::Series);
        for (target, rules) in [
            (TransformTarget::Tags, &spec.transform_tags),
            (TransformTarget::Authors, &spec.transform_authors),
            (TransformTarget::Publisher, &spec.transform_publisher),
            (TransformTarget::Series, &spec.transform_series),
        ] {
            for rule in rules {
                summary.push(format!(
                    "Transform {}: {}",
                    target.lower_name(),
                    describe_tr_rule(rule)
                ));
            }
        }
        let steps = self.collect_sr_steps();
        for step in &steps {
            summary.push(describe_sr_step(step, custom_cols));
        }
        spec.search_replace_steps = steps;
        (spec, summary)
    }
}

pub(crate) const SR_TEMPLATE_FIELD: &str = "{template}";

pub(crate) fn is_sr_source_custom(c: &bindery_catalogue::library::CustomColumnSummary) -> bool {
    c.editable || c.kind == "composite"
}

fn is_sr_readonly_source(
    field: &str,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> bool {
    field == SR_TEMPLATE_FIELD
        || (field.starts_with('#')
            && custom_cols
                .iter()
                .find(|c| c.key == field)
                .is_some_and(|c| !c.editable))
}

const SR_BUILTIN_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("title_sort", "Title sort"),
    ("authors", "Authors"),
    ("author_sort", "Author sort"),
    ("series", "Series"),
    ("publisher", "Publisher"),
    ("tags", "Tags"),
    ("languages", "Languages"),
    ("identifiers", "Identifiers"),
    ("comments", "Description"),
];

fn title_case_label(func: TitleCase) -> &'static str {
    match func {
        TitleCase::Title => "Title case",
        TitleCase::Sentence => "Capitalize",
        TitleCase::Upper => "Upper case",
        TitleCase::Lower => "Lower case",
        TitleCase::SwapCase => "Swap case",
    }
}

fn transform_action_label(action: TransformAction) -> &'static str {
    match action {
        TransformAction::Remove => "Remove",
        TransformAction::Keep => "Keep",
        TransformAction::Replace => "Replace",
        TransformAction::Split => "Split",
        TransformAction::Lower => "Lower case",
        TransformAction::Upper => "Upper case",
        TransformAction::Capitalize => "Capitalize",
        TransformAction::TitleCase => "Title case",
    }
}

fn transform_match_label(kind: TransformMatch) -> &'static str {
    match kind {
        TransformMatch::OneOf => "is one of",
        TransformMatch::NotOneOf => "is not one of",
        TransformMatch::Matches => "matches pattern",
        TransformMatch::NotMatches => "does not match pattern",
        TransformMatch::Has => "contains",
        TransformMatch::NotHas => "does not contain",
    }
}

fn describe_tr_rule(rule: &TransformRule) -> String {
    let action = transform_action_label(rule.action);
    let cond = transform_match_label(rule.match_type);
    match rule.action {
        TransformAction::Replace => format!(
            "{action} with “{}” if {cond} “{}”",
            rule.replace, rule.query
        ),
        TransformAction::Split => {
            format!("{action} on “{}” if {cond} “{}”", rule.replace, rule.query)
        }
        _ => format!("{action} if {cond} “{}”", rule.query),
    }
}

fn tr_query_trims(match_type: TransformMatch) -> bool {
    matches!(match_type, TransformMatch::OneOf | TransformMatch::NotOneOf)
}

fn tr_query_has_input(match_type: TransformMatch, query: &str) -> bool {
    if tr_query_trims(match_type) {
        !query.trim().is_empty()
    } else {
        !query.is_empty()
    }
}

fn validate_tr_rule(rule: &TransformRule, target: TransformTarget) -> Result<(), String> {
    if !tr_query_has_input(rule.match_type, &rule.query) {
        return Err("Enter a match value or pattern for the transform rule.".into());
    }
    if matches!(rule.action, TransformAction::Split) && rule.replace.is_empty() {
        return Err("Enter a separator for the Split transform rule.".into());
    }
    if matches!(
        rule.match_type,
        TransformMatch::Matches | TransformMatch::NotMatches
    ) {
        bulk::apply_transform_rules(&[], std::slice::from_ref(rule), target.bulk_target())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn sr_step_has_pattern_or_transform(
    search: &str,
    regex: bool,
    replace_func: Option<TitleCase>,
) -> bool {
    !search.is_empty() || (!regex && replace_func.is_some())
}

fn validate_sr_step_for_columns(
    step: &SearchReplaceStep,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> Result<(), String> {
    bulk::validate_sr_step(step).map_err(|e| e.to_string())?;
    let eff_dest = step
        .destination
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or(step.field.as_str());
    if eff_dest.starts_with('#')
        && custom_cols
            .iter()
            .find(|c| c.key == eff_dest)
            .is_some_and(|c| !c.editable)
    {
        return Err(
            "Choose a writable destination field when searching a composite column.".into(),
        );
    }
    Ok(())
}

fn describe_sr_step(
    step: &SearchReplaceStep,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> String {
    let source_label = bulk_field_display_name(&step.field, custom_cols);
    let target = step
        .destination
        .as_deref()
        .filter(|d| !d.is_empty())
        .unwrap_or(&step.field);
    let is_case_only = step.search.is_empty() && !step.regex && step.replace_func.is_some();
    let mut text = if let Some(func) = step.replace_func.filter(|_| is_case_only) {
        let case_label = title_case_label(func);
        if target == step.field {
            format!("Apply {case_label} to {source_label}")
        } else {
            let target_label = bulk_field_display_name(target, custom_cols);
            format!("Apply {case_label} from {source_label} into {target_label}")
        }
    } else if target == step.field {
        format!(
            "Replace “{}” with “{}” in {source_label}",
            step.search, step.replace
        )
    } else {
        let target_label = bulk_field_display_name(target, custom_cols);
        format!(
            "Replace “{}” with “{}” from {source_label} into {target_label}",
            step.search, step.replace
        )
    };
    let mut extras = Vec::new();
    if let Some(func) = step.replace_func.filter(|_| !is_case_only) {
        extras.push(title_case_label(func).to_owned());
    }
    if let Some(ident) = step.src_ident.as_deref().filter(|s| !s.is_empty()) {
        extras.push(format!("src:{ident}"));
    }
    if let Some(ident) = step.dst_ident.as_deref().filter(|s| !s.is_empty()) {
        extras.push(format!("dst:{ident}"));
    }
    if step.regex && step.split_result {
        extras.push("split".into());
    }
    if !extras.is_empty() {
        text.push_str(&format!(" ({})", extras.join(", ")));
    }
    text
}

fn bulk_field_display_name(
    key: &str,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> String {
    if key == SR_TEMPLATE_FIELD {
        return "Template".to_owned();
    }
    if let Some((_, label)) = SR_BUILTIN_FIELDS.iter().find(|(k, _)| *k == key) {
        return (*label).to_owned();
    }
    custom_cols
        .iter()
        .find(|c| c.key == key)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| key.trim_start_matches('#').to_owned())
}

impl State {
    pub(crate) fn matches_scope_label(&self) -> String {
        let count = self.matches.len();
        let on_device = self.on_device_only && self.devices.is_connected();
        let has_search_or_tags = !self.query.text.trim().is_empty() || !self.tag_filters.is_empty();
        if let Some(vl) = &self.active_virtual_library {
            format!("Virtual library “{vl}” ({count})")
        } else if !has_search_or_tags {
            if on_device {
                format!("On device ({count})")
            } else {
                format!("Entire library ({count})")
            }
        } else {
            format!("Current search ({count})")
        }
    }

    pub(crate) fn bulk_target_ids(&self) -> (Vec<i64>, String) {
        let Some(lib) = &self.library else {
            return (Vec::new(), "No library open".into());
        };
        if !self.selected_books.is_empty() {
            // Preserve the currently displayed sort order (`self.matches`) so
            // Auto-number series numbers books in the order the user sees them,
            // appending any checked books outside the current filter afterward.
            let mut ids: Vec<i64> = self
                .matches
                .iter()
                .map(|&i| lib.books[i].id)
                .filter(|id| self.selected_books.contains(id))
                .collect();
            let seen: BTreeSet<i64> = ids.iter().copied().collect();
            for b in &lib.books {
                if self.selected_books.contains(&b.id) && !seen.contains(&b.id) {
                    ids.push(b.id);
                }
            }
            let label = format!("Selected books ({})", ids.len());
            return (ids, label);
        }
        let ids: Vec<i64> = self.matches.iter().map(|&i| lib.books[i].id).collect();
        (ids, self.matches_scope_label())
    }

    pub(crate) fn open_bulk_editor(&mut self) {
        self.open_tools();
        self.set_tools_tab(crate::tools::Tab::Bulk);
    }

    pub(crate) fn add_tr_rule(&mut self) {
        let rule = self.tools.bulk.current_tr_rule();
        let target = self.tools.bulk.tr_target;
        if let Err(err) = validate_tr_rule(&rule, target) {
            self.set_error(err);
            return;
        }
        self.tools.bulk.tr_rules_for_mut(target).push(rule);
        self.tools.bulk.tr_query = TextEdit::new("");
        self.tools.bulk.tr_replace = TextEdit::new("");
        self.clear_message();
    }

    pub(crate) fn add_sr_step(&mut self) {
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let step = self.tools.bulk.current_sr_step();
        if let Err(err) = validate_sr_step_for_columns(&step, custom_cols) {
            self.set_error(err);
            return;
        }
        if let Some(idx) = self.tools.bulk.sr_editing_step
            && idx < self.tools.bulk.sr_steps.len()
        {
            self.tools.bulk.sr_steps[idx] = step;
        } else {
            self.tools.bulk.sr_steps.push(step);
        }
        self.tools.bulk.sr_editing_step = None;
        self.tools.bulk.clear_sr_draft_pattern();
        self.tools.bulk.clear_sr_preview();
        self.clear_message();
    }

    pub(crate) fn load_sr_preset(&mut self, name: &str) {
        let Some(found) = self
            .tools
            .bulk
            .sr_saved_queries
            .iter()
            .find(|q| q.name == name)
            .cloned()
        else {
            return;
        };
        let valid_src_custom: BTreeSet<String> = self
            .library
            .as_ref()
            .map(|l| {
                l.custom_columns
                    .iter()
                    .filter(|c| is_sr_source_custom(c))
                    .map(|c| c.key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let valid_dest_custom: BTreeSet<String> = self
            .library
            .as_ref()
            .map(|l| {
                l.custom_columns
                    .iter()
                    .filter(|c| c.editable)
                    .map(|c| c.key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut step = found.step;
        let mut missing = Vec::new();
        if step.field.starts_with('#') && !valid_src_custom.contains(&step.field) {
            missing.push(step.field.clone());
            step.field = "title".into();
        }
        let field_readonly = step.field == SR_TEMPLATE_FIELD
            || (step.field.starts_with('#') && !valid_dest_custom.contains(&step.field));
        if let Some(dest) = &step.destination
            && dest.starts_with('#')
            && !valid_dest_custom.contains(dest)
        {
            if !missing.contains(dest) {
                missing.push(dest.clone());
            }
            step.destination = field_readonly.then(|| "title".into());
        } else if field_readonly
            && step
                .destination
                .as_deref()
                .is_none_or(|d| d.trim().is_empty())
        {
            step.destination = Some("title".into());
        }
        self.tools.bulk.sr_selected_preset = Some(found.name.clone());
        self.tools.bulk.sr_preset_name = TextEdit::new(&found.name);
        self.tools.bulk.load_sr_step(&step);
        if !missing.is_empty() {
            self.set_info(format!(
                "Loaded preset “{}”, but custom {} {} not available in this library and {} reset.",
                found.name,
                if missing.len() == 1 {
                    "column"
                } else {
                    "columns"
                },
                missing.join(", "),
                if missing.len() == 1 { "was" } else { "were" }
            ));
        } else {
            self.clear_message();
        }
    }

    pub(crate) fn append_selected_sr_preset(&mut self) {
        let Some(name) = self.tools.bulk.sr_selected_preset.clone() else {
            return;
        };
        let Some(step) = self
            .tools
            .bulk
            .sr_saved_queries
            .iter()
            .find(|q| q.name == name)
            .map(|q| q.step.clone())
        else {
            return;
        };
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let valid_src_custom: BTreeSet<&str> = custom_cols
            .iter()
            .filter(|c| is_sr_source_custom(c))
            .map(|c| c.key.as_str())
            .collect();
        let valid_dest_custom: BTreeSet<&str> = custom_cols
            .iter()
            .filter(|c| c.editable)
            .map(|c| c.key.as_str())
            .collect();
        if step.field.starts_with('#') && !valid_src_custom.contains(step.field.as_str()) {
            self.set_error(format!(
                "Preset “{name}” references custom column “{}”, which does not exist in this library.",
                step.field
            ));
            return;
        }
        let eff_dest = step
            .destination
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(step.field.as_str());
        if eff_dest.starts_with('#') && !valid_dest_custom.contains(eff_dest) {
            self.set_error(format!(
                "Preset “{name}” writes to custom column “{eff_dest}”, which is not editable in this library."
            ));
            return;
        }
        if let Err(err) = validate_sr_step_for_columns(&step, custom_cols) {
            self.set_error(err);
            return;
        }
        self.tools.bulk.sr_steps.push(step);
        self.tools.bulk.clear_sr_preview();
        self.clear_message();
    }

    pub(crate) fn save_sr_preset(&mut self) {
        if self.busy {
            return;
        }
        let name = self.tools.bulk.sr_preset_name.text.trim().to_owned();
        if name.is_empty() {
            self.set_error("Enter a name to save this search & replace preset.");
            return;
        }
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let step = self.tools.bulk.current_sr_step();
        if let Err(err) = validate_sr_step_for_columns(&step, custom_cols) {
            self.set_error(err);
            return;
        }
        // Keep shared Calibre `search_replace_queries.json` presets compatible with Calibre v9.21.0.
        if step.replace_func == Some(TitleCase::SwapCase) {
            self.set_error(
                "Calibre search & replace presets do not support Swap case; choose another case transform.",
            );
            return;
        }
        let eff_dest = step
            .destination
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(step.field.as_str());
        if eff_dest == "identifiers"
            && step
                .dst_ident
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            self.set_error(
                "Enter a destination identifier type (or '*' when searching another field) to save a Calibre-compatible preset.",
            );
            return;
        }
        if !step.regex {
            let readonly_src = step.field == SR_TEMPLATE_FIELD
                || custom_cols
                    .iter()
                    .find(|c| c.key == step.field)
                    .is_some_and(|c| !c.editable);
            if step.search.is_empty() {
                self.set_error(
                    "Enter a Search for pattern (or enable Regular expression) to save a Calibre-compatible preset.",
                );
                return;
            }
            if readonly_src || eff_dest != step.field || step.mode != ReplaceMode::Replace {
                self.set_error(
                    "Enable Regular expression mode to save a preset using templates, composite sources, separate destinations, or Prepend/Append.",
                );
                return;
            }
        }
        if !self.tools.bulk.sr_saved_loaded {
            self.tools.bulk.reload_sr_presets();
        }
        let mut next = self.tools.bulk.sr_saved_queries.clone();
        let needle = name.to_lowercase();
        if let Some(existing) = next.iter_mut().find(|q| q.name.to_lowercase() == needle) {
            existing.name = name.clone();
            existing.step = step;
        } else {
            next.push(SavedSearchReplace {
                name: name.clone(),
                step,
            });
        }
        next.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.name.cmp(&b.name))
        });
        let msg = format!("Saved search & replace preset “{name}”.");
        self.run("Saving search & replace preset…", move || {
            bulk::save_search_replace_queries(&next).map_err(|e| e.to_string())?;
            Ok(Update::BulkSrQueriesSaved(next, Some(name), msg))
        });
    }

    pub(crate) fn delete_sr_preset(&mut self) {
        if self.busy {
            return;
        }
        let Some(name) = self.tools.bulk.sr_selected_preset.clone() else {
            return;
        };
        let mut next = self.tools.bulk.sr_saved_queries.clone();
        let before = next.len();
        next.retain(|q| q.name != name);
        if next.len() == before {
            return;
        }
        let msg = format!("Deleted search & replace preset “{name}”.");
        self.run("Deleting search & replace preset…", move || {
            bulk::save_search_replace_queries(&next).map_err(|e| e.to_string())?;
            Ok(Update::BulkSrQueriesSaved(next, None, msg))
        });
    }

    pub(crate) fn preview_bulk_sr(&mut self) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        if let Err(err) = self.tools.bulk.validate_series_numbering() {
            self.tools.bulk.clear_sr_preview();
            self.set_error(err);
            return;
        }
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let steps = self.tools.bulk.collect_sr_steps();
        if steps.is_empty() {
            self.tools.bulk.clear_sr_preview();
            self.set_error("Enter search text to preview search & replace.");
            return;
        }
        for step in &steps {
            if let Err(err) = validate_sr_step_for_columns(step, custom_cols) {
                self.tools.bulk.clear_sr_preview();
                self.set_error(err);
                return;
            }
        }
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.set_error("Select or filter at least one book to preview changes.");
            return;
        }
        let (spec, _) = self.tools.bulk.build_spec_with_columns(custom_cols);
        let multi_step = spec.search_replace_steps.len() > 1;
        self.run("Previewing search & replace…", move || {
            if multi_step {
                let rows = bulk::preview_search_replace_steps(&root, &ids, &spec, 6)
                    .map_err(|e| e.to_string())?;
                Ok(Update::BulkSrPreview(Vec::new(), rows))
            } else {
                let rows = bulk::preview_search_replace_for_edit(&root, &ids, &spec, 6)
                    .map_err(|e| e.to_string())?;
                Ok(Update::BulkSrPreview(rows, Vec::new()))
            }
        });
    }

    pub(crate) fn preview_bulk_edit(&mut self) {
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.set_error("Select or filter at least one book before reviewing changes.");
            return;
        }
        if let Err(err) = self.tools.bulk.validate_series_numbering() {
            self.set_error(err);
            return;
        }
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let (spec, summary) = self.tools.bulk.build_spec_with_columns(custom_cols);
        if summary.is_empty() {
            self.set_error("Enter at least one change before reviewing.");
            return;
        }
        for (target, rules) in [
            (TransformTarget::Tags, &spec.transform_tags),
            (TransformTarget::Authors, &spec.transform_authors),
            (TransformTarget::Publisher, &spec.transform_publisher),
            (TransformTarget::Series, &spec.transform_series),
        ] {
            for rule in rules {
                if let Err(err) = validate_tr_rule(rule, target) {
                    self.set_error(err);
                    return;
                }
            }
        }
        for step in &spec.search_replace_steps {
            if let Err(err) = validate_sr_step_for_columns(step, custom_cols) {
                self.set_error(err);
                return;
            }
        }
        self.tools.bulk.confirm = Some((ids, spec, summary));
        self.clear_message();
    }

    pub(crate) fn apply_bulk_edit(&mut self) {
        if self.busy {
            return;
        }
        let (Some(root), Some((ids, spec, _))) = (self.root(), self.tools.bulk.confirm.take())
        else {
            return;
        };
        self.run("Applying bulk metadata changes…", move || {
            let report = bulk::apply(&root, &ids, &spec).map_err(|e| e.to_string())?;
            let (msg, level) = if report.errors.is_empty() {
                let level = if report.updated == 0 {
                    theme::StatusLevel::Info
                } else {
                    theme::StatusLevel::Success
                };
                (
                    format!(
                        "Updated {}.",
                        theme::plural(report.updated, "book", "books")
                    ),
                    level,
                )
            } else {
                (
                    format!(
                        "Updated {} with {}: {}.",
                        theme::plural(report.updated, "book", "books"),
                        theme::plural(report.errors.len(), "error", "errors"),
                        report.errors.join("; ")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}
