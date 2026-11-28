-- Types de moniteurs. `url` devient la cible générique : URL (http), host:port (tls, tcp), hôte (ping), nom (dns), vide (heartbeat).
ALTER TABLE apps
    MODIFY check_type ENUM('http', 'tls', 'tcp', 'ping', 'dns', 'heartbeat') NOT NULL DEFAULT 'http',
    MODIFY url VARCHAR(2048) NOT NULL DEFAULT '',
    MODIFY status ENUM('unknown', 'up', 'degraded', 'down') NOT NULL DEFAULT 'unknown',
    -- Options propres au type (JSON chiffré : peut contenir des en-têtes d'auth).
    ADD COLUMN config TEXT NULL AFTER check_type,
    -- Retentatives immédiates avant de compter un échec.
    ADD COLUMN retries TINYINT UNSIGNED NOT NULL DEFAULT 0 AFTER timeout_seconds,
    -- Au-delà de cette latence le check est "dégradé" (0 = désactivé).
    ADD COLUMN degraded_ms INT UNSIGNED NOT NULL DEFAULT 0 AFTER retries,
    -- Heartbeat : hash du token de push, et dernier push reçu.
    ADD COLUMN push_token_hash CHAR(64) NULL UNIQUE AFTER degraded_ms,
    ADD COLUMN last_push_at TIMESTAMP(3) NULL AFTER push_token_hash,
    -- Certificat TLS observé (http en https, et tls).
    ADD COLUMN cert_expires_at TIMESTAMP NULL AFTER last_push_at,
    -- Dernière réponse DNS, pour détecter un changement.
    ADD COLUMN dns_last VARCHAR(1024) NULL AFTER cert_expires_at,
    ADD CONSTRAINT chk_apps_retries CHECK (retries <= 5);

ALTER TABLE checks
    MODIFY status ENUM('up', 'degraded', 'down') NOT NULL,
    -- Valeur propre au type : jours avant expiration (tls), % de perte (ping).
    ADD COLUMN metric DOUBLE NULL AFTER latency_ms;
