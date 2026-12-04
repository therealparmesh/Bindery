DROP VIEW IF EXISTS tag_browser_authors;
CREATE VIEW tag_browser_authors AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_authors_link WHERE author=authors.id) count
FROM authors;

DROP VIEW IF EXISTS tag_browser_tags;
CREATE VIEW tag_browser_tags AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_tags_link WHERE tag=tags.id) count
FROM tags;

DROP VIEW IF EXISTS tag_browser_publishers;
CREATE VIEW tag_browser_publishers AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_publishers_link WHERE publisher=publishers.id) count
FROM publishers;

DROP VIEW IF EXISTS tag_browser_series;
CREATE VIEW tag_browser_series AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_series_link WHERE series=series.id) count
FROM series;
