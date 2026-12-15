------------------------------ MODULE Lease ------------------------------
EXTENDS Naturals
CONSTANT Policy
VARIABLES phase, linked, fresh, free, due, generation, published
vars == <<phase,linked,fresh,free,due,generation,published>>

Init == /\ phase = "waiting" /\ linked = FALSE /\ fresh = FALSE
        /\ free = TRUE /\ due = FALSE /\ generation = 0 /\ published = 0

Release == /\ phase = "waiting" /\ linked' = TRUE /\ phase' = "queued"
           /\ UNCHANGED <<fresh,free,due,generation,published>>

Sample == /\ fresh' \in BOOLEAN
          /\ UNCHANGED <<phase,linked,free,due,generation,published>>

Claim == /\ phase = "queued" /\ free /\ fresh /\ generation < 2
         /\ generation' = generation+1 /\ free' = FALSE
         /\ phase' = "pickup" /\ due' = FALSE
         /\ UNCHANGED <<linked,fresh,published>>

Pickup == /\ phase = "pickup" /\ ~due /\ fresh
          /\ phase' = "running"
          /\ UNCHANGED <<linked,free,fresh,due,generation,published>>

Timeout == /\ phase \in {"queued","pickup","running","result"} /\ ~due
           /\ due' = TRUE
           /\ phase' = IF phase \in {"pickup","running"} THEN "hold" ELSE phase
           /\ free' = IF Policy = "reuse" THEN TRUE ELSE free
           /\ UNCHANGED <<linked,fresh,generation,published>>

Absent == /\ phase = "hold" /\ generation < 2
          /\ phase' = "queued" /\ free' = TRUE
          /\ UNCHANGED <<linked,fresh,due,generation,published>>

Submit(g) == /\ phase = "running" /\ g <= generation
             /\ (g = generation \/ Policy = "stale")
             /\ published' = g /\ phase' = "result" /\ free' = TRUE
             /\ UNCHANGED <<linked,fresh,due,generation>>

Next == Release \/ Sample \/ Claim \/ Pickup \/ Timeout \/ Absent \/ Submit(1) \/ Submit(2)

Alert == due /\ (phase # "queued" \/ Policy # "silent")
Visible == (linked /\ due) => Alert
Reserved == (phase \in {"hold","pickup","running"}) => ~free
Current == (published # 0) => (published = generation)
=============================================================================
