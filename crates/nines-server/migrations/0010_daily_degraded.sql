-- Part des checks dégradés par jour, pour des barres d'uptime proportionnelles (vert / orange / rouge).
ALTER TABLE check_daily ADD COLUMN degraded INT UNSIGNED NOT NULL DEFAULT 0 AFTER up;

-- Jours encore présents dans la table brute : recalculés tout de suite.
UPDATE check_daily d
JOIN (SELECT app_id, DATE(checked_at) AS day, SUM(status = 'degraded') AS n FROM checks GROUP BY app_id, DATE(checked_at)) c
  ON c.app_id = d.app_id AND c.day = d.day
SET d.degraded = c.n;
