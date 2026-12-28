-- Earlier requests have no delivery key. Do not infer one from the text.
ALTER TABLE chat_cards
    ADD COLUMN issue_request_id uuid,
    ADD COLUMN issue_fingerprint text,
    ADD CONSTRAINT issued_card_request_pair
        CHECK ((issue_request_id IS NULL) = (issue_fingerprint IS NULL));

CREATE UNIQUE INDEX issued_card_requests ON chat_cards(issued_by, issue_request_id)
    WHERE issue_request_id IS NOT NULL;
