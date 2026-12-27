//! Read General Program Mode templates from this library's own preferences.
use super::{Result, syntax};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

#[derive(Clone, Debug, Default)]
pub struct Stored {
    programs: Arc<BTreeMap<String, std::result::Result<syntax::Expr, String>>>,
    root: Option<PathBuf>,
    full_snapshot: Arc<OnceLock<std::result::Result<crate::library::Library, String>>>,
    composite_snapshot: Arc<OnceLock<std::result::Result<crate::library::Library, String>>>,
    allow_database_in_composite: bool,
    pub(super) in_composite: bool,
}
impl Stored {
    pub fn read(db: &Connection) -> Result<Self> {
        let pref = db
            .query_row(
                "SELECT val FROM preferences WHERE key='user_template_functions'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let mut programs = BTreeMap::new();
        if let Some(pref) = pref {
            let defs: Value = serde_json::from_str(&pref)?;
            for d in defs.as_array().into_iter().flatten() {
                if let (Some(name), Some(source)) = (
                    d[0].as_str(),
                    d[3].as_str().and_then(|s| s.strip_prefix("program:")),
                ) {
                    programs.insert(
                        name.to_owned(),
                        syntax::parse(source).map_err(|e| e.to_string()),
                    );
                }
            }
        }
        Ok(Self {
            programs: programs.into(),
            root: db
                .path()
                .and_then(|p| Path::new(p).parent())
                .map(Path::to_owned),
            full_snapshot: Default::default(),
            composite_snapshot: Default::default(),
            allow_database_in_composite: crate::preferences::read_tweaks()
                .get("allow_template_database_functions_in_composites")
                == Some(&Value::Bool(true)),
            in_composite: false,
        })
    }
    pub fn for_library(root: &Path) -> Result<Self> {
        Self::read(&crate::connect_read(root)?)
    }
    pub(crate) fn for_composite(&self) -> Self {
        let mut copy = self.clone();
        copy.in_composite = true;
        copy
    }
    pub(super) fn is_in_composite(&self) -> bool {
        self.in_composite
    }
    #[cfg(test)]
    pub(super) fn allow_db_in_composite(&mut self) {
        self.allow_database_in_composite = true;
    }
    pub(super) fn check_database_access(&self, name: &str) -> Result<()> {
        if self.in_composite && !self.allow_database_in_composite {
            return Err(
                format!("The {name}() function cannot be used in a composite column").into(),
            );
        }
        Ok(())
    }
    pub(super) fn library(&self, name: &str) -> Result<&crate::library::Library> {
        self.check_database_access(name)?;
        self.library_snapshot()
    }
    pub(super) fn library_for_virtual_libraries(&self) -> Result<&crate::library::Library> {
        self.library_snapshot()
    }
    fn library_snapshot(&self) -> Result<&crate::library::Library> {
        let root = self.root.as_deref().ok_or("No open library")?;
        let snapshot = if self.in_composite {
            &self.composite_snapshot
        } else {
            &self.full_snapshot
        };
        snapshot
            .get_or_init(|| {
                crate::library::Library::read(root, !self.in_composite).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| e.clone().into())
    }
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }
    pub(super) fn get(&self, name: &str) -> Option<&std::result::Result<syntax::Expr, String>> {
        self.programs.get(name)
    }
}
