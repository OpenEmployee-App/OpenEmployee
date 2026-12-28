-- Whole-book writes are structural boundaries. A correction keeps the
-- original edition UUID and records the reviewed base and zero-based slot.
ALTER TABLE seat_handbook_versions
    ADD COLUMN correction_anchor uuid REFERENCES seat_handbook_versions(id),
    ADD COLUMN correction_entry smallint,
    ADD COLUMN correction_base bigint,
    ADD COLUMN corrected_entries smallint[] NOT NULL DEFAULT '{}',
    ADD CONSTRAINT handbook_correction_shape CHECK (
        (num_nonnulls(correction_anchor,correction_entry,correction_base)=0
            AND cardinality(corrected_entries)=0)
        OR (num_nonnulls(correction_anchor,correction_entry,correction_base)=3
            AND correction_anchor<>id AND correction_entry BETWEEN 0 AND 63
            AND correction_entry<jsonb_array_length(entries)
            AND correction_base>0 AND revision-correction_base BETWEEN 1 AND 33
            AND cardinality(corrected_entries) BETWEEN 1 AND 64
            AND correction_entry=ANY(corrected_entries))
    );

-- A resumed owner assignment must not revive reviews from the previous one.
ALTER TABLE memberships ADD COLUMN assignment_id uuid NOT NULL DEFAULT gen_random_uuid();
CREATE FUNCTION renew_membership_assignment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.assignment_id := gen_random_uuid();
    RETURN NEW;
END
$$;
CREATE TRIGGER renew_membership_assignment BEFORE UPDATE OF role ON memberships
    FOR EACH ROW WHEN (OLD.role IS DISTINCT FROM NEW.role)
    EXECUTE FUNCTION renew_membership_assignment();
