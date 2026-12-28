"""A completed and a pending requester route in the named review backup."""

from uuid import uuid4


REVIEWS = "enterprise/access-reviews"
GROUP = REVIEWS + "/group-requests"
REMOVE = {"decision": "remove", "reference": "PRIVATE-remove"}


class GroupReview:
    def __init__(self, site, subject, reader, reviewer):
        self.subject = subject
        self.id = str(uuid4())
        first, second, *_ = site.api("seats")["items"]
        self.seat, self.sibling = first["id"], second["id"]
        site.api(
            "local/groups/" + self.id,
            {
                "expected_revision": 0,
                "label": "PRIVATE intake",
                "enabled": True,
                "members": [subject],
                "requester_seats": [self.seat, self.sibling],
            },
            method="PUT",
        )
        self.actor = site.login(subject)
        self.task = {"seat_id": self.seat, "title": "PRIVATE receipt", "input": {}}
        self.work = site.api("tasks", self.task, actor=self.actor, status=202)["id"]
        self.review = {
            "reviewer_id": reviewer,
            "purpose": "PRIVATE intake review",
            "reference": "PRIVATE-intake",
            "review_minutes": 8,
        }
        inventory = site.api(REVIEWS)
        kept = site.api(GROUP, self.scope(inventory, self.sibling), status=201)["id"]
        reader.request(
            f"{GROUP}/{kept}/decision",
            {"decision": "keep", "reference": "PRIVATE-keep"},
            status=204,
        )
        self.before = self.scope(inventory, self.seat)
        self.pending = site.api(GROUP, self.before, status=201)["id"]
        history = {item["id"]: item for item in site.api(REVIEWS)["items"]}
        self.kept = history[kept]
        assert self.kept["status"] == "kept"
        assert self.kept["evidence"] == "PRIVATE-keep"
        self.original = history[self.pending]
        assert self.original["status"] == "pending"

    def scope(self, inventory, seat):
        (route,) = (
            grant
            for grant in inventory["group_grants"]
            if grant["group_id"] == self.id and grant["seat_id"] == seat
        )
        fields = ("group_id", "group_revision", "seat_id", "seat_revision", "roster")
        return {**self.review, **{field: route[field] for field in fields}}

    def frozen(self, inventory):
        history = {item["id"]: item for item in inventory["items"]}
        assert history[self.kept["id"]] == self.kept
        assert history[self.pending] == dict(self.original, status="stale")

    def held(self, site, reader, inventory):
        site.api("session", actor=self.actor, status=401)
        self.frozen(inventory)
        self.current = self.scope(inventory, self.seat)
        assert self.current["group_revision"] == self.before["group_revision"] + 1
        assert self.current["roster"] != self.before["roster"]
        reader.request(f"{GROUP}/{self.pending}/decision", REMOVE, status=409)
        site.api(GROUP, self.current, status=409)

    def recovered(self, site, reader, actor):
        reader.request(f"{GROUP}/{self.pending}/decision", REMOVE, status=409)
        site.api(GROUP, self.before, status=409)
        site.api(GROUP, dict(self.current, roster=self.before["roster"]), status=409)
        site.api("tasks", self.task, actor=actor, status=202)
        fresh = site.api(GROUP, self.current, status=201)["id"]
        assert fresh != self.pending
        reader.request(f"{GROUP}/{fresh}/decision", REMOVE, status=204)
        reader.request(f"{GROUP}/{fresh}/decision", REMOVE, status=409)
        site.api("tasks", self.task, actor=actor, status=403)
        site.api(
            "tasks", dict(self.task, seat_id=self.sibling), actor=actor, status=202
        )
        prior = site.api("tasks/" + self.work, actor=actor)["task"]
        assert prior["id"] == self.work and prior["seat_id"] == self.seat
        inventory = site.api(REVIEWS)
        self.frozen(inventory)
        current = next(row for row in inventory["items"] if row["id"] == fresh)
        assert (
            current["status"] == "removed"
            and current["evidence"] == REMOVE["reference"]
        )
        assert current["decided_by"] == self.review["reviewer_id"]
        (saved,) = (g for g in site.api("local/access")["groups"] if g["id"] == self.id)
        assert saved["members"] == [self.subject]
        assert saved["requester_seats"] == [self.sibling]
        assert saved["revision"] == self.current["group_revision"] + 1
        print(
            "PASS: retained keep and task, stale pending review and roster refused; "
            "fresh removal affects one route, once."
        )

    def check_audit(self, reviews, owner, initial, restored):
        reviewer = self.review["reviewer_id"]
        actual = [row for row in reviews if row[1].startswith("access_review.group_")]
        assert actual == [
            (owner, "access_review.group_opened", initial),
            (reviewer, "access_review.group_kept", initial),
            (owner, "access_review.group_opened", initial),
            (reviewer, "access_review.group_decision_denied", restored),
            (owner, "access_review.group_open_denied", restored),
            (reviewer, "access_review.group_decision_denied", restored),
            (owner, "access_review.group_open_denied", restored),
            (owner, "access_review.group_open_denied", restored),
            (owner, "access_review.group_opened", restored),
            (reviewer, "access_review.group_removed", restored),
            (reviewer, "access_review.group_decision_denied", restored),
        ]
