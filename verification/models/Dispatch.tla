---------------------------- MODULE Dispatch ----------------------------
EXTENDS Naturals
CONSTANT Policy
ASSUME Policy \in {"reconcile", "blind", "silent", "release"}
VARIABLES phase, launches, reserved
vars == <<phase, launches, reserved>>

\* Start after a durable dispatch intent reserves the only slot.
Init == /\ phase = "ready"
        /\ launches = 0
        /\ reserved = TRUE

\* A launch may succeed before the sender loses its reply.
Send == /\ phase = "ready"
        /\ UNCHANGED reserved
        /\ \/ /\ launches' = 1
              /\ phase' \in {"attached", "uncertain"}
           \/ /\ launches' = 0
              /\ phase' = "uncertain"

\* A definitive lookup can find an existing session or prove absence.
\* Unavailable or inconclusive history routes to review with capacity held.
Reconcile == /\ phase' \in {"review", IF launches = 1 THEN "attached" ELSE "retryable"}
             /\ UNCHANGED <<launches, reserved>>

\* Controls simulate three errors at the same recovery decision.
Recover == /\ phase = "uncertain"
           /\ Policy # "silent"
           /\ CASE Policy = "blind" -> /\ phase' = "attached"
                                        /\ launches' = launches + 1
                                        /\ UNCHANGED reserved
                [] Policy = "release" -> /\ phase' = "review"
                                          /\ reserved' = FALSE
                                          /\ UNCHANGED launches
                [] OTHER -> Reconcile

\* A retry is permitted only after a definitive negative lookup.
Retry == /\ phase = "retryable"
         /\ phase' = "attached"
         /\ launches' = launches + 1
         /\ UNCHANGED reserved

Next == Send \/ Recover \/ Retry
Spec == Init /\ [][Next]_vars
             /\ WF_vars(Send) /\ WF_vars(Recover) /\ WF_vars(Retry)

TypeOK == /\ phase \in {"ready", "uncertain", "retryable", "attached", "review"}
          /\ launches \in 0..2
          /\ reserved \in BOOLEAN
NoDuplicate == launches <= 1
SafeRetry == phase = "retryable" => launches = 0
HoldCapacity == phase \in {"uncertain", "review", "attached"} => reserved
VisibleOutcome == <> (phase \in {"attached", "review"})
=============================================================================
