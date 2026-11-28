-- Réglages globaux de l'instance (nom, url publique, ...).
CREATE TABLE settings (
    `key`      VARCHAR(64)  NOT NULL PRIMARY KEY,
    `value`    TEXT         NOT NULL,
    updated_at TIMESTAMP    NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

INSERT INTO settings (`key`, `value`) VALUES ('instance_name', 'nines');
