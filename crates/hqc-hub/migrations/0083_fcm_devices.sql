-- SPEC 0.366 (Firebase Cloud Messaging to the Android app, SPEC §16): the devices of a user that
-- take notices over FCM, each with the key its notices are sealed with (AES-256-GCM), as
-- `apns_devices` since 0.305.
CREATE TABLE IF NOT EXISTS fcm_devices (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token text NOT NULL UNIQUE,
    notice_key bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS fcm_devices_user ON fcm_devices (user_id);
