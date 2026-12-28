-- A completed review can be recovered even if the browser missed the response.
-- Keys belong to an individual manager, not to all operators in a company.
CREATE TABLE seat_setup_receipts (
    actor_id uuid NOT NULL REFERENCES principals(id),
    request_key text NOT NULL CHECK(length(request_key) BETWEEN 1 AND 96),
    intent_digest text NOT NULL CHECK(length(intent_digest)=64),
    seat_id uuid NOT NULL UNIQUE REFERENCES seats(id),
    PRIMARY KEY(actor_id,request_key)
);
