import { OwnerButton } from "./Owner";
import { Badge } from "./reui/badge";
import { type Snapshot, time, words } from "@/lib/snapshot";

export function Requests({ requests, work, history, messages, links }: Snapshot) {
  return (
    <section aria-labelledby="requests">
      <h2 id="requests" className="mb-3 font-semibold">
        Requests <span className="ml-1 text-muted-foreground">{requests.length}</span>
      </h2>
      {!requests.length && (
        <p className="text-[13px] text-muted-foreground">
          No confirmed requests yet. Captured messages still need review.
        </p>
      )}
      {!!requests.length && (
        <ul className="divide-y rounded-lg border">
          {requests.map((request) => (
            <li key={request.id} className="space-y-2 px-4 py-3 [overflow-wrap:anywhere]">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs text-muted-foreground">
                  #{request.id} · v{request.revision}
                </span>
                <h3 className="font-medium">{request.title}</h3>
                <Badge size="sm" variant={request.status === "fulfilled" ? "success-light" : "secondary"}>
                  {words(request.status)}
                </Badge>
              </div>
              {links
                .filter((l) => l.topic === request.id)
                .map((link) => (
                  <div className="space-y-2 rounded-lg bg-blocked-soft p-3 text-[13px]" key={link.receipt}>
                    <p>
                      Possible follow-up #{link.receipt} · {link.reason}
                    </p>
                    <p>{messages.find((m) => m.id === link.receipt)?.text}</p>
                    <OwnerButton action={{ kind: "resolve", id: link.receipt, attach: request.id }}>
                      Review amendment
                    </OwnerButton>
                  </div>
                ))}
              <details>
                <summary className="cursor-pointer text-[13px]">Results and source history</summary>
                <div className="mt-2 flex flex-wrap gap-2">
                  {request.receipts.map((id) => (
                    <OwnerButton key={id} action={{ kind: "history", id }}>
                      Source #{id}
                    </OwnerButton>
                  ))}
                </div>
                {history
                  .filter((h) => h.request === request.id)
                  .map((h, i) => (
                    <blockquote key={i} className="my-3 border-l-2 pl-3 text-[13px]">
                      <span className="text-muted-foreground">
                        #{h.receipt} · v{h.revision}{" "}
                        {h.related?.length && " · Possible matches " + h.related.join(", ")}
                      </span>
                      <p className="whitespace-pre-wrap">{h.quote}</p>
                    </blockquote>
                  ))}
                {request.deliverables.map((result) => (
                  <div key={result.name} className="space-y-2 border-b py-3 text-[13px]">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span>
                        {result.name} · {words(result.status)}
                      </span>
                      {request.status !== "cancelled" && (
                        <OwnerButton action={{ kind: "review", request, result }}>Review result</OwnerButton>
                      )}
                    </div>
                    {result.criteria.map((c) => (
                      <p key={c}>{c}</p>
                    ))}
                    {result.evidence.map((e, i) => (
                      <p key={i}>
                        {e.environment} · {e.sha256}
                      </p>
                    ))}
                  </div>
                ))}
                {request.cancellation && <p>{request.cancellation}</p>}
              </details>
              {request.next_action && !work.some((row) => row.request === request.id && row.due) && (
                <p className="text-[13px] first-letter:uppercase">{request.next_action}</p>
              )}
              {!!request.missing.length && (
                <p className="text-xs text-muted-foreground">Missing · {request.missing.join(" · ")}</p>
              )}
              {work
                .filter((row) => row.request === request.id)
                .map((row) => (
                  <div key={row.id} className="flex flex-wrap items-center gap-2 border-t pt-2 text-[13px]">
                    <Badge size="sm" variant={row.due ? "warning-light" : "secondary"}>
                      {row.due ? "Check due" : words(row.status)}
                    </Badge>
                    <span>
                      {row.deliverable} · {words(row.next_actor)} · {words(row.next_action)}
                    </span>
                    <span className="ml-auto text-xs text-muted-foreground">{time(row.check_at)}</span>
                  </div>
                ))}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
