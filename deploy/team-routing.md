# Team queue relationships

A queue belongs to one team, role version and work mode. A customer or project
code picks a preferred AI employee for **new** plain-language requests in that
queue. Only a company administrator or an owner of that team can look up or
change this preference. Knowing a code does not grant task or source access.

Use the team owner's authenticated session and the `assignment_queue` ID from
`GET /api/v1/seats`. Codes are case-sensitive. A project and a customer with
the same code are different relationships. The server stores a queue-scoped
digest; it does not offer an index of codes.

In **AI employees**, open **Manage** for an employee in the team queue.
Open **Customer and project routing**, select the kind of work, enter the
original code and choose **Find assignment**. Check the current preference,
choose another employee and select **Review change**. Confirm only after
checking the code and both names. If names match, compare the ID endings
shown with them to the employee references in the directory. The lookup covers this queue, so the
employee you opened may differ from the current preference.

Existing tasks and commitments keep their owners. A busy employee can
become the preference for future work: the next request still needs
available capacity and the requester's own assignment rights. When the
queue changes or a reply is lost, look up the code again before deciding
whether a change is still needed.

## Change the preferred employee

1. Send `POST /api/v1/assignment-queues/{id}/relationship` with the exact
   reference in the body. This lookup does not create a relationship.

   ```json
   {"kind":"customer","code":"CA-91"}
   ```

2. Review `owner` and `destinations`. Each employee has an `id` and `name`;
   use the ID to distinguish people with the same name. An owner who is
   no longer enrolled appears as `null`. A paused owner can remain the
   preferred employee. Only active, enrolled alternatives appear as choices.
   If there are none, check the team's current queue and pause settings.
3. Send `PUT /api/v1/assignment-queues/{id}/relationship`. Supply the same
   reference, the exact `revision` from the lookup as `expected_revision`,
   and the ID of the reviewed destination. The values below are examples.

   ```json
   {
     "reference":{"kind":"customer","code":"CA-91"},
     "expected_revision":"23f9fdc9c0dbbe009fc5b7041d7854885084046c61c8d822812742064819fbaf",
     "destination":"4a25a3bf-a466-4ea7-b1a5-4d5fa56c4ffe"
   }
   ```

4. Both operations return the current `QueueRelationshipView` with status
   200 and private, non-cacheable responses. Check the returned owner. On a
   lost reply or 409, look up the reference again. If the intended owner
   is already shown, no further change is needed. Otherwise review the new
   choices before acting. An earlier confirmation stays invalid even if the
   relationship moves away and back. A 404 means the queue or reference
   is unavailable to you. Check the exact team, role version, mode and code.

A transfer does not move a task or promise, share private context, grant
permission, change a limit or start a worker. The preferred employee may
already be full. When new work arrives, the server checks current assignment
rights, availability and open tasks again. Temporary overflow uses another
eligible worker without changing the preference.

## Submit or retry a request

See [Team queues](README.md) for enrollment and `POST /api/v1/routed-tasks`.
If nobody can take a request from you, refresh the directory or contact the
team owner. If authorized employees are temporarily unavailable, keep the
request and retry later. Neither outcome creates a task. A named assignment
has separate rules and should be an explicit choice.

Retry an uncertain submission with the same account, body and
`Idempotency-Key`. After a preference change the original key still refers
to the original task, subject to current access. Use a new key only for
a new request. The [runtime schema](../schemas/runtime-v1.json) defines
`QueueReference`, `QueueRelationshipTransfer`, `QueueRelationshipView`
and `QueueRequest`.

## Local verification

The sustained intake check in `crates/store/src/routing/tests.rs` keeps a
pending assignment on each of two employees for 12 rounds. With one slot
available, two requesters issue the same client key and retry concurrently.
One logical request fits. After the winner cancels and access is restored,
the previously declined request can use the slot; the winner's retry still
returns the original canceled task. The check changes eligibility, pauses
alternate employees and transfers the customer halfway through. Temporary
overflow does not move the relationship or mix the project references.

The combined queue and discovery test in
`crates/store/src/discovery/procedure_tests/queue.rs` starts a procedure
review on the preferred employee. A paused backup leaves no open slot.
After the backup returns, two requesters each submit 50 copies of their
own request with the same client key. Only one task fits, and all its
retries return the same ID. The other requester gets a capacity message.
The urgent assignment goes first. A source withdrawal stops the prepared
review, while an explicit change of preference affects only future work.
This is a local contention check, not a production capacity measurement.
