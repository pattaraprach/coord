--------------------------- MODULE Successor ---------------------------
EXTENDS Naturals
CONSTANT Policy
VARIABLES approved, created, bound, active, priorTimer, claimed, wakes, lost, modeMatches
vars == <<approved, created, bound, active, priorTimer, claimed, wakes, lost, modeMatches>>
Init == /\ modeMatches \in BOOLEAN
        /\ approved = FALSE /\ created = 0 /\ bound = FALSE /\ active = FALSE
        /\ priorTimer = TRUE /\ claimed = FALSE /\ wakes = 0 /\ lost = FALSE
Order == /\ ~approved /\ approved' = TRUE
         /\ UNCHANGED <<created, bound, active, priorTimer, claimed, wakes, lost, modeMatches>>
Create == /\ (approved \/ Policy = "unapproved") /\ ~bound /\ created < 2
          /\ created' = IF Policy = "another" THEN created + 1 ELSE 1
          /\ UNCHANGED <<approved, bound, active, priorTimer, claimed, wakes, lost, modeMatches>>
Bind == /\ (modeMatches \/ Policy = "skipMode")
        /\ created = 1 /\ ~bound /\ bound' = TRUE
        /\ UNCHANGED <<approved, created, active, priorTimer, claimed, wakes, lost, modeMatches>>
Accept == /\ bound /\ ~active /\ active' = TRUE
          /\ UNCHANGED <<approved, created, bound, priorTimer, claimed, wakes, lost, modeMatches>>
Retire == /\ active /\ priorTimer /\ priorTimer' = FALSE
          /\ UNCHANGED <<approved, created, bound, active, claimed, wakes, lost, modeMatches>>
Wake == /\ active /\ (~priorTimer \/ Policy = "overlap") /\ ~claimed /\ wakes < 2
        /\ wakes' = wakes + 1 /\ claimed' = TRUE
        /\ UNCHANGED <<approved, created, bound, active, priorTimer, lost, modeMatches>>
Restart == /\ ~lost /\ lost' = TRUE /\ claimed' = IF Policy = "forget" THEN FALSE ELSE claimed
           /\ UNCHANGED <<approved, created, bound, active, priorTimer, wakes, modeMatches>>
Next == Order \/ Create \/ Bind \/ Accept \/ Retire \/ Wake \/ Restart
RequestedMode == bound => modeMatches
OwnerConsent == created = 0 \/ approved
OneReplacement == created <= 1
OneWake == wakes <= 1
OneClock == wakes = 0 \/ (active /\ ~priorTimer)
=============================================================================
