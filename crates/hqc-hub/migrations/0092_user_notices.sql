-- Which kinds of notices the hub and the apps send the user (§3 User, §16).
ALTER TABLE users
    ADD COLUMN notify_requests boolean NOT NULL DEFAULT true,
    ADD COLUMN notify_questions boolean NOT NULL DEFAULT true,
    ADD COLUMN notify_finished boolean NOT NULL DEFAULT true;
