-- Abonnés des status pages : email (double opt-in), webhook Slack ou webhook HTTPS.
ALTER TABLE status_pages ADD COLUMN subscriptions BOOLEAN NOT NULL DEFAULT FALSE AFTER all_apps;

CREATE TABLE subscribers (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    page_id      BIGINT UNSIGNED NOT NULL,
    kind         ENUM('email', 'slack', 'webhook') NOT NULL,
    -- Adresse ou URL chiffrée (donnée personnelle / secret) ; le hash sert à l'unicité.
    target       TEXT            NOT NULL,
    target_hash  CHAR(64)        NOT NULL,
    all_apps     BOOLEAN         NOT NULL DEFAULT TRUE,
    confirmed_at TIMESTAMP(3)    NULL,
    created_at   TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    UNIQUE KEY uq_subscriber (page_id, target_hash),
    CONSTRAINT fk_sub_page FOREIGN KEY (page_id) REFERENCES status_pages (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE subscriber_apps (
    subscriber_id BIGINT UNSIGNED NOT NULL,
    app_id        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (subscriber_id, app_id),
    CONSTRAINT fk_suba_sub FOREIGN KEY (subscriber_id) REFERENCES subscribers (id) ON DELETE CASCADE,
    CONSTRAINT fk_suba_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE subscriber_messages (
    id              BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    subscriber_id   BIGINT UNSIGNED NOT NULL,
    event           VARCHAR(32)     NOT NULL,
    subject         VARCHAR(255)    NOT NULL,
    body            TEXT            NOT NULL,
    link            VARCHAR(1024)   NULL,
    status          ENUM('pending', 'sent', 'failed') NOT NULL DEFAULT 'pending',
    attempts        TINYINT UNSIGNED NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    error           VARCHAR(512)    NULL,
    created_at      TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    sent_at         TIMESTAMP(3)    NULL,
    INDEX idx_submsg_due (status, next_attempt_at),
    CONSTRAINT fk_submsg_sub FOREIGN KEY (subscriber_id) REFERENCES subscribers (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- Annonce du début d'une maintenance, une seule fois.
ALTER TABLE maintenances ADD COLUMN start_announced BOOLEAN NOT NULL DEFAULT FALSE;
