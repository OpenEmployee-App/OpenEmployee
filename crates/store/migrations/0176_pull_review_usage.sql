-- A desk page needs only the receipts for each visible commit, across days.
CREATE INDEX processing_by_pull_head
    ON processing_reservations(review_watch_id,review_number,review_head)
    WHERE purpose='security_review';
