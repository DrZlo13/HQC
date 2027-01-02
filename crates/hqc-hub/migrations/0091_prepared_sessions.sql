-- A session whose agent was started ahead for an open New session window: hidden from every
-- list, number and search until the first message takes it over.
ALTER TABLE sessions ADD COLUMN prepared boolean NOT NULL DEFAULT false;
