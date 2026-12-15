-- Liste « Recent failures » : derniers checks en panne sans parcourir ni trier toute la table.
CREATE INDEX idx_checks_status_time ON checks (status, checked_at);
