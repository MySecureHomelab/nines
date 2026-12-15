-- Page privée : visible seulement par un admin connecté, 404 pour tous les autres.
ALTER TABLE status_pages ADD COLUMN is_private BOOLEAN NOT NULL DEFAULT FALSE AFTER subscriptions;
