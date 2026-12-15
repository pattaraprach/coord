# Product brief

The owner should be able to close the Mac, return the next day, and answer three questions in one view.

1. What changed since I last checked?
2. Which promises remain open, and who acts next?
3. What decision or intervention do you need from me?

## The failure we need to prevent

A worker reports that a prerequisite has landed. A bridge forwards the message and removes the original. The conversation stops before anyone acts. The board still says “waiting” because the prerequisite was named only in a note. The owner discovers the delay days later.

Coord must retain the event, link it to the dependency, and either make the next action eligible or explain what still blocks it. If it cannot resolve the link, it must show an exception. Sending another prompt alone cannot satisfy this requirement.

Use the [glossary](GLOSSARY.md) for the shared language. The [request lifecycle](docs/architecture/current/lifecycle.md) follows a request through amendments, approval and a missing benchmark.

## Owner experience

- **Overview** shows changes since the last acknowledged update, unfinished deliverables, unclaimed handoffs, overdue checks and stale sources. Scheduled summaries and the dashboard use the same facts.
- **Requests** preserves original wording and amendments. Every captured message has a disposition or stays visible in triage. An ambiguous message may need interpretation. An empty inbox cannot prove that every request is complete.
- **Decisions** shows the question, affected work, exact evidence and consequences of each answer. A revised mockup needs a fresh decision before implementation can use it. Choosing an existing version preserves the request’s scope.
- **Work and fleet** shows the next action, owner, dependencies, last meaningful progress, host capacity and next check. Distinguish a healthy host from a progressing task.
- **Evidence** compares mockup versions, evaluation cases and benchmark runs. Show missing proof alongside successful results.
- **History** explains reassignments, cancellations, waivers and what was reported to the owner.

## Operating rules

Keep the original queue date across retries and waits. Select the oldest eligible item that fits available capacity. Record the reason and authority for any incident override. A blocked item must not hold an unrelated slot.

A request remains open until the required results for its current revision are verified or explicitly waived by an authorized person. Cancellation has its own recorded outcome. Show reporting and acknowledgement separately. Require deployment evidence only when delivery to an environment is part of the request.

Software owns capture, deadlines, host monitoring, capacity, retries, evidence requirements and routine reporting. Use models for ambiguous intake, design, implementation and judgment. If every model is unavailable, deterministic work continues and the view shows exactly what needs a model.

## Scope

Keep the existing issue tracker, Git hosting, CI, object storage and coding tools. Coord connects their records. Building a new IDE, a general issue tracker or a permanent manager agent is outside the first release.
