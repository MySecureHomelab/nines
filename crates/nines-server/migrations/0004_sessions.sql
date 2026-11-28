-- Sessions = tokens d'accès, utilisés en cookie (navigateur) ou en `Authorization: Bearer` (API / CLI).
CREATE TABLE sessions (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    -- sha256 du token : un dump de la base ne donne pas de token utilisable.
    token_hash CHAR(64)        NOT NULL UNIQUE,
    user_id    BIGINT UNSIGNED NOT NULL,
    created_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    expires_at TIMESTAMP       NOT NULL,
    CONSTRAINT fk_sessions_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE,
    INDEX idx_sessions_user (user_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
