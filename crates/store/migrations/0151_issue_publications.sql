-- The human selection is a separate fact from an approval or provider receipt.
-- An outbound issue must never become a source of assignment authority.
CREATE TABLE issue_publications (
    proposal_id uuid PRIMARY KEY REFERENCES proposals(id),
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    requested_by uuid NOT NULL REFERENCES principals(id),
    connection_id uuid NOT NULL REFERENCES connections(id),
    issue_number text CHECK (issue_number ~ '^[1-9][0-9]{0,19}$'),
    issue_id text CHECK (issue_id ~ '^[1-9][0-9]{0,19}$'),
    CHECK ((issue_number IS NULL) = (issue_id IS NULL)),
    UNIQUE(connection_id, issue_number),
    UNIQUE(connection_id, issue_id)
);
CREATE UNIQUE INDEX one_publication_per_task ON issue_publications(task_id)
    WHERE issue_id IS NOT NULL;
