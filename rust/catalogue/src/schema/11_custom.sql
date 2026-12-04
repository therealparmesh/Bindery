DROP VIEW IF EXISTS tag_browser_{table};
CREATE VIEW tag_browser_{table} AS SELECT
    id,
    value,
    (SELECT COUNT(id) FROM books_{table}_link WHERE value={table}.id) count,
    (SELECT AVG(r.rating)
     FROM books_{table}_link,
          books_ratings_link AS bl,
          ratings AS r
     WHERE books_{table}_link.value={table}.id AND bl.book=books_{table}_link.book AND
           r.id = bl.rating AND r.rating <> 0) avg_rating,
     value AS sort
FROM {table};

DROP VIEW IF EXISTS tag_browser_filtered_{table};
CREATE VIEW tag_browser_filtered_{table} AS SELECT
    id,
    value,
    (SELECT COUNT(books_{table}_link.id) FROM books_{table}_link WHERE value={table}.id AND
    books_list_filter(book)) count,
    (SELECT AVG(r.rating)
     FROM books_{table}_link,
          books_ratings_link AS bl,
          ratings AS r
     WHERE books_{table}_link.value={table}.id AND bl.book=books_{table}_link.book AND
           r.id = bl.rating AND r.rating <> 0 AND
           books_list_filter(bl.book)) avg_rating,
     value AS sort
FROM {table};
