----------------------------- MODULE Handoff -----------------------------
EXTENDS Naturals
CONSTANT Policy
VARIABLES generation, version, seen, unsafeTransfer, staleWrite
vars == <<generation, version, seen, unsafeTransfer, staleWrite>>

Init == /\ generation = 1
        /\ version = 0
        /\ seen = 3
        /\ unsafeTransfer = FALSE
        /\ staleWrite = FALSE

Resume == /\ generation < 3
          /\ seen' = version
          /\ UNCHANGED <<generation, version, unsafeTransfer, staleWrite>>

Write(g) == /\ version < 2
            /\ g <= generation
            /\ (g = generation \/ Policy = "unfenced")
            /\ version' = version + 1
            /\ staleWrite' = (g # generation)
            /\ UNCHANGED <<generation, seen, unsafeTransfer>>

Accept == /\ generation < 3
          /\ seen < 3
          /\ (seen = version \/ Policy = "unchecked")
          /\ generation' = generation + 1
          /\ unsafeTransfer' = (version # seen)
          /\ seen' = 3
          /\ UNCHANGED <<version, staleWrite>>

Next == Resume \/ Accept \/ (\E g \in 1..3 : Write(g))
CurrentBriefing == ~unsafeTransfer
CurrentWriter == ~staleWrite
=============================================================================
