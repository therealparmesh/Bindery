UPDATE OR IGNORE tags SET name=REPLACE(name, ',', ';');

UPDATE OR IGNORE tags SET name=REPLACE(name, ',', ';;');

UPDATE OR IGNORE tags SET name=REPLACE(name, ',', '');
