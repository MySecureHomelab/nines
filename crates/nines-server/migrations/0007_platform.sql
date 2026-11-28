-- ---------- Rôles, 2FA, SSO ----------
ALTER TABLE users
    MODIFY role ENUM('admin', 'editor', 'viewer', 'member') NOT NULL DEFAULT 'member',
    ADD COLUMN totp_secret   VARCHAR(255) NULL AFTER password_hash,
    ADD COLUMN totp_enabled  BOOLEAN      NOT NULL DEFAULT FALSE AFTER totp_secret,
    ADD COLUMN oidc_subject  VARCHAR(255) NULL UNIQUE AFTER totp_enabled;

-- Étape intermédiaire du login quand la 2FA est active.
CREATE TABLE login_challenges (
    token_hash CHAR(64)        NOT NULL PRIMARY KEY,
    user_id    BIGINT UNSIGNED NOT NULL,
    attempts   TINYINT UNSIGNED NOT NULL DEFAULT 0,
    expires_at TIMESTAMP       NOT NULL,
    CONSTRAINT fk_lc_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- State OAuth2/OIDC en cours (PKCE).
CREATE TABLE oidc_states (
    state_hash CHAR(64)     NOT NULL PRIMARY KEY,
    verifier   VARCHAR(128) NOT NULL,
    expires_at TIMESTAMP    NOT NULL
) ENGINE=InnoDB;

-- ---------- Tokens d'API ----------
CREATE TABLE api_tokens (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    user_id      BIGINT UNSIGNED NOT NULL,
    name         VARCHAR(128)    NOT NULL,
    token_hash   CHAR(64)        NOT NULL UNIQUE,
    -- Début du token en clair, pour le reconnaître dans la liste.
    prefix       CHAR(12)        NOT NULL,
    scope        ENUM('read', 'write') NOT NULL DEFAULT 'read',
    expires_at   TIMESTAMP       NULL,
    last_used_at TIMESTAMP       NULL,
    created_at   TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT fk_tokens_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- ---------- Journal d'audit ----------
CREATE TABLE audit_log (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    user_id    BIGINT UNSIGNED NULL,
    actor      VARCHAR(255)    NOT NULL,
    action     VARCHAR(160)    NOT NULL,
    target     VARCHAR(255)    NOT NULL DEFAULT '',
    status     SMALLINT UNSIGNED NOT NULL,
    ip         VARCHAR(64)     NULL,
    created_at TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_audit_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE SET NULL,
    INDEX idx_audit_time (created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- ---------- Maintenance ----------
CREATE TABLE maintenances (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    title      VARCHAR(200)    NOT NULL,
    message    TEXT            NOT NULL,
    starts_at  TIMESTAMP(3)    NOT NULL,
    ends_at    TIMESTAMP(3)    NOT NULL,
    public     BOOLEAN         NOT NULL DEFAULT TRUE,
    created_by BIGINT UNSIGNED NULL,
    created_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT fk_mt_user FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL,
    CONSTRAINT chk_mt_window CHECK (ends_at > starts_at),
    INDEX idx_mt_window (starts_at, ends_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE maintenance_apps (
    maintenance_id BIGINT UNSIGNED NOT NULL,
    app_id         BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (maintenance_id, app_id),
    CONSTRAINT fk_ma_mt FOREIGN KEY (maintenance_id) REFERENCES maintenances (id) ON DELETE CASCADE,
    CONSTRAINT fk_ma_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE,
    INDEX idx_ma_app (app_id)
) ENGINE=InnoDB;

-- ---------- Alerting avancé ----------
ALTER TABLE notification_channels
    ADD COLUMN events                 SET('down', 'up', 'reminder', 'incident') NOT NULL DEFAULT 'down,up,reminder,incident' AFTER all_apps,
    ADD COLUMN min_severity           ENUM('low', 'medium', 'high', 'critical') NOT NULL DEFAULT 'low' AFTER events,
    -- 0 = prévenu tout de suite ; sinon seulement si l'alerte n'est pas acquittée après N minutes.
    ADD COLUMN escalate_after_minutes INT UNSIGNED NOT NULL DEFAULT 0 AFTER min_severity,
    -- Heures calmes (UTC) : seules les pannes et les incidents high/critical passent.
    ADD COLUMN quiet_start            TIME NULL AFTER escalate_after_minutes,
    ADD COLUMN quiet_end              TIME NULL AFTER quiet_start,
    ADD COLUMN title_template         VARCHAR(255) NULL AFTER quiet_end,
    ADD COLUMN body_template          TEXT NULL AFTER title_template;

ALTER TABLE alerts ADD COLUMN last_reminder_at TIMESTAMP(3) NULL AFTER acknowledged_by;

CREATE TABLE alert_escalations (
    alert_id   BIGINT UNSIGNED NOT NULL,
    channel_id BIGINT UNSIGNED NOT NULL,
    created_at TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (alert_id, channel_id),
    CONSTRAINT fk_ae_alert FOREIGN KEY (alert_id) REFERENCES alerts (id) ON DELETE CASCADE,
    CONSTRAINT fk_ae_channel FOREIGN KEY (channel_id) REFERENCES notification_channels (id) ON DELETE CASCADE
) ENGINE=InnoDB;

ALTER TABLE notification_deliveries
    MODIFY event ENUM('down', 'up', 'test', 'reminder', 'incident') NOT NULL,
    ADD COLUMN incident_id BIGINT UNSIGNED NULL AFTER alert_id,
    ADD CONSTRAINT fk_nd_incident FOREIGN KEY (incident_id) REFERENCES incidents (id) ON DELETE CASCADE;

-- ---------- Astreintes ----------
CREATE TABLE oncall_schedules (
    id            BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name          VARCHAR(128)    NOT NULL UNIQUE,
    rotation_days SMALLINT UNSIGNED NOT NULL DEFAULT 7,
    starts_on     DATE            NOT NULL,
    created_at    TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT chk_oc_rotation CHECK (rotation_days BETWEEN 1 AND 90)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE oncall_members (
    schedule_id BIGINT UNSIGNED NOT NULL,
    position    SMALLINT UNSIGNED NOT NULL,
    user_id     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (schedule_id, position),
    CONSTRAINT fk_om_schedule FOREIGN KEY (schedule_id) REFERENCES oncall_schedules (id) ON DELETE CASCADE,
    CONSTRAINT fk_om_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- ---------- Agrégats journaliers (la table brute `checks` est purgée selon la rétention) ----------
CREATE TABLE check_daily (
    app_id        BIGINT UNSIGNED NOT NULL,
    day           DATE            NOT NULL,
    up            INT UNSIGNED    NOT NULL,
    total         INT UNSIGNED    NOT NULL,
    latency_sum   BIGINT UNSIGNED NOT NULL DEFAULT 0,
    latency_count INT UNSIGNED    NOT NULL DEFAULT 0,
    PRIMARY KEY (app_id, day),
    CONSTRAINT fk_cd_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB;

INSERT INTO check_daily (app_id, day, up, total, latency_sum, latency_count)
SELECT app_id, DATE(checked_at), SUM(status = 'up'), COUNT(*), COALESCE(SUM(latency_ms), 0), COUNT(latency_ms)
FROM checks GROUP BY app_id, DATE(checked_at);

-- ---------- Affichage public des apps et groupes ----------
ALTER TABLE apps
    ADD COLUMN public_name VARCHAR(128) NULL AFTER name,
    ADD COLUMN description VARCHAR(255) NULL AFTER public_name,
    ADD COLUMN public      BOOLEAN      NOT NULL DEFAULT TRUE AFTER description,
    ADD COLUMN sort_order  INT          NOT NULL DEFAULT 0 AFTER public;

ALTER TABLE app_groups
    ADD COLUMN sort_order INT     NOT NULL DEFAULT 0 AFTER name,
    ADD COLUMN collapsed  BOOLEAN NOT NULL DEFAULT FALSE AFTER sort_order;

-- ---------- Status pages multiples ----------
CREATE TABLE status_pages (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    slug         VARCHAR(64)     NOT NULL UNIQUE,
    title        VARCHAR(128)    NOT NULL,
    tagline      VARCHAR(160)    NOT NULL DEFAULT '',
    background   VARCHAR(16)     NOT NULL DEFAULT 'aurora',
    -- Domaine personnalisé (Host) qui sert cette page.
    domain       VARCHAR(253)    NULL UNIQUE,
    language     ENUM('en', 'fr') NOT NULL DEFAULT 'en',
    accent       CHAR(7)         NOT NULL DEFAULT '#3ecf8e',
    logo         MEDIUMBLOB      NULL,
    logo_type    VARCHAR(32)     NULL,
    header_links TEXT            NULL,
    footer_links TEXT            NULL,
    hide_powered BOOLEAN         NOT NULL DEFAULT FALSE,
    show_uptime  BOOLEAN         NOT NULL DEFAULT TRUE,
    show_latency BOOLEAN         NOT NULL DEFAULT TRUE,
    history_days SMALLINT UNSIGNED NOT NULL DEFAULT 90,
    timezone     ENUM('local', 'utc') NOT NULL DEFAULT 'local',
    -- TRUE : toutes les apps publiques ; sinon seulement celles de status_page_apps.
    all_apps     BOOLEAN         NOT NULL DEFAULT TRUE,
    is_default   BOOLEAN         NOT NULL DEFAULT FALSE,
    created_at   TIMESTAMP       NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT chk_sp_history CHECK (history_days IN (30, 60, 90))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE status_page_apps (
    page_id BIGINT UNSIGNED NOT NULL,
    app_id  BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (page_id, app_id),
    CONSTRAINT fk_spa_page FOREIGN KEY (page_id) REFERENCES status_pages (id) ON DELETE CASCADE,
    CONSTRAINT fk_spa_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- La page par défaut reprend les réglages publics existants.
INSERT INTO status_pages (slug, title, tagline, background, is_default)
SELECT 'default',
       COALESCE((SELECT `value` FROM settings WHERE `key` = 'instance_name'), 'nines'),
       COALESCE((SELECT `value` FROM settings WHERE `key` = 'tagline'), 'Live status of our services'),
       COALESCE((SELECT `value` FROM settings WHERE `key` = 'background'), 'aurora'),
       TRUE;
DELETE FROM settings WHERE `key` IN ('tagline', 'background');
INSERT IGNORE INTO settings (`key`, `value`) VALUES ('retention_days', '30'), ('remind_every_minutes', '0');
