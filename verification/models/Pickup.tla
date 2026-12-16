------------------------------ MODULE Pickup ------------------------------
EXTENDS Naturals
CONSTANT Policy
VARIABLES phase, journal, active, fresh, profiles, proofs
vars == <<phase, journal, active, fresh, profiles, proofs>>

Init == /\ phase = "claimed" /\ journal = "claim" /\ active = TRUE
        /\ fresh = TRUE /\ profiles = 0 /\ proofs = 0

Interrupt == /\ active' \in {active, FALSE} /\ fresh' \in BOOLEAN
             /\ journal' \in {journal, "missing"}
             /\ UNCHANGED <<phase, profiles, proofs>>

Replay == /\ active /\ fresh /\ phase = "claimed"
          /\ (journal = "claim" \/ Policy = "blind")
          /\ \/ /\ phase' = "running" /\ journal' = "pickup"
                /\ UNCHANGED profiles
             \/ /\ phase' = "claimed" /\ journal' = "profile"
                /\ profiles' = profiles + 1
          /\ UNCHANGED <<active, fresh, proofs>>

Finish == /\ phase = "running" /\ active /\ fresh /\ journal = "pickup"
          /\ proofs' = proofs + 1 /\ phase' = "submitted"
          /\ UNCHANGED <<active, journal, fresh, profiles>>

Next == Interrupt \/ Replay \/ Finish
OneEffect == profiles + proofs <= 1
=============================================================================
