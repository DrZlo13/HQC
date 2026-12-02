-- SPEC 0.305 (§16): a device takes notices only sealed with its own key, so a device is stored
-- only with one. Rows of devices that registered none are deleted: the app registers again,
-- with its key, on every launch.
DELETE FROM apns_devices WHERE notice_key IS NULL;
ALTER TABLE apns_devices ALTER COLUMN notice_key SET NOT NULL;
