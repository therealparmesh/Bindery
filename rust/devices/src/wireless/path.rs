//! Filename and path budget advertised by the SmartDevice client.
use crate::TransferBook;
use std::io;

/// The formatter produces ASCII components before the length calculation.
fn shortened(s: &str, delta: usize) -> String {
    let keep = s.len().saturating_sub(delta) / 2;
    if keep == 0 {
        s.to_owned()
    } else {
        format!("{}{}", &s[..keep], &s[s.len() - keep..])
    }
}
fn shorten(parts: &mut [String], limit: usize, extension: bool) -> io::Result<()> {
    let unit = if cfg!(any(target_os = "macos", windows)) {
        2
    } else {
        1
    };
    let bom = if unit == 2 { 2 } else { 0 };
    for part in parts.iter_mut() {
        while part.len() * unit + bom > 254 {
            let excess = part.len() * unit + bom - 254;
            *part = shortened(part, (excess / 2).max(2));
        }
    }
    let original = parts.join("/").len();
    if original <= limit {
        return Ok(());
    }
    let mut extra = original - limit;
    let mut protect_ext = extension;
    while extra <= original + 2 {
        let last = parts.len().saturating_sub(1);
        let candidate: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let delta = (part.len() * extra).div_ceil(original);
                if delta > part.len() {
                    return if i == last {
                        part.chars().take(1).collect()
                    } else {
                        String::new()
                    };
                }
                let (stem, ext) = if i == last && protect_ext {
                    part.rfind('.')
                        .filter(|&i| i > 0)
                        .map_or((part.as_str(), ""), |i| part.split_at(i))
                } else {
                    (part.as_str(), "")
                };
                let mut name = shortened(stem, delta);
                if ext != "." {
                    name.push_str(ext);
                }
                if i == last && protect_ext && name.starts_with('.') {
                    name.insert(0, part.as_bytes()[0] as char);
                }
                if name.trim().is_empty() {
                    part.trim().chars().next().unwrap_or('x').to_string()
                } else {
                    name.trim().to_owned()
                }
            })
            .collect();
        if candidate.join("/").len() <= limit {
            parts.clone_from_slice(&candidate);
            return Ok(());
        }
        extra += 2;
        protect_ext = true;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "The reader allows too few characters for this filename",
    ))
}
pub(super) fn upload(
    book: &TransferBook,
    template: &str,
    use_subdirs: bool,
    reserved: usize,
) -> io::Result<String> {
    let budget = 250usize
        .checked_sub(40 + reserved.min(250))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid path length advertised by reader",
            )
        })?;
    let id = &book.metadata["application_id"];
    let id_len = if id.is_null() {
        0
    } else {
        id.as_str().map_or_else(|| id.to_string().len(), str::len)
    };
    let mut parts = book.template_components(template, None)?;
    shorten(&mut parts, budget.saturating_sub(id_len + 1), false)?;
    let name = parts
        .last_mut()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Empty wireless filename"))?;
    name.push('.');
    name.push_str(&book.format);
    if name.starts_with(['.', '_']) {
        name.replace_range(0..1, "x");
    }
    let file = name.clone();
    if let Some(category) = book.metadata["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str())
        .find(|t| t.starts_with('/'))
    {
        parts = category
            .split('/')
            .filter(|c| !c.trim().is_empty())
            .map(|s| crate::folder::wireless_component(s))
            .filter(|s| !s.is_empty())
            .collect();
        parts.push(file);
    }
    if !use_subdirs {
        parts.drain(..parts.len() - 1);
    }
    shorten(&mut parts, budget, true)?;
    Ok(parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/"))
}
