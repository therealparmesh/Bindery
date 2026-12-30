//! Read General Program Mode templates from this library's own preferences.
use super::{Result, syntax};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

pub(super) enum LibrarySnapshot<'a> {
    Borrowed(&'a crate::library::Library),
    Owned(Box<crate::library::Library>),
}

impl Deref for LibrarySnapshot<'_> {
    type Target = crate::library::Library;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(lib) => lib,
            Self::Owned(lib) => lib,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Stored {
    programs: Arc<BTreeMap<String, std::result::Result<syntax::Expr, String>>>,
    root: Option<PathBuf>,
    full_snapshot: Arc<OnceLock<std::result::Result<crate::library::Library, String>>>,
    composite_snapshot: Arc<OnceLock<std::result::Result<crate::library::Library, String>>>,
    allow_database_in_composite: bool,
    pub(super) in_composite: bool,
    cache_in_tx: bool,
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
            cache_in_tx: false,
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
    pub(crate) fn for_batch(&self) -> Self {
        Self {
            programs: Arc::clone(&self.programs),
            root: self.root.clone(),
            full_snapshot: Default::default(),
            composite_snapshot: Default::default(),
            allow_database_in_composite: self.allow_database_in_composite,
            in_composite: self.in_composite,
            cache_in_tx: true,
        }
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
    pub(super) fn library(
        &self,
        name: &str,
        db: Option<&Connection>,
    ) -> Result<LibrarySnapshot<'_>> {
        self.check_database_access(name)?;
        self.library_snapshot(db)
    }
    pub(super) fn library_for_virtual_libraries(
        &self,
        db: Option<&Connection>,
    ) -> Result<LibrarySnapshot<'_>> {
        self.library_snapshot(db)
    }
    fn library_snapshot(&self, db: Option<&Connection>) -> Result<LibrarySnapshot<'_>> {
        let snapshot = if self.in_composite {
            &self.composite_snapshot
        } else {
            &self.full_snapshot
        };
        if let Some(conn) = db
            && !conn.is_autocommit()
        {
            let conn_root = conn
                .path()
                .and_then(|p| Path::new(p).parent())
                .map(Path::to_owned);
            let root = self
                .root
                .as_deref()
                .or(conn_root.as_deref())
                .ok_or("No open library")?;
            let read_only = conn.is_readonly(rusqlite::MAIN_DB).unwrap_or(false);
            if self.cache_in_tx || read_only {
                return snapshot
                    .get_or_init(|| {
                        crate::library::Library::read_from_conn(conn, root, !self.in_composite)
                            .map_err(|e| e.to_string())
                    })
                    .as_ref()
                    .map(LibrarySnapshot::Borrowed)
                    .map_err(|e| e.clone().into());
            }
            let live = crate::library::Library::read_from_conn(conn, root, !self.in_composite)?;
            return Ok(LibrarySnapshot::Owned(Box::new(live)));
        }
        let root = self.root.as_deref().ok_or("No open library")?;
        snapshot
            .get_or_init(|| {
                crate::library::Library::read(root, !self.in_composite).map_err(|e| e.to_string())
            })
            .as_ref()
            .map(LibrarySnapshot::Borrowed)
            .map_err(|e| e.clone().into())
    }
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }
    pub(super) fn get(&self, name: &str) -> Option<&std::result::Result<syntax::Expr, String>> {
        self.programs.get(name)
    }
}
