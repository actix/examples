CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    nickname TEXT
) STRICT;

INSERT INTO users (id, name, nickname) VALUES
    (1, 'Alex', NULL),
    (2, 'Sam', 'Sammy');
