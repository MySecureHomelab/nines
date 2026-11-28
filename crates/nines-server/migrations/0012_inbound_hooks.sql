-- Webhooks entrants : Alertmanager, Grafana ou JSON générique déclarent et résolvent des incidents.
CREATE TABLE inbound_hooks (
    id               BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name             VARCHAR(128)    NOT NULL UNIQUE,
    kind             ENUM('alertmanager', 'grafana', 'generic') NOT NULL,
    -- Token de l'URL : chiffré (réaffiché aux admins) et haché (recherche).
    token            TEXT            NOT NULL,
    token_hash       CHAR(64)        NOT NULL UNIQUE,
    severity         ENUM('low', 'medium', 'high', 'critical') NOT NULL DEFAULT 'medium',
    public           BOOLEAN         NOT NULL DEFAULT FALSE,
    received         INT UNSIGNED    NOT NULL DEFAULT 0,
    last_received_at TIMESTAMP(3)    NULL,
    created_at       TIMESTAMP(3)    NOT NULL DEFAULT CURRENT_TIMESTAMP(3)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE inbound_hook_apps (
    hook_id BIGINT UNSIGNED NOT NULL,
    app_id  BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (hook_id, app_id),
    CONSTRAINT fk_iha_hook FOREIGN KEY (hook_id) REFERENCES inbound_hooks (id) ON DELETE CASCADE,
    CONSTRAINT fk_iha_app FOREIGN KEY (app_id) REFERENCES apps (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- Alerte externe (empreinte) -> incident ouvert pour elle.
CREATE TABLE inbound_incidents (
    hook_id     BIGINT UNSIGNED NOT NULL,
    fingerprint VARCHAR(255)    NOT NULL,
    incident_id BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (hook_id, fingerprint),
    CONSTRAINT fk_ii_hook FOREIGN KEY (hook_id) REFERENCES inbound_hooks (id) ON DELETE CASCADE,
    CONSTRAINT fk_ii_inc FOREIGN KEY (incident_id) REFERENCES incidents (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
