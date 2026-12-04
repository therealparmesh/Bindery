//! Fetch original formats and companion metadata from an upstream or Rust server.
use super::{Remote, Result};
use serde_json::Value;
use std::{fs, io::Read, path::Path};

impl Remote {
    // The stock server wraps original file bytes in a MessagePack result map.
    // Copy the binary value directly to the staged output, including large PDFs and comics.
    fn copy_export_format(&self, id: i64, fmt: &str, dest: &Path) -> Result<()> {
        let mut response = self.binary_request(
            "export",
            vec![
                "fmt".into(),
                id.into(),
                fmt.to_uppercase().into(),
                rmpv::Value::Nil,
            ],
        )?;
        let mut reader = response.body_mut().as_reader();
        let mut output = fs::File::create(dest)?;
        fn integer(r: &mut impl Read, width: usize) -> Result<u32> {
            let mut bytes = [0; 4];
            r.read_exact(&mut bytes[4 - width..])?;
            Ok(u32::from_be_bytes(bytes))
        }
        let pairs = match integer(&mut reader, 1)? {
            n @ 0x80..=0x8f => n - 0x80,
            0xde => integer(&mut reader, 2)?,
            0xdf => integer(&mut reader, 4)?,
            _ => return Err("Invalid export response".into()),
        };
        let mut found = false;
        for _ in 0..pairs {
            let key = rmpv::decode::read_value_with_max_depth(&mut (&mut reader).take(1024), 4)?;
            if key.as_str() == Some("result") {
                let size = match integer(&mut reader, 1)? {
                    0xc4 => integer(&mut reader, 1)?,
                    0xc5 => integer(&mut reader, 2)?,
                    0xc6 => integer(&mut reader, 4)?,
                    0xc0 => return Err(format!("No {fmt} format in book {id}").into()),
                    _ => return Err("Invalid binary format response".into()),
                };
                if std::io::copy(&mut (&mut reader).take(u64::from(size)), &mut output)?
                    != u64::from(size)
                {
                    return Err("Incomplete format download".into());
                }
                found = true;
            } else {
                let value = rmpv::decode::read_value_with_max_depth(
                    &mut (&mut reader).take(1024 * 1024),
                    16,
                )?;
                if key.as_str() == Some("err")
                    && let Some(err) = value.as_str()
                {
                    return Err(err.to_owned().into());
                }
            }
        }
        if !found {
            return Err("Missing export result".into());
        }
        Ok(())
    }
    pub(super) fn export_book(&self, command: &crate::disk_export::Command, id: i64) -> Result<()> {
        use calibre_catalogue::{conversion, export::Destination};
        use rmpv::Value as V;
        let opts = &command.options;
        let mut m = self.book(id)?;
        if let Some(fields) = m["user_metadata"].as_object().cloned() {
            for (key, field) in fields {
                m[&key] = field["#value#"].clone();
                if field["datatype"] == "series" {
                    m[format!("{key}_index")] = field["#extra#"].clone();
                }
            }
        }
        let dest = Destination::new(&command.out, &m, id, opts)?;
        let cover = if opts.cover {
            let result = self.binary_command("export", vec!["cover".into(), id.into()])?;
            match result {
                V::Nil => None,
                V::Binary(bytes) => Some(bytes),
                _ => return Err("Invalid cover response".into()),
            }
        } else {
            None
        };
        let opf = if opts.opf {
            Some(
                self.get(self.endpoint(&["get", "opf", &id.to_string()])?)?
                    .call()?
                    .body_mut()
                    .with_config()
                    .limit(32 * 1024 * 1024)
                    .read_to_vec()?,
            )
        } else {
            None
        };
        let setup = if opts.extra_files || opts.update {
            self.binary_command(
                "export",
                vec!["setup".into(), id.into(), opts.formats.as_str().into()],
            )?
        } else {
            V::Nil
        };
        let boards = if opts.update {
            rmpv::ext::from_value::<Value>(setup[1].clone())?
        } else {
            Value::Null
        };
        dest.companions(cover.as_deref(), opf.as_deref())?;
        if opts.extra_files {
            self.export_data_files(&dest.directory, id, &setup[1]["extra_files_for_export"])?;
        }
        for f in m["formats"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|f| opts.includes(f))
        {
            dest.format(f, |p| {
                self.copy_export_format(id, f, p)?;
                if opts.update && conversion::can_embed(p) {
                    let written =
                        calibre_catalogue::plugboard::apply(&m, &boards, f, "save_to_disk")?;
                    conversion::embed_export(&written, p, cover.as_deref())?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}
