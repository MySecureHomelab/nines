-- Les checks bruts ne restent que 24 h ; au-delà, seuls les changements d'état sont gardés
-- (suivi des incidents) jusqu'à `retention_days`. Les agrégats journaliers sont tenus à l'insert.
ALTER TABLE checks ADD COLUMN transition BOOLEAN NOT NULL DEFAULT FALSE AFTER error;

-- Historique existant : le premier check d'une app et chaque changement de statut.
UPDATE checks c
JOIN (SELECT id, status <> LAG(status) OVER (PARTITION BY app_id ORDER BY id) AS t FROM checks) x
  ON x.id = c.id
SET c.transition = COALESCE(x.t, TRUE);

-- Base exacte pour l'incrément à l'insert : agrégats recalculés une dernière fois depuis le brut.
INSERT INTO check_daily (app_id, day, up, degraded, total, latency_sum, latency_count)
SELECT app_id, DATE(checked_at), SUM(status <> 'down'), SUM(status = 'degraded'), COUNT(*), COALESCE(SUM(latency_ms), 0), COUNT(latency_ms)
FROM checks WHERE checked_at >= UTC_DATE() - INTERVAL 7 DAY GROUP BY app_id, DATE(checked_at)
ON DUPLICATE KEY UPDATE up = VALUES(up), degraded = VALUES(degraded), total = VALUES(total),
                        latency_sum = VALUES(latency_sum), latency_count = VALUES(latency_count);
