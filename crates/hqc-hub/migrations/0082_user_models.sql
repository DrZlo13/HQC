-- SPEC 0.358: the model names the user keeps in the model menus (§3 User), in his order; empty: none.
ALTER TABLE users
    ADD COLUMN models text[] NOT NULL DEFAULT '{}';
