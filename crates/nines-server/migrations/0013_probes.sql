-- Sondes distantes : le même binaire (`nines-server probe`) exécute les checks depuis d'autres réseaux.
CREATE TABLE probes (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name         VARCHAR(64)     NOT NULL UNIQUE,
    token_hash   CHAR(64)        NOT NULL UNIQUE,
    version      VARCHAR(32)     NULL,
    last_seen_at TIMESTAMP(3)    NULL,
    created_at   TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- Où une app est vérifiée : le serveur (local_check) et/ou des sondes ; quorum 0 = majorité.
ALTER TABLE apps
    ADD COLUMN local_check BOOLEAN NOT NULL DEFAULT TRUE AFTER degraded_ms,
    ADD COLUMN quorum TINYINT UNSIGNED NOT NULL DEFAULT 0 AFTER local_check;

CREATE TABLE app_probes (
    app_id        BIGINT UNSIGNED NOT NULL,
    probe_id      BIGINT UNSIGNED NOT NULL,
    next_check_at TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    PRIMARY KEY (app_id, probe_id),
    INDEX idx_ap_due (probe_id, next_check_at),
    CONSTRAINT fk_ap_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE,
    CONSTRAINT fk_ap_probe FOREIGN KEY (probe_id) REFERENCES probes (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- Dernier résultat de chaque emplacement (probe_id 0 = le serveur) : base du quorum et de l'affichage.
CREATE TABLE location_results (
    app_id      BIGINT UNSIGNED NOT NULL,
    probe_id    BIGINT UNSIGNED NOT NULL,
    status      ENUM('up', 'degraded', 'down') NOT NULL,
    http_status SMALLINT UNSIGNED NULL,
    latency_ms  INT UNSIGNED    NULL,
    error       VARCHAR(512)    NULL,
    checked_at  TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    PRIMARY KEY (app_id, probe_id),
    CONSTRAINT fk_lr_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
