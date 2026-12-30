-- The web app signs in too: devices.platform also takes 'web'. Rebuilt with the two tables that reference it, as in 0004.
CREATE TABLE devices_web (
  id            TEXT PRIMARY KEY,
  owner_user_id TEXT NOT NULL REFERENCES accounts(user_id),
  sign_pub      TEXT NOT NULL,
  name          TEXT NOT NULL,
  platform      TEXT NOT NULL CHECK (platform IN ('ios','macos','linux','windows','android','web')),
  created_at    INTEGER NOT NULL,
  last_used_at  INTEGER,
  revoked_at    INTEGER,
  signed_out_at INTEGER,
  app_version   TEXT,
  min_host      TEXT,
  app_seen_at   INTEGER,
  UNIQUE (owner_user_id, sign_pub)
);
INSERT INTO devices_web(id, owner_user_id, sign_pub, name, platform, created_at, last_used_at, revoked_at, signed_out_at, app_version, min_host, app_seen_at)
SELECT id, owner_user_id, sign_pub, name, platform, created_at, last_used_at, revoked_at, signed_out_at, app_version, min_host, app_seen_at FROM devices;
CREATE TABLE grants_web (
  id             TEXT PRIMARY KEY,
  computer_id    TEXT NOT NULL REFERENCES computers(id),
  device_id      TEXT NOT NULL REFERENCES devices_web(id),
  scopes         TEXT NOT NULL,
  status         TEXT NOT NULL CHECK (status IN ('active','revoked')),
  created_at     INTEGER NOT NULL,
  revoked_at     INTEGER,
  revoked_reason TEXT
);
INSERT INTO grants_web SELECT * FROM grants;
CREATE TABLE access_requests_web (
  id           TEXT PRIMARY KEY,
  computer_id  TEXT NOT NULL REFERENCES computers(id),
  device_id    TEXT NOT NULL REFERENCES devices_web(id),
  user_id      TEXT NOT NULL REFERENCES accounts(user_id),
  status       TEXT NOT NULL CHECK (status IN ('pending','approved','denied','expired','cancelled')),
  commit_hash  TEXT NOT NULL,
  host_nonce   TEXT,
  device_nonce TEXT,
  created_at   INTEGER NOT NULL,
  expires_at   INTEGER NOT NULL,
  decided_at   INTEGER,
  grant_id     TEXT
);
INSERT INTO access_requests_web SELECT * FROM access_requests;
DROP TABLE grants;
DROP TABLE access_requests;
DROP TABLE devices;
ALTER TABLE devices_web RENAME TO devices;
ALTER TABLE grants_web RENAME TO grants;
ALTER TABLE access_requests_web RENAME TO access_requests;
CREATE UNIQUE INDEX grants_active ON grants(computer_id, device_id) WHERE status = 'active';
CREATE INDEX access_requests_computer ON access_requests(computer_id, status);
CREATE UNIQUE INDEX access_requests_one_pending ON access_requests(computer_id, device_id) WHERE status = 'pending';
