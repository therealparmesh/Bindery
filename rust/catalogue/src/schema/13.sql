DROP TABLE IF EXISTS metadata_dirtied;
CREATE TABLE metadata_dirtied(id INTEGER PRIMARY KEY,
                     book INTEGER NOT NULL,
                     UNIQUE(book));
INSERT INTO metadata_dirtied (book) SELECT id FROM books;
