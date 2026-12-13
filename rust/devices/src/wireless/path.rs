//! Filename and path budget advertised by the SmartDevice client.
use crate::TransferBook;
use std::io;

/// Preview the client-relative path before applying UUID overwrite policy.
pub fn upload(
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
    let name = book.upload_name(template, use_subdirs, true, budget)?;
    crate::folder::fit_name(&name, budget)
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
        // Recorded with SMART_DEVICE_APP._create_upload_path on calibre 9.20.
        assert_eq!(out, "News/Daily Chronicle_2025-7-4.epub");
        let mut book = book;
        book.metadata["tags"] = json!(["/Events", "News"]);
        assert_eq!(
            upload(&book, "{title}", true, 40).unwrap(),
            "Events/Daily Chronicle_2025-7-4.epub"
        );
        book.metadata["tags"] = json!(["Newsletters"]);
        assert_eq!(
            upload(&book, "{title}", true, 40).unwrap(),
            "News/Daily Chronicle.epub"
        );
    }

    #[test]
    fn shorten_strips_trailing_periods_and_spaces_from_directory_components() {
        let parts = vec![
            "Author Name ....   ".repeat(6),
            "Title Of Book.epub".to_owned(),
        ];
        let parts = crate::folder::fit_path(40, &parts).unwrap();
        assert!(!parts[0].ends_with('.'));
        assert!(!parts[0].ends_with(' '));
        assert!(!parts[0].is_empty());
    }

    #[test]
    fn shortened_handles_multibyte_utf8_without_panicking() {
        let s = "日本語タイトルの長いブック名テスト";
        let out = crate::folder::fit_name(s, 10).unwrap();
        assert!(out.len() < s.len());
        assert!(out.is_char_boundary(out.len()));
    }

    #[test]
    fn shorten_preserves_multibyte_utf8_with_extension() {
        let parts = vec!["あいうえお.epub".to_owned()];
        let parts = crate::folder::fit_path(8, &parts).unwrap();
        assert!(parts[0].len() <= 14);
        assert!(parts[0].starts_with('あ'));
        assert!(parts[0].ends_with(".epub"));
    }
}
