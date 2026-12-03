-- Visitor counting with IP log (v0.5.0). The API also creates this table
-- lazily on first use (crates/api/src/visits.rs), so applying this file
-- manually is optional; it is kept as the schema record.
CREATE TABLE IF NOT EXISTS visits (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    ts timestamptz NOT NULL DEFAULT now(),
    ip text NOT NULL,
    ua text NOT NULL DEFAULT '',
    source text NOT NULL DEFAULT 'web',
    path text NOT NULL DEFAULT '/'
);
CREATE INDEX IF NOT EXISTS visits_ts_idx ON visits (ts DESC);
CREATE INDEX IF NOT EXISTS visits_ip_idx ON visits (ip);
