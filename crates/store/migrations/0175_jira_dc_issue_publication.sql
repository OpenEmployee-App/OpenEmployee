-- Both Jira variants allocate positive numeric issue IDs, but the composite
-- connection FK still prevents a Cloud proposal from using a Data Center site.
ALTER TABLE issue_publications
    DROP CONSTRAINT issue_publication_identity,
    ADD CONSTRAINT issue_publication_identity CHECK (
        (provider='github.issues' AND issue_number ~ '^[1-9][0-9]{0,19}$'
            AND issue_id ~ '^[1-9][0-9]{0,19}$')
        OR (provider='linear' AND issue_number ~ '^[A-Z][A-Z0-9]{1,9}-[1-9][0-9]{0,19}$'
            AND issue_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$')
        OR (provider IN ('jira.cloud','jira.data_center')
            AND issue_number ~ '^[A-Z][A-Z0-9]{1,9}-[1-9][0-9]{0,19}$'
            AND issue_id ~ '^[1-9][0-9]{0,19}$')
    );
