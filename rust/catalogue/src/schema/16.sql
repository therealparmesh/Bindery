DROP TRIGGER IF EXISTS books_update_trg;
CREATE TRIGGER books_update_trg
    AFTER UPDATE ON books
    BEGIN
    UPDATE books SET sort=title_sort(NEW.title)
                 WHERE id=NEW.id AND OLD.title <> NEW.title;
    END;
