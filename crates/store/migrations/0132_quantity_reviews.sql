-- Existing drafts stay readable. Legacy, in-flight calls do not have
-- enough provenance to authorize a new quantity review after the upgrade.
ALTER TABLE research_call_evidence
    ADD COLUMN brief_sha256 text CHECK (brief_sha256 ~ '^[0-9a-f]{64}$'),
    ADD COLUMN policy_revision bigint,
    ADD CONSTRAINT research_request_pin CHECK ((brief_sha256 IS NULL) = (policy_revision IS NULL));

-- One batched review per original call. Save no new question, candidate,
-- correction or source text. Bits follow the request's fixed field order.
CREATE TABLE research_quantity_reviews (
    original_id uuid PRIMARY KEY REFERENCES research_call_evidence(reservation_id),
    reservation_id uuid NOT NULL UNIQUE REFERENCES research_call_evidence(reservation_id),
    request_sha256 text NOT NULL CHECK (request_sha256 ~ '^[0-9a-f]{64}$'),
    supported_mask integer CHECK (supported_mask BETWEEN 0 AND 16777215),
    result_sha256 text CHECK (result_sha256 ~ '^[0-9a-f]{64}$'),
    CHECK (original_id <> reservation_id),
    CHECK ((result_sha256 IS NULL) = (supported_mask IS NULL))
);
