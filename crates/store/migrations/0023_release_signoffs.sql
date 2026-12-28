ALTER TABLE seats ADD COLUMN release_pending boolean NOT NULL DEFAULT false;
ALTER TABLE seats ADD CONSTRAINT unreleased_seat_stays_paused CHECK (NOT release_pending OR paused);
