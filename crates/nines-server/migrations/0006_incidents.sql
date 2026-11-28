-- Incidents : déclarés à la main ou automatiquement à l'ouverture d'une alerte.
CREATE TABLE incidents (
    id          BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    title       VARCHAR(200)    NOT NULL,
    severity    ENUM('low', 'medium', 'high', 'critical') NOT NULL,
    -- Étape courante = statut de la dernière update.
    status      ENUM('investigating', 'identified', 'monitoring', 'resolved') NOT NULL DEFAULT 'investigating',
    source      ENUM('manual', 'auto') NOT NULL,
    -- Visible sur la status page publique.
    public      BOOLEAN         NOT NULL DEFAULT TRUE,
    created_by  BIGINT UNSIGNED NULL,
    started_at  TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    resolved_at TIMESTAMP(3)    NULL,
    updated_at  TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_incidents_user FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL,
    INDEX idx_incidents_open (status, started_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE incident_apps (
    incident_id BIGINT UNSIGNED NOT NULL,
    app_id      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (incident_id, app_id),
    CONSTRAINT fk_ia_incident FOREIGN KEY (incident_id) REFERENCES incidents (id) ON DELETE CASCADE,
    CONSTRAINT fk_ia_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE,
    INDEX idx_ia_app (app_id)
) ENGINE=InnoDB;

-- Étapes de résolution : chaque update fait avancer (ou revenir) l'incident d'un statut.
CREATE TABLE incident_updates (
    id          BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    incident_id BIGINT UNSIGNED NOT NULL,
    status      ENUM('investigating', 'identified', 'monitoring', 'resolved') NOT NULL,
    message     TEXT            NOT NULL,
    -- NULL = écrit par nines (déclaration ou résolution automatique).
    author_id   BIGINT UNSIGNED NULL,
    created_at  TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_iu_incident FOREIGN KEY (incident_id) REFERENCES incidents (id) ON DELETE CASCADE,
    CONSTRAINT fk_iu_author FOREIGN KEY (author_id) REFERENCES users (id) ON DELETE SET NULL,
    INDEX idx_iu_incident (incident_id, created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

ALTER TABLE alerts
    ADD COLUMN incident_id BIGINT UNSIGNED NULL AFTER app_id,
    ADD CONSTRAINT fk_alerts_incident FOREIGN KEY (incident_id) REFERENCES incidents (id) ON DELETE SET NULL;

-- Déclaration automatique d'un incident à l'ouverture d'une alerte, avec cette sévérité.
ALTER TABLE apps
    ADD COLUMN auto_incident ENUM('off', 'low', 'medium', 'high', 'critical') NOT NULL DEFAULT 'off' AFTER alert_after;
