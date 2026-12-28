"""Review one REST v2 Jira Data Center comment with stable directory keys."""
from argparse import ArgumentParser
from copy import deepcopy
from datetime import UTC, datetime
from hashlib import sha256
import json
from pathlib import Path

from issue_import import JIRA_PATH, JiraDataCenter
from issue_publication import NOTE, ROOT
from jira_cloud_comment import (CHANGED, COMMENT_ID, DOCUMENT, INJECTED, UNCERTAIN, Cloud,
                                assignment, exercise)
from jira_dc_creation import AUTHOR, DataCenter, POSTING, user
from linear_issue_comment import browser_review

CAP = "tracker.jira.data_center.issue.comment"
CHANGES = ("cloud", "other-server", "legacy", "issue-url", "project-url", "mixed-assignee",
           "missing-key", "reused-login", *CHANGED)
POSSIBLE = (*UNCERTAIN, "direct-url", "direct-reused", "wrong-format", "wrong-url", "ack-reused")
NEGATIVE = ("empty", "missing", "ambiguous", "duplicate-id", "missing-total", "paged", "first-offset",
            "next", "incomplete", "error", "old", "edited", "other-author", "mixed-author", "reused-login",
            "wrong-reference", "wrong-url", "cloud", "legacy", "other-server", "copied-reference",
            *POSSIBLE[3:-2])


def seed(api, origin, server, worker, mode=""):
    server.base = f"http://127.0.0.1:{server.server_port}"
    server.site = server.base + "/jira"
    server.login, server.reads, server.cap = JiraDataCenter.actor, 0, CAP
    server.scope = {"jira_dc_site": server.site, "project_key": "OPS", "project_id": "10003",
                    "issue_id": "671", "assignee_id": JiraDataCenter.mapping, "author_id": AUTHOR}
    config = {"endpoint": server.site, "preset": "jira_data_center_issue_commenter"}
    return assignment(api, server, worker, mode, config, [server.base + JIRA_PATH, "https://example.atlassian.net"],
                      (("jira_dc_site", server.base), ("author_id", POSTING),
                       ("assignee_id", "worker:41"), ("assignee_id", "local-colleague")))


