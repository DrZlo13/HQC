-- SPEC 0.355: the phrase that ends a dictation when it is said (§3 User, §6 voice input); empty: off.
ALTER TABLE users
    ADD COLUMN dictation_stop_phrase text NOT NULL DEFAULT '';
