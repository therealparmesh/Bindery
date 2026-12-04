DROP TRIGGER IF EXISTS series_insert_trg;
DROP TRIGGER IF EXISTS series_update_trg;

UPDATE series SET sort=title_sort(name);

CREATE TRIGGER series_insert_trg
    AFTER INSERT ON series
    BEGIN
      UPDATE series SET sort=title_sort(NEW.name) WHERE id=NEW.id;
    END;

CREATE TRIGGER series_update_trg
    AFTER UPDATE ON series
    BEGIN
      UPDATE series SET sort=title_sort(NEW.name) WHERE id=NEW.id;
    END;