class Directory(DataCenter):
    prefix = "/jira"

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/model":
            return Cloud.model(self, data)
        action, params, mode = self.request_info()
        assert action == "issue/671/comment" and not params
        assert data == {"body": self.server.public}
        assert not self.server.posts
        self.server.posts.append(data)
        now = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%S.000+0000")
        url = self.server.site + "/rest/api/2/issue/671/comment/" + COMMENT_ID
        self.server.item = {**data, "id": COMMENT_ID, "self": url, "created": now, "updated": now,
                            "author": user(), "updateAuthor": user()}
        if mode == "lost":
            self.close_connection = True
            return
        result = deepcopy(self.server.item)
        result.update({"wrong-ack": {"id": "../10"}, "ack-reused": {"author": user("REUSED")},
                       "wrong-url": {"self": url + "0"}}.get(mode, {}))
        return self.respond({} if mode == "empty-ack" else result, 201)

    def do_GET(self):
        if self.path.startswith("/jira/rest/api/2/issue/OPS-7?"):
            return JiraDataCenter.do_GET(self)
        action, params, mode = self.request_info()
        if action == "serverInfo":
            assert not params
            info = {"deploymentType": "Data Center", "baseUrl": self.server.site}
            info.update({"cloud": {"deploymentType": "Cloud"}, "legacy": {"deploymentType": "Server"},
                         "other-server": {"baseUrl": self.server.base}}.get(mode, {}))
            return self.respond(info)
        if action == "myself":
            assert not params
            account = user(name="renamed-user" if self.server.posts else "desk-user")
            account.update({"other-author": {"key": "OTHER"}, "reused-login": {"key": "REUSED", "name": "desk-user"},
                            "inactive": {"active": False}, "app": {"accountType": "app"}}.get(mode, {}))
            return self.respond(account)
        if action == "mypermissions":
            assert params == {"issueId": ["671"], "permissions": ["BROWSE_PROJECTS,ADD_COMMENTS"]}
            if mode == "withdrawn":
                self.server.withdraw()
                self.server.withdrawn = True
            return self.respond({"permissions": {key: {"key": key, "havePermission": mode != key}
                                                  for key in ("BROWSE_PROJECTS", "ADD_COMMENTS")}})
        if action == "issue/671":
            return self.issue(mode, params)
        if action == "issue/671/comment":
            assert params == {"startAt": ["0"], "maxResults": ["100"]}
            return self.collection(mode)
        assert action == f"issue/671/comment/{COMMENT_ID}" and not params
        if mode == "read-withdrawn":
            self.server.withdraw()
            self.server.withdrawn = True
        row = deepcopy(self.server.item)
        row["author"]["name"] = "new-name"
        row.update({"direct-edit": {"body": "different"}, "direct-id": {"id": "123"},
                    "direct-author": {"author": user("OTHER", "other")},
                    "direct-reused": {"updateAuthor": user("REUSED")}, "direct-url": {"self": "wrong"},
                    "direct-reference": {"body": NOTE}, "direct-warning": {"warningMessages": ["partial"]},
                    "direct-visibility": {"visibility": {"type": "group", "value": "other"}},
                    "direct-time": {"updated": "2026-01-01T12:00:00Z"}, "wrong-format": {"body": DOCUMENT}}.get(mode, {}))
        return self.respond(row)

    def issue(self, mode, params):
        base = self.server.site + "/rest/api/2"
        project = {"key": "OPS", "id": "10003", "projectTypeKey": "business", "self": base + "/project/10003"}
        project.update({"project": {"id": "199"}, "archived": {"archived": True}, "project-url": {"self": "wrong"},
                        "service-desk": {"projectTypeKey": "service_desk"}}.get(mode, {}))
        result = {"id": "671", "key": "OPS-7", "self": base + "/issue/671", "fields": {"project": project}}
        if params == {"fields": ["project"]}:
            if mode == "proof-moved":
                result["key"] = "MOVED-1"
            return self.respond(result)
        assert params == {"fields": ["project,assignee,status,resolution"]}
        result.update({"moved": {"key": "OPS-9"}, "replaced": {"id": "903"},
                       "issue-url": {"self": "wrong"}, "partial": {"errorMessages": ["retry"]}}.get(mode, {}))
        assigned = user(JiraDataCenter.actor, "renamed-colleague")
        assigned.update({"inactive-assignee": {"active": False}, "reassigned": {"key": "OTHER"},
                         "mixed-assignee": {"accountId": "cloud"}}.get(mode, {}))
        if mode == "missing-key":
            assigned.pop("key")
        status = {"id": "140", "statusCategory": {"key": "done" if mode == "closed" else "new"}}
        result["fields"].update(assignee=None if mode == "unassigned" else assigned, status=status,
                                resolution={"id": "1"} if mode == "resolved" else None)
        return self.respond(result)

    def collection(self, mode):
        item = deepcopy(self.server.item)
        other = {**deepcopy(item), "id": "678", "body": NOTE,
                 "self": self.server.site + "/rest/api/2/issue/671/comment/678"}
        rows = [other, item]
        if mode == "empty":
            rows = []
        if mode == "missing":
            rows = [other]
        if mode == "ambiguous":
            other["body"] = item["body"]
        if mode == "copied-reference":
            other["body"] = "Unrelated message quoting " + self.server.comment
        if mode == "duplicate-id":
            other["id"] = item["id"]
        old = "2020-01-01T12:00:00Z"
        item.update({"old": {"created": old, "updated": old}, "edited": {"body": "Changed " + self.server.comment},
                     "wrong-reference": {"body": NOTE}, "wrong-url": {"self": "wrong"},
                     "mixed-author": {"author": {**user(), "accountId": "cloud"}}}.get(mode, {}))
        page = {"comments": rows, "total": len(rows), "startAt": 0, "maxResults": 100}
        page.update({"paged": {"total": 101}, "first-offset": {"startAt": 100}, "next": {"nextPage": "unused"},
                     "incomplete": {"isLast": False}, "error": {"errors": {"comments": "partial"}}}.get(mode, {}))
        if mode == "missing-total":
            page.pop("total")
        return self.respond(page)


def verify(api, path, server, worker):
    receipt, = api(path)["receipts"]
    assert receipt["verified"] and receipt["evidence"] == {
        "operation": CAP, "number": "OPS-7", "issue_id": "671", "project_id": "10003",
        "author_id": AUTHOR, "comment_id": COMMENT_ID, "reference": server.comment,
        "jira_dc_site": server.site, "body_sha256": sha256(server.public.encode()).hexdigest(),
    }
    worker()
    assert server.finished and api(path)["task"]["state"] == "waiting"
    assert len(server.posts) == 1


def scenario(args, mode):
    exercise(args, mode, handler=Directory, setup=seed, check=verify, changed=CHANGES, uncertain=POSSIBLE,
             invalid_proofs=NEGATIVE, preflight=("serverInfo", "myself", "mypermissions", "issue/671"))


def keyboard(args):
    browser_review(args, handler=Directory, setup=seed, check_result=verify, site="Jira Data Center",
                   references=("10003", "671", JiraDataCenter.mapping, AUTHOR))


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--binary", type=Path, required=True)
    cli.add_argument("--postgres", required=True)
    cli.add_argument("--postgres-socket", action="store_true", required=True)
    cli.add_argument("--directory", type=Path, required=True)
    cli.add_argument("--browser")
    cli.add_argument("--screenshots", action="store_true")
    args = cli.parse_args()
    args.directory = args.directory.resolve()
    if not __debug__ or args.directory.is_relative_to(ROOT):
        cli.error("Run with assertions and an output directory outside the checkout.")
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    for mode in ("", *INJECTED, "approval", *CHANGES, *POSSIBLE, "read-withdrawn"):
        scenario(args, mode)
    if args.browser:
        keyboard(args)
