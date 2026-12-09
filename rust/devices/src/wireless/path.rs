//! Filename and path budget advertised by the SmartDevice client.
use crate::TransferBook;
use std::io;

/// Shorten a path component from the middle while respecting UTF-8 char boundaries.
fn shortened(s: &str, delta: usize) -> String {
    let keep = s.len().saturating_sub(delta) / 2;
    let head = s.floor_char_boundary(keep);
    let tail = s.ceil_char_boundary(s.len().saturating_sub(keep));
    if head == 0 || tail >= s.len() || head >= tail {
        s.to_owned()
    } else {
        format!("{}{}", &s[..head], &s[tail..])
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
                        let first: String = part.chars().take(1).collect();
                        if protect_ext
                            && let Some(ext) = part
                                .rfind('.')
                                .filter(|&idx| idx > 0)
                                .map(|idx| &part[idx..])
                                .filter(|ext| *ext != ".")
                        {
                            format!("{first}{ext}")
                        } else {
                            first
                        }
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
                if i == last
                    && protect_ext
                    && name.starts_with('.')
                    && let Some(first) = part.chars().next()
                {
                    name.insert(0, first);
                }
                let trimmed = if i == last && protect_ext {
                    name.trim()
                } else {
                    name.trim().trim_end_matches([' ', '.'])
                };
                if trimmed.is_empty() {
                    let fallback = if i == last && protect_ext {
                        part.trim()
                    } else {
                        part.trim().trim_end_matches([' ', '.'])
                    };
                    fallback.chars().next().unwrap_or('x').to_string()
                } else {
                    trimmed.to_owned()
                }
            })
            .collect();
        if candidate.join("/").len() <= limit {
            parts.clone_from_slice(&candidate);
            return Ok(());
        }
        extra += 2;
        protect_ext = extension;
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
    let is_news = book.metadata["tags"]
        .as_array()
        .is_some_and(|tags| tags.iter().any(|t| t == "News"));
    if is_news {
        let title_raw = book.metadata["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown");
        let title = crate::folder::wireless_component(title_raw);
        let title = if title.is_empty() {
            "Unknown".to_owned()
        } else {
            title
        };
        let date = ["pubdate", "timestamp"]
            .into_iter()
            .find_map(|key| {
                let s = book.metadata[key].as_str()?;
                let b = s.as_bytes();
                if s == "None" || s.starts_with("0101-01-01") || b.len() < 10 {
                    return None;
                }
                if b[4] == b'-'
                    && b[7] == b'-'
                    && b[0..4].iter().all(u8::is_ascii_digit)
                    && b[5..7].iter().all(u8::is_ascii_digit)
                    && b[8..10].iter().all(u8::is_ascii_digit)
                {
                    Some(s[..10].to_owned())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string());
        parts = vec!["News".into(), format!("{title}_{date}.{}", book.format)];
    } else if let Some(category) = book.metadata["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str())
        .find(|t| t.starts_with('/'))
    {
        parts = category
            .split('/')
            .filter(|c| !c.trim().is_empty())
            .map(crate::folder::wireless_component)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn sample_book(meta: serde_json::Value) -> TransferBook {
        TransferBook {
            file: PathBuf::from("book.epub"),
            metadata: meta,
            format: "epub".into(),
            plugboards: serde_json::Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        }
    }

    #[test]
    fn news_tagged_books_route_to_news_folder_with_date() {
        let book = sample_book(json!({
            "title": "Daily Chronicle",
            "authors": ["News Bot"],
            "author_sort": "Bot, News",
            "tags": ["News"],
            "pubdate": "2025-07-04T00:00:00+00:00",
            "application_id": 7
        }));
        let out = upload(&book, "{title} - {authors} ({id})", true, 40).unwrap();
        assert_eq!(out, "News/Daily Chronicle_2025-07-04.epub");
    }

    #[test]
    fn shorten_strips_trailing_periods_and_spaces_from_directory_components() {
        let mut parts = vec![
            "Author Name ....   ".repeat(6),
            "Title Of Book.epub".to_owned(),
        ];
        shorten(&mut parts, 40, true).unwrap();
        assert!(!parts[0].ends_with('.'));
        assert!(!parts[0].ends_with(' '));
        assert!(!parts[0].is_empty());
    }

    #[test]
    fn shortened_handles_multibyte_utf8_without_panicking() {
        let s = "日本語タイトルの長いブック名テスト";
        let out = shortened(s, 7);
        assert!(out.len() < s.len());
        assert!(out.is_char_boundary(out.len()));
    }

    #[test]
    fn shorten_preserves_multibyte_utf8_with_extension() {
        let mut parts = vec!["あいうえお.epub".to_owned()];
        shorten(&mut parts, 14, true).unwrap();
        assert!(parts[0].len() <= 14);
        assert!(parts[0].starts_with('あ'));
        assert!(parts[0].ends_with(".epub"));
    }
}
