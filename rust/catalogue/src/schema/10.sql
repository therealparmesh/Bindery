DROP VIEW IF EXISTS tag_browser_authors;
CREATE VIEW tag_browser_authors AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_authors_link WHERE author=authors.id) count
FROM authors;
DROP VIEW IF EXISTS tag_browser_filtered_authors;
CREATE VIEW tag_browser_filtered_authors AS SELECT
    id,
    name,
    (SELECT COUNT(books_authors_link.id) FROM books_authors_link WHERE
        author=authors.id AND books_list_filter(book)) count
FROM authors;

DROP VIEW IF EXISTS tag_browser_series;
CREATE VIEW tag_browser_series AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_series_link WHERE series=series.id) count
FROM series;
DROP VIEW IF EXISTS tag_browser_filtered_series;
CREATE VIEW tag_browser_filtered_series AS SELECT
    id,
    name,
    (SELECT COUNT(books_series_link.id) FROM books_series_link WHERE
        series=series.id AND books_list_filter(book)) count
FROM series;

DROP VIEW IF EXISTS tag_browser_publishers;
CREATE VIEW tag_browser_publishers AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_publishers_link WHERE publisher=publishers.id) count
FROM publishers;
DROP VIEW IF EXISTS tag_browser_filtered_publishers;
CREATE VIEW tag_browser_filtered_publishers AS SELECT
    id,
    name,
    (SELECT COUNT(books_publishers_link.id) FROM books_publishers_link WHERE
        publisher=publishers.id AND books_list_filter(book)) count
FROM publishers;

DROP VIEW IF EXISTS tag_browser_ratings;
CREATE VIEW tag_browser_ratings AS SELECT
    id,
    rating,
    (SELECT COUNT(id) FROM books_ratings_link WHERE rating=ratings.id) count
FROM ratings;
DROP VIEW IF EXISTS tag_browser_filtered_ratings;
CREATE VIEW tag_browser_filtered_ratings AS SELECT
    id,
    rating,
    (SELECT COUNT(books_ratings_link.id) FROM books_ratings_link WHERE
        rating=ratings.id AND books_list_filter(book)) count
FROM ratings;

DROP VIEW IF EXISTS tag_browser_tags;
CREATE VIEW tag_browser_tags AS SELECT
    id,
    name,
    (SELECT COUNT(id) FROM books_tags_link WHERE tag=tags.id) count
FROM tags;
DROP VIEW IF EXISTS tag_browser_filtered_tags;
CREATE VIEW tag_browser_filtered_tags AS SELECT
    id,
    name,
    (SELECT COUNT(books_tags_link.id) FROM books_tags_link WHERE
        tag=tags.id AND books_list_filter(book)) count
FROM tags;
