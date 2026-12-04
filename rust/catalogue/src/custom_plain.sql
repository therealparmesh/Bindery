-- GPL-3.0-only. Adapted from calibre 9.20.0, DB.create_custom_column.
CREATE TABLE {table}(
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    book  INTEGER,
    value {dt} NOT NULL {collate},
    UNIQUE(book));
CREATE INDEX {table}_idx ON {table} (book);
CREATE TRIGGER fkc_insert_{table}
        BEFORE INSERT ON {table}
        BEGIN
            SELECT CASE
                WHEN (SELECT id from books WHERE id=NEW.book) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: book not in books')
            END;
        END;
CREATE TRIGGER fkc_update_{table}
        BEFORE UPDATE OF book ON {table}
        BEGIN
            SELECT CASE
                WHEN (SELECT id from books WHERE id=NEW.book) IS NULL
                THEN RAISE(ABORT, 'Foreign key violation: book not in books')
            END;
        END;
