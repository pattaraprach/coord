----------------------------- MODULE Fleet ----------------------------------
EXTENDS Naturals, FiniteSets
CONSTANT Policy
VARIABLES reserved, held, readable
Projects == {1,2}
Init == /\ reserved = {} /\ held = {} /\ readable = Projects
Claim(p) == /\ p \in readable /\ p \notin reserved
            /\ (Policy = "local" \/
                 (Policy = "skip" /\ (reserved \cap readable) = {}) \/
                 (readable = Projects /\ reserved = {}))
            /\ reserved' = reserved \cup {p}
            /\ UNCHANGED <<held,readable>>
Timeout(p) == /\ p \in reserved
              /\ held' = held \cup {p}
              /\ UNCHANGED <<reserved,readable>>
Reconcile(p) == /\ p \in held /\ p \in readable
                /\ reserved' = reserved \ {p}
                /\ held' = held \ {p}
                /\ UNCHANGED readable
Change == /\ readable' \in SUBSET Projects /\ UNCHANGED <<held,reserved>>
Next == Change \/ \E p \in Projects : Claim(p) \/ Timeout(p) \/ Reconcile(p)
OneSlot == Cardinality(reserved) <= 1
Hold == held \subseteq reserved
=============================================================================
