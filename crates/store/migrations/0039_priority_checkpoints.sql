ALTER TABLE seats ADD COLUMN interrupt_priority smallint
    CHECK (interrupt_priority BETWEEN 1 AND 100);
