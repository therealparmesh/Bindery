-- GPL-3.0-only. Adapted from calibre 9.20.0, DB.create_custom_column.
CREATE TABLE {table}(
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    value {dt} NOT NULL {collate},
    link TEXT NOT NULL DEFAULT "",
    UNIQUE(value));
CREATE INDEX {table}_idx ON {table} (value {collate});
CREATE TABLE {lt}(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    book INTEGER NOT NULL,
    value INTEGER NOT NULL,
    {s_index}
    UNIQUE(book, value)
    );
CREATE INDEX {lt}_aidx ON {lt} (value);
CREATE INDEX {lt}_bidx ON {lt} (book);
CREATE TRIGGER fkc_update_{lt}_a
        BEFORE UPDATE OF book ON {lt}
        BEGIN
            SELECT CASE
                WHEN (SELECT id from books WHERE id=NEW.book) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: book not in books')
            END;
        END;
CREATE TRIGGER fkc_update_{lt}_b
        BEFORE UPDATE OF author ON {lt}
        BEGIN
            SELECT CASE
                WHEN (SELECT id from {table} WHERE id=NEW.value) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: value not in {table}')
            END;
        END;
CREATE TRIGGER fkc_insert_{lt}
        BEFORE INSERT ON {lt}
        BEGIN
            SELECT CASE
                WHEN (SELECT id from books WHERE id=NEW.book) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: book not in books')
                WHEN (SELECT id from {table} WHERE id=NEW.value) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: value not in {table}')
            END;
        END;
CREATE TRIGGER fkc_delete_{lt}
        AFTER DELETE ON {table}
        BEGIN
            DELETE FROM {lt} WHERE value=OLD.id;
        END;

CREATE VIEW tag_browser_{table} AS SELECT
    id,
    value,
    (SELECT COUNT(id) FROM {lt} WHERE value={table}.id) count,
    (SELECT AVG(r.rating)
     FROM {lt},
          books_ratings_link as bl,
          ratings as r
     WHERE {lt}.value={table}.id and bl.book={lt}.book and
           r.id = bl.rating and r.rating <> 0) avg_rating,
    value AS sort
FROM {table};

CREATE VIEW tag_browser_filtered_{table} AS SELECT
    id,
    value,
    (SELECT COUNT({lt}.id) FROM {lt} WHERE value={table}.id AND
    books_list_filter(book)) count,
    (SELECT AVG(r.rating)
     FROM {lt},
          books_ratings_link as bl,
          ratings as r
     WHERE {lt}.value={table}.id AND bl.book={lt}.book AND
           r.id = bl.rating AND r.rating <> 0 AND
           books_list_filter(bl.book)) avg_rating,
    value AS sort
FROM {table};
