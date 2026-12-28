-- A Linear identifier can never be accepted as a GitHub issue number,
-- even if the caller supplies the wrong provider label.
ALTER TABLE connections ADD CONSTRAINT connection_provider_identity UNIQUE (id,provider);
ALTER TABLE issue_publications
    ADD COLUMN provider text NOT NULL DEFAULT 'github.issues',
    ADD CONSTRAINT issue_publication_connection
        FOREIGN KEY (connection_id,provider) REFERENCES connections(id,provider),
    DROP CONSTRAINT issue_publications_issue_number_check,
    DROP CONSTRAINT issue_publications_issue_id_check,
    ADD CONSTRAINT issue_publication_identity CHECK (
        (provider='github.issues' AND issue_number ~ '^[1-9][0-9]{0,19}$'
            AND issue_id ~ '^[1-9][0-9]{0,19}$')
        OR (provider='linear' AND issue_number ~ '^[A-Z][A-Z0-9]{1,9}-[1-9][0-9]{0,19}$'
            AND issue_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$')
    );
