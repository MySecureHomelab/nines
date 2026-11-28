CREATE TABLE app_groups (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name       VARCHAR(128)    NOT NULL UNIQUE,
    created_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE apps (
    id               BIGINT UNSIGNED   NOT NULL AUTO_INCREMENT PRIMARY KEY,
    group_id         BIGINT UNSIGNED   NULL,
    name             VARCHAR(128)      NOT NULL,
    enabled          BOOLEAN           NOT NULL DEFAULT TRUE,
    -- Méthode de check ; d'autres types viendront (tcp, dns, ...).
    check_type       ENUM('http')      NOT NULL DEFAULT 'http',
    url              VARCHAR(2048)     NOT NULL,
    expected_status  SMALLINT UNSIGNED NOT NULL DEFAULT 200,
    interval_seconds INT UNSIGNED      NOT NULL DEFAULT 60,
    timeout_seconds  INT UNSIGNED      NOT NULL DEFAULT 10,
    -- État courant, dénormalisé depuis `checks` pour lire vite.
    status           ENUM('unknown', 'up', 'down') NOT NULL DEFAULT 'unknown',
    last_checked_at  TIMESTAMP(3)      NULL,
    next_check_at    TIMESTAMP(3)      NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    created_at       TIMESTAMP         NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at       TIMESTAMP         NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
    CONSTRAINT fk_apps_group FOREIGN KEY (group_id) REFERENCES app_groups (id) ON DELETE SET NULL,
    CONSTRAINT chk_apps_interval CHECK (interval_seconds >= 10),
    CONSTRAINT chk_apps_timeout CHECK (timeout_seconds BETWEEN 1 AND 60),
    INDEX idx_apps_due (enabled, next_check_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- Historique brut de chaque check.
CREATE TABLE checks (
    id          BIGINT UNSIGNED   NOT NULL AUTO_INCREMENT PRIMARY KEY,
    app_id      BIGINT UNSIGNED   NOT NULL,
    checked_at  TIMESTAMP(3)      NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    status      ENUM('up', 'down') NOT NULL,
    http_status SMALLINT UNSIGNED NULL,
    latency_ms  INT UNSIGNED      NULL,
    error       VARCHAR(512)      NULL,
    CONSTRAINT fk_checks_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE,
    INDEX idx_checks_app_time (app_id, checked_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
