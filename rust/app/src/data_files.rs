//! Calibredb book attachments, shared by local and remote command entry points.
use crate::{Result, flag, pop_value, remote::Remote};
use calibre_catalogue::data_files::{BookData, Entry, save_to};
use rmpv::Value as V;
use std::{fs, path::Path};

pub enum Backend<'a> {
    Local(&'a Path),
    Server(&'a Remote),
}
fn upload(path: &Path) -> Result<V> {
    Ok(V::Array(vec![
        path.file_name()
            .and_then(|p| p.to_str())
            .unwrap_or("file")
            .into(),
        V::Binary(fs::read(path)?),
    ]))
}
impl Backend<'_> {
    fn call(&self, action: &str, id: i64, fields: Vec<V>) -> Result<V> {
        let Self::Server(remote) = self else {
            return Err("Expected remote library".into());
        };
        let mut params = vec![action.into(), id.into()];
        params.extend(fields);
        let reply = remote.binary_command("data_files", params)?;
        if reply[0].as_bool() != Some(true) {
            return Err(reply[1]
                .as_str()
                .unwrap_or("Invalid response for data_files")
                .to_owned()
                .into());
        }
        Ok(reply[1].clone())
    }
}
pub fn run(backend: Backend<'_>, mut args: Vec<String>) -> Result<()> {
    let machine = flag(&mut args, &["--for-machine"]);
    let replace = flag(&mut args, &["--replace"]);
    let permanent = flag(&mut args, &["--permanent"]);
    let name = pop_value(&mut args, &["--name"])?;
    let output = pop_value(&mut args, &["--output"])?;
    let [action, id, operands @ ..] = args.as_slice() else {
        return Err("Specify the data file action and book ID".into());
    };
    let id: i64 = id.parse()?;
    let action = action.as_str();
    if machine && action != "list"
        || name.is_some() && action != "add"
        || output.is_some() && action != "get"
        || replace && !matches!(action, "add" | "get" | "rename")
        || permanent && action != "remove"
    {
        return Err("Invalid option for this data file action".into());
    }
    let local = match backend {
        Backend::Local(root) => Some(BookData::open(root, id)?),
        Backend::Server(_) => None,
    };
    match (action, operands) {
        ("list", []) => {
            let entries: Vec<Entry> = if let Some(book) = local {
                book.list()?
            } else {
                rmpv::ext::from_value(backend.call(action, id, vec![])?)?
            };
            if machine {
                println!("{}", serde_json::to_string_pretty(&entries)?)
            } else {
                for e in entries {
                    let name = e.name.replace(['\n', '\t'], " ");
                    println!("{name}\t{}\t{}", e.size, serde_json::to_string(&e.mtime)?);
                }
            }
        }
        ("add", [p]) => {
            let file = Path::new(p);
            let name = name
                .as_deref()
                .or_else(|| file.file_name()?.to_str())
                .ok_or("Invalid input filename")?;
            if let Some(book) = local {
                book.add(name, fs::File::open(file)?, replace)?;
            } else {
                backend.call(action, id, vec![name.into(), upload(file)?, replace.into()])?;
            }
        }
        ("get", [name]) => {
            let output = output.ok_or("Error: You must specify --output for the get action")?;
            let path = Path::new(&output);
            if let Some(book) = local {
                book.save(name, path, replace)?;
            } else {
                let reply = backend.call(action, id, vec![name.as_str().into(), V::Nil])?;
                let bytes = reply.as_slice().ok_or("Invalid data file download")?;
                save_to(&mut &bytes[..], path, replace)?;
            }
        }
        ("rename", [name, new_name]) => {
            if let Some(book) = local {
                book.rename(name, new_name, replace)?;
            } else {
                backend.call(
                    action,
                    id,
                    vec![
                        name.as_str().into(),
                        new_name.as_str().into(),
                        replace.into(),
                    ],
                )?;
            }
        }
        ("remove", [name]) => {
            if let Some(book) = local {
                book.remove(name, permanent)?;
            } else {
                backend.call(action, id, vec![name.as_str().into(), permanent.into()])?;
            }
        }
        _ => return Err(format!("Invalid arguments for: {action}").into()),
    }
    Ok(())
}

pub fn add_format(backend: Backend<'_>, mut args: Vec<String>) -> Result<()> {
    let replace = !flag(&mut args, &["--dont-replace"]);
    let extra = flag(&mut args, &["--as-extra-data-file"]);
    let [id, file] = args.as_slice() else {
        return Err("You must specify an id and an e-book file".into());
    };
    let id = id.parse::<i64>()?;
    let path = Path::new(file);
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid filename")?;
    let fmt = if extra {
        format!(".EXTRA_DATA_FILE:data/{filename}")
    } else {
        path.extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or("e-book file must have an extension")?
            .to_uppercase()
    };
    match backend {
        Backend::Local(root) if extra => {
            if !BookData::open(root, id)?.attach(filename, fs::File::open(path)?, replace)? {
                return Err(format!(
                    "An extra data file with the filename {filename} already exists"
                )
                .into());
            }
        }
        Backend::Local(root) => calibre_catalogue::attach_format(root, id, path, replace)?,
        Backend::Server(remote) => {
            let result = remote.binary_command(
                "add_format",
                vec![
                    id.into(),
                    upload(path)?,
                    fmt.as_str().into(),
                    replace.into(),
                ],
            )?;
            if result.as_bool() != Some(true) {
                return Err(if extra {
                    format!("An extra data file with the filename {filename} already exists")
                } else {
                    format!("A {fmt} file already exists for book: {id}, not replacing")
                }
                .into());
            }
        }
    }
    Ok(())
}
