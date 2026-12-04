DROP TRIGGER IF EXISTS fkc_delete_books_authors_link;
CREATE TRIGGER fkc_delete_on_authors
BEFORE DELETE ON authors
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(id) FROM books_authors_link WHERE author=OLD.id) > 0
        THEN RAISE(ABORT, 'Foreign key violation: authors is still referenced')
    END;
END;
DELETE FROM authors WHERE (SELECT COUNT(id) FROM books_authors_link WHERE author=authors.id) < 1;

DROP TRIGGER IF EXISTS fkc_delete_books_publishers_link;
CREATE TRIGGER fkc_delete_on_publishers
BEFORE DELETE ON publishers
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(id) FROM books_publishers_link WHERE publisher=OLD.id) > 0
        THEN RAISE(ABORT, 'Foreign key violation: publishers is still referenced')
    END;
END;
DELETE FROM publishers WHERE (SELECT COUNT(id) FROM books_publishers_link WHERE publisher=publishers.id) < 1;

DROP TRIGGER IF EXISTS fkc_delete_books_tags_link;
CREATE TRIGGER fkc_delete_on_tags
BEFORE DELETE ON tags
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(id) FROM books_tags_link WHERE tag=OLD.id) > 0
        THEN RAISE(ABORT, 'Foreign key violation: tags is still referenced')
    END;
END;
DELETE FROM tags WHERE (SELECT COUNT(id) FROM books_tags_link WHERE tag=tags.id) < 1;

DROP TRIGGER IF EXISTS fkc_delete_books_series_link;
CREATE TRIGGER fkc_delete_on_series
BEFORE DELETE ON series
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(id) FROM books_series_link WHERE series=OLD.id) > 0
        THEN RAISE(ABORT, 'Foreign key violation: series is still referenced')
    END;
END;
DELETE FROM series WHERE (SELECT COUNT(id) FROM books_series_link WHERE series=series.id) < 1;
