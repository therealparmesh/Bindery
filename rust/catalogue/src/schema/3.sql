DROP VIEW IF EXISTS meta;
CREATE VIEW meta AS
SELECT id, title,
       (SELECT concat(name) FROM authors WHERE authors.id IN (SELECT author from books_authors_link WHERE book=books.id)) authors,
       (SELECT name FROM publishers WHERE publishers.id IN (SELECT publisher from books_publishers_link WHERE book=books.id)) publisher,
       (SELECT rating FROM ratings WHERE ratings.id IN (SELECT rating from books_ratings_link WHERE book=books.id)) rating,
       timestamp,
       (SELECT MAX(uncompressed_size) FROM data WHERE book=books.id) size,
       (SELECT concat(name) FROM tags WHERE tags.id IN (SELECT tag from books_tags_link WHERE book=books.id)) tags,
       (SELECT text FROM comments WHERE book=books.id) comments,
       (SELECT name FROM series WHERE series.id IN (SELECT series FROM books_series_link WHERE book=books.id)) series,
       series_index,
       sort,
       author_sort,
       (SELECT concat(format) FROM data WHERE data.book=books.id) formats,
       isbn,
       path
FROM books;
