DROP TABLE IF EXISTS preferences;
CREATE TABLE preferences(id INTEGER PRIMARY KEY,
                         key TEXT NOT NULL,
                         val TEXT NOT NULL,
                         UNIQUE(key));
