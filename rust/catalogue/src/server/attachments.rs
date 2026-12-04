//! The stock RPC receives file contents as a MessagePack binary in a [path, contents] pair.
use crate::{Result, data_files::BookData};
use rmpv::Value as V;
use std::path::Path;

pub(super) fn upload(v: &V) -> Result<&[u8]> {
    let [_, V::Binary(v)] = v.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err("Invalid file upload".into());
    };
    Ok(v)
}

pub(super) fn execute(root: &Path, args: &[V]) -> V {
    let result: Result<V> = (|| {
        let [action, book, fields @ ..] = args else {
            return Err("Invalid data file arguments".into());
        };
        let action = action.as_str().ok_or("Invalid data file action")?;
        let book = book.as_i64().ok_or("Invalid book ID")?;
        let store = BookData::open(root, book)?;
        let bad = || format!("Invalid arguments for: {action}");
        let text = |i: usize| fields[i].as_str().ok_or_else(bad);
        let flag = |i: usize| fields[i].as_bool().ok_or_else(bad);
        match (action, fields.len()) {
            ("list", 0) => {
                return Ok(V::Array(
                    store
                        .list()?
                        .into_iter()
                        .map(|entry| {
                            V::Map(vec![
                                ("name".into(), entry.name.into()),
                                ("size".into(), entry.size.into()),
                                ("mtime".into(), entry.mtime.into()),
                            ])
                        })
                        .collect(),
                ));
            }
            ("add", 3) => store.add(text(0)?, upload(&fields[1])?, flag(2)?)?,
            ("get", 2) => {
                let mut data = Vec::new();
                store.get(text(0)?, &mut data)?;
                return Ok(V::Binary(data));
            }
            ("rename", 3) => store.rename(text(0)?, text(1)?, flag(2)?)?,
            ("remove", 2) => store.remove(text(0)?, flag(1)?)?,
            _ => return Err(bad().into()),
        }
        Ok(V::Nil)
    })();
    match result {
        Ok(v) => V::Array(vec![true.into(), v]),
        Err(e) => V::Array(vec![false.into(), e.to_string().into()]),
    }
}
