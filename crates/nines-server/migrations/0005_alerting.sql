-- Anti-faux positifs : une alerte part après N échecs consécutifs.
ALTER TABLE apps
    ADD COLUMN alert_after          TINYINT UNSIGNED NOT NULL DEFAULT 2 AFTER timeout_seconds,
    ADD COLUMN consecutive_failures INT UNSIGNED     NOT NULL DEFAULT 0 AFTER alert_after,
    ADD CONSTRAINT chk_apps_alert_after CHECK (alert_after BETWEEN 1 AND 20);

-- Canaux de notification configurés par l'admin. `config` est chiffré (AES-256-GCM, clé SECRET_KEY).
CREATE TABLE notification_channels (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name       VARCHAR(128)    NOT NULL,
    kind       VARCHAR(32)     NOT NULL,
    enabled    BOOLEAN         NOT NULL DEFAULT TRUE,
    -- TRUE : reçoit les alertes de toutes les apps, sans liaison explicite.
    all_apps   BOOLEAN         NOT NULL DEFAULT FALSE,
    config     TEXT            NOT NULL,
    created_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- Routage : un canal suit des apps et/ou des groupes entiers.
CREATE TABLE channel_apps (
    channel_id BIGINT UNSIGNED NOT NULL,
    app_id     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (channel_id, app_id),
    CONSTRAINT fk_ca_channel FOREIGN KEY (channel_id) REFERENCES notification_channels (id) ON DELETE CASCADE,
    CONSTRAINT fk_ca_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE channel_groups (
    channel_id BIGINT UNSIGNED NOT NULL,
    group_id   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (channel_id, group_id),
    CONSTRAINT fk_cg_channel FOREIGN KEY (channel_id) REFERENCES notification_channels (id) ON DELETE CASCADE,
    CONSTRAINT fk_cg_group FOREIGN KEY (group_id) REFERENCES app_groups (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- Une alerte = un épisode de panne, de la première notification à la résolution.
CREATE TABLE alerts (
    id              BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    app_id          BIGINT UNSIGNED NOT NULL,
    started_at      TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    resolved_at     TIMESTAMP(3)    NULL,
    cause           VARCHAR(512)    NULL,
    acknowledged_at TIMESTAMP(3)    NULL,
    acknowledged_by BIGINT UNSIGNED NULL,
    CONSTRAINT fk_alerts_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE,
    CONSTRAINT fk_alerts_ack FOREIGN KEY (acknowledged_by) REFERENCES users (id) ON DELETE SET NULL,
    INDEX idx_alerts_open (resolved_at, started_at),
    INDEX idx_alerts_app (app_id, started_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- File d'envoi + journal : chaque notification à envoyer, avec ses tentatives.
CREATE TABLE notification_deliveries (
    id              BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    channel_id      BIGINT UNSIGNED NOT NULL,
    alert_id        BIGINT UNSIGNED NULL,
    event           ENUM('down', 'up', 'test') NOT NULL,
    status          ENUM('pending', 'sent', 'failed') NOT NULL DEFAULT 'pending',
    attempts        TINYINT UNSIGNED NOT NULL DEFAULT 0,
    -- Instantané de l'événement au moment où il a eu lieu (JSON).
    payload         TEXT            NOT NULL,
    last_error      VARCHAR(512)    NULL,
    next_attempt_at TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    created_at      TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    sent_at         TIMESTAMP(3)    NULL,
    CONSTRAINT fk_nd_channel FOREIGN KEY (channel_id) REFERENCES notification_channels (id) ON DELETE CASCADE,
    CONSTRAINT fk_nd_alert FOREIGN KEY (alert_id) REFERENCES alerts (id) ON DELETE CASCADE,
    INDEX idx_nd_due (status, next_attempt_at),
    INDEX idx_nd_alert (alert_id),
    INDEX idx_nd_created (created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
