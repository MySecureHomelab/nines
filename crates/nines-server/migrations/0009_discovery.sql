-- Apps déclarées par un agent (labels Docker, annotations Kubernetes).
-- La synchro crée et met à jour, elle ne supprime jamais : une ressource disparue garde son monitor.
ALTER TABLE apps
    ADD COLUMN source       VARCHAR(128) NULL AFTER group_id,
    ADD COLUMN external_id  VARCHAR(255) NULL AFTER source,
    ADD COLUMN last_seen_at TIMESTAMP(3) NULL AFTER external_id,
    ADD CONSTRAINT uq_apps_external UNIQUE (source, external_id);
